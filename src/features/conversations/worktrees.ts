import { commonText, i18n, type TextValues } from "../../shared/i18n/i18n";
import { api } from "../../shared/api/api";
import { randomUUID } from "../../shared/uuid";

export const wt = (key: string, values?: TextValues) => commonText("conversations:conversationExecution." + key, values);
const reasons = new Map<string,string>([
  ["host_offline", "dashboard.offline"], ["login_required", "agents:logged_out"], ["read_only", "agents:read_only"],
  ["stale_preview","common.refresh"],
  ...["notRepo","bare","empty","missing","unsafe","unsupported","identity","busy","failed","noGit","prepare",
    "occupied","cross_volume","diverged","protected"]
    .map((key): [string,string] => [key, "conversations:conversationExecution." + key]),
  ["runner_upgrade","conversations:conversationExecution.unsupported"],
  ["unsupported_runtime","conversations:conversationExecution.unsupported"],
  ["binding_changed","conversations:conversationExecution.identity"],
  ["worktree_not_ready","conversations:conversationExecution.prepare"],
]);
export const reasonText = (code: string) => commonText(reasons.get(code) ?? "conversations:conversationExecution.failed");

export interface Draft {
  kind?: string;
  title?: string;
  native_session_id?: string;
  agent_id?: string;
  agent_ids?: string[];
  member_ids?: string[];
  approval_mode?: string;
  agent_modes?: Record<string,string>;
}
export interface Preview {
  supported: true;
  relative_dir: string;
  head_oid: string;
  refs: { name: string; oid: string }[];
  probe_token: string;
  base_info?: {
    refs_truncated: boolean;
    default_ref?: string;
    current_ref?: string;
    commit_time?: number;
    behind_default?: boolean;
  };
}
const bytes = (text: string) => new TextEncoder().encode(text).length;
export function refSearchPath(path: string, query: string) {
  if (bytes(query) > 255 || /[\x00-\x1f\x7f\ud800-\udfff]/u.test(query)) return null;
  return path + "?" + new URLSearchParams({ref_search:query});
}
export function commitAge(timestamp: number, now = Date.now(), locale = i18n.resolvedLanguage) {
  const seconds = timestamp - now / 1000;
  const age = Math.abs(seconds);
  if (!Number.isFinite(age)) return undefined;
  const [unit, size] = age >= 86400 ? ["day", 86400] as const
    : age >= 3600 ? ["hour", 3600] as const
    : age >= 60 ? ["minute", 60] as const : ["second", 1] as const;
  return new Intl.RelativeTimeFormat(locale, {numeric:"auto"}).format(Math.trunc(seconds / size), unit);
}
const oid = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;
export function probeInput(draft: Draft, host_id: string, cwd: string, start_ref: string) {
  const agent_ids = draft.kind === "group" ? draft.agent_ids : [draft.agent_id ?? ""];
  if (draft.native_session_id || !host_id || !agent_ids?.length || agent_ids.length > 8 ||
      agent_ids.some(id => !id) || new Set(agent_ids).size !== agent_ids.length ||
      !/^(?:\/|[a-zA-Z]:[\\/])/.test(cwd) || cwd.includes("\0") || bytes(cwd) > 4096 ||
      bytes(start_ref) > 255 || !(start_ref === "HEAD" || oid.test(start_ref) ||
        (/^refs\/(?:heads|remotes)\/.+$/.test(start_ref) && !/[\x00-\x20\x7f~^:?*\\[]|\.\.|@\{|\/\/|\/\.|\.lock(?:\/|$)|[./]$/.test(start_ref)))) return null;
  return { host_id, agent_ids, cwd, start_ref };
}

export function creation(draft: Draft, input: NonNullable<ReturnType<typeof probeInput>>, preview: Preview) {
  const title = (draft.title ?? "").trim();
  if (title.includes("\0") || bytes(title) > 256 || (draft.member_ids?.length ?? 0) > 100 ||
      !oid.test(preview.head_oid) || !preview.probe_token) return null;
  return {
    kind: draft.kind, title, host_id: input.host_id, cwd: input.cwd,
    ...(draft.approval_mode && { approval_mode: draft.approval_mode }),
    ...(draft.kind === "group"
      ? { agent_ids: input.agent_ids, member_ids: draft.member_ids, agent_modes: draft.agent_modes }
      : { agent_id: draft.agent_id }),
    worktree: { probe_token: preview.probe_token, start_ref: input.start_ref, start_oid: preview.head_oid },
  };
}

export interface Operation {
  operation_id: string;
  action: string;
  state: string;
  version: number;
  operation_version: number;
  recheck_only?: boolean;
  index_kind?: "stage" | "unstage";
  index_outcome?: "applied" | "not_applied";
  error_code?: string;
  commit_oid?: string;
  head_oid?: string;
  branch_kept?: boolean;
}
export interface Tree {
  id: string;
  chat_agent_id: string;
  host_id: string;
  branch: string;
  current: boolean;
  removing?: boolean;
  recycle_supported?: boolean;
  orphan_evidence_supported?: boolean;
  state: string;
  version: number;
  operation?: Operation;
  error_code?: string;
  head_oid?: string;
  branch_kept?: boolean;
}
export interface Diff {
  head_oid: string;
  index_token: string;
  truncated: boolean;
  staged_complete?: boolean;
  supports_index?: boolean;
  files: { path: string; kind: string; binary: boolean; patch?: string;
    size_bytes?: number; omitted?: "file_limit" | "response_limit" }[];
}
export type StatusPaths =
  | { state: "complete" | "truncated"; paths: string[] }
  | { state: "unknown" };
export const worktreeStatusKinds = ["conflicts", "staged", "untracked"] as const;
export interface WorktreeStatus {
  head_oid: string;
  worktree_status: Record<typeof worktreeStatusKinds[number], StatusPaths>;
}
export interface OrphanEvidence {
  branch: "same" | "ahead" | "unknown";
  place: "vacant" | "other_directory" | "original_directory" | "unknown" | "runner_unreachable";
}
export function orphanEvidenceText(evidence: OrphanEvidence) {
  const branch = evidence.branch === "same" ? "orphanBranchSame"
    : evidence.branch === "ahead" ? "orphanBranchAhead" : "orphanBranchUnknown";
  const place = evidence.place === "vacant" ? "orphanPlaceVacant"
    : evidence.place === "other_directory" ? "orphanPlaceOther"
    : evidence.place === "original_directory" ? "orphanPlaceOriginal"
    : evidence.place === "runner_unreachable" ? "orphanRunnerUnreachable" : "orphanPlaceUnknown";
  return [wt(branch), wt(place)];
}
export const kinds = ["cumulative","staged","unstaged","untracked"];
export function treeStatus(tree: Tree) {
  const op = tree.operation;
  if (!["pending","ready","failed","removed","orphaned","recycling","recycled","restoring"].includes(tree.state) ||
      [tree.error_code,op?.error_code].some(code => code !== undefined && !reasons.has(code)) ||
      (op && (!["create","commit","remove","recycle","restore"].includes(op.action) ||
        (op.recheck_only !== undefined && (op.action !== "remove" || typeof op.recheck_only !== "boolean")) ||
        !["pending","issued","recovering","succeeded","failed"].includes(op.state)))) return null;
  if (op?.state === "recovering") return "recovering";
  if (op?.state === "pending" || op?.state === "issued") {
    // Legacy remove intents (false or absent) are also verification-only now.
    if (op.action === "remove") return "recovering";
    if (op.action === "recycle") return "recycling";
    if (op.action === "restore") return "restoring";
    if (op.index_kind === "stage") return "staging";
    if (op.index_kind === "unstage") return "unstaging";
    return op.action === "create" ? "prepare" : "committing";
  }
  return tree.state === "pending" ? "prepare" : tree.state === "orphaned" ? "orphan" : tree.state;
}
export function canMutate(tree: Tree) {
  return !tree.removing && ["ready","failed","recycled"].includes(treeStatus(tree) ?? "") && Number.isSafeInteger(tree.version) && tree.version > 0;
}
export type ManagementAction = "recycle" | "restore" | "recheck";
export function canManageTree(tree:Tree, action:ManagementAction | "head") {
  if (!canMutate(tree)) return false;
  if (action === "recheck") return tree.state !== "recycled" || tree.recycle_supported === true;
  if (tree.recycle_supported !== true || !["ready","recycled"].includes(tree.state)) return false;
  if (action === "head") return true;
  return oid.test(tree.head_oid ?? "") && (action === "recycle" ? tree.state === "ready" : tree.state === "recycled");
}
export function managementRequest(path:string, version:number, action:ManagementAction) {
  return action === "recheck"
    ? writeRequest(path,{version,confirm:true,recheck_only:true},"DELETE")
    : writeRequest(path + "/" + action,{version,confirm:true});
}
export function canCommit(tree: Tree, diff: Diff, message: string) {
  const text = message.trim();
  const complete = diff.staged_complete === undefined ? diff.truncated === false : diff.staged_complete === true;
  return tree.current && canMutate(tree) && tree.state === "ready" && oid.test(diff.head_oid) && tree.head_oid === diff.head_oid &&
    !!diff.index_token && complete && diff.files.length <= 200 &&
    diff.files.every(file => kinds.includes(file.kind)) && diff.files.some(file => file.kind === "staged") &&
    text.length > 0 && !/[\0\ud800-\udfff]/u.test(text) && Array.from(text).length <= 500;
}

// Keep the serialized payload, including the confirmation snapshot, for explicit retries.
export function writeRequest(path: string, fields: object, method = "POST") {
  return { path, options: { method, body: JSON.stringify({ ...fields, request_id: randomUUID() }) } };
}
export function send<T>({path,options}: ReturnType<typeof writeRequest>) {
  return api<T>(path, options);
}
