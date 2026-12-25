import type { ListConfig, RowAction } from "../../shared/resources/types";
import { dayLabel } from "./dates";
import { WorkProgress, type PlanValue } from "./PlanDialog";
import { timeText } from "./WorkItemTime";
import { ct, ITERATION_STATUSES, type Iteration, type Milestone } from "./types";

const day = (value: string) => dayLabel(value, { year: "numeric", month: "short", day: "numeric" });

/** Iterations in the shared resource table, like milestones; a row opens the iteration. */
export function iterationListConfig(milestones: Milestone[], onOpen: (row: Iteration) => void, actions: RowAction<Iteration>[] = []): ListConfig<Iteration> {
  return {
    resource: "iterations",
    queryPrefix: "iterations",
    rowKey: row => row.id,
    onRowClick: onOpen,
    filters: [
      { key: "q", label: ct("plan.name"), type: "text" },
      { key: "status", label: ct("plan.status"), type: "select", options: ITERATION_STATUSES.map(value => ({ value, label: ct(`plan.status.${value}`) })) },
      { key: "milestone_id", label: ct("plan.milestone"), type: "select", options: milestones.map(m => ({ value: m.id, label: m.name })) },
    ],
    columns: [
      { key: "name", label: ct("plan.name"), render: row => <span className="min-w-0 truncate font-medium" title={row.name}>{row.name}</span> },
      { key: "version", label: ct("plan.version"), width: 100, render: row => row.version || "—" },
      { key: "milestone", label: ct("plan.milestone"), width: 160, render: row => <span className="min-w-0 truncate" title={row.milestone_name ?? ""}>{row.milestone_name ?? "—"}</span> },
      { key: "status", label: ct("plan.status"), width: 110, render: row => ct(`plan.status.${row.status}`) },
      { key: "start_date", label: ct("plan.start"), width: 120, sortable: true, render: row => day(row.start_date) },
      { key: "due_date", label: ct("plan.due"), width: 120, sortable: true, render: row => day(row.due_date) },
      { key: "progress", label: ct("plan.progress"), width: 180, render: row => <WorkProgress stats={row.stats} label={row.name} /> },
      { key: "time", label: ct("time.title"), width: 130, render: row => <span className="text-xs tabular-nums text-muted-foreground">{timeText(row.stats) || "—"}</span> },
    ],
    actions,
    empty: ct("plan.noIterations"),
  };
}

/**
 * A new iteration's suggested values: two weeks right after the latest one,
 * under the same milestone. Given a milestone, right after that milestone's
 * latest iteration (or its start, or today) and under it.
 */
export function nextIteration(iterations: Iteration[], milestones: Milestone[], today: string, milestone?: Milestone): PlanValue {
  const within = milestone ? iterations.filter(i => i.milestone_id === milestone.id) : iterations;
  const last = [...within].sort((a, b) => b.due_date.localeCompare(a.due_date))[0];
  const start = last ? new Date(Date.parse(`${last.due_date}T00:00:00Z`) + 86_400_000).toISOString().slice(0, 10) : milestone?.start_date || today;
  const end = new Date(Date.parse(`${start}T00:00:00Z`) + 13 * 86_400_000).toISOString().slice(0, 10);
  const target = milestone?.id ?? last?.milestone_id ?? milestones.find(m => m.status !== "done" && m.status !== "cancelled")?.id ?? "0";
  return { start_date: start, due_date: end, milestone_id: target, name: `${ct("plan.iteration")} ${iterations.length + 1}` };
}
