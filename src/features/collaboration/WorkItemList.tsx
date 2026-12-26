import { ListPlus } from "lucide-react";
import { commonText } from "../../shared/i18n/i18n";
import type { ListConfig, RowAction } from "../../shared/resources/types";
import { WorkspaceDate } from "../../shared/timezone";
import { dayLabel } from "./dates";
import { AssigneeChip, AttentionBadge, BlockedBadge, KindIcon, StatusBadge } from "./StatusBadge";
import { ct, KINDS, PRIORITIES, STATUSES, type Kind, type WorkItem } from "./types";

/**
 * The list view is the shared resource table configured for work items; the
 * app shell renders the table (features do not import the app layer).
 * `conditions` are the page-level filters (goal, assignee, type, priority).
 */
/** The sub-item a row most often gets: goals break into requirements,
 * everything else into tasks. Other kinds are added from the drawer. */
export const firstChildKind = (kind: Kind): Kind => kind === "goal" ? "requirement" : "task";

export function workItemListConfig(conditions: Record<string, string>, onOpen: (item: WorkItem) => void, onAddChild?: (item: WorkItem) => void, standard: RowAction<WorkItem>[] = []): ListConfig<WorkItem> {
  return {
    resource: "work-items",
    queryPrefix: "list",
    rowKey: row => row.id,
    onRowClick: onOpen,
    fixed: conditions,
    filters: [
      { key: "q", label: ct("title"), type: "text" },
      { key: "status", label: ct("status"), type: "select", options: STATUSES.map(value => ({ value, label: ct(`status.${value}`) })) },
      ...(!conditions.kind ? [{ key: "kind", label: ct("kind"), type: "select" as const, options: KINDS.map(value => ({ value, label: ct(`kind.${value}`) })) }] : []),
      ...(!conditions.priority ? [{ key: "priority", label: ct("priority"), type: "select" as const, options: PRIORITIES.map(value => ({ value, label: ct(`priority.${value}`) })) }] : []),
    ],
    columns: [
      { key: "number", label: ct("number"), width: 72, sortable: true, render: row => <span className="tabular-nums text-muted-foreground">#{row.number}</span> },
      { key: "title", label: ct("title"), render: row => <span className="flex min-w-0 items-center gap-2" title={row.title}><KindIcon kind={row.kind} /><span className="min-w-0 truncate font-medium">{row.title}</span>{row.blocked && <BlockedBadge blocked={row.blocked} />}<AttentionBadge item={row} /></span> },
      { key: "status", label: ct("status"), width: 120, render: row => <StatusBadge item={row} /> },
      { key: "priority", label: ct("priority"), width: 96, sortable: true, render: row => ct(`priority.${row.priority}`) },
      { key: "assignee", label: ct("assignee"), width: 160, render: row => <AssigneeChip assignee={row.assignee} /> },
      { key: "due_date", label: ct("due"), width: 120, sortable: true, render: row => row.due_date ? <span className={row.overdue ? "font-medium text-destructive" : undefined}>{dayLabel(row.due_date, { year: "numeric", month: "short", day: "numeric" })}</span> : "—" },
      { key: "updated_at", label: commonText("resource-domain:platform.workspaceUpdated"), width: 168, sortable: true, render: row => <WorkspaceDate value={row.updated_at} /> },
    ],
    actions: [...(onAddChild ? [{
      label: "Add sub-item",
      labelKey: "collaboration:addSubItem",
      icon: <ListPlus className="size-4" />,
      permission: "collaboration.create",
      when: (row: WorkItem) => row.status !== "done" && row.status !== "closed",
      disabledReason: () => commonText("unavailable.done"),
      action: async (row: WorkItem) => onAddChild(row),
    }] : []), ...standard],
    empty: ct("empty"),
  };
}
