import type { AvatarValue } from "../../shared/api/api";
import { commonText, type TextValues } from "../../shared/i18n/i18n";

export const KINDS = ["goal", "requirement", "task", "defect"] as const;
export const STATUSES = ["todo", "in_progress", "review", "done", "closed"] as const;
export const PRIORITIES = ["urgent", "high", "medium", "low"] as const;
export const SEVERITIES = ["critical", "major", "minor"] as const;
/**
 * Menu entries. Views (overview, board, calendar) show every type at a
 * glance with quick actions; each type then has its own managed list.
 */
export const VIEW_SECTIONS = ["overview", "board", "calendar", "reports"] as const;
export const PLAN_SECTIONS = ["roadmap", "milestones", "iterations"] as const;
export const SECTIONS = [...VIEW_SECTIONS, ...PLAN_SECTIONS, ...KINDS, "knowledge", "files", "automation", "testing", "customize"] as const;
/** Each section's menu key, which is also its `?view=` value. */
export const SECTION_KEYS = { overview: "overview", board: "board", calendar: "calendar", reports: "reports", goal: "goals", requirement: "requirements", task: "tasks", defect: "defects", knowledge: "knowledge", files: "files", roadmap: "roadmap", iterations: "iterations", milestones: "milestones", automation: "automation", testing: "testing", customize: "customize" } as const;

export type Kind = typeof KINDS[number];
/** Goals and requirements hold other items; their progress comes from them. */
export const isContainer = (kind: Kind) => kind === "goal" || kind === "requirement";
export type Status = typeof STATUSES[number];
export type Priority = typeof PRIORITIES[number];
export type Section = typeof SECTIONS[number];
export const sectionOf = (key: string): Section =>
  (Object.entries(SECTION_KEYS).find(([, value]) => value === key)?.[0] as Section | undefined) ?? "overview";

/** Server transition table (design §4); the server stays the authority. */
const FLOW: Record<Status, Status[]> = {
  todo: ["in_progress", "closed"],
  in_progress: ["todo", "review", "closed"],
  review: ["in_progress", "done"],
  done: ["in_progress"],
  closed: ["todo"],
};
export const nextStatuses = (from: Status): Status[] => FLOW[from] ?? [];
export const canMove = (from: Status, to: Status) => nextStatuses(from).includes(to);

/** A workflow status: its own key and name, counted as a built-in status. */
export interface Stage { key: string; name: string; category: Status }
/**
 * Where an item may move: the server's `next` (its kind's workflow, or the
 * built-in moves with an empty name), else the built-in table.
 */
export const movesOf = (item: Pick<WorkItem, "status" | "kind" | "next">): { key: string; label: string; category: Status }[] =>
  (item.next ?? nextStatuses(item.status).map(status => ({ key: status, name: "", category: status })))
    .map(stage => ({ key: stage.key, category: stage.category, label: stage.name || statusLabel({ status: stage.category, kind: item.kind }) }));

export const FIELD_TYPES = ["text", "number", "date", "select", "multi_select", "user"] as const;
export type FieldType = typeof FIELD_TYPES[number];
/** A custom field of a work item kind. */
export interface FieldDef { key: string; name: string; type: FieldType; required: boolean; max_length: number; options: string[] }
export interface Transition { from: string; to: string }
export interface Workflow { statuses: Stage[]; transitions: Transition[] }
/** A kind's custom fields and workflow (null: the built-in flow). */
export interface Scheme { kind: Kind; fields: FieldDef[]; workflow: Workflow | null; updated_at: number }
/** The largest text limit a field may set, and the one it gets by default. */
export const MAX_TEXT = 2000;
export const DEFAULT_TEXT = 200;

export interface Assignee {
  kind: "user" | "agent";
  id: string;
  name: string;
  avatar?: AvatarValue | null;
  state?: string;
}

export interface WorkItem {
  id: string;
  number: number;
  kind: Kind;
  parent_id: string;
  title: string;
  description: string;
  status: Status;
  /** The workflow status, when the item's kind has a workflow. */
  stage?: Stage | null | undefined;
  /** Statuses it may move to next. */
  next?: Stage[] | undefined;
  /** Custom field values by field key. */
  custom_fields?: Record<string, unknown> | undefined;
  priority: Priority;
  severity: string;
  assignee_kind: "" | "user" | "agent";
  assignee_id: string;
  assignee: Assignee | null;
  start_date: string;
  due_date: string;
  estimate_minutes: number;
  /** Time logged on it by people and Agents. */
  logged_minutes?: number | undefined;
  blocked_reason: string;
  blocked: { kind: "manual" | "approval" | "question" | "failed" | "stopped"; reason: string } | null;
  /** `human` while the item waits for a person to step in. */
  attention?: "" | "human" | undefined;
  /** What the person must decide or do. */
  attention_note?: string | undefined;
  attention_at?: number | undefined;
  /** The Agent that asked, when one did. */
  attention_agent?: Assignee | null | undefined;
  /** The conversation the work was tracked from ("0" for none). */
  origin_conversation_id?: string | undefined;
  conversation_id: string;
  conversation_state: "active" | "archived" | "interrupted" | "deleted" | null;
  /** Detail only: workflows and pipelines its Agent created or ran, newest first. */
  runs?: { kind: "workflow" | "pipeline"; resource_id: string; run_id: string | null; name: string | null; deleted: boolean; state: string | null; created_at: number }[] | undefined;
  /** Detail only: whether the caller already reads the linked room. */
  joined?: boolean | undefined;
  rank: string;
  /** Tasks and defects: their iteration; "0" when unplanned. */
  iteration_id: string;
  /** Goals and requirements: their milestone; "0" when unscheduled. */
  milestone_id: string;
  progress: number | null;
  /** Live sub-items it was broken down into. */
  children_count?: number | undefined;
  /** People and Agents working on it besides the assignee. */
  collaborators?: Assignee[] | undefined;
  overdue: boolean;
  created_at: number;
  created_by: string;
  updated_at: number;
  closed_at: number;
}

export const LINK_KINDS = ["blocks", "relates", "duplicates"] as const;
export type LinkKind = typeof LINK_KINDS[number];
/** A brief of the item at the other end of a link or a similar-title hit. */
export interface LinkedItem { id: string; number: number; kind: Kind; title: string; status: Status; iteration_id: string; score?: number }
/** A link seen from one item: `outgoing` when this item blocks / duplicates the other. */
export interface WorkItemLink { id: string; kind: LinkKind; direction: "outgoing" | "incoming"; item: LinkedItem }
/** Time a person or an Agent logged on an item; an Agent's turn logs itself (`turn_id`). */
export interface Worklog {
  id: string;
  author_kind: "user" | "agent";
  author_id: string;
  author: Assignee;
  minutes: number;
  /** `YYYY-MM-DD` in the workspace calendar. */
  date: string;
  note: string;
  turn_id: string | null;
  created_at: number;
  updated_at: number;
  /** Whether the caller may change it: their own, or as a workspace manager. */
  editable: boolean;
}
export interface WorklogSummary {
  items: Worklog[];
  logged_minutes: number;
  estimate_minutes: number;
  remaining_minutes: number;
  /** Goals and requirements take time on their tasks. */
  loggable: boolean;
}
/** Iterations whose open items block open items in a later one; `conflict` when planned out of order. */
export interface IterationDependency { from: string; to: string; count: number; conflict: boolean }

export interface WorkItemEvent {
  id: string;
  action: string;
  detail: unknown;
  created_at: number;
  created_by: string;
  created_by_name: string | null;
}

export interface StatCounts { total: number; done?: number; in_progress: number; blocked: number; overdue: number; due_this_week: number }

export interface Overview {
  today: string;
  from: string;
  to: string;
  stats: StatCounts & { done_percent: number; by_kind?: { task: StatCounts; defect: StatCounts } };
  timeline: { goal: WorkItem | null; items: WorkItem[] }[];
  unscheduled: WorkItem[];
  workload: { assignee: Assignee; days: { date: string; minutes: number }[]; unscheduled_count: number }[];
}

export interface PlanStats { total: number; done: number; estimate_minutes: number; done_estimate_minutes: number; logged_minutes?: number | undefined; progress: number }
export const MILESTONE_STATUSES = ["planned", "active", "done", "cancelled"] as const;
export const ITERATION_STATUSES = ["planned", "active", "done"] as const;

export interface Milestone {
  id: string;
  name: string;
  /** Optional version label, e.g. 1.0.0. */
  version: string;
  description: string;
  /** Markdown release notes; empty until written. */
  release_notes?: string;
  status: typeof MILESTONE_STATUSES[number];
  start_date: string;
  due_date: string;
  created_at: number;
  updated_at: number;
  iteration_count?: number;
  stats?: PlanStats;
}

export interface Iteration {
  id: string;
  milestone_id: string;
  milestone_name: string | null;
  name: string;
  /** Optional version label, e.g. 0.3. */
  version: string;
  description: string;
  status: typeof ITERATION_STATUSES[number];
  start_date: string;
  due_date: string;
  created_at: number;
  updated_at: number;
  stats: PlanStats;
}

export type RoadmapItem = Pick<WorkItem, "id" | "number" | "kind" | "title" | "status" | "progress" | "due_date" | "start_date" | "parent_id" | "overdue">;
/** Milestones with their iterations on one time line, plus iterations with no milestone. */
export interface Roadmap {
  today: string;
  milestones: (Milestone & { iterations: Iteration[]; items: RoadmapItem[] })[];
  loose_iterations: Iteration[];
  unscheduled: RoadmapItem[];
  dependencies?: IterationDependency[];
}

/** The iteration running today, else the next one, else the latest. */
export function currentIteration(iterations: Iteration[], today: string): Iteration | undefined {
  const sorted = [...iterations].sort((a, b) => a.start_date.localeCompare(b.start_date));
  return sorted.find(i => i.start_date <= today && today <= i.due_date)
    ?? sorted.find(i => i.start_date > today)
    ?? sorted[sorted.length - 1];
}

/** Collaboration messages live in their own catalog namespace. */
export const ct = (key: string, values?: TextValues) => commonText(`collaboration:${key}`, values);

export const statusLabel = (item: Pick<WorkItem, "status" | "kind">) =>
  item.kind === "defect" && item.status === "done" ? ct("status.fixed") : ct(`status.${item.status}`);

export const blockedLabel = (blocked: NonNullable<WorkItem["blocked"]>) =>
  ct(`blocked.${blocked.kind}`, { reason: blocked.reason });

/** Minutes as hours with at most one decimal. */
export const hours = (minutes: number) => String(Math.round(minutes / 6) / 10);

export const parseAssignee = (value: string): { assignee_kind: "" | "user" | "agent"; assignee_id: string } => {
  const [kind, id] = value.split(":");
  return kind === "user" || kind === "agent" ? { assignee_kind: kind, assignee_id: id ?? "0" } : { assignee_kind: "", assignee_id: "0" };
};

export interface Filters {
  goal: string;
  assignee: string;
  kind: string;
  priority: string;
  range: "week" | "month" | "custom";
  from: string;
  to: string;
  /** One iteration's items only. */
  iteration?: string | undefined;
}

/** List-endpoint conditions for the page filters. */
export function listConditions(filters: Pick<Filters, "goal" | "assignee" | "kind" | "priority" | "iteration">): Record<string, string> {
  const out: Record<string, string> = {};
  if (filters.iteration) out.iteration_id = filters.iteration;
  // The goal's whole subtree, as the overview counts it.
  if (filters.goal) out.goal = filters.goal;
  if (filters.kind) out.kind = filters.kind;
  if (filters.priority) out.priority = filters.priority;
  const assignee = parseAssignee(filters.assignee);
  if (assignee.assignee_kind) Object.assign(out, assignee);
  return out;
}

export interface ViewProps {
  workspace: string;
  permissions: Set<string>;
  filters: Filters;
  /** The range the filters resolve to, in the workspace calendar. */
  range: { from: string; to: string };
  today: string;
  refreshKey: number;
  open: (item: WorkItem) => void;
  /** Jump to a type's list (`kind`: task or defect) with these filters (key numbers). */
  showList: (values: Record<string, string>) => void;
  changed: () => void;
  /** The signed-in user's id, for "my work". */
  me?: string | undefined;
  /** Opens a new item of this type (due on `due`); absent without permission. */
  create?: ((kind: Kind, due?: string) => void) | undefined;
  /** Where a conversation opens. */
  conversationHref?: ((id: string) => string) | undefined;
}
