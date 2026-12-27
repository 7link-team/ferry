import { useEffect, useMemo, useReducer } from "react";
import { api, ApiError } from "../../shared/api/api";
import type { ComposerDraft } from "./Composer";
import { draftLogoutKey, emptyDraft, readDraft, returnDraft, storeDraft, type LocalDraft } from "./draft-storage";

// A composer reopened before its old requests finish owns the persisted copy.
const owners = new WeakMap<Map<string, ComposerDraft>, Map<string, symbol>>();

interface RemoteDraft {
  version: number;
  body: ComposerDraft;
  removed?: boolean;
}

export interface DraftSend {
  version?: number | undefined;
  /** `returned: false` when a failed message stays visible with its own retry. */
  finish: (accepted: boolean, cleared?: number | null, returned?: boolean) => void;
}

function normalize(body: ComposerDraft): ComposerDraft {
  return {
    prompt: body.prompt,
    attachments: body.attachments.map(file => ({
      name: file.name,
      ...(file.file_id ? { file_id: file.file_id } : {}),
      ...(file.mime ? { mime: file.mime } : {}),
      ...(file.size ? { size: file.size } : {}),
      ...(file.text ? { text: file.text } : {}),
    })),
    targets: body.targets ?? [], mentions: body.mentions ?? [], reply_to: body.reply_to || "",
  };
}

function wireBody(body: ComposerDraft) {
  return { ...normalize(body), reply_to: body.reply_to || null };
}

function sameBody(a: ComposerDraft, b: ComposerDraft) {
  return JSON.stringify(normalize(a)) === JSON.stringify(normalize(b));
}

function createSync(key: string | undefined, endpoint: string, changed: () => void,
  remembered?: { drafts: Map<string, ComposerDraft>; id: string }) {
  const url = endpoint + "/draft";
  const access = new AbortController();
  const requestSignal = () => AbortSignal.any([access.signal, AbortSignal.timeout(2500)]);
  const owner = Symbol();
  const ownsLocal = () => !remembered || owners.get(remembered.drafts)?.get(remembered.id) === owner;
  const memory = remembered?.drafts.get(remembered.id);
  let local: LocalDraft = (key && readDraft(key)) || { body: memory ?? emptyDraft, version: 0, dirty: !!memory };
  let known = false;
  let conflict: RemoteDraft | undefined;
  let removed = false;
  let failed = false;
  let revoked = false;
  let sending = false;
  let refreshAfterSend = false;
  let revision = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let pending = Promise.resolve();

  function put(value: LocalDraft) {
    if (revoked) return;
    local = value;
    if (ownsLocal()) {
      if (key) storeDraft(key, value);
      if (remembered) remembered.drafts.set(remembered.id, value.body);
    }
    changed();
  }

  function revoke() {
    revoked = true;
    access.abort();
    clearTimeout(timer);
    conflict = undefined;
    local = { body: emptyDraft, version: 0, dirty: false };
    if (ownsLocal()) {
      if (key) storeDraft(key);
      if (remembered) remembered.drafts.delete(remembered.id);
    }
    changed();
  }

  function failure(cause: unknown) {
    if (revoked) return;
    if (cause instanceof ApiError && [401, 403].includes(cause.status)) {
      revoke();
      return;
    }
    failed = true;
    changed();
  }

  function serial(action: () => Promise<void>) {
    pending = pending.then(async () => {
      if (!key || revoked) return;
      try { await action(); }
      catch (cause) { failure(cause); }
    });
    return pending;
  }

  async function read() {
    const result = await api<RemoteDraft>(url, { signal: requestSignal() });
    if (revoked) return;
    if (!Number.isSafeInteger(result.version) || !result.body) throw new Error();
    known = true;
    failed = false;
    removed = result.removed === true;
    const body = normalize(result.body);
    if (!local.dirty || sameBody(local.body, body)) {
      conflict = undefined;
      put({ body, version: result.version, dirty: false });
    } else if (local.version !== result.version && sameBody(body, emptyDraft)) {
      // The other device sent its text or cleared it: there is nothing to choose.
      conflict = undefined;
      put({ ...local, version: result.version });
      schedule();
    } else if (local.version !== result.version) {
      conflict = { ...result, body };
      changed();
    } else {
      conflict = undefined;
      changed();
    }
  }

  async function save(value: LocalDraft, edited: number, keepalive = false) {
    try {
      const result = await api<{ version: number }>(url, {
        method: "PUT", body: JSON.stringify({ version: value.version, body: wireBody(value.body) }),
        signal: requestSignal(), keepalive,
      });
      if (revoked) return;
      if (result.version !== value.version + 1) throw new Error();
      known = true;
      failed = false;
      put({ ...local, version: result.version, dirty: revision !== edited });
    } catch (cause) {
      if (!(cause instanceof ApiError && cause.status === 409)) throw cause;
      await read();
    }
  }

  function flush(keepalive = false) {
    clearTimeout(timer);
    return serial(async () => {
      if (sending || !local.dirty || conflict) return;
      await save(local, revision, keepalive);
    });
  }

  function schedule() {
    clearTimeout(timer);
    if (key && !revoked && !sending && !conflict && local.dirty)
      timer = setTimeout(() => void flush(), 800);
  }

  const thisSync = {
    activate() {
      if (!remembered) return;
      const scopedOwners = owners.get(remembered.drafts) ?? new Map<string, symbol>();
      scopedOwners.set(remembered.id, owner);
      owners.set(remembered.drafts, scopedOwners);
    },
    get body() { return local.body; },
    get conflict() { return conflict; },
    get failed() { return failed; },
    /** Something here is not on the server yet; an emptied composer needs no warning. */
    get dirty() { return local.dirty && !sameBody(local.body, emptyDraft); },
    get removed() { return removed; },
    edit(body: ComposerDraft) {
      if (revoked || sameBody(local.body, body)) return;
      revision++;
      put({ ...local, body, dirty: true });
      schedule();
    },
    refresh(version?: number) {
      return serial(async () => {
        if (sending) { refreshAfterSend = true; return; }
        if (version === local.version && !failed && !conflict) return;
        await read();
        schedule();
      });
    },
    choose(choice: "local" | "remote" | "both") {
      if (!conflict) return;
      const remote = conflict;
      conflict = undefined;
      revision++;
      const body = choice === "local" ? local.body : choice === "remote" ? remote.body : returnDraft(local.body, remote.body);
      put({ body, version: remote.version, dirty: choice !== "remote" });
      if (choice !== "remote") void flush();
    },
    /** Empties the composer at once, so the next message can be typed while this one
     * is on its way. `keep`: the sent text is not the composer's (a repeated message). */
    async begin(keep = false): Promise<DraftSend> {
      const sent = local.body;
      sending = true;
      clearTimeout(timer);
      if (!keep) {
        revision++;
        put({ ...local, body: emptyDraft, dirty: false });
      }
      let version: number | undefined;
      // Only a save already on its way has to finish: it decides the version to clear.
      await serial(async () => { version = known && !conflict ? local.version : undefined; });
      return {
        version,
        finish(accepted, cleared, returned = true) {
          sending = false;
          if (revoked) return;
          if (accepted && cleared != null) put({ ...local, version: cleared });
          if (!accepted && !keep && returned) {
            revision++;
            put({ ...local, body: returnDraft(sent, local.body), dirty: true });
          }
          if (refreshAfterSend) {
            refreshAfterSend = false;
            if (!accepted || cleared != null) void thisSync.refresh();
          }
          schedule();
        },
      };
    },
    flush,
    revoke,
  };
  return thisSync;
}

export function useConversationDraft(key: string | undefined, endpoint: string, drafts: Map<string, ComposerDraft>, id?: string) {
  const [, render] = useReducer(value => value + 1, 0);
  const sync = useMemo(() => createSync(key, endpoint, render, key && id ? { drafts, id } : undefined), [key, endpoint, drafts, id]);
  useEffect(() => {
    if (!key) return;
    sync.activate();
    const flush = () => void sync.flush(true);
    const online = () => { void sync.refresh(); };
    const visibility = () => { if (document.hidden) flush(); else online(); };
    const unauthorized = () => sync.revoke();
    const logout = (event: StorageEvent) => { if (event.key === draftLogoutKey(key)) sync.revoke(); };
    void sync.refresh();
    window.addEventListener("online", online);
    window.addEventListener("storage", logout);
    window.addEventListener("pagehide", flush);
    window.addEventListener("ferry:unauthorized", unauthorized);
    window.addEventListener("ferry:draft-logout", unauthorized);
    document.addEventListener("visibilitychange", visibility);
    return () => {
      window.removeEventListener("online", online);
      window.removeEventListener("storage", logout);
      window.removeEventListener("pagehide", flush);
      window.removeEventListener("ferry:unauthorized", unauthorized);
      window.removeEventListener("ferry:draft-logout", unauthorized);
      document.removeEventListener("visibilitychange", visibility);
      flush();
    };
  }, [key, sync]);
  return sync;
}
