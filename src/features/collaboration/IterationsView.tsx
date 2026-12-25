import { ArrowRightLeft, ChevronLeft, CopyPlus, Pencil, Plus } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { toast } from "sonner";
import { errorText } from "../../shared/api/api";
import { useAutoRefresh } from "../../shared/api/use-auto-refresh";
import { commonText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { collaborationApi, listAllWorkItems } from "./api";
import { BoardView } from "./BoardView";
import { dayLabel } from "./dates";
import { nextIteration } from "./IterationList";
import { planCopy, ProgressBar, workText, type PlanKind, type PlanValue } from "./PlanDialog";
import { KindIcon } from "./StatusBadge";
import { timeText } from "./WorkItemTime";
import { ct, currentIteration, type Iteration, type Milestone, type ViewProps, type WorkItem } from "./types";

type Burndown = Awaited<ReturnType<typeof collaborationApi.burndown>>;

const daysBetween = (from: string, to: string) => Math.round((Date.parse(`${to}T00:00:00Z`) - Date.parse(`${from}T00:00:00Z`)) / 86_400_000);

/** Remaining items per day against the ideal straight line. */
export function BurndownChart({ data }: { data: Burndown }) {
  const width = 320, height = 120, pad = 6;
  const days = data.days;
  const top = Math.max(1, data.total, ...days.map(d => d.remaining ?? 0));
  const x = (i: number) => pad + (days.length <= 1 ? 0 : (i * (width - 2 * pad)) / (days.length - 1));
  const y = (v: number) => height - pad - (v * (height - 2 * pad)) / top;
  const ideal = days.map((d, i) => `${x(i)},${y(d.ideal)}`).join(" ");
  const actual = days.flatMap((d, i) => d.remaining === null ? [] : [`${x(i)},${y(d.remaining)}`]).join(" ");
  const last = [...days].reverse().find(d => d.remaining !== null);
  const todayIndex = days.findIndex(d => d.day === data.today);
  return <figure className="min-w-0" data-burndown>
    <figcaption className="mb-1 flex flex-wrap items-center gap-x-3 text-xs text-muted-foreground">
      <span className="font-medium text-foreground">{ct("plan.burndown")}</span>
      <span className="inline-flex items-center gap-1"><span className="inline-block h-0.5 w-3 bg-primary" />{ct("plan.remaining")}{last ? ` ${last.remaining}` : ""}</span>
      <span className="inline-flex items-center gap-1"><span className="inline-block w-3 border-t border-dashed border-muted-foreground" />{ct("plan.ideal")}</span>
    </figcaption>
    <svg viewBox={`0 0 ${width} ${height}`} role="img" aria-label={`${ct("plan.burndown")}: ${ct("plan.remaining")} ${last?.remaining ?? data.total} / ${data.total}`} className="h-28 w-full overflow-visible">
      <line x1={pad} x2={width - pad} y1={height - pad} y2={height - pad} className="stroke-border" />
      {todayIndex >= 0 && <line x1={x(todayIndex)} x2={x(todayIndex)} y1={pad} y2={height - pad} className="stroke-primary/30" strokeDasharray="2 3" />}
      <polyline points={ideal} fill="none" className="stroke-muted-foreground" strokeWidth={1.5} strokeDasharray="4 4" />
      {actual && <polyline points={actual} fill="none" className="stroke-primary" strokeWidth={2} strokeLinejoin="round" />}
      {days.map((d, i) => d.remaining === null ? null : <circle key={d.day} cx={x(i)} cy={y(d.remaining)} r={2.5} className="fill-primary" />)}
    </svg>
    <div className="flex justify-between text-[11px] text-muted-foreground"><span>{days[0]?.day.slice(5)}</span><span>{days[days.length - 1]?.day.slice(5)}</span></div>
  </figure>;
}

/** Tasks and defects in no iteration, with a button to plan each into this one. */
function Pool({ workspace, iteration, refreshKey, canPlan, open, changed }: { workspace: string; iteration: Iteration; refreshKey: number; canPlan: boolean; open: (item: WorkItem) => void; changed: () => void }) {
  const [items, setItems] = useState<WorkItem[] | null>(null);
  const [error, setError] = useState("");
  const load = useCallback(async () => {
    try {
      const data = await listAllWorkItems(workspace, { kind: "task,defect", iteration_id: "0", sort: "-priority" });
      setItems(data.filter(item => !["done", "closed"].includes(item.status))); setError("");
    } catch (failure) { setError(errorText(failure)); }
  }, [workspace]);
  useEffect(() => { void load(); }, [load, refreshKey]);
  const add = async (item: WorkItem) => {
    try { await collaborationApi.update(workspace, item.id, { iteration_id: iteration.id }); changed(); }
    catch (failure) { setError(errorText(failure)); }
  };
  return <section aria-label={ct("plan.pool")} data-pool className="flex min-h-0 min-w-0 flex-col rounded-lg border">
    <header className="border-b px-3 py-2">
      <h2 className="text-sm font-semibold">{ct("plan.pool")} {items && <span className="font-normal text-muted-foreground">· {items.length}</span>}</h2>
      <p className="text-xs text-muted-foreground">{ct("plan.poolHelp")}</p>
    </header>
    {error && <InlineAlert className="m-2" action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert>}
    {!items ? <div className="h-16 animate-pulse bg-muted/40 motion-reduce:animate-none" /> : !items.length ? <p className="px-3 py-4 text-sm text-muted-foreground">{ct("plan.poolEmpty")}</p>
      : <ul className="max-h-[28rem] min-h-0 divide-y overflow-y-auto">{items.map(item => <li key={item.id} className="flex min-w-0 items-center gap-1 px-1">
        <button type="button" onClick={() => open(item)} className="flex min-h-11 min-w-0 flex-1 items-center gap-2 px-2 text-left text-sm hover:underline">
          <KindIcon kind={item.kind} className="size-4 shrink-0" /><span className="min-w-0 truncate">#{item.number} {item.title}</span>
          <span className="ml-auto shrink-0 text-xs text-muted-foreground">{ct(`priority.${item.priority}`)}</span>
        </button>
        {canPlan && <Button variant="ghost" size="icon" className="size-11 shrink-0 sm:size-8" aria-label={`${ct("plan.add")} · #${item.number}`} title={ct("plan.add")} onClick={() => void add(item)}><Plus className="size-4" /></Button>}
      </li>)}</ul>}
  </section>;
}

/**
 * One iteration opened from the iteration list: its dates and progress with a
 * burndown, a board of its tasks and defects, and the unplanned pool to plan
 * more into it.
 */
export function IterationsView({ iterations, milestones, selected, select, back, plan, ...props }: ViewProps & {
  iterations: Iteration[];
  milestones: Milestone[];
  /** `?iteration=`; "" picks the current one. */
  selected: string;
  select: (id: string) => void;
  /** Back to the iteration list. */
  back: () => void;
  plan: (kind: PlanKind, value: PlanValue) => void;
}) {
  const { workspace, permissions, today, refreshKey, changed } = props;
  const iteration = iterations.find(i => i.id === selected) ?? currentIteration(iterations, today);
  const [burn, setBurn] = useState<Burndown | null>(null);
  const [error, setError] = useState("");
  const [carrying, setCarrying] = useState<string | null>(null);
  const canPlan = permissions.has("collaboration.update");
  const loadBurn = useCallback(async () => {
    if (!iteration) return;
    try { setBurn(await collaborationApi.burndown(workspace, iteration.id)); setError(""); }
    catch (failure) { setError(errorText(failure)); }
  }, [workspace, iteration?.id]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { void loadBurn(); }, [loadBurn, refreshKey]);
  useAutoRefresh(60, loadBurn);

  const grouped = useMemo(() => {
    const names = new Map(milestones.map(m => [m.id, m.name]));
    const groups = new Map<string, Iteration[]>();
    for (const i of [...iterations].sort((a, b) => a.start_date.localeCompare(b.start_date))) {
      const key = names.has(i.milestone_id) ? i.milestone_id : "0";
      groups.set(key, [...(groups.get(key) ?? []), i]);
    }
    return [...groups.entries()].map(([id, list]) => ({ id, name: names.get(id) ?? ct("plan.none"), list }));
  }, [iterations, milestones]);

  const nextOf = (it: Iteration) => [...iterations].filter(i => i.id !== it.id && i.start_date >= it.start_date).sort((a, b) => a.start_date.localeCompare(b.start_date))[0];
  const carry = async () => {
    if (!iteration || carrying === null) return;
    try {
      const result = await collaborationApi.carryOver(workspace, iteration.id, carrying);
      toast.success(ct("plan.carried", { count: result.moved }));
      setCarrying(null); changed();
    } catch (failure) { setError(errorText(failure)); }
  };
  const newIteration = () => plan("iterations", nextIteration(iterations, milestones, today));

  if (!iterations.length) return <div className="flex flex-col items-start gap-3 rounded-lg border border-dashed p-6">
    <p className="text-sm text-muted-foreground">{ct("plan.noIterations")}</p>
    {permissions.has("collaboration.create") && <Button onClick={newIteration} className="min-h-11 sm:min-h-9"><Plus className="size-4" />{ct("plan.newIteration")}</Button>}
  </div>;
  if (!iteration) return null;

  const left = daysBetween(today, iteration.due_date);
  const timing = today < iteration.start_date ? ct("plan.notStarted", { date: dayLabel(iteration.start_date, { month: "short", day: "numeric" }) })
    : left < 0 ? ct("plan.ended") : ct("plan.daysLeft", { count: left + 1 });
  return <div className="flex min-w-0 flex-col gap-3 pb-4" data-iteration={iteration.id}>
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      <Button variant="ghost" size="sm" className="min-h-11 sm:min-h-8" onClick={back}><ChevronLeft className="size-4" />{ct("plan.allIterations")}</Button>
      <select aria-label={ct("plan.pick")} className="min-h-11 min-w-0 max-w-full flex-1 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:max-w-80 sm:text-sm" value={iteration.id} onChange={event => select(event.target.value)}>
        {grouped.map(group => <optgroup key={group.id} label={group.name}>
          {group.list.map(i => <option key={i.id} value={i.id}>{i.name} · {i.start_date.slice(5)}–{i.due_date.slice(5)}</option>)}
        </optgroup>)}
      </select>
      {canPlan && <Button variant="outline" size="sm" className="min-h-11 sm:min-h-8" onClick={() => plan("iterations", iteration)}><Pencil className="size-4" />{ct("plan.editIteration")}</Button>}
      {permissions.has("collaboration.create") && <Button variant="outline" size="sm" className="min-h-11 sm:min-h-8" onClick={() => plan("iterations", planCopy(iteration))}><CopyPlus className="size-4" />{commonText("common.clone")}</Button>}
      {canPlan && <Button variant="outline" size="sm" className="min-h-11 sm:min-h-8" onClick={() => setCarrying(carrying === null ? nextOf(iteration)?.id ?? "0" : null)}><ArrowRightLeft className="size-4" />{ct("plan.carry")}</Button>}
      {permissions.has("collaboration.create") && <Button size="sm" className="min-h-11 sm:ml-auto sm:min-h-8" onClick={newIteration}><Plus className="size-4" />{ct("plan.newIteration")}</Button>}
    </div>
    {carrying !== null && <div role="group" aria-label={ct("plan.carry")} className="flex min-w-0 flex-wrap items-center gap-2 rounded-md border bg-muted/30 px-3 py-2 text-sm">
      <label htmlFor="carry-to">{ct("plan.carryTo")}</label>
      <select id="carry-to" className="min-h-11 min-w-0 rounded-md border bg-background px-2 sm:min-h-8" value={carrying} onChange={event => setCarrying(event.target.value)}>
        <option value="0">{ct("plan.pool")}</option>
        {iterations.filter(i => i.id !== iteration.id).map(i => <option key={i.id} value={i.id}>{i.name}</option>)}
      </select>
      <Button size="sm" className="min-h-11 sm:min-h-8" onClick={() => void carry()}>{ct("editor.apply")}</Button>
      <Button size="sm" variant="ghost" className="min-h-11 sm:min-h-8" onClick={() => setCarrying(null)}>{commonText("common.cancel")}</Button>
    </div>}
    {error && <InlineAlert action={<RetryButton onClick={() => void loadBurn()} />}>{error}</InlineAlert>}
    <section aria-label={iteration.name} className="grid min-w-0 gap-4 rounded-lg border p-3 md:grid-cols-[minmax(0,1fr)_20rem]">
      <div className="flex min-w-0 flex-col gap-2">
        <div className="flex min-w-0 flex-wrap items-baseline gap-x-2">
          <h2 className="text-lg font-semibold break-words">{iteration.name}</h2>
          <span className="text-sm text-muted-foreground">{iteration.milestone_name ?? ct("plan.none")} · {dayLabel(iteration.start_date, { month: "short", day: "numeric" })} – {dayLabel(iteration.due_date, { month: "short", day: "numeric" })}</span>
          <span className="rounded-full border px-2 py-0.5 text-xs">{ct(`plan.status.${iteration.status}`)}</span>
          <span className="text-xs text-muted-foreground">{timing}</span>
        </div>
        <div className="flex items-center gap-3">
          <ProgressBar value={iteration.stats.progress} label={ct("plan.progress")} className="flex-1" />
          <span className="shrink-0 text-sm tabular-nums">{iteration.stats.progress}%</span>
        </div>
        <p className="text-xs text-muted-foreground" data-iteration-time>{workText(iteration.stats)}{timeText(iteration.stats) ? ` · ${timeText(iteration.stats)}` : ""}</p>
        {iteration.description.trim() && <p className="line-clamp-3 text-sm whitespace-pre-wrap text-muted-foreground">{iteration.description}</p>}
      </div>
      {burn && <BurndownChart data={burn} />}
    </section>
    <div className="grid min-w-0 gap-3 xl:grid-cols-[minmax(0,1fr)_18rem]">
      <div className="min-w-0"><BoardView {...props} filters={{ ...props.filters, iteration: iteration.id }} /></div>
      <Pool workspace={workspace} iteration={iteration} refreshKey={refreshKey} canPlan={canPlan} open={props.open} changed={changed} />
    </div>
  </div>;
}
