import { cn } from "cn";
import { ct, type Overview } from "./types";

export type StatKey = "done" | "in_progress" | "blocked" | "overdue" | "due_this_week" | "total";

/** The key numbers; each one opens the list narrowed to what it counts. */
export function StatTiles({ stats, onPick }: { stats: Overview["stats"]; onPick: (key: StatKey) => void }) {
  const tiles: { key: StatKey; label: string; value: string; alert?: boolean }[] = [
    { key: "done", label: ct("stat.done"), value: `${stats.done_percent}%` },
    { key: "in_progress", label: ct("stat.inProgress"), value: String(stats.in_progress) },
    { key: "blocked", label: ct("stat.blocked"), value: String(stats.blocked), alert: stats.blocked > 0 },
    { key: "overdue", label: ct("stat.overdue"), value: String(stats.overdue), alert: stats.overdue > 0 },
    { key: "due_this_week", label: ct("stat.dueThisWeek"), value: String(stats.due_this_week) },
    { key: "total", label: ct("stat.total"), value: String(stats.total) },
  ];
  return <div className="grid min-w-0 grid-cols-2 gap-2 md:grid-cols-3 xl:grid-cols-6">
    {tiles.map(tile => <button key={tile.key} type="button" data-stat={tile.key} onClick={() => onPick(tile.key)}
      className="flex min-h-16 min-w-0 flex-col items-start justify-center rounded-lg border bg-card px-3 py-2 text-left hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
      <span className="min-w-0 truncate text-xs text-muted-foreground">{tile.label}</span>
      <span className={cn("text-2xl font-semibold tabular-nums", tile.alert && "text-destructive")}>{tile.value}</span>
    </button>)}
  </div>;
}
