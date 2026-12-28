import { api } from "../../shared/api/api";
import { listResource } from "../../shared/api/resource";
import { commonText, type TextValues } from "../../shared/i18n/i18n";

export const rt = (key: string, values?: TextValues) => commonText(`resultReview:${key}`, values);

/** Line range in one revision; `path` is empty for Markdown. */
export interface AnchorRange { path: string; side: "old" | "new"; start: number; end: number }
export interface Anchor extends AnchorRange { v: number; quote: string }
export interface LostPosition { reason?: string | undefined }
export interface DiffFile {
  path: string;
  status: "added" | "modified" | "deleted";
  binary: boolean;
  patch?: string;
  omitted?: "file_limit" | "response_limit" | "binary" | "non_utf8";
}
export interface DiffSnapshot {
  base_oid: string;
  result_oid: string;
  files: DiffFile[];
  truncated: boolean;
}

export interface Revision {
  id: string; number: number; source_id: string; content_hash: string;
  truncated: boolean; created_at: number; created_by: string;
}
export interface ReviewComment {
  id: string; number: number; version: number;
  /** open | sent | replied | resolved; anything else is shown read-only. */
  state: string;
  body: string;
  /** Only `lines` is understood here. */
  anchor_kind: string;
  anchor_revision_id: string;
  /** null while the revision it was taken from is hidden. */
  anchor: Anchor | null;
  position_revision_id: string;
  position_state: string;
  /** The current anchor, or `{reason}` when lost. */
  position: Anchor | LostPosition | null;
  created_at: number; created_by: string; created_by_name?: string | null | undefined;
  /** Who wrote the current text, when someone else reopened the comment with a new one. */
  body_by?: string | undefined; body_by_name?: string | null | undefined;
}
export interface RoundItem { comment_id: string; body: string; outcome: string; reply: string; replied_at: number }
export interface ReviewRound {
  id: string; number: number; revision_id: string;
  conversation_id: string; conversation_deleted?: boolean | undefined;
  chat_agent_id: string; agent_id: string; agent_name?: string | null | undefined;
  message_id: string; turn_id: string; turn_state: string;
  created_at: number; created_by: string; created_by_name?: string | null | undefined;
  items: RoundItem[];
}
export interface Review {
  id: string; subject_kind: string; subject_id: string; title: string;
  conversation_id: string;
  work_item?: { id: string; number: number; kind: "goal" | "requirement" | "task" | "defect"; title: string; status: string } | null | undefined;
  state: string; accepted_revision_id: string; version: number;
  created_at: number; created_by: string;
  revisions: Revision[]; comments: ReviewComment[]; rounds: ReviewRound[];
  capabilities: { write: boolean; send: boolean; complete_item: boolean };
  /** State of the newest round's turn, following its continuations. */
  turn_state: string;
  source_changed: boolean | null;
  hidden_revisions: number[];
}
export type ShortReview = Pick<Review, "version" | "turn_state" | "source_changed" | "hidden_revisions"> & { unchanged: true };

export interface RevisionResult {
  unchanged?: boolean | undefined;
  /** Several newer files share the name; a person picks one (`source_id`). */
  candidates?: { id: string; name: string; created_at: number }[] | undefined;
}
export interface RoundTarget { version: number; comment_ids: string[]; conversation_id: string; chat_agent_id: string }
export interface RoundPreview {
  message: string; bytes: number;
  /** `restricted`: some conversation members may not read the document. */
  notices: string[];
  blocked: { code: string; message: string }[];
}
export type CommentPatch = { version: number } & ({ body: string } | { state: "resolved" } | { state: "open"; body?: string } | { revision_id: string; anchor: AnchorRange });
export type Decision = { version: number } & ({ decision: "accept"; revision_id: string; complete_item: boolean } | { decision: "reopen" });

export interface TargetConversation { id: string; title: string; kind: "private" | "group"; agent_name?: string | null | undefined }
export interface TargetAgent { id: string; name: string; room_agent_id?: string; sponsor_name?: string }

export const LIMITS = { lines: 200, quoteBytes: 8 * 1024, body: 2000, comments: 200, perRound: 50 } as const;
const ACTIVE = new Set(["queued", "running", "waiting", "held", "stopping"]);
export const isActive = (turnState: string) => ACTIVE.has(turnState);
export const isPlaced = (position: ReviewComment["position"]): position is Anchor => !!position && "start" in position;

const base = (workspace: string) => `/workspaces/${encodeURIComponent(workspace)}`;
const reviews = (workspace: string) => `${base(workspace)}/result-reviews`;
const one = (workspace: string, id: string) => `${reviews(workspace)}/${encodeURIComponent(id)}`;
const json = (method: string, body: unknown): RequestInit => ({ method, body: JSON.stringify(body) });

export const reviewApi = {
  get: (workspace: string, id: string, knownVersion?: number) =>
    api<Review | ShortReview>(`${one(workspace, id)}${knownVersion === undefined ? "" : `?known_version=${knownVersion}`}`),
  /** The review in progress for an object, if any. */
  live: async (workspace: string, kind: string, subject: string, signal: AbortSignal | null = null) => {
    const query = new URLSearchParams({ subject_kind: kind, subject_id: subject });
    for (let page = 1; ; page++) {
      if (page > 1) query.set("page", String(page));
      const result = await api<{ items: Pick<Review, "id" | "state">[]; total: number; page_size: number }>(
        `${reviews(workspace)}?${query}`, { signal });
      const live = result.items.find(review => review.state === "open");
      if (live || !(page * result.page_size < result.total)) return live;
    }
  },
  create: (workspace: string, body: { subject_kind: "knowledge_doc" | "chat_file" | "worktree"; subject_id: string; start_new?: boolean }, signal: AbortSignal | null = null) =>
    api<Pick<Review, "id">>(reviews(workspace), { ...json("POST", body), signal }),
  /** What the person may do with a delivered file; undefined on a server without file reviews. */
  file: async (workspace: string, id: string, signal: AbortSignal) =>
    (await api<{ file?: { write: boolean; review_id: string | null } | null }>(
      `${reviews(workspace)}?${new URLSearchParams({ subject_kind: "chat_file", subject_id: id })}`, { signal },
    )).file ?? undefined,
  forWorktree: async (workspace: string, id: string, signal: AbortSignal) =>
    (await api<{ items: Pick<Review, "id" | "state">[] }>(
      `${reviews(workspace)}?${new URLSearchParams({ subject_kind: "worktree", subject_id: id })}`, { signal })).items,
  forWorkItem: async (workspace: string, id: string, signal: AbortSignal) =>
    (await api<{ items: Pick<Review, "id" | "title" | "state">[] }>(
      `${reviews(workspace)}?${new URLSearchParams({ work_item_id: id })}`, { signal })).items,
  text: (workspace: string, id: string, number: number) => api<{ text: string }>(`${one(workspace, id)}/revisions/${number}`),
  diff: (workspace: string, id: string, number: number) => api<DiffSnapshot>(`${one(workspace, id)}/revisions/${number}`),
  loadRevision: (workspace: string, id: string, body: { version: number; source_id?: string }) =>
    api<RevisionResult>(`${one(workspace, id)}/revisions`, json("POST", body)),
  addComment: (workspace: string, id: string, body: { client_key: string; revision_id: string; anchor: AnchorRange | null; body: string }) =>
    api<ReviewComment>(`${one(workspace, id)}/comments`, json("POST", body)),
  changeComment: (workspace: string, id: string, comment: string, body: CommentPatch) =>
    api<ReviewComment>(`${one(workspace, id)}/comments/${encodeURIComponent(comment)}`, json("PATCH", body)),
  removeComment: (workspace: string, id: string, comment: string, version: number) =>
    api<void>(`${one(workspace, id)}/comments/${encodeURIComponent(comment)}`, json("DELETE", { version })),
  preview: (workspace: string, id: string, body: RoundTarget) => api<RoundPreview>(`${one(workspace, id)}/rounds/preview`, json("POST", body)),
  send: (workspace: string, id: string, body: RoundTarget & { request_id: string }) => api<unknown>(`${one(workspace, id)}/rounds`, json("POST", body)),
  decide: (workspace: string, id: string, body: Decision) => api<unknown>(`${one(workspace, id)}/decisions`, json("POST", body)),
  /** Every conversation that could take comments; an interrupted private one is recovered with the send. */
  conversations: async (workspace: string) => {
    // Read in the order they were made, which nobody changes meanwhile; shown with the newest activity first.
    const found = new Map<string, TargetConversation & { state?: string; updated_at?: number }>();
    for (let page = 1; ; page++) {
      const result = await api<{ items: (TargetConversation & { state?: string; updated_at?: number })[]; total: number }>(`${base(workspace)}/conversations?sort=-created_at&page=${page}&page_size=100`);
      for (const item of result.items) found.set(item.id, item);
      if (!result.items.length || page * 100 >= (result.total ?? 0)) break;
    }
    return [...found.values()].filter(item => item.state !== "archived" && (item.state !== "interrupted" || item.kind === "private"))
      .sort((a, b) => (b.updated_at ?? 0) - (a.updated_at ?? 0));
  },
  conversation: (workspace: string, id: string) =>
    api<TargetConversation & { agents?: TargetAgent[] }>(`${base(workspace)}/conversations/${encodeURIComponent(id)}`),
  worktreeAgent: async (workspace: string, conversation: string, subject: string, signal: AbortSignal) => {
    const endpoint = `${base(workspace)}/conversations/${encodeURIComponent(conversation)}/worktrees`;
    for (let page = 1; ; page++) {
      const result = await listResource<{ id: string; chat_agent_id: string }>(
        workspace, "conversations", { page, page_size: 100 }, signal, endpoint,
      );
      const tree = result.items.find(item => item.id === subject);
      if (tree) return tree.chat_agent_id;
      if (!result.items.length || page * result.page_size >= result.total) throw new Error(rt("worktreeTargetUnavailable"));
    }
  },
};
