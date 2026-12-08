import { api } from "../../shared/api/api";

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
  drafts: (workspace: string) => api<{ items: KnowledgeNode[] }>(`${base(workspace)}/knowledge-docs?drafts=true`),
  /** Documents and files by meaning (when semantic search is on) and by words. */
  find: (workspace: string, q: string) =>
    api<{ mode: "hybrid" | "keyword"; items: SearchHit[] }>(`${base(workspace)}/knowledge-search?limit=20&q=${encodeURIComponent(q)}`),
  settings: (workspace: string) => api<SearchSettings>(`${base(workspace)}/knowledge-settings`),
  saveSettings: (workspace: string, body: { provider_id: string; model: string }) =>
    api<SearchSettings>(`${base(workspace)}/knowledge-settings`, { method: "PUT", body: JSON.stringify(body) }),
  files: (workspace: string, filters: { q?: string; source?: string; page?: number }) => {
    const params = new URLSearchParams({ page_size: "50", page: String(filters.page ?? 1) });
    if (filters.q) params.set("q", filters.q);
    if (filters.source) params.set("source", filters.source);
    return api<{ items: LibraryFile[]; total: number; page: number; page_size: number }>(`${base(workspace)}/files?${params}`);
  },
  removeFile: (workspace: string, id: string) => api<void>(`${base(workspace)}/collaboration-files/${encodeURIComponent(id)}`, { method: "DELETE" }),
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

export interface LibraryFile {
  id: string;
  source: "library" | "item" | "conversation";
  name: string;
  mime: string;
  size: number;
  created_at: number;
  owner_id: string;
  owner_name?: string | null;
  url: string;
  conversation_id: string;
  conversation_title?: string | null;
  /** Semantic search: ready, failed, unsupported, or null while waiting. */
  index_state?: string | null;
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
/** Links to uploaded videos play in place. */
export const isVideoLink = (href: string | undefined, name: string) =>
  !!href && /\/collaboration-files\/\d+$/.test(href) && VIDEO.test(name);
export const isFileLink = (href: string | undefined) => !!href && /^\/api\/workspaces\/[^/]+\/collaboration-files\/\d+$/.test(href);
