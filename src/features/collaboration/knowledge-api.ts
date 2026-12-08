import { api } from "../../shared/api/api";
import { send } from "../files/api";

export interface KnowledgeNode {
  id: string;
  parent_id: string;
  kind: "folder" | "doc";
  title: string;
  updated_at: number;
  updated_by: string;
  /** `members`: only the listed members (plus its creator and managers) read it and what it holds. */
  access?: "workspace" | "members" | undefined;
  members?: string[] | undefined;
  created_by?: string | undefined;
  /** `draft`: proposed from an Agent's accepted work, not yet in the knowledge base. */
  status?: "published" | "draft" | undefined;
  /** The work item a draft came from ("0" for none). */
  source_item_id?: string | undefined;
  /** Search results only: where the words matched. */
  snippet?: string;
}

export interface KnowledgeDoc extends KnowledgeNode {
  body: string;
  created_at: number;
  created_by: string;
  path: { id: string; title: string }[];
  children: KnowledgeNode[];
  referenced_by: { id: string; number: number; kind: string; title: string; status: string }[];
  /** Whether the caller may change who reads it (its creator or a manager). */
  can_govern?: boolean | undefined;
}

export interface KnowledgeVersion {
  id: string;
  title: string;
  created_at: number;
  created_by: string;
  created_by_name?: string | null;
  length: number;
  /** The document as it is now (the list's first entry). */
  current?: boolean;
  /** Only when one version is read. */
  body?: string;
}

/** An uploaded image, video or attachment, embedded by its URL. */
export interface UploadedFile {
  file_id: string;
  name: string;
  mime: string;
  size: number;
  /** Path under the site root, `/api/workspaces/…/collaboration-files/{id}`. */
  url: string;
}

const base = (workspace: string) => `/workspaces/${encodeURIComponent(workspace)}`;
const doc = (workspace: string, id: string) => `${base(workspace)}/knowledge-docs/${encodeURIComponent(id)}`;

export const knowledgeApi = {
  tree: (workspace: string) => api<{ items: KnowledgeNode[] }>(`${base(workspace)}/knowledge-docs`),
  search: (workspace: string, q: string) =>
    api<{ items: KnowledgeNode[] }>(`${base(workspace)}/knowledge-docs?q=${encodeURIComponent(q)}`),
  get: (workspace: string, id: string) => api<KnowledgeDoc>(doc(workspace, id)),
  create: (workspace: string, body: { kind: "folder" | "doc"; parent_id: string; title: string; body?: string }) =>
    api<KnowledgeDoc>(`${base(workspace)}/knowledge-docs`, { method: "POST", body: JSON.stringify(body) }),
  update: (workspace: string, id: string, body: { title?: string; body?: string; parent_id?: string; access?: "workspace" | "members"; members?: string[]; status?: "published" }) =>
    api<KnowledgeDoc>(doc(workspace, id), { method: "PATCH", body: JSON.stringify(body) }),
  remove: (workspace: string, id: string) => api<void>(doc(workspace, id), { method: "DELETE" }),
  versions: (workspace: string, id: string) => api<{ items: KnowledgeVersion[] }>(`${doc(workspace, id)}/versions`),
  version: (workspace: string, id: string, version: string) =>
    api<KnowledgeVersion & { body: string }>(`${doc(workspace, id)}/versions/${encodeURIComponent(version)}`),
  upload: (workspace: string, file: File, library = false) => {
    const body = new FormData();
    body.append("file", file);
    return api<UploadedFile>(`${base(workspace)}/collaboration-files${library ? "?library=true" : ""}`, { method: "POST", body });
  },
  /** A document made from a file (Markdown and text as they are, Office and PDF from their text). */
  importFile: (workspace: string, parentID: string, file: File, onProgress?: (loaded: number) => void, signal?: AbortSignal) => {
    const body = new FormData();
    body.append("file", file);
    return send<KnowledgeDoc>(`/api${base(workspace)}/knowledge-docs/import?parent_id=${encodeURIComponent(parentID)}`, body, onProgress, signal);
  },
  drafts: (workspace: string) => api<{ items: KnowledgeNode[] }>(`${base(workspace)}/knowledge-docs?drafts=true`),
  /** Documents and files by meaning (when semantic search is on) and by words. */
  find: (workspace: string, q: string) =>
    api<{ mode: "hybrid" | "keyword"; items: SearchHit[] }>(`${base(workspace)}/knowledge-search?limit=20&q=${encodeURIComponent(q)}`),
  settings: (workspace: string) => api<SearchSettings>(`${base(workspace)}/knowledge-settings`),
  saveSettings: (workspace: string, body: { provider_id: string; model: string }) =>
    api<SearchSettings>(`${base(workspace)}/knowledge-settings`, { method: "PUT", body: JSON.stringify(body) }),
};

export interface SearchHit {
  kind: "doc" | "file";
  id: string;
  title: string;
  snippet: string;
  score: number;
  /** `meaning` (semantic) and/or `words` (keyword). */
  matched: string[];
  url?: string | null;
}

export interface SearchSettings {
  enabled: boolean;
  provider_id: string;
  model: string;
  connections: { id: string; name: string }[];
  can_manage: boolean;
  stats: { ready: number; failed: number; unsupported: number; chunks: number; last_error: string | null };
}

/** `doc:{id}` links point at knowledge base documents. */
export const docLink = (id: string) => `doc:${id}`;
export const docIdOf = (href: string | undefined) => /^doc:(\d+)$/.exec(href ?? "")?.[1] ?? null;

const VIDEO = /\.(mp4|webm|ogv|mov|m4v)$/i;
const IMAGE = /\.(png|jpe?g|gif|webp|avif|bmp)$/i;
/** How an uploaded file goes into Markdown: images inline, everything else as a link. */
export function fileMarkdown(file: Pick<UploadedFile, "name" | "mime" | "url">) {
  const name = file.name.replace(/[[\]]/g, "");
  return file.mime.startsWith("image/") && IMAGE.test(file.name) ? `![${name}](${file.url})` : `[${name}](${file.url})`;
}
const UPLOADED = /^\/api\/workspaces\/[^/]+\/collaboration-files\/\d+$/;
const TREE_FILE = /^\/api\/workspaces\/[^/]+\/files\/\d+\/content$/;
/** Links to uploaded videos play in place. */
export const isVideoLink = (href: string | undefined, name: string) =>
  !!href && (/\/collaboration-files\/\d+$/.test(href) || TREE_FILE.test(href)) && VIDEO.test(name);
/** An uploaded file or a file in the file library. */
export const isFileLink = (href: string | undefined) => !!href && (UPLOADED.test(href) || TREE_FILE.test(href));
/** Where a file link downloads from (file library contents download by default). */
export const fileDownloadHref = (href: string) => TREE_FILE.test(href) ? href : `${href}?download=true`;
/** A file library file as a link that keeps following its newest version. */
export const treeFileURL = (workspace: string, id: string) => `/api/workspaces/${encodeURIComponent(workspace)}/files/${encodeURIComponent(id)}/content`;
