import { ApiError, api } from "../../shared/api/api";
import type { Attachment } from "./AttachmentView";

type UploadReceipt =
  | { state: "missing" | "cancelled" }
  | { state: "uploaded"; attachment: Attachment };

export function uncertainUpload(error: unknown) {
  return error instanceof ApiError && (error.status === 0 || error.status >= 500 || error.recovering)
    || !(error instanceof ApiError) && !(error instanceof DOMException);
}

export function fileUploadPath(endpoint: string, id: string) {
  return `${endpoint}/file-uploads/${id}`;
}

export async function readConversationUpload(path: string, signal: AbortSignal) {
  return api<UploadReceipt>(path, { signal });
}

type PendingUploads = Record<string, "upload" | "cancel">;

export function pendingUploads(key: string): PendingUploads {
  try {
    const value: unknown = JSON.parse(sessionStorage.getItem(key) ?? "{}");
    if (!value || typeof value !== "object") return {};
    return Object.fromEntries(Object.entries(value).filter(([id, state]) =>
      /^[a-f0-9-]{36}$/.test(id) && (state === "upload" || state === "cancel")));
  } catch {
    return {};
  }
}

export function rememberUpload(key: string | undefined, id: string, state?: PendingUploads[string]) {
  if (!key) return;
  try {
    const pending = pendingUploads(key);
    if (state) pending[id] = state;
    else delete pending[id];
    if (Object.keys(pending).length) sessionStorage.setItem(key, JSON.stringify(pending));
    else sessionStorage.removeItem(key);
  } catch {
    // Uploads still reconcile in the current view when storage is unavailable.
  }
}

export async function uploadConversationFile(
  endpoint: string, id: string, file: File, stopped: () => boolean, signal?: AbortSignal,
) {
  const path = fileUploadPath(endpoint, id);
  const body = new FormData();
  body.append("file", file);
  const options: RequestInit = { method: "POST", body, ...(signal ? { signal } : {}) };
  try {
    return { attachment: await api<Attachment>(path, options), legacy: false };
  } catch (cause) {
    if (stopped()) throw cause;
    if (cause instanceof ApiError && [404, 405].includes(cause.status)) {
      return { attachment: await api<Attachment>(endpoint + "/files", options), legacy: true };
    }
    if (!uncertainUpload(cause)) throw cause;
    const receipt = await api<UploadReceipt>(path, signal ? { signal } : {});
    if (stopped() || receipt.state === "cancelled") throw cause;
    if (receipt.state === "uploaded") return { attachment: receipt.attachment, legacy: false };
    if (receipt.state !== "missing") throw cause;
    return { attachment: await api<Attachment>(path, options), legacy: false };
  }
}

export async function cancelConversationUpload(path: string, signal: AbortSignal) {
  try {
    await api(path, { method: "DELETE", signal });
  } catch (cause) {
    if (cause instanceof ApiError && [404, 405].includes(cause.status)) return;
    if (!uncertainUpload(cause) || signal.aborted) throw cause;
    await api(path, { method: "DELETE", signal });
  }
}
