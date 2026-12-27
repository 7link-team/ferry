import type { ComposerDraft } from "./Composer";

const prefix = "conversation-draft/";

if (typeof window !== "undefined") {
  window.addEventListener("session:generation-ended", () => forgetDrafts());
}

export function draftKey(account: string, workspace: string, id: string) {
  return prefix + JSON.stringify([account, workspace, id]);
}

export interface LocalDraft {
  body: ComposerDraft;
  version: number;
  dirty: boolean;
  /** The client id of a message whose answer was lost, and what it said. */
  uncertain?: string;
  sent?: ComposerDraft;
  legacyVersion?: number;
  pendingClear?: number;
  logoutMarker?: string | null;
}

export function draftAccount(key: string): string {
  return JSON.parse(key.slice(prefix.length))[0];
}
export function draftLogoutKey(key: string) {
  return "conversation-draft-logout/" + draftAccount(key);
}

export function markDraftLogout(account: string) {
  forgetDrafts(account);
  try {
    localStorage.setItem("conversation-draft-logout/" + account, String(Date.now()));
  } catch {
    // The current tab has already been cleared.
  }
}

function logoutMarker(key: string) {
  try { return localStorage.getItem(draftLogoutKey(key)); }
  catch { return null; }
}

export function readDraft(key: string): LocalDraft | undefined {
  try {
    const value = JSON.parse(sessionStorage.getItem(key) ?? "null");
    if (value && (value.logoutMarker ?? null) !== logoutMarker(key)) {
      sessionStorage.removeItem(key);
      return;
    }
    if (value && typeof value.body?.prompt === "string" && Array.isArray(value.body.attachments)
      && Number.isSafeInteger(value.version) && typeof value.dirty === "boolean") return value;
  } catch {
    // Storage can be unavailable.
  }
}

export function storeDraft(key: string, value?: LocalDraft) {
  try {
    if (value) sessionStorage.setItem(key, JSON.stringify({ ...value, logoutMarker: logoutMarker(key) }));
    else sessionStorage.removeItem(key);
  } catch {
    // Keep using the in-memory draft when storage is unavailable.
  }
}

export function forgetDrafts(account?: string, workspace?: string, id?: string) {
  try {
    for (const key of Object.keys(sessionStorage)) {
      if (!key.startsWith(prefix)) continue;
      const [a, w, c] = JSON.parse(key.slice(prefix.length));
      if ((!account || a === account) && (!workspace || w === workspace) && (!id || c === id))
        sessionStorage.removeItem(key);
    }
  } catch {
    // Storage can be unavailable.
  }
}

export const emptyDraft: ComposerDraft = { prompt: "", attachments: [] };

/** A failed send returns what was sent, ahead of anything typed since. */
export function returnDraft(sent: ComposerDraft, typed: ComposerDraft): ComposerDraft {
  return {
    prompt: [sent.prompt, typed.prompt].filter(Boolean).join("\n"),
    attachments: [...sent.attachments, ...typed.attachments],
    targets: [...new Set([...sent.targets ?? [], ...typed.targets ?? []])],
    mentions: [...new Set([...sent.mentions ?? [], ...typed.mentions ?? []])],
    reply_to: sent.reply_to || typed.reply_to || "",
  };
}
