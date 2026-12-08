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
export const VIEW_SECTIONS = ["overview", "board", "calendar"] as const;
export const SECTIONS = [...VIEW_SECTIONS, ...KINDS, "knowledge"] as const;
/** Each section's menu key, which is also its `?view=` value. */
export const SECTION_KEYS = { overview: "overview", board: "board", calendar: "calendar", goal: "goals", requirement: "requirements", task: "tasks", defect: "defects", knowledge: "knowledge" } as const;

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
  priority: Priority;
  severity: string;
  assignee_kind: "" | "user" | "agent";
  assignee_id: string;
  assignee: Assignee | null;
  start_date: string;
  due_date: string;
  estimate_minutes: number;
  blocked_reason: string;
  blocked: { kind: "manual" | "approval" | "question" | "failed" | "stopped"; reason: string } | null;
  conversation_id: string;
  conversation_state: "active" | "archived" | "interrupted" | "deleted" | null;
  rank: string;
  progress: number | null;
  overdue: boolean;
  created_at: number;
  created_by: string;
  updated_at: number;
  closed_at: number;
}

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
}

/** List-endpoint conditions for the page filters. */
export function listConditions(filters: Pick<Filters, "goal" | "assignee" | "kind" | "priority">): Record<string, string> {
  const out: Record<string, string> = {};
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
}
