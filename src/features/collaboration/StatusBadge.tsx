import { Bug, CircleAlert, Flag, SquareCheck, FileText, Hand } from "lucide-react";
import { cn } from "cn";
import { IdentityAvatar } from "../../shared/ui/identity-avatar";
import { blockedLabel, ct, statusLabel, type Assignee, type Kind, type Status, type WorkItem } from "./types";

/** One color per status, from the shared design tokens. */
export const statusTone: Record<Status, string> = {
  todo: "bg-muted text-muted-foreground border-border",
  in_progress: "bg-primary/15 text-primary border-primary/30",
  review: "bg-amber-500/15 text-amber-700 border-amber-500/30 dark:text-amber-300",
  done: "bg-emerald-500/15 text-emerald-700 border-emerald-500/30 dark:text-emerald-300",
  closed: "bg-muted text-muted-foreground border-border line-through",
};
/** Timeline bar fill per status. */
export const statusBar: Record<Status, string> = {
  todo: "bg-muted-foreground/40",
  in_progress: "bg-primary",
  review: "bg-amber-500",
  done: "bg-emerald-500",
  closed: "bg-muted-foreground/25",
};

/** The workflow status name when the item's type has a workflow, toned by its category. */
export function StatusBadge({ item, className }: { item: Pick<WorkItem, "status" | "kind"> & { stage?: WorkItem["stage"] }; className?: string }) {
  return <span className={cn("inline-flex shrink-0 items-center rounded-full border px-2 py-0.5 text-xs font-medium whitespace-nowrap", statusTone[item.status] ?? statusTone.todo, className)}>{item.stage?.name || statusLabel(item)}</span>;
}

export function BlockedBadge({ blocked }: { blocked: WorkItem["blocked"] }) {
  if (!blocked) return null;
  const text = blockedLabel(blocked);
  return <span title={text} className="inline-flex max-w-full min-w-0 items-center gap-1 rounded-full border border-destructive/40 bg-destructive/10 px-2 py-0.5 text-xs font-medium text-destructive">
    <CircleAlert className="size-3 shrink-0" aria-hidden="true" /><span className="truncate">{text}</span>
  </span>;
}

/** The item waits for a person to step in. */
export function AttentionBadge({ item }: { item: Pick<WorkItem, "attention" | "attention_note" | "status"> }) {
  if (item.attention !== "human" || ["done", "closed"].includes(item.status)) return null;
  return <span data-attention-badge title={item.attention_note || ct("attention.title")} className="inline-flex shrink-0 items-center gap-1 rounded-full border border-amber-500/50 bg-amber-500/10 px-2 py-0.5 text-xs font-medium text-amber-700 dark:text-amber-300">
    <Hand className="size-3 shrink-0" aria-hidden="true" />{ct("attention.badge")}
  </span>;
}

export function KindIcon({ kind, className = "size-4" }: { kind: Kind; className?: string }) {
  const Icon = kind === "goal" ? Flag : kind === "requirement" ? FileText : kind === "defect" ? Bug : SquareCheck;
  return <Icon className={cn("shrink-0", kind === "defect" ? "text-destructive" : kind === "goal" || kind === "requirement" ? "text-primary" : "text-muted-foreground", className)} role="img" aria-label={ct(`kind.${kind}`)} />;
}

export function AssigneeChip({ assignee, compact = false }: { assignee: Assignee | null; compact?: boolean }) {
  if (!assignee) return <span className="text-xs text-muted-foreground">{ct("unassigned")}</span>;
  return <span className="inline-flex min-w-0 items-center gap-1.5" title={assignee.name}>
    <IdentityAvatar id={assignee.id} name={assignee.name} kind={assignee.kind} value={assignee.avatar ?? null} className="size-5 text-[10px]" />
    {!compact && <span className="min-w-0 truncate text-sm">{assignee.name}</span>}
    {compact && <span className="sr-only">{assignee.name}</span>}
  </span>;
}
