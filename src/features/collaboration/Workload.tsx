import { cn } from "cn";
import { dayLabel, weekRange } from "./dates";
import { AssigneeChip } from "./StatusBadge";
import { ct, hours, type Overview } from "./types";

type Row = Overview["workload"][number];
/** People: over 8 h a day is overloaded, 4–8 h normal, below 4 h light (design §6). Agents are never overloaded. */
export function load(row: Row, minutes: number): "over" | "normal" | "light" | "none" {
  if (!minutes) return "none";
  if (row.assignee.kind === "agent") return "normal";
  return minutes > 480 ? "over" : minutes >= 240 ? "normal" : "light";
}
const tone = { over: "bg-destructive/15 font-semibold text-destructive", normal: "bg-primary/10", light: "text-muted-foreground", none: "text-muted-foreground/40" };

export function Workload({ workload, today, phone }: { workload: Overview["workload"]; today: string; phone: boolean }) {
  const days = workload[0]?.days.map(d => d.date) ?? [];
  if (phone) {
    // The totals cover the chosen range (the overview already limits days to it).
    const week = weekRange(today);
    const isWeek = days[0] === week.from && days[days.length - 1] === week.to;
    const label = isWeek || !days.length ? ct("weekTotal") : ct("rangeTotal", { from: dayLabel(days[0]!), to: dayLabel(days[days.length - 1]!) });
    return <section aria-label={ct("workload")} className="flex min-w-0 flex-col gap-2">
      <h2 className="text-sm font-semibold">{ct("workload")} · {label}</h2>
      {!workload.length && <p className="text-sm text-muted-foreground">{ct("empty")}</p>}
      <ul className="flex min-w-0 flex-col divide-y rounded-lg border">
        {workload.map(row => {
          const total = row.days.reduce((sum, d) => sum + d.minutes, 0);
          const over = row.days.some(d => load(row, d.minutes) === "over");
          return <li key={`${row.assignee.kind}:${row.assignee.id}`} data-week-total={`${row.assignee.kind}:${row.assignee.id}`} className="flex min-h-11 min-w-0 items-center gap-2 px-3 py-2">
            <AssigneeChip assignee={row.assignee} />
            <span className="ml-auto flex shrink-0 flex-col items-end text-sm">
              <span className={cn("tabular-nums", over && "font-semibold text-destructive")}>{ct("hours", { hours: hours(total) })}</span>
              {over && <span className="text-xs text-destructive">{ct("overloaded")}</span>}
              {!!row.unscheduled_count && <span className="text-xs text-muted-foreground">{ct("unscheduledCount", { count: row.unscheduled_count })}</span>}
            </span>
          </li>;
        })}
      </ul>
    </section>;
  }
  return <section aria-label={ct("workload")} className="flex min-w-0 flex-col gap-2">
    <h2 className="text-sm font-semibold">{ct("workload")}</h2>
    <p className="text-xs text-muted-foreground">{ct("workloadHelp")}</p>
    {!workload.length ? <p className="text-sm text-muted-foreground">{ct("empty")}</p> : <div className="min-w-0 overflow-x-auto rounded-lg border">
      {/* A CSS grid (not a data table): one sticky name column and one column per day. */}
      <div role="table" aria-label={ct("workload")} className="grid text-sm" style={{ gridTemplateColumns: `minmax(10rem, 14rem) repeat(${days.length}, minmax(2.75rem, 1fr))`, minWidth: `calc(12rem + ${days.length * 2.75}rem)` }}>
        <div role="row" className="contents">
          <span role="columnheader" className="sticky left-0 z-10 bg-background px-2 py-1.5 text-left text-xs text-muted-foreground">{ct("assignee")}</span>
          {days.map(day => <span key={day} role="columnheader" className={cn("px-1 py-1.5 text-center text-xs tabular-nums", day === today ? "font-semibold text-destructive" : "text-muted-foreground")}>{dayLabel(day, { day: "numeric" })}</span>)}
        </div>
        {workload.map(row => <div key={`${row.assignee.kind}:${row.assignee.id}`} role="row" data-assignee={`${row.assignee.kind}:${row.assignee.id}`} className="contents">
          <span role="rowheader" className="sticky left-0 z-10 flex min-w-0 flex-col gap-0.5 border-t bg-background px-2 py-1.5">
            <AssigneeChip assignee={row.assignee} />{!!row.unscheduled_count && <span className="text-xs text-muted-foreground">{ct("unscheduledCount", { count: row.unscheduled_count })}</span>}
          </span>
          {row.days.map(day => {
            const level = load(row, day.minutes);
            return <span key={day.date} role="cell" data-load={level} title={level === "over" ? ct("overloaded") : undefined} className={cn("flex items-center justify-center border-t px-1 py-1.5 tabular-nums", tone[level])}>{day.minutes ? hours(day.minutes) : "·"}</span>;
          })}
        </div>)}
      </div>
    </div>}
  </section>;
}
