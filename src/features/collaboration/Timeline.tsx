import { ChevronDown, ChevronRight } from "lucide-react";
import { useState, type CSSProperties, type ReactNode } from "react";
import { cn } from "cn";
import { dayLabel, dayRange } from "./dates";
import { KindIcon, statusBar } from "./StatusBadge";
import { blockedLabel, ct, statusLabel, type Overview, type WorkItem } from "./types";

/** Above this many rows the goals start collapsed (design §7). */
export const MAX_ROWS = 200;

interface Group { key: string; title: string; goal: WorkItem | null; items: WorkItem[] }

export function groupsOf(overview: Pick<Overview, "timeline" | "unscheduled">): Group[] {
  const groups: Group[] = overview.timeline.map(g => ({ key: g.goal?.id ?? "none", title: g.goal ? `#${g.goal.number} ${g.goal.title}` : ct("ungrouped"), goal: g.goal, items: g.items }));
  if (overview.unscheduled.length) groups.push({ key: "unscheduled", title: ct("unscheduled"), goal: null, items: overview.unscheduled });
  return groups;
}
const rowCount = (groups: Group[]) => groups.reduce((sum, g) => sum + 1 + g.items.length, 0);

/** First/last range column (0-based) a dated item covers, or null when it is outside the range. */
export function span(item: Pick<WorkItem, "start_date" | "due_date">, days: string[]): [number, number] | null {
  const start = item.start_date || item.due_date;
  const end = item.due_date || item.start_date;
  if (!start || !days.length || end < days[0]! || start > days[days.length - 1]!) return null;
  const first = Math.max(0, days.indexOf(start < days[0]! ? days[0]! : start));
  const last = days.indexOf(end > days[days.length - 1]! ? days[days.length - 1]! : end);
  return [first, last < 0 ? days.length - 1 : last];
}

function ItemTitle({ item, open }: { item: WorkItem; open: (item: WorkItem) => void }) {
  return <button type="button" onClick={() => open(item)} title={item.title} className="flex w-full min-w-0 items-center gap-1.5 text-left text-sm hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
    <KindIcon kind={item.kind} className="size-3.5 shrink-0" />
    <span className="shrink-0 tabular-nums text-xs text-muted-foreground">#{item.number}</span>
    <span className={cn("min-w-0 truncate", item.overdue && "text-destructive")}>{item.title}</span>
  </button>;
}

/** Self-drawn Gantt: a sticky title column and one CSS grid column per day. */
export function Timeline({ overview, today, open }: { overview: Overview; today: string; open: (item: WorkItem) => void }) {
  const groups = groupsOf(overview);
  const tooMany = rowCount(groups) > MAX_ROWS;
  const [toggled, setToggled] = useState<Set<string>>(new Set());
  const collapsed = (key: string) => tooMany !== toggled.has(key);
  const toggle = (key: string) => setToggled(current => { const next = new Set(current); if (next.has(key)) next.delete(key); else next.add(key); return next; });
  const days = dayRange(overview.from, overview.to);
  const todayIndex = days.indexOf(today);

  const rows: ReactNode[] = [];
  let row = 2; // Row 1 is the day header.
  const cell = (r: number, column: string, extra: CSSProperties = {}): CSSProperties => ({ gridRow: r, gridColumn: column, ...extra });
  for (const group of groups) {
    const shut = collapsed(group.key);
    const blocked = group.items.filter(i => i.blocked).length;
    rows.push(<div key={`g-${group.key}`} data-group={group.key} style={cell(row, "1")} className="sticky left-0 z-10 flex min-w-0 items-center gap-1 border-t bg-muted px-2 py-1.5">
      <button type="button" aria-expanded={!shut} aria-label={shut ? ct("expand") : ct("collapse")} onClick={() => toggle(group.key)} className="inline-flex size-7 shrink-0 items-center justify-center rounded hover:bg-accent">
        {shut ? <ChevronRight className="size-4" /> : <ChevronDown className="size-4" />}
      </button>
      {group.goal ? <button type="button" onClick={() => open(group.goal!)} title={group.title} className="min-w-0 truncate text-left text-sm font-semibold hover:underline">{group.title}</button> : <span className="min-w-0 truncate text-sm font-semibold">{group.title}</span>}
      <span className="ml-auto shrink-0 text-xs text-muted-foreground tabular-nums">{group.goal?.progress != null ? `${group.goal.progress}%` : ct("items", { count: group.items.length })}{blocked ? ` · ${ct("blockedCount", { count: blocked })}` : ""}</span>
    </div>);
    rows.push(<div key={`gb-${group.key}`} aria-hidden style={cell(row, "2 / -1")} className="border-t bg-muted/60" />);
    row += 1;
    if (shut) continue;
    for (const item of group.items) {
      rows.push(<div key={`t-${item.id}`} style={cell(row, "1")} className="sticky left-0 z-10 flex min-w-0 items-center border-t bg-background px-2 py-1 pl-9"><ItemTitle item={item} open={open} /></div>);
      const covered = group.key === "unscheduled" ? null : span(item, days);
      const tip = [statusLabel(item), item.blocked ? blockedLabel(item.blocked) : ""].filter(Boolean).join(" · ");
      if (covered) rows.push(<button key={`b-${item.id}`} type="button" data-bar={item.id} data-span={`${covered[0]}-${covered[1]}`} title={tip} aria-label={`#${item.number} ${tip}`} onClick={() => open(item)}
        style={cell(row, `${covered[0] + 2} / ${covered[1] + 3}`)}
        className={cn("my-1.5 min-h-5 rounded-sm border-t", statusBar[item.status], item.blocked && "ring-2 ring-destructive ring-offset-1 ring-offset-background")} />);
      else rows.push(<div key={`b-${item.id}`} aria-hidden style={cell(row, "2 / -1")} className="border-t" />);
      row += 1;
    }
  }

  return <section aria-label={ct("timeline")} className="flex min-w-0 flex-col gap-2">
    <h2 className="text-sm font-semibold">{ct("timeline")}</h2>
    {tooMany && <p role="status" className="rounded-md border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-sm">{ct("tooMany")}</p>}
    <div className="min-w-0 overflow-x-auto rounded-lg border">
      <div className="relative grid" style={{ gridTemplateColumns: `minmax(12rem, 16rem) repeat(${days.length}, minmax(2.25rem, 1fr))`, gridTemplateRows: `repeat(${row - 1}, minmax(2.25rem, auto))`, minWidth: `calc(14rem + ${days.length * 2.25}rem)` }}>
        <div style={cell(1, "1")} className="sticky left-0 z-20 bg-background px-2 py-1.5 text-xs text-muted-foreground">{dayLabel(overview.from)} – {dayLabel(overview.to)}</div>
        {days.map((day, index) => <div key={day} style={cell(1, String(index + 2))} className={cn("px-0.5 py-1.5 text-center text-xs tabular-nums", day === today ? "font-semibold text-destructive" : "text-muted-foreground")}>{dayLabel(day, { day: "numeric" })}</div>)}
        {rows}
        {todayIndex >= 0 && <div data-today={todayIndex} aria-label={ct("today")} title={ct("today")} style={cell(1, String(todayIndex + 2), { gridRow: `1 / ${row}` })} className="pointer-events-none z-0 mx-auto w-0.5 bg-destructive/70" />}
      </div>
    </div>
  </section>;
}

/** Phone: one card per goal (progress, due, blocked count) that expands to its items. */
export function GoalCards({ overview, open }: { overview: Overview; open: (item: WorkItem) => void }) {
  const [opened, setOpened] = useState("");
  return <section aria-label={ct("timeline")} className="flex min-w-0 flex-col gap-2">
    <h2 className="text-sm font-semibold">{ct("timeline")}</h2>
    {groupsOf(overview).map(group => {
      const blocked = group.items.filter(i => i.blocked).length;
      const shown = opened === group.key;
      return <article key={group.key} data-goal-card={group.key} className="min-w-0 rounded-lg border bg-card p-3">
        <button type="button" aria-expanded={shown} onClick={() => setOpened(shown ? "" : group.key)} className="flex w-full min-w-0 flex-col gap-1.5 text-left">
          <span className="flex min-w-0 items-center gap-2"><span className="min-w-0 flex-1 truncate font-medium" title={group.title}>{group.title}</span>{shown ? <ChevronDown className="size-4 shrink-0" /> : <ChevronRight className="size-4 shrink-0" />}</span>
          {group.goal?.progress != null && <span className="h-1.5 w-full overflow-hidden rounded-full bg-muted"><span className="block h-full bg-primary" style={{ width: `${group.goal.progress}%` }} /></span>}
          <span className="flex flex-wrap gap-x-3 gap-y-1 text-xs text-muted-foreground">
            {group.goal?.progress != null && <span>{ct("progress")} {group.goal.progress}%</span>}
            {group.goal && <span className={cn(group.goal.overdue && "text-destructive")}>{group.goal.due_date ? `${ct("due")} ${dayLabel(group.goal.due_date)}` : ct("noDue")}</span>}
            <span>{ct("items", { count: group.items.length })}</span>
            {!!blocked && <span className="font-medium text-destructive">{ct("blockedCount", { count: blocked })}</span>}
          </span>
        </button>
        {shown && <ul className="mt-2 flex min-w-0 flex-col gap-1 border-t pt-2">
          {group.items.map(item => <li key={item.id} className="flex min-h-11 min-w-0 items-center gap-2">
            <span className={cn("size-2 shrink-0 rounded-full", statusBar[item.status], item.blocked && "ring-2 ring-destructive")} title={statusLabel(item)} />
            <ItemTitle item={item} open={open} />
          </li>)}
        </ul>}
      </article>;
    })}
  </section>;
}
