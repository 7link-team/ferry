import { Diamond, Plus } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { cn } from "cn";
import { errorText } from "../../shared/api/api";
import { useAutoRefresh } from "../../shared/api/use-auto-refresh";
import { Button } from "../../shared/ui/button";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { usePhone } from "../../shared/ui/use-phone";
import { collaborationApi } from "./api";
import { addDays, dayLabel } from "./dates";
import { ProgressBar, type PlanKind, type PlanValue } from "./PlanDialog";
import { KindIcon } from "./StatusBadge";
import { ct, type Iteration, type Roadmap, type RoadmapItem, type ViewProps } from "./types";

const dayNumber = (day: string) => Date.parse(`${day}T00:00:00Z`) / 86_400_000;

/** The span the time line shows: every dated milestone and iteration, and today. */
export function roadmapRange(map: Roadmap): { from: string; to: string } {
  const days = [map.today];
  for (const m of map.milestones) {
    if (m.start_date) days.push(m.start_date);
    if (m.due_date) days.push(m.due_date);
    for (const i of m.iterations) days.push(i.start_date, i.due_date);
  }
  for (const i of map.loose_iterations) days.push(i.start_date, i.due_date);
  const sorted = days.filter(Boolean).sort();
  const from = addDays(sorted[0]!, -7), to = addDays(sorted[sorted.length - 1]!, 14);
  return { from: `${from.slice(0, 8)}01`, to };
}

function months(from: string, to: string) {
  const out: string[] = [];
  const date = new Date(`${from.slice(0, 8)}01T00:00:00Z`);
  while (date.toISOString().slice(0, 10) <= to) { out.push(date.toISOString().slice(0, 10)); date.setUTCMonth(date.getUTCMonth() + 1); }
  return out;
}

function Deliverable({ item, open }: { item: RoadmapItem; open: (id: string) => void }) {
  return <button type="button" data-deliverable={item.id} onClick={() => open(item.id)} className={cn("inline-flex min-h-9 max-w-full items-center gap-1.5 rounded-md border bg-background px-2 text-left text-xs hover:bg-accent", item.overdue && "border-destructive/50")}>
    <KindIcon kind={item.kind} className="size-3.5 shrink-0" />
    <span className="min-w-0 truncate">#{item.number} {item.title}</span>
    {item.progress !== null && <span className="shrink-0 tabular-nums text-muted-foreground">{item.progress}%</span>}
  </button>;
}

/**
 * Milestones on a time line with their iterations as bars and the goals and
 * requirements due for each; what has no milestone yet is listed below with
 * a quick way to schedule it.
 */
export function RoadmapView({ workspace, permissions, refreshKey, changed, plan, showIteration, openItem }: Pick<ViewProps, "workspace" | "permissions" | "refreshKey" | "changed"> & {
  plan: (kind: PlanKind, value: PlanValue) => void;
  showIteration: (id: string) => void;
  openItem: (id: string) => void;
}) {
  const phone = usePhone();
  const [map, setMap] = useState<Roadmap | null>(null);
  const [error, setError] = useState("");
  const load = useCallback(async () => {
    try { setMap(await collaborationApi.roadmap(workspace)); setError(""); }
    catch (failure) { setError(errorText(failure)); }
  }, [workspace]);
  useEffect(() => { void load(); }, [load, refreshKey]);
  useAutoRefresh(60, load);
  const canCreate = permissions.has("collaboration.create");
  const canEdit = permissions.has("collaboration.update");

  const schedule = async (item: RoadmapItem, milestone: string) => {
    try { await collaborationApi.update(workspace, item.id, { milestone_id: milestone }); changed(); }
    catch (failure) { setError(errorText(failure)); }
  };

  if (!map) return error ? <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert> : <LoadingSkeleton />;
  const toolbar = <div className="flex flex-wrap items-center gap-2">
    {canCreate && <Button className="min-h-11 sm:min-h-9" onClick={() => plan("milestones", {})}><Plus className="size-4" />{ct("plan.newMilestone")}</Button>}
    {canCreate && map.milestones.length > 0 && <Button variant="outline" className="min-h-11 sm:min-h-9" onClick={() => plan("iterations", { milestone_id: map.milestones[map.milestones.length - 1]!.id })}><Plus className="size-4" />{ct("plan.newIteration")}</Button>}
  </div>;
  const empty = !map.milestones.length && !map.loose_iterations.length;

  const range = roadmapRange(map);
  const span = Math.max(1, dayNumber(range.to) - dayNumber(range.from));
  const at = (day: string) => `${((dayNumber(day) - dayNumber(range.from)) / span) * 100}%`;
  const width = (from: string, to: string) => `${Math.max(0.8, ((dayNumber(to) - dayNumber(from) + 1) / span) * 100)}%`;
  const iterationBar = (i: Iteration) => <button key={i.id} type="button" data-roadmap-iteration={i.id} onClick={() => showIteration(i.id)}
    title={`${i.name} · ${i.start_date} – ${i.due_date} · ${i.stats.progress}%`}
    className="absolute top-1 bottom-1 overflow-hidden rounded-md border border-primary/40 bg-primary/10 text-left text-xs hover:border-primary"
    style={{ left: at(i.start_date), width: width(i.start_date, i.due_date) }}>
    <span className="absolute inset-y-0 left-0 bg-primary/25" style={{ width: `${i.stats.progress}%` }} />
    <span className="relative block truncate px-1.5 leading-6">{i.name} · {i.stats.progress}%</span>
  </button>;

  const unscheduled = map.unscheduled.length > 0 && <section aria-label={ct("plan.unscheduled")} data-unscheduled className="rounded-lg border">
    <header className="border-b px-3 py-2"><h2 className="text-sm font-semibold">{ct("plan.unscheduled")} · {map.unscheduled.length}</h2><p className="text-xs text-muted-foreground">{ct("plan.unscheduledHelp")}</p></header>
    <ul className="divide-y">{map.unscheduled.map(item => <li key={item.id} className="flex min-w-0 flex-wrap items-center gap-2 px-3 py-1.5">
      <Deliverable item={item} open={openItem} />
      {canEdit && map.milestones.length > 0 && <select aria-label={`${ct("plan.scheduleTo")} · #${item.number}`} className="ml-auto min-h-11 min-w-0 rounded-md border bg-background px-2 text-sm sm:min-h-8" value="0" onChange={event => void schedule(item, event.target.value)}>
        <option value="0">{ct("plan.scheduleTo")}…</option>
        {map.milestones.filter(m => m.status !== "done" && m.status !== "cancelled").map(m => <option key={m.id} value={m.id}>{m.name}</option>)}
      </select>}
    </li>)}</ul>
  </section>;

  if (empty) return <div className="flex min-w-0 flex-col gap-3 pb-4">
    <div className="flex flex-col items-start gap-3 rounded-lg border border-dashed p-6"><p className="text-sm text-muted-foreground">{ct("plan.roadmapEmpty")}</p>{toolbar}</div>
    {unscheduled}
  </div>;

  const header = (m: Roadmap["milestones"][number]) => <div className="flex min-w-0 flex-col gap-1">
    <button type="button" onClick={() => plan("milestones", m)} className="flex min-w-0 items-center gap-1.5 text-left text-sm font-semibold hover:underline">
      <Diamond className={cn("size-3.5 shrink-0", m.status === "done" ? "fill-primary text-primary" : "text-primary")} /><span className="truncate">{m.name}</span>
    </button>
    <span className="text-xs text-muted-foreground">{ct(`plan.status.${m.status}`)}{m.due_date ? ` · ${dayLabel(m.due_date, { month: "short", day: "numeric" })}` : ""}</span>
  </div>;

  if (phone) return <div className="flex min-w-0 flex-col gap-3 pb-4">
    {toolbar}
    {error && <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert>}
    {map.milestones.map(m => <section key={m.id} data-roadmap-milestone={m.id} className="flex flex-col gap-2 rounded-lg border p-3">
      {header(m)}
      {m.iterations.map(i => <button key={i.id} type="button" onClick={() => showIteration(i.id)} className="flex min-h-11 flex-col gap-1 rounded-md border px-2 py-1.5 text-left">
        <span className="flex justify-between text-sm"><span className="truncate">{i.name}</span><span className="text-xs text-muted-foreground">{i.start_date.slice(5)}–{i.due_date.slice(5)}</span></span>
        <ProgressBar value={i.stats.progress} label={i.name} />
      </button>)}
      {m.items.length > 0 && <div className="flex flex-wrap gap-1.5">{m.items.map(item => <Deliverable key={item.id} item={item} open={openItem} />)}</div>}
    </section>)}
    {unscheduled}
  </div>;

  return <div className="flex min-w-0 flex-col gap-3 pb-4">
    {toolbar}
    {error && <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert>}
    <div className="min-w-0 overflow-x-auto rounded-lg border" data-roadmap>
      <div className="grid min-w-[56rem] grid-cols-[14rem_minmax(0,1fr)]">
        <div className="border-r border-b px-3 py-2 text-xs text-muted-foreground">{ct("plan.milestone")}</div>
        <div className="relative h-8 border-b">
          {months(range.from, range.to).map(month => <span key={month} className="absolute top-0 bottom-0 border-l pl-1 text-xs leading-8 text-muted-foreground" style={{ left: at(month) }}>{dayLabel(month, { year: "2-digit", month: "short" })}</span>)}
        </div>
        {map.milestones.map(m => <div key={m.id} className="contents" data-roadmap-milestone={m.id}>
          <div className="border-r border-b px-3 py-2">{header(m)}
            {m.items.length > 0 && <div className="mt-2 flex flex-col items-start gap-1">{m.items.map(item => <Deliverable key={item.id} item={item} open={openItem} />)}</div>}
          </div>
          <div className="relative border-b" style={{ minHeight: `${Math.max(2.5, m.iterations.length * 1.75 + 1)}rem` }}>
            <span aria-hidden className="absolute top-0 bottom-0 border-l border-primary" style={{ left: at(map.today) }} />
            {m.start_date && m.due_date && <span aria-hidden className="absolute top-0 bottom-0 bg-muted/50" style={{ left: at(m.start_date), width: width(m.start_date, m.due_date) }} />}
            {m.iterations.map((i, index) => <div key={i.id} className="absolute inset-x-0 h-7" style={{ top: `${0.5 + index * 1.75}rem` }}>{iterationBar(i)}</div>)}
            {m.due_date && <span title={`${m.name} · ${m.due_date}`} className="absolute top-1 -translate-x-1/2" style={{ left: at(m.due_date) }}><Diamond className={cn("size-4 text-primary", m.status === "done" && "fill-primary")} /></span>}
          </div>
        </div>)}
        {map.loose_iterations.length > 0 && <>
          <div className="border-r px-3 py-2 text-sm text-muted-foreground">{ct("plan.looseIterations")}</div>
          <div className="relative" style={{ minHeight: `${map.loose_iterations.length * 1.75 + 1}rem` }}>
            {map.loose_iterations.map((i, index) => <div key={i.id} className="absolute inset-x-0 h-7" style={{ top: `${0.5 + index * 1.75}rem` }}>{iterationBar(i)}</div>)}
          </div>
        </>}
      </div>
    </div>
    {unscheduled}
  </div>;
}

