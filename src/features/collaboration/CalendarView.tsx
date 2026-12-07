import { ChevronLeft, ChevronRight, Plus } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { cn } from "cn";
import { errorText } from "../../shared/api/api";
import { useAutoRefresh } from "../../shared/api/use-auto-refresh";
import { Button } from "../../shared/ui/button";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { usePhone } from "../../shared/ui/use-phone";
import { collaborationApi } from "./api";
import { addDays, dayLabel, dayRange, monthRange, weekday } from "./dates";
import { KindIcon, statusBar } from "./StatusBadge";
import { ct, listConditions, statusLabel, type ViewProps, type WorkItem } from "./types";

/** Items shown per day before "+N" (design §7). */
const PER_DAY = 3;

function Entry({ item, open }: { item: WorkItem; open: (item: WorkItem) => void }) {
  return <button type="button" data-item={item.id} onClick={() => open(item)} title={`#${item.number} ${item.title} · ${statusLabel(item)}`}
    className={cn("flex min-h-7 w-full min-w-0 items-center gap-1 rounded px-1 text-left text-xs hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring", item.overdue && "text-destructive", item.status === "closed" && "line-through opacity-60")}>
    <span className={cn("size-1.5 shrink-0 rounded-full", statusBar[item.status], item.blocked && "ring-2 ring-destructive")} />
    <KindIcon kind={item.kind} className="size-3 shrink-0" />
    <span className="min-w-0 truncate">{item.title}</span>
  </button>;
}

/** Month view by due date; a list grouped by day on phones. */
export function CalendarView({ workspace, filters, range, today, refreshKey, open, create }: ViewProps) {
  const phone = usePhone();
  const [month, setMonth] = useState(() => monthRange(range.from).from);
  useEffect(() => setMonth(monthRange(range.from).from), [range.from]);
  const [items, setItems] = useState<WorkItem[] | null>(null);
  const [error, setError] = useState("");
  const [expanded, setExpanded] = useState("");
  const bounds = monthRange(month);

  const load = useCallback(async () => {
    try {
      const data = await collaborationApi.list(workspace, { ...listConditions(filters), due_from: bounds.from, due_to: bounds.to, sort: "due_date", page_size: "200" });
      setItems(data.items); setError("");
    } catch (failure) { setError(errorText(failure)); }
  }, [workspace, bounds.from, bounds.to, filters.goal, filters.assignee, filters.kind, filters.priority]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { void load(); }, [load, refreshKey]);
  useAutoRefresh(30, load);

  const byDay = new Map<string, WorkItem[]>();
  for (const item of items ?? []) if (item.due_date) byDay.set(item.due_date, [...(byDay.get(item.due_date) ?? []), item]);
  const shift = (months: number) => { const date = new Date(`${month}T00:00:00Z`); date.setUTCMonth(date.getUTCMonth() + months); setMonth(date.toISOString().slice(0, 10)); setExpanded(""); };

  const header = <div className="flex min-w-0 items-center gap-2">
    <Button variant="outline" size="icon" className="size-11 sm:size-9" aria-label={ct("month.previous")} onClick={() => shift(-1)}><ChevronLeft className="size-4" /></Button>
    <h2 className="min-w-0 flex-1 truncate text-center text-base font-semibold sm:flex-none sm:text-left">{dayLabel(month, { year: "numeric", month: "long" })}</h2>
    <Button variant="outline" size="icon" className="size-11 sm:size-9" aria-label={ct("month.next")} onClick={() => shift(1)}><ChevronRight className="size-4" /></Button>
    {month !== monthRange(today).from && <Button variant="ghost" className="min-h-11 sm:min-h-9" onClick={() => { setMonth(monthRange(today).from); setExpanded(""); }}>{ct("month.current")}</Button>}
  </div>;

  if (!items) return <div className="flex min-w-0 flex-col gap-3">{header}{error ? <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert> : <LoadingSkeleton />}</div>;

  if (phone) {
    const days = [...byDay.keys()].sort();
    return <div className="flex min-w-0 flex-col gap-3">
      {header}
      {error && <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert>}
      {!days.length && <p className="rounded-lg border border-dashed p-6 text-center text-sm text-muted-foreground">{ct("empty")}</p>}
      {days.map(day => <section key={day} data-day-group={day} aria-label={day} className="min-w-0 rounded-lg border">
        <h3 className={cn("border-b px-3 py-2 text-sm font-medium", day === today && "text-primary")}>{dayLabel(day, { month: "short", day: "numeric", weekday: "short" })}{day === today && ` · ${ct("today")}`}</h3>
        <ul className="flex min-w-0 flex-col p-1">{byDay.get(day)!.map(item => <li key={item.id} className="min-w-0 [&>button]:min-h-11 [&>button]:text-sm"><Entry item={item} open={open} /></li>)}</ul>
      </section>)}
    </div>;
  }

  const first = addDays(bounds.from, -weekday(bounds.from));
  const last = addDays(bounds.to, 6 - weekday(bounds.to));
  const cells = dayRange(first, last);
  return <div className="flex min-w-0 flex-col gap-3">
    {header}
    {error && <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert>}
    <div className="min-w-0 overflow-x-auto rounded-lg border">
      <div className="grid min-w-[42rem] grid-cols-7">
        {cells.slice(0, 7).map(day => <div key={`h-${day}`} className="border-b px-2 py-1.5 text-center text-xs text-muted-foreground">{dayLabel(day, { weekday: "short" })}</div>)}
        {cells.map(day => {
          const list = byDay.get(day) ?? [];
          const all = expanded === day;
          const outside = day < bounds.from || day > bounds.to;
          return <div key={day} data-day={day} aria-current={day === today ? "date" : undefined}
            className={cn("group flex min-h-28 min-w-0 flex-col gap-0.5 border-b border-r p-1 [&:nth-child(7n)]:border-r-0", outside && "bg-muted/40 text-muted-foreground")}>
            <span className="flex items-center justify-end gap-1 px-1 text-xs">{create && <button type="button" aria-label={ct("calendar.add", { date: day })} title={ct("calendar.add", { date: day })} onClick={() => create("task", day)} className="mr-auto flex size-6 items-center justify-center rounded text-muted-foreground opacity-0 group-hover:opacity-100 hover:bg-accent hover:text-foreground focus-visible:opacity-100"><Plus className="size-3.5" /></button>}{day === today && <span className="text-primary">{ct("today")}</span>}<span className={cn("tabular-nums", day === today && "rounded-full bg-primary px-1.5 font-semibold text-primary-foreground")}>{Number(day.slice(8))}</span></span>
            {(all ? list : list.slice(0, PER_DAY)).map(item => <Entry key={item.id} item={item} open={open} />)}
            {list.length > PER_DAY && <button type="button" aria-expanded={all} onClick={() => setExpanded(all ? "" : day)} className="min-h-6 self-start rounded px-1 text-xs font-medium text-primary hover:bg-accent">{all ? ct("collapse") : ct("more", { count: list.length - PER_DAY })}</button>}
          </div>;
        })}
      </div>
    </div>
  </div>;
}
