import { api } from "../../shared/api/api";
import { announce } from "../../shared/routing/url-state";
import { ct, KINDS, type Assignee, type Iteration, type Kind, type Milestone, type WorkItem } from "./types";

/**
 * Saved filter views of the work-item lists, and the plain-language filter.
 * A view's filters live in the URL so a view (or any filter set) is a link:
 * `assignee` and `goal` are the page's own keys, the rest are `f.{key}`.
 */
export const VIEW_FIELDS = ["kind", "status", "priority", "assignee", "goal", "iteration_id", "milestone_id", "due", "q"] as const;
export type ViewField = typeof VIEW_FIELDS[number];
export type ViewFilters = Partial<Record<ViewField, string>>;
export const DUES = ["today", "this_week", "next_week", "overdue"] as const;
/** Unfinished, as the parser and the views say it. */
const OPEN = "todo,in_progress,review";

export interface SavedView {
  id: string;
  name: string;
  shared: boolean;
  filters: ViewFilters;
  owner_id: string;
  mine: boolean;
  /** Personal views by their owner; shared ones with collaboration.update. */
  editable: boolean;
  default: boolean;
  updated_at: number;
}
export interface FilterTerm { field: ViewField; value: string; label: string; text: string }
export interface InterpretedFilter { filters: ViewFilters; terms: FilterTerm[]; remainder: string }

const base = (workspace: string) => `/workspaces/${encodeURIComponent(workspace)}`;
const view = (workspace: string, id: string) => `${base(workspace)}/work-item-views/${encodeURIComponent(id)}`;

export const viewsApi = {
  list: (workspace: string) => api<{ items: SavedView[]; default_id: string | null }>(`${base(workspace)}/work-item-views`),
  create: (workspace: string, body: { name: string; shared: boolean; filters: ViewFilters }) =>
    api<SavedView>(`${base(workspace)}/work-item-views`, { method: "POST", body: JSON.stringify(body) }),
  update: (workspace: string, id: string, body: { name?: string; shared?: boolean; filters?: ViewFilters }) =>
    api<SavedView>(view(workspace, id), { method: "PATCH", body: JSON.stringify(body) }),
  remove: (workspace: string, id: string) => api<void>(view(workspace, id), { method: "DELETE" }),
  /** `null` clears the caller's default. */
  setDefault: (workspace: string, id: string | null) =>
    api<{ default_id: string | null }>(`${base(workspace)}/work-item-view-default`, { method: "PUT", body: JSON.stringify({ view_id: id }) }),
  interpret: (workspace: string, text: string) =>
    api<InterpretedFilter>(`${base(workspace)}/work-items-filter?${new URLSearchParams({ text })}`),
};

export const urlKey = (field: ViewField) => field === "assignee" || field === "goal" ? field : `f.${field}`;
/** The table's own filter keys: cleared when a view applies, so the two never fight. */
const TABLE_KEYS = ["list.q", "list.status", "list.kind", "list.priority", "list.page", "focus"];

export function readViewFilters(search: string = location.search): ViewFilters {
  const params = new URLSearchParams(search);
  const out: ViewFilters = {};
  for (const field of VIEW_FIELDS) {
    const value = params.get(urlKey(field));
    if (value) out[field] = value;
  }
  return out;
}

export const sameFilters = (a: ViewFilters, b: ViewFilters) =>
  VIEW_FIELDS.every(field => (a[field] ?? "") === (b[field] ?? ""));

/** Replaces the view filters (and the active view) in the URL, without a history entry. */
export function writeViewFilters(filters: ViewFilters, saved: string) {
  const params = new URLSearchParams(location.search);
  for (const field of VIEW_FIELDS) {
    const value = filters[field];
    if (value) params.set(urlKey(field), value); else params.delete(urlKey(field));
  }
  for (const key of TABLE_KEYS) params.delete(key);
  if (saved) params.set("saved", saved); else params.delete("saved");
  const search = params.toString();
  history.replaceState(history.state, "", `${location.pathname}${search ? `?${search}` : ""}`);
  announce();
}

/** The query for another section's list with these filters. */
export function viewQuery(filters: ViewFilters, saved: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const field of VIEW_FIELDS) if (filters[field]) out[urlKey(field)] = filters[field]!;
  if (saved) out.saved = saved;
  return out;
}

/** The list a view opens in: its (first) type, else the current one. */
export function sectionFor(filters: ViewFilters, current: Kind): Kind {
  const first = filters.kind?.split(",")[0];
  return first && (KINDS as readonly string[]).includes(first) ? first as Kind : current;
}

/** `me` stands for whoever looks at the view. */
export const resolveAssignee = (assignee: string, me: string | undefined) =>
  assignee === "me" ? (me ? `user:${me}` : "") : assignee;

/** List-endpoint conditions for the view filters other than kind, assignee and goal. */
export function extraConditions(filters: ViewFilters): Record<string, string> {
  const out: Record<string, string> = {};
  for (const field of ["status", "priority", "iteration_id", "milestone_id", "due", "q"] as const) {
    if (filters[field]) out[field] = filters[field]!;
  }
  // Applying a view opens its type's list; a link may still name other types.
  if (filters.kind) out.kind = filters.kind;
  return out;
}

export interface ChipNames {
  assignees: Assignee[];
  iterations: Iteration[];
  milestones: Milestone[];
  goals: WorkItem[];
}

const listLabel = (value: string, prefix: string) => value.split(",").map(v => ct(`${prefix}.${v}`)).join(" / ");

/** "Status: Unfinished", "Assignee: Me", … for one filter. */
export function chipLabel(field: ViewField, value: string, names: ChipNames, label = ""): string {
  const name = (() => {
    switch (field) {
      case "kind": return listLabel(value, "kind");
      case "status": return value === OPEN ? ct("views.open") : listLabel(value, "status");
      case "priority": return listLabel(value, "priority");
      case "due": return listLabel(value, "views.due");
      case "assignee": {
        if (value === "me") return ct("views.me");
        const [kind, id] = value.split(":");
        return names.assignees.find(a => a.kind === kind && a.id === id)?.name || label || value;
      }
      case "iteration_id": return names.iterations.find(i => i.id === value)?.name || label || value;
      case "milestone_id": return names.milestones.find(m => m.id === value)?.name || label || value;
      case "goal": {
        const goal = names.goals.find(g => g.id === value);
        return goal ? `#${goal.number} ${goal.title}` : label || value;
      }
      case "q": return `“${value}”`;
    }
  })();
  return `${ct(`views.field.${field}`)}: ${name}`;
}
