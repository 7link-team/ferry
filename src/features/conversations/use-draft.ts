import { useEffect, useMemo, useReducer } from "react";
import { api, ApiError } from "../../shared/api/api";
import { revokeSessionGeneration, sessionGeneration } from "../../shared/api/session";
import type { ComposerDraft } from "./Composer";
import { draftAccount, draftLogoutKey, emptyDraft, readDraft, returnDraft, storeDraft, type LocalDraft } from "./draft-storage";

// A composer reopened before its old requests finish owns the persisted copy.
const owners = new WeakMap<Map<string, ComposerDraft>, Map<string, symbol>>();
const memorySessions = new WeakMap<Map<string, ComposerDraft>, AbortSignal>();
const watchedAccounts = new WeakMap<AbortSignal, Set<string>>();

if (typeof window !== "undefined") {
  window.addEventListener("storage", event => {
    if (event.key && watchedAccounts.get(sessionGeneration())?.has(event.key)) revokeSessionGeneration();
  });
  window.addEventListener("ferry:unauthorized", revokeSessionGeneration);
  window.addEventListener("ferry:draft-logout", revokeSessionGeneration);
}

interface RemoteDraft {
  version: number;
  body: ComposerDraft;
  removed?: boolean;
}

export interface DraftSend {
  version?: number | undefined;
  signal?: AbortSignal;
  unknown?: (client: string) => Promise<boolean>;
  markLegacy?: () => void;
  /** `returned: false` when a failed message stays visible with its own retry. */
  finish: (accepted: boolean, cleared?: number | null, returned?: boolean, legacy?: boolean) => void;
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
  const generation = sessionGeneration(key ? draftAccount(key) : undefined);
  if (key && !generation.aborted) {
    const keys = watchedAccounts.get(generation) ?? new Set<string>();
    keys.add(draftLogoutKey(key));
    watchedAccounts.set(generation, keys);
  }
  if (remembered && !generation.aborted && memorySessions.get(remembered.drafts) !== generation) {
    if (memorySessions.has(remembered.drafts)) remembered.drafts.clear();
    memorySessions.set(remembered.drafts, generation);
  }
  const access = new AbortController();
  const requestSignal = () => AbortSignal.any([generation, access.signal, AbortSignal.timeout(2500)]);
  const inactive = () => generation.aborted || revoked;
  const owner = Symbol();
  const ownsLocal = () => !remembered || owners.get(remembered.drafts)?.get(remembered.id) === owner;
  const memory = generation.aborted ? undefined : remembered?.drafts.get(remembered.id);
  let local: LocalDraft = (!generation.aborted && key && readDraft(key)) || { body: memory ?? emptyDraft, version: 0, dirty: !!memory };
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
  let inFlight: { body: ComposerDraft; promise: Promise<number | undefined> } | undefined;
  let uncertain = local.uncertain;
  // The failed message is still shown with its own retry, so it must not return here as well.
  let shownElsewhere = false;
  let resume: { client: string; body: ComposerDraft } | undefined;

  function put(value: LocalDraft) {
    if (inactive()) return;
    local = value;
    if (ownsLocal()) {
      if (key) storeDraft(key, value);
      if (remembered) remembered.drafts.set(remembered.id, value.body);
    }
    changed();
  }

  function revoke() {
    if (revoked) return;
    if (key && !generation.aborted && ownsLocal()) storeDraft(key);
    revoked = true;
    access.abort();
    clearTimeout(timer);
    conflict = undefined;
    local = { body: emptyDraft, version: 0, dirty: false };
    if (remembered && ownsLocal()) remembered.drafts.delete(remembered.id);
    changed();
  }

  function failure(cause: unknown) {
    if (inactive()) return;
    // 401 may only mean that the access token is being renewed; a real end aborts the generation.
    if (cause instanceof ApiError && cause.status === 403) {
      revoke();
      return;
    }
    failed = true;
    changed();
  }

  function serial(action: () => Promise<void>) {
    pending = pending.then(async () => {
      if (!key || inactive()) return;
      try { await action(); }
      catch (cause) { failure(cause); }
    });
    return pending;
  }

  async function checkReceipt(client: string) {
    if (inactive()) return false;
    const receipt = await api<{ id: string | null; client_id: string }>(endpoint + "/send-receipts/" + encodeURIComponent(client), {
      signal: requestSignal(),
    }).catch((cause: unknown) => cause instanceof ApiError && cause.status === 404 ? { id: null, client_id: client } : undefined);
    if (inactive() || !receipt || receipt.client_id !== client || uncertain !== client) return false;
    uncertain = undefined;
    const { uncertain: _, sent, legacyVersion, ...value } = local;
    if (!receipt.id) {
      // It never arrived: the text comes back, and sending it unchanged keeps its client id.
      if (sent && !shownElsewhere) {
        resume = { client, body: sent };
        revision++;
        put({ ...value, body: returnDraft(sent, value.body), dirty: true });
      } else put(value);
      return false;
    }
    put(legacyVersion != null ? { ...value, pendingClear: legacyVersion } : value);
    return true;
  }

  async function read() {
    if (inactive()) return;
    const result = await api<RemoteDraft>(url, { signal: requestSignal() });
    if (inactive()) return;
    if (sending) { refreshAfterSend = true; return; }
    if (!Number.isSafeInteger(result.version) || !result.body) throw new Error();
    known = true;
    failed = false;
    removed = result.removed === true;
    const body = normalize(result.body);
    if (!local.dirty || sameBody(local.body, body)) {
      conflict = undefined;
      put({ body, version: result.version, dirty: false });
    } else if (!uncertain && local.version !== result.version && sameBody(body, emptyDraft)) {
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
    if (inactive()) return;
    const request = api<{ version: number }>(url, {
        method: "PUT", body: JSON.stringify({ version: value.version, body: wireBody(value.body) }),
        signal: requestSignal(), keepalive,
    });
    const flight = { body: value.body, promise: request.then(result => result.version === value.version + 1 ? result.version : undefined, () => undefined) };
    inFlight = flight;
    try {
      const result = await request;
      if (inactive()) return;
      if (result.version !== value.version + 1) throw new Error();
      known = true;
      failed = false;
      put({ ...local, version: result.version, dirty: revision !== edited });
    } catch (cause) {
      if (!(cause instanceof ApiError && cause.status === 409)) throw cause;
      await read();
    } finally {
      if (inFlight === flight) inFlight = undefined;
    }
  }

  async function clearLegacy() {
    const expected = local.pendingClear;
    if (expected == null || inactive()) return;
    let result: { version: number } | undefined;
    try {
      result = await api<{ version: number }>(url, {
        method: "PUT",
        body: JSON.stringify({ version: expected, body: wireBody(emptyDraft) }),
        signal: requestSignal(),
      });
    } catch (cause) {
      if (!(cause instanceof ApiError && cause.status === 409)) throw cause;
    }
    if (inactive() || local.pendingClear !== expected) return;
    const { pendingClear: _, ...value } = local;
    if (result?.version === expected + 1) put({ ...value, version: result.version });
    else {
      put(value);
      await read();
    }
    schedule();
  }

  function flush(keepalive = false) {
    clearTimeout(timer);
    return serial(async () => {
      if (sending || uncertain) return;
      await clearLegacy();
      if (inactive() || !local.dirty || conflict) return;
      await save(local, revision, keepalive);
    });
  }

  function schedule() {
    clearTimeout(timer);
    if (key && !inactive() && !sending && !uncertain && !conflict && local.dirty)
      timer = setTimeout(() => void flush(), 800);
  }

  const thisSync = {
    activate() {
      if (!remembered) return;
      const scopedOwners = owners.get(remembered.drafts) ?? new Map<string, symbol>();
      scopedOwners.set(remembered.id, owner);
      owners.set(remembered.drafts, scopedOwners);
    },
    get body() { return inactive() ? emptyDraft : local.body; },
    get conflict() { return conflict; },
    get failed() { return failed; },
    /** Something here is not on the server yet; an emptied composer needs no warning. */
    get dirty() { return local.dirty && !sameBody(local.body, emptyDraft); },
    get removed() { return removed; },
    get awaitingReceipt() { return !!uncertain; },
    /** The id of an earlier attempt with exactly this text, so that it can never arrive twice. */
    clientFor(body: ComposerDraft) { return resume && sameBody(resume.body, body) ? resume.client : undefined; },
    edit(body: ComposerDraft) {
      if (inactive() || sameBody(local.body, body)) return;
      revision++;
      put({ ...local, body, dirty: true });
      schedule();
    },
    refresh(version?: number) {
      return serial(async () => {
        if (sending) { refreshAfterSend = true; return; }
        await clearLegacy();
        if (uncertain) {
          if (!await checkReceipt(uncertain)) { schedule(); return; }
          await clearLegacy();
        } else if (version === local.version && !failed && !conflict) return;
        await read();
        schedule();
      });
    },
    choose(choice: "local" | "remote" | "both") {
      if (inactive() || uncertain || !conflict) return;
      const remote = conflict;
      conflict = undefined;
      revision++;
      const body = choice === "local" ? local.body : choice === "remote" ? remote.body : returnDraft(local.body, remote.body);
      put({ body, version: remote.version, dirty: choice !== "remote" });
      if (choice !== "remote") void flush();
    },
    /** Empties the composer at once, so the next message can be typed while this one
     * is on its way. `keep`: the sent text is not the composer's (a repeated message). */
    async begin(keep = false, client?: string, bubble = false): Promise<DraftSend> {
      const sent = local.body;
      shownElsewhere = bubble;
      let version = known && !conflict && !uncertain ? local.version : undefined;
      const sameSave = !uncertain && inFlight && sameBody(inFlight.body, sent) ? inFlight.promise : undefined;
      sending = true;
      let ambiguity = false;
      if (client) uncertain = client;
      clearTimeout(timer);
      if (!keep) {
        revision++;
        put({ ...local, ...(client ? { uncertain: client, sent } : {}), body: emptyDraft, dirty: false });
      }
      if (sameSave) version = (await sameSave) ?? version;
      return {
        version,
        signal: generation,
        markLegacy() {
          if (client && version != null) put({ ...local, legacyVersion: version });
        },
        async unknown(client) {
          ambiguity = true;
          if (inactive()) return false;
          uncertain = client;
          put({ ...local, uncertain: client });
          const accepted = await checkReceipt(client);
          if (accepted) refreshAfterSend = true;
          return accepted;
        },
        finish(accepted, cleared, returned = true, legacy = false) {
          sending = false;
          if (inactive()) return;
          if (!ambiguity || accepted) {
            uncertain = undefined;
            const { uncertain: _, sent: _sent, legacyVersion: _legacyVersion, ...value } = local;
            put(value);
          }
          if (accepted && cleared != null) put({ ...local, version: cleared });
          if (accepted && legacy && version != null) put({ ...local, pendingClear: version });
          if (local.pendingClear != null) void serial(clearLegacy);
          if (!accepted && !keep && returned && !uncertain) {
            revision++;
            put({ ...local, body: returnDraft(sent, local.body), dirty: true });
          }
          if (refreshAfterSend) {
            refreshAfterSend = false;
            if (!legacy) void thisSync.refresh();
          }
          schedule();
        },
      };
    },
    flush,
    revoke,
    generation,
  };
  return thisSync;
}

export function useConversationDraft(key: string | undefined, endpoint: string, drafts: Map<string, ComposerDraft>, id?: string) {
  const [, render] = useReducer(value => value + 1, 0);
  const [renewals, reopen] = useReducer(value => value + 1, 0);
  const sync = useMemo(() => createSync(key, endpoint, render, key && id ? { drafts, id } : undefined), [key, endpoint, drafts, id, renewals]);
  const generation = sync.generation;
  useEffect(() => {
    if (!key) return;
    if (!generation.aborted) sync.activate();
    const renewed = () => {
      if (generation.aborted && !sessionGeneration(draftAccount(key)).aborted) reopen();
    };
    const flush = () => void sync.flush(true);
    const online = () => { void sync.refresh(); };
    const visibility = () => { if (document.hidden) flush(); else online(); };
    generation.addEventListener("abort", sync.revoke);
    void sync.refresh();
    window.addEventListener("online", online);
    window.addEventListener("session:renewed", renewed);
    window.addEventListener("pagehide", flush);
    document.addEventListener("visibilitychange", visibility);
    return () => {
      generation.removeEventListener("abort", sync.revoke);
      window.removeEventListener("online", online);
      window.removeEventListener("session:renewed", renewed);
      window.removeEventListener("pagehide", flush);
      document.removeEventListener("visibilitychange", visibility);
      flush();
    };
  }, [key, sync]);
  return sync;
}
