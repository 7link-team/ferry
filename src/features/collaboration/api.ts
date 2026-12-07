import { api } from "../../shared/api/api";
import type { Assignee, Overview, Status, WorkItem, WorkItemEvent } from "./types";

const base = (workspace: string) => `/workspaces/${encodeURIComponent(workspace)}`;
const item = (workspace: string, id: string) => `${base(workspace)}/work-items/${encodeURIComponent(id)}`;
const post = (body: unknown): RequestInit => ({ method: "POST", body: JSON.stringify(body) });
const query = (values: Record<string, string | undefined>) => {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(values)) if (value) params.set(key, value);
  const text = params.toString();
  return text ? `?${text}` : "";
};

export type WorkItemInput = Partial<Pick<WorkItem, "kind" | "parent_id" | "title" | "description" | "priority" | "severity" | "assignee_kind" | "assignee_id" | "start_date" | "due_date" | "estimate_minutes" | "blocked_reason">>;

export const collaborationApi = {
  list: (workspace: string, filters: Record<string, string | undefined>) =>
    api<{ items: WorkItem[]; total: number }>(`${base(workspace)}/work-items${query(filters)}`),
  get: (workspace: string, id: string) => api<WorkItem>(item(workspace, id)),
  create: (workspace: string, body: WorkItemInput) => api<WorkItem>(`${base(workspace)}/work-items`, post(body)),
  update: (workspace: string, id: string, body: WorkItemInput) =>
    api<WorkItem>(item(workspace, id), { method: "PATCH", body: JSON.stringify(body) }),
  remove: (workspace: string, id: string) => api<void>(item(workspace, id), { method: "DELETE" }),
  transition: (workspace: string, id: string, to: Status) => api<WorkItem>(`${item(workspace, id)}/transition`, post({ to })),
  rank: (workspace: string, id: string, before_id?: string, after_id?: string) =>
    api<WorkItem>(`${item(workspace, id)}/rank`, post({ ...(before_id ? { before_id } : {}), ...(after_id ? { after_id } : {}) })),
  execute: (workspace: string, id: string, note = "") => api<WorkItem>(`${item(workspace, id)}/execute`, post({ note })),
  join: (workspace: string, id: string) => api<void>(`${item(workspace, id)}/join`, post({})),
  events: (workspace: string, id: string) => api<{ items: WorkItemEvent[] }>(`${item(workspace, id)}/events`),
  overview: (workspace: string, filters: Record<string, string | undefined>) =>
    api<Overview>(`${base(workspace)}/work-items-overview${query(filters)}`),
  assignees: (workspace: string) => api<{ items: Assignee[] }>(`${base(workspace)}/work-items-assignees`),
};
