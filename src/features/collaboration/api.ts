import { api } from "../../shared/api/api";
import type { Assignee, FieldDef, Iteration, Kind, LinkedItem, LinkKind, Milestone, Overview, Roadmap, Scheme, WorkItem, WorkItemEvent, WorkItemLink, Workflow, Worklog, WorklogSummary } from "./types";

const base = (workspace: string) => `/workspaces/${encodeURIComponent(workspace)}`;
const item = (workspace: string, id: string) => `${base(workspace)}/work-items/${encodeURIComponent(id)}`;
const post = (body: unknown): RequestInit => ({ method: "POST", body: JSON.stringify(body) });
const query = (values: Record<string, string | undefined>) => {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(values)) if (value) params.set(key, value);
  const text = params.toString();
  return text ? `?${text}` : "";
};

function listWorkItems(workspace: string, filters: Record<string, string | undefined>) {
  return api<{ items: WorkItem[]; total: number }>(`${base(workspace)}/work-items${query(filters)}`);
}

export async function listAllWorkItems(workspace: string, filters: Record<string, string | undefined>) {
  const items = new Map<string, WorkItem>();
  const pageSize = 200;
  let read = 0;
  let total = 0;
  for (let page = 1; page === 1 || read < total; page++) {
    const response = await listWorkItems(workspace, { ...filters, page: String(page), page_size: String(pageSize) });
    if (!response.items.length) break;
    total = page === 1 ? response.total : Math.min(total, response.total);
    read += response.items.length;
    for (const item of response.items) items.set(item.id, item);
  }
  return [...items.values()];
}

export type WorkItemInput = Partial<Pick<WorkItem, "kind" | "parent_id" | "title" | "description" | "priority" | "severity" | "assignee_kind" | "assignee_id" | "start_date" | "due_date" | "estimate_minutes" | "blocked_reason" | "iteration_id" | "milestone_id">> & {
  /** Replaces the collaborators. */
  collaborators?: { kind: string; id: string }[] | undefined;
  /** `human` asks a person to step in; "" answers it. */
  attention?: "" | "human" | undefined;
  attention_note?: string | undefined;
  /** Custom field values to change, by field key (null clears one). */
  custom_fields?: Record<string, unknown> | undefined;
};
/** Hours (more than 0, at most 24) on a `YYYY-MM-DD` day; today when left out. */
export interface WorklogInput { hours: number; date?: string | undefined; note?: string | undefined }
export type PlanInput =Partial<Pick<Iteration, "name" | "version" | "description" | "start_date" | "due_date" | "milestone_id">> & { status?: string };

export const collaborationApi = {
  list: listWorkItems,
  get: (workspace: string, id: string) => api<WorkItem>(item(workspace, id)),
  create: (workspace: string, body: WorkItemInput) => api<WorkItem>(`${base(workspace)}/work-items`, post(body)),
  update: (workspace: string, id: string, body: WorkItemInput & { transition_to?: string }) =>
    api<WorkItem>(item(workspace, id), { method: "PATCH", body: JSON.stringify(body) }),
  remove: (workspace: string, id: string) => api<void>(item(workspace, id), { method: "DELETE" }),
  /** `to`: a workflow status key, or a built-in status. */
  transition: (workspace: string, id: string, to: string) => api<WorkItem>(`${item(workspace, id)}/transition`, post({ to })),
  rank: (workspace: string, id: string, before_id?: string, after_id?: string) =>
    api<WorkItem>(`${item(workspace, id)}/rank`, post({ ...(before_id ? { before_id } : {}), ...(after_id ? { after_id } : {}) })),
  execute: (workspace: string, id: string, note = "") => api<WorkItem>(`${item(workspace, id)}/execute`, post({ note })),
  join: (workspace: string, id: string) => api<void>(`${item(workspace, id)}/join`, post({})),
  events: (workspace: string, id: string) => api<{ items: WorkItemEvent[] }>(`${item(workspace, id)}/events`),
  links: (workspace: string, id: string) => api<{ items: WorkItemLink[] }>(`${item(workspace, id)}/links`),
  /** `incoming`: the other item blocks / duplicates this one. */
  link: (workspace: string, id: string, kind: LinkKind, target: string, incoming = false) =>
    api<WorkItemLink>(`${item(workspace, id)}/links`, post({ kind, target_id: target, ...(incoming ? { incoming } : {}) })),
  unlink: (workspace: string, id: string, link: string) =>
    api<void>(`${item(workspace, id)}/links/${encodeURIComponent(link)}`, { method: "DELETE" }),
  worklogs: (workspace: string, id: string) => api<WorklogSummary>(`${item(workspace, id)}/worklogs`),
  logTime: (workspace: string, id: string, body: WorklogInput) => api<Worklog>(`${item(workspace, id)}/worklogs`, post(body)),
  updateWorklog: (workspace: string, id: string, log: string, body: Partial<WorklogInput>) =>
    api<Worklog>(`${item(workspace, id)}/worklogs/${encodeURIComponent(log)}`, { method: "PATCH", body: JSON.stringify(body) }),
  removeWorklog: (workspace: string, id: string, log: string) =>
    api<void>(`${item(workspace, id)}/worklogs/${encodeURIComponent(log)}`, { method: "DELETE" }),
  /** Open items with a similar title: likely duplicates. */
  similar: (workspace: string, q: string, exclude?: string, signal?: AbortSignal) =>
    api<{ items: LinkedItem[] }>(`${base(workspace)}/work-items-similar${query({ q, exclude })}`, signal ? { signal } : {}),
  overview: (workspace: string, filters: Record<string, string | undefined>) =>
    api<Overview>(`${base(workspace)}/work-items-overview${query(filters)}`),
  milestones: (workspace: string) => api<{ items: Milestone[] }>(`${base(workspace)}/milestones?page_size=200`),
  iterations: (workspace: string, milestone?: string) =>
    api<{ items: Iteration[] }>(`${base(workspace)}/iterations${query({ page_size: "200", milestone_id: milestone })}`),
  roadmap: (workspace: string) => api<Roadmap>(`${base(workspace)}/roadmap`),
  savePlan: (workspace: string, kind: "milestones" | "iterations", id: string | null, body: PlanInput) =>
    id ? api<Milestone & Iteration>(`${base(workspace)}/${kind}/${encodeURIComponent(id)}`, { method: "PATCH", body: JSON.stringify(body) })
      : api<Milestone & Iteration>(`${base(workspace)}/${kind}`, post(body)),
  releaseDraft: (workspace: string, milestone: string) =>
    api<{ markdown: string }>(`${base(workspace)}/milestones/${encodeURIComponent(milestone)}/release-draft`),
  saveReleaseNotes: (workspace: string, milestone: string, release_notes: string) =>
    api<{ id: string; release_notes: string }>(`${base(workspace)}/milestones/${encodeURIComponent(milestone)}/release-notes`, { method: "PUT", body: JSON.stringify({ release_notes }) }),
  releaseByAgent: (workspace: string, milestone: string, agent_id: string, note = "") =>
    api<{ item: WorkItem }>(`${base(workspace)}/milestones/${encodeURIComponent(milestone)}/release-notes/agent`, post({ agent_id, note })),
  removePlan: (workspace: string, kind: "milestones" | "iterations", id: string) =>
    api<void>(`${base(workspace)}/${kind}/${encodeURIComponent(id)}`, { method: "DELETE" }),
  carryOver: (workspace: string, id: string, to: string) =>
    api<{ moved: number }>(`${base(workspace)}/iterations/${encodeURIComponent(id)}/carry-over`, post({ to_iteration_id: to })),
  burndown: (workspace: string, id: string) =>
    api<{ total: number; today: string; days: { day: string; remaining: number | null; ideal: number }[] }>(`${base(workspace)}/iterations/${encodeURIComponent(id)}/burndown`),
  assignees: (workspace: string) => api<{ items: Assignee[] }>(`${base(workspace)}/work-items-assignees`),
  /** Every kind's custom fields and workflow. */
  schemes: (workspace: string) => api<{ items: Scheme[]; can_manage: boolean }>(`${base(workspace)}/work-item-schemes`),
  saveScheme: (workspace: string, kind: Kind, body: { fields: FieldDef[]; workflow: Workflow | null }) =>
    api<Scheme>(`${base(workspace)}/work-item-schemes/${kind}`, { method: "PUT", body: JSON.stringify(body) }),
  /** A draft from one sentence; nothing is saved. */
  draftScheme: (workspace: string, target: "fields" | "workflow", text: string) =>
    api<{ source: string; fields?: FieldDef[]; workflow?: Workflow }>(`${base(workspace)}/work-item-schemes-draft`, post({ target, text })),
};
