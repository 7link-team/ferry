import { api } from "../../shared/api/api";
import type { Kind, Status } from "./types";

const base = (workspace: string) => `/workspaces/${encodeURIComponent(workspace)}`;
const query = (values: Record<string, string | undefined>) => {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(values)) if (value) params.set(key, value);
  const text = params.toString();
  return text ? `?${text}` : "";
};

export interface TimeStats {
  count: number;
  median_hours: number | null;
  p85_hours: number | null;
  average_hours: number | null;
  /** Items per bucket of `bucket_days` (the last bucket is open-ended). */
  buckets: number[];
}
export interface CycleKind { count: number; lead: TimeStats; cycle: TimeStats }
export interface VelocityRow {
  id: string;
  name: string;
  start_date: string;
  due_date: string;
  committed: number;
  added: number;
  removed: number;
  completed: number;
  carried_over: number;
  defects_found: number;
  logged_minutes: number;
}
export type FlowDay = { day: string } & Record<Status, number>;
export interface Report {
  today: string;
  from: string;
  to: string;
  kind: "" | "task" | "defect";
  velocity: VelocityRow[];
  flow: FlowDay[];
  cycle_time: { bucket_days: number[]; all: CycleKind; task: CycleKind; defect: CycleKind };
  totals: {
    finished: number;
    finished_tasks: number;
    finished_defects: number;
    created: number;
    defects_found: number;
    open_before: number;
    open_after: number;
    wip: number;
    logged_minutes: number;
    previous: { from: string; to: string; finished: number; defects_found: number };
  };
  /** A plain reading of the numbers, one line per point, in the caller's language. */
  summary: string;
}
export interface ReportItem { id: string; number: number; kind: Kind; title: string; status: Status }
export type SprintPart = "committed" | "added" | "removed" | "completed" | "carried_over" | "defects_found";
export interface IterationReport {
  iteration: { id: string; name: string; status: string; start_date: string; due_date: string };
  today: string;
  /** The last day counted: the due date, or today while it runs. */
  through: string;
  counts: Record<SprintPart | "planned", number>;
  completion_percent: number;
  items: Record<SprintPart, ReportItem[]>;
  logged_minutes: number;
  burndown: { total: number; today: string; days: { day: string; remaining: number | null; ideal: number }[] };
  summary: string;
}

export const reportsApi = {
  /** All range filters are optional: the last 30 days of tasks and defects. */
  report: (workspace: string, filters: { from?: string | undefined; to?: string | undefined; kind?: string | undefined; iterations?: string | undefined }) =>
    api<Report>(`${base(workspace)}/work-items-reports${query(filters)}`),
  iteration: (workspace: string, id: string) =>
    api<IterationReport>(`${base(workspace)}/iterations/${encodeURIComponent(id)}/report`),
};

/** The task description handed to an Agent: what to write, then the numbers. */
export function interpretBrief(intro: string, report: Report, iteration: IterationReport | null): string {
  const data = {
    range: { from: report.from, to: report.to, kind: report.kind || "task,defect" },
    totals: report.totals,
    velocity: report.velocity.map(({ id: _id, ...row }) => row),
    cycle_time: report.cycle_time,
    // The flow is long; every seventh day and the last keep its shape.
    flow: report.flow.filter((_, i) => i % 7 === 0 || i === report.flow.length - 1),
    ...(iteration ? { iteration: { ...iteration.iteration, through: iteration.through, counts: iteration.counts, completion_percent: iteration.completion_percent, summary: iteration.summary } } : {}),
  };
  return `${intro}\n\n${report.summary}${iteration ? `\n\n${iteration.summary}` : ""}\n\n\`\`\`json\n${JSON.stringify(data, null, 2)}\n\`\`\``;
}
