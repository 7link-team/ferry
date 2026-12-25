import type { ListConfig, RowAction } from "../../shared/resources/types";
import { dayLabel } from "./dates";
import { WorkProgress } from "./PlanDialog";
import { timeText } from "./WorkItemTime";
import { ct, MILESTONE_STATUSES, type Milestone } from "./types";

/** Milestones in the shared resource table, by due date. */
export function milestoneListConfig(onOpen: (row: Milestone) => void, actions: RowAction<Milestone>[] = []): ListConfig<Milestone> {
  return {
    resource: "milestones",
    queryPrefix: "milestones",
    rowKey: row => row.id,
    onRowClick: onOpen,
    filters: [
      { key: "q", label: ct("plan.name"), type: "text" },
      { key: "status", label: ct("plan.status"), type: "select", options: MILESTONE_STATUSES.map(value => ({ value, label: ct(`plan.status.${value}`) })) },
    ],
    columns: [
      { key: "name", label: ct("plan.name"), render: row => <span className="min-w-0 truncate font-medium" title={row.name}>{row.name}</span> },
      { key: "version", label: ct("plan.version"), width: 100, render: row => row.version || "—" },
      { key: "status", label: ct("plan.status"), width: 110, render: row => ct(`plan.status.${row.status}`) },
      { key: "start_date", label: ct("plan.start"), width: 120, sortable: true, render: row => row.start_date ? dayLabel(row.start_date, { year: "numeric", month: "short", day: "numeric" }) : "—" },
      { key: "due_date", label: ct("plan.due"), width: 120, sortable: true, render: row => row.due_date ? dayLabel(row.due_date, { year: "numeric", month: "short", day: "numeric" }) : "—" },
      { key: "iteration_count", label: ct("plan.iterationCount"), width: 96, render: row => row.iteration_count ?? 0 },
      { key: "progress", label: ct("plan.progress"), width: 180, render: row => <WorkProgress stats={row.stats} label={row.name} /> },
      { key: "time", label: ct("time.title"), width: 130, render: row => <span className="text-xs tabular-nums text-muted-foreground">{timeText(row.stats) || "—"}</span> },
    ],
    actions,
    empty: ct("plan.noMilestones"),
  };
}
