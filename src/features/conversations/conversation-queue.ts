import { useCallback, useRef, useState } from "react";
import { revokeSessionGeneration, sessionGeneration } from "../../shared/api/session";
import { ApiError, api, errorText, localizedFetch } from "../../shared/api/api";
import { i18n } from "../../shared/i18n/i18n";
import type { Attachment } from "./AttachmentView";

export interface QueueItem {
  id: string;
  client_id: string;
  state: string;
  reason: string;
  position: number;
  version: number;
  editing: boolean;
  approval_mode: string;
  options_changed: boolean;
  prompt: string;
  attachments: Pick<Attachment, "name" | "size">[];
  reply_to?: string | null;
}
export interface QueueContent {
  prompt: string;
  attachments: Attachment[];
  reply_to?: string | null;
}
export interface QueueView {
  enabled: boolean;
  draft_version?: number | null;
  limit: number;
  paused: boolean;
  reason: string | null;
  pause_version: number;
  items: QueueItem[];
  editing?: QueueContent & { id: string; version: number };
  result?: { id?: string; state: string; turn_id: string; steer_id?: string };
}
export type QueueWrite = (path: string, method: string, body: unknown, signal?: AbortSignal) => Promise<QueueView>;
export type QueueAction = "queue" | "steer";

export function composerQueueAction(
  sendKey: string,
  workingKey: QueueAction,
  working: boolean,
  event: Pick<KeyboardEvent, "ctrlKey" | "metaKey" | "altKey">,
): QueueAction | undefined {
  if (!working) return undefined;
  const modifier = event.ctrlKey || event.metaKey;
  const primary = sendKey === "enter" ? !modifier && !event.altKey : modifier && !event.altKey;
  const secondary = modifier && (sendKey === "enter" ? !event.altKey : event.altKey);
  if (primary) return workingKey;
  if (secondary) return workingKey === "queue" ? "steer" : "queue";
}

export const editableQueueItem = (item: QueueItem) => item.state === "queued" || item.state === "paused";
export const queueReply = (reply?: string | null) => reply && reply !== "0" ? reply : undefined;

export function moveQueueItem(ids: readonly string[], id: string, index: number) {
  const from = ids.indexOf(id);
  if (from < 0 || index < 0 || index >= ids.length) return [...ids];
  const next = [...ids];
  next.splice(from, 1);
  next.splice(index, 0, id);
  return next;
}

export function mergeBlock(items: readonly QueueItem[]): string | undefined {
  if (items.some(item => item.options_changed || item.approval_mode !== items[0]?.approval_mode)) return "queueOptionsChanged";
  if (items.some(item => item.reason === "unconfirmed")) return "queueUnconfirmed";
  if (items.some(item => item.editing)) return "queueMergeEditing";
  if (items.some(item => !editableQueueItem(item))) return "queueDelivering";
  if (items.some(item => queueReply(item.reply_to) !== queueReply(items[0]?.reply_to))) return "queueMergeReply";
}

export const isConflict = (error: unknown) => error instanceof ApiError && error.status === 409;

export async function resumeQueue(write: QueueWrite, read: () => Promise<QueueView>, version: number, id?: string) {
  try {
    return await write("/resume", "POST", { id, pause_version: version });
  } catch (error) {
    if (!isConflict(error)) throw error;
    const current = await read();
    if (current.paused) throw error;
    return current;
  }
}

/** Preserve the server's machine-readable error code for the direct-send race. */
export async function sendWithQueueFallback(endpoint: string, write: QueueWrite, body: unknown, signal?: AbortSignal): Promise<Pick<QueueView, "draft_version" | "result">> {
  let response: Response;
  const generation = sessionGeneration();
  try {
    signal?.throwIfAborted();
    response = await localizedFetch("/api" + endpoint + "/turns", {
      method: "POST", signal: signal ?? null,
      headers: { "Content-Type": "application/json", "X-Ferry-Request": "1" },
      body: JSON.stringify(body),
    });
  } catch {
    throw new ApiError(i18n.t("errors.network"), 0);
  }
  if (response.status === 401 && !generation.aborted) revokeSessionGeneration();
  const value = await response.json().catch(() => undefined);
  if (response.ok && value) return value;
  if (response.status === 409 && response.headers.get("x-error-code") === "conversation_busy") {
    return signal ? write("", "POST", body, signal) : write("", "POST", body);
  }
  if (response.ok) throw new ApiError(i18n.t("errors.network"), 0);
  throw new ApiError(value?.error ?? i18n.t("errors.http", { status: response.status }), response.status);
}

/** Queue reads are driven by the conversation revision and explicit conflicts. */
export function useConversationQueue(endpoint: string) {
  const [state, setState] = useState<{ endpoint: string; view?: QueueView; shape?: string; error?: string }>();
  const scope = useRef(endpoint);
  scope.current = endpoint;
  const revision = useRef(0);
  const apply = useCallback((view: QueueView) => {
    if (scope.current !== endpoint) return;
    const snapshot = { enabled: view.enabled, items: view.items, limit: view.limit, paused: view.paused,
      reason: view.reason, pause_version: view.pause_version };
    const shape = JSON.stringify(snapshot);
    setState(previous => previous?.endpoint === endpoint &&
      ((previous.view?.pause_version ?? 0) > view.pause_version || (previous.shape === shape && !previous.error))
      ? previous : { endpoint, view: snapshot, shape });
  }, [endpoint]);
  const read = useCallback(async (signal?: AbortSignal) => {
    const request = ++revision.current;
    try {
      const view = await api<QueueView>(endpoint + "/queue", { signal: signal ?? null });
      if (!signal?.aborted && request === revision.current && typeof view.enabled === "boolean") apply(view);
      return view;
    } catch (error) {
      if (!signal?.aborted && scope.current === endpoint && request === revision.current) {
        // A node without the queue answers 404: the page keeps its own, as before.
        const missing = error instanceof ApiError && error.status === 404;
        setState(previous => ({
          view: { enabled: false, items: [], limit: 0, paused: false, reason: null, pause_version: 0 },
          ...(previous?.endpoint === endpoint ? previous : undefined), endpoint, error: missing ? "" : errorText(error),
        }));
      }
      throw error;
    }
  }, [apply, endpoint]);
  const write: QueueWrite = useCallback(async (path, method, body, signal) => {
    const view = await api<QueueView>(endpoint + "/queue" + path, {
      method, body: JSON.stringify(body), signal: signal ?? null,
    });
    apply(view);
    return view;
  }, [apply, endpoint]);
  return { view: state?.endpoint === endpoint ? state.view : undefined,
    error: state?.endpoint === endpoint ? state.error : undefined, read, write, apply };
}
