import { ApiError as RequestError, localizedFetch } from "../../shared/api/api";
import { observeRecoveryResponse, recoveryText } from "../../shared/api/availability";
import { i18n } from "../../shared/i18n/i18n";
import { localeHeaders } from "../../shared/i18n/locale";

/** A failed file request: HTTP status, a client code and the server's business code and data. */
export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message?: string,
    readonly data?: unknown,
    readonly businessCode?: number,
  ) {
    super(message || clientErrorMessage(code));
  }
}

/** Business codes clients branch on, never the message. */
export const businessCode = {
  fileRestoreNameConflict: 102001,
  fileStateChanged: 102002,
  fileOperationConflict: 102003,
} as const;

export type FilePathView = { id: string | null; name: string };
export type FileEntryView = {
  id: string | null;
  name: string;
  kind: string;
  size?: number | undefined;
  updated_at: string;
  detected_type?: string | undefined;
  extension?: string | undefined;
  version?: number | undefined;
  /** Semantic search state of the current content: ready, failed or unsupported. */
  index_state?: string | undefined;
  revision: number;
  scope?: string | undefined;
  principal_id?: string | undefined;
  restore_path?: FilePathView[] | null | undefined;
  readonly?: boolean | undefined;
};
/** One saved content of a file. */
export type FileVersion = {
  id: string;
  number: number;
  current: boolean;
  created_at: string;
  created_by_name?: string | null | undefined;
  size: number;
  mime: string;
};
/** A file's versions, newest first; `restorable` when the caller may restore one. */
export type FileVersions = { items: FileVersion[]; restorable: boolean; revision?: number | undefined };
/** What a workspace's files take and its limits (null: unlimited). */
export type FileUsage = { used_bytes: number; total_bytes: number | null; upload_bytes: number | null };
export type FilePage = { items: FileEntryView[] | null; next_after?: string | undefined; usage?: FileUsage | undefined };
export type FileChildrenPage = FilePage & { path: FilePathView[] | null };
export type FileTrashResult = { batch_id: string | null };
export type FileOperationResult = {
  created: number;
  moved: number;
  overwritten: number;
  skipped: number;
  recycled: number;
  roots: (string | null)[] | null;
};
export type FileOperationPolicy = "overwrite" | "merge" | "replace" | "skip" | "rename";
export type FileOperationDecision = { conflict_key: string; policy: FileOperationPolicy };

export interface FileOperationConflictNode {
  node_id?: string | undefined;
  created_from_id?: string | undefined;
  kind: string;
  name: string;
  revision: number;
  content_version_id?: string | undefined;
  size?: number | undefined;
  content_created_at?: number | undefined;
  detected_mime?: string | undefined;
}

export interface FileOperationConflict {
  key: string;
  kind: "file" | "directory" | "type";
  source: FileOperationConflictNode;
  target: FileOperationConflictNode;
  parent: Pick<FileOperationConflictNode, "node_id" | "created_from_id">;
  policies: FileOperationPolicy[];
}

export interface FileOperationConflicts {
  space_revision: number;
  conflicts: FileOperationConflict[];
}

export interface FileOperationInput {
  action: "copy" | "move";
  destination_id: string;
  sources: string[];
  file_policy?: "ask" | "overwrite" | "skip" | "rename" | undefined;
  directory_policy?: "ask" | "merge" | "replace" | "skip" | "rename" | undefined;
  type_policy?: "ask" | "replace" | "skip" | "rename" | undefined;
  observed_revision?: number | undefined;
  decisions?: FileOperationDecision[] | undefined;
}

export function fileOperationConflicts(cause: unknown): FileOperationConflicts | null {
  if (!(cause instanceof ApiError) || cause.businessCode !== businessCode.fileOperationConflict) return null;
  const data = cause.data;
  if (!data || typeof data !== "object") return null;
  const candidate = data as Partial<FileOperationConflicts>;
  const kinds = new Set(["file", "directory", "type"]);
  const policies = new Set(["overwrite", "merge", "replace", "skip", "rename"]);
  if (
    !Number.isSafeInteger(candidate.space_revision) ||
    (candidate.space_revision ?? 0) <= 0 ||
    !Array.isArray(candidate.conflicts) ||
    candidate.conflicts.length === 0 ||
    !candidate.conflicts.every(conflict =>
      conflict &&
      /^[0-9a-f]{64}$/u.test(conflict.key) &&
      kinds.has(conflict.kind) &&
      typeof conflict.source?.name === "string" &&
      typeof conflict.target?.name === "string" &&
      Array.isArray(conflict.policies) &&
      conflict.policies.length > 0 &&
      conflict.policies.every(policy => policies.has(policy)))
  )
    return null;
  return candidate as FileOperationConflicts;
}

/** Wording for failures the client detects itself. */
export function clientErrorMessage(code: string): string {
  const key = ["file_preview_too_large", "invalid_response", "drop_too_deep", "drop_too_many_entries", "drop_read_failed"].includes(code) ? code : "invalid_response";
  return i18n.t(`error_${key}`, { ns: "files", keySeparator: false });
}

const base = (workspace: string) => `/api/workspaces/${encodeURIComponent(workspace)}`;

async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
  const headers = new Headers(init.headers);
  headers.set("X-Ferry-Request", "1");
  if (init.body && !(init.body instanceof FormData) && !headers.has("Content-Type")) headers.set("Content-Type", "application/json");
  let response: Response;
  try {
    response = await localizedFetch(path, { ...init, headers, credentials: "same-origin" });
  } catch (cause) {
    if (cause instanceof DOMException && cause.name === "AbortError") throw cause;
    if (cause instanceof RequestError && cause.recovering)
      throw new ApiError(cause.status, "service_recovering", cause.message);
    throw new ApiError(0, "network", i18n.t("errors.network"));
  }
  if (response.status === 401) window.dispatchEvent(new Event("ferry:unauthorized"));
  const text = await response.text().catch(() => "");
  let body: { error?: string; code?: number; data?: unknown } | null = null;
  try { body = text ? JSON.parse(text) : null; } catch { body = null; }
  if (!response.ok)
    throw new ApiError(response.status, `http_${response.status}`, body?.error || i18n.t("errors.http", { status: response.status }), body?.data, body?.code);
  if (response.status === 204 || !text) return undefined as T;
  if (body === null) throw new ApiError(response.status, "invalid_response");
  return body as T;
}

/** Uploads with progress (fetch cannot report how much of a body went out). */
export function send<T>(path: string, body: FormData, onProgress?: (loaded: number) => void, signal?: AbortSignal): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    if (signal?.aborted) return reject(new DOMException("Aborted", "AbortError"));
    const xhr = new XMLHttpRequest();
    xhr.open("POST", path);
    xhr.withCredentials = true;
    for (const [name, value] of Object.entries(localeHeaders({ "X-Ferry-Request": "1" }))) xhr.setRequestHeader(name, value);
    xhr.upload.onprogress = (event) => onProgress?.(event.loaded);
    const abort = () => xhr.abort();
    signal?.addEventListener("abort", abort, { once: true });
    const done = () => signal?.removeEventListener("abort", abort);
    xhr.onload = () => {
      done();
      if (observeRecoveryResponse(xhr.status, xhr.getResponseHeader("x-error-code")))
        return reject(new ApiError(xhr.status, "service_recovering", recoveryText("POST")));
      if (xhr.status === 401) window.dispatchEvent(new Event("ferry:unauthorized"));
      let parsed: { error?: string; code?: number; data?: unknown } | null = null;
      try { parsed = xhr.responseText ? JSON.parse(xhr.responseText) : null; } catch { parsed = null; }
      if (xhr.status < 200 || xhr.status >= 300)
        return reject(new ApiError(xhr.status, `http_${xhr.status}`, parsed?.error || i18n.t("errors.http", { status: xhr.status }), parsed?.data, parsed?.code));
      if (parsed === null) return reject(new ApiError(xhr.status, "invalid_response"));
      resolve(parsed as T);
    };
    xhr.onerror = () => { done(); reject(new ApiError(0, "network", i18n.t("errors.network"))); };
    xhr.onabort = () => { done(); reject(new DOMException("Aborted", "AbortError")); };
    xhr.send(body);
  });
}

async function download(path: string, options: { maxBytes?: number; signal?: AbortSignal | undefined } = {}): Promise<Blob> {
  const response = await localizedFetch(path, { credentials: "same-origin", signal: options.signal ?? null, headers: { "X-Ferry-Request": "1" } });
  if (!response.ok) {
    const body = await response.json().catch(() => null) as { error?: string; code?: number } | null;
    throw new ApiError(response.status, `http_${response.status}`, body?.error || i18n.t("errors.http", { status: response.status }), undefined, body?.code);
  }
  const declared = response.headers.get("content-length");
  if (options.maxBytes !== undefined && declared !== null && /^\d+$/u.test(declared) && Number(declared) > options.maxBytes) {
    await response.body?.cancel();
    throw new ApiError(413, "file_preview_too_large");
  }
  const blob = await response.blob();
  if (options.maxBytes !== undefined && blob.size > options.maxBytes) throw new ApiError(413, "file_preview_too_large");
  return blob;
}

/** The workspace file manager's endpoints. */
export function filesApi(workspace: string) {
  const root = base(workspace);
  const query = (values: Record<string, string | number | undefined>) => {
    const params = new URLSearchParams();
    for (const [key, value] of Object.entries(values)) if (value !== undefined && value !== "") params.set(key, String(value));
    const text = params.toString();
    return text ? `?${text}` : "";
  };
  const content = (id: string, disposition?: "inline" | "attachment") => `${root}/files/${encodeURIComponent(id)}/content${disposition ? `?disposition=${disposition}` : ""}`;
  const versionContent = (id: string, version: string, disposition?: "inline") =>
    `${root}/files/${encodeURIComponent(id)}/versions/${encodeURIComponent(version)}/content${disposition ? `?disposition=${disposition}` : ""}`;
  return {
    files: (after = "", state: "active" | "trashed" = "active") =>
      request<FilePage>(`${root}/files${query({ state: state === "trashed" ? state : undefined, limit: 100, after })}`),
    fileItems: (id: string, after = "") =>
      request<FileChildrenPage>(`${root}/files/${encodeURIComponent(id)}/items${query({ limit: 100, after })}`),
    createDirectory: (parentID: string, name: string) => {
      const body = new FormData();
      body.set("parent_id", parentID);
      body.set("kind", "directory");
      body.set("name", name);
      return request<FileEntryView>(`${root}/files`, { method: "POST", body });
    },
    uploadFile: (parentID: string, file: File) => {
      const body = new FormData();
      body.set("parent_id", parentID);
      body.set("kind", "file");
      body.set("file", file);
      return request<FileEntryView>(`${root}/files`, { method: "POST", body });
    },
    /** The same upload, reporting bytes sent and stoppable with `signal`. */
    uploadFileWithProgress: (parentID: string, file: File, onProgress?: (loaded: number) => void, signal?: AbortSignal) => {
      const body = new FormData();
      body.set("parent_id", parentID);
      body.set("kind", "file");
      body.set("file", file);
      return send<FileEntryView>(`${root}/files`, body, onProgress, signal);
    },
    fileByPath: (rootID: string, path: string) =>
      request<FileEntryView>(`${root}/files/${encodeURIComponent(rootID)}/-/${path.split("/").map(encodeURIComponent).join("/")}`),
    downloadFile: (id: string) => download(content(id)),
    fileContentURL: (id: string) => content(id, "inline"),
    previewFile: (id: string, maxBytes: number, signal?: AbortSignal) => download(content(id, "inline"), { maxBytes, signal }),
    fileVersions: (id: string) => request<FileVersions>(`${root}/files/${encodeURIComponent(id)}/versions`),
    previewFileVersion: (id: string, version: string, maxBytes: number, signal?: AbortSignal) =>
      download(versionContent(id, version, "inline"), { maxBytes, signal }),
    downloadFileVersion: (id: string, version: string) => download(versionContent(id, version)),
    restoreFileVersion: (id: string, version: string, revision: number) =>
      request<FileEntryView>(`${root}/files/${encodeURIComponent(id)}/versions/${encodeURIComponent(version)}/restore`, { method: "POST", body: JSON.stringify({ revision }) }),
    renameFileEntry: (id: string, revision: number, name: string) =>
      request<FileEntryView>(`${root}/files/${encodeURIComponent(id)}`, { method: "PATCH", body: JSON.stringify({ name, revision }) }),
    restoreFileEntry: (id: string, revision: number, name?: string) =>
      request<FileEntryView>(`${root}/files/${encodeURIComponent(id)}`, { method: "PATCH", body: JSON.stringify({ state: "active", revision, ...(name ? { name } : {}) }) }),
    trashFileEntry: (id: string, revision: number) =>
      request<FileTrashResult>(`${root}/files/${encodeURIComponent(id)}${query({ revision })}`, { method: "DELETE" }),
    createFileOperation: (input: FileOperationInput, idempotencyKey: string = crypto.randomUUID()) =>
      request<FileOperationResult>(`${root}/file-operations`, {
        method: "POST",
        headers: { "Idempotency-Key": idempotencyKey },
        body: JSON.stringify({
          ...input,
          file_policy: input.file_policy ?? "ask",
          directory_policy: input.directory_policy ?? "ask",
          type_policy: input.type_policy ?? "ask",
        }),
      }),
  };
}
export type FilesApi = ReturnType<typeof filesApi>;
