import { Bot, ExternalLink } from "lucide-react";
import { useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import { cn } from "cn";
import { errorText } from "../../shared/api/api";
import { useQueryValue } from "../../shared/routing/url-state";
import { Button } from "../../shared/ui/button";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { collaborationApi } from "./api";
import { AgentWritingPopover } from "./AgentWritingPopover";
import { AssigneePicker } from "./AssigneePicker";
import { Standup } from "./Assist";
import { addDays, daysBetween } from "./dates";
import { BurndownChart } from "./IterationsView";
import { interpretBrief, reportsApi, type CycleKind, type FlowDay, type IterationReport, type Report, type ReportItem, type SprintPart, type VelocityRow } from "./reports-api";
import { KindIcon } from "./StatusBadge";
import { ct, currentIteration, type Assignee, type Iteration, type Status } from "./types";

const PERIODS = ["7", "14", "30", "90"] as const;
const MAX_DAYS = 92;
const selectClass = "min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm";
/** Bottom to top in the cumulative flow: finished work settles at the bottom. */
const FLOW_ORDER: Status[] = ["closed", "done", "review", "in_progress", "todo"];
const flowFill: Record<Status, string> = {
  todo: "fill-muted-foreground/30",
  in_progress: "fill-primary/70",
  review: "fill-amber-500/70",
  done: "fill-emerald-500/70",
  closed: "fill-muted-foreground/15",
};
const flowSwatch: Record<Status, string> = {
  todo: "bg-muted-foreground/30",
  in_progress: "bg-primary/70",
  review: "bg-amber-500/70",
  done: "bg-emerald-500/70",
  closed: "bg-muted-foreground/15",
};
const days = (hours: number | null) => hours === null ? "–" : (hours / 24).toFixed(1);

function Card({ title, help, children, className, marker }: { title: string; help?: string | undefined; children: ReactNode; className?: string; /** A `data-` attribute naming the card. */ marker?: string }) {
  return <section aria-label={title} className={cn("flex min-w-0 flex-col gap-2 rounded-lg border bg-card p-3", className)} {...(marker ? { [`data-${marker}`]: "" } : {})}>
    <header className="min-w-0">
      <h2 className="text-sm font-semibold">{title}</h2>
      {help && <p className="text-xs text-muted-foreground">{help}</p>}
    </header>
    {children}
  </section>;
}

function Tile({ label, value, hint }: { label: string; value: string; hint?: string }) {
  return <div className="flex min-h-16 min-w-0 flex-col justify-center gap-0.5 rounded-lg border bg-card px-3 py-2">
    <span className="min-w-0 truncate text-xs text-muted-foreground">{label}</span>
    <span className="text-2xl font-semibold tabular-nums">{value}</span>
    {hint && <span className="min-w-0 truncate text-xs text-muted-foreground">{hint}</span>}
  </div>;
}

/** Items planned (committed + added) against completed, per finished iteration. */
export function VelocityChart({ rows }: { rows: VelocityRow[] }) {
  if (!rows.length) return <p className="text-sm text-muted-foreground">{ct("report.noVelocity")}</p>;
  const width = 320, height = 120, pad = 6;
  const top = Math.max(1, ...rows.map(r => Math.max(r.committed + r.added, r.completed)));
  const slot = (width - 2 * pad) / rows.length;
  const bar = Math.min(18, slot / 3);
  const y = (v: number) => height - pad - (v * (height - 2 * pad)) / top;
  const average = rows.reduce((sum, r) => sum + r.completed, 0) / rows.length;
  return <figure className="min-w-0" data-velocity>
    <figcaption className="mb-1 flex flex-wrap items-center gap-x-3 text-xs text-muted-foreground">
      <span className="inline-flex items-center gap-1"><span className="inline-block size-2.5 rounded-sm bg-muted-foreground/30" />{ct("report.planned")}</span>
      <span className="inline-flex items-center gap-1"><span className="inline-block size-2.5 rounded-sm bg-primary" />{ct("report.completed")}</span>
      <span className="inline-flex items-center gap-1"><span className="inline-block w-3 border-t border-dashed border-muted-foreground" />{ct("report.average")} {average.toFixed(1)}</span>
    </figcaption>
    <svg viewBox={`0 0 ${width} ${height}`} role="img" aria-label={`${ct("report.velocity")}: ${rows.map(r => `${r.name} ${r.completed}/${r.committed + r.added}`).join(", ")}`} className="h-32 w-full">
      <line x1={pad} x2={width - pad} y1={height - pad} y2={height - pad} className="stroke-border" />
      {rows.map((r, i) => {
        const center = pad + slot * (i + 0.5);
        return <g key={r.id}>
          <rect x={center - bar - 1} y={y(r.committed + r.added)} width={bar} height={height - pad - y(r.committed + r.added)} className="fill-muted-foreground/30" rx={2} />
          <rect x={center + 1} y={y(r.completed)} width={bar} height={height - pad - y(r.completed)} className="fill-primary" rx={2} />
        </g>;
      })}
      <line x1={pad} x2={width - pad} y1={y(average)} y2={y(average)} className="stroke-muted-foreground" strokeDasharray="4 4" />
    </svg>
    <ul className="mt-1 grid min-w-0 gap-1 text-xs sm:grid-cols-2">
      {rows.map(r => <li key={r.id} data-velocity-row className="flex min-w-0 items-baseline gap-2">
        <span className="min-w-0 flex-1 truncate font-medium">{r.name}</span>
        <span className="shrink-0 tabular-nums">{r.completed}/{r.committed + r.added}</span>
        <span className="shrink-0 text-muted-foreground">{ct("report.velocityDetail", { added: r.added, carried: r.carried_over })}</span>
      </li>)}
    </ul>
  </figure>;
}

/** Items per status at the end of each day, stacked. */
export function FlowChart({ days: rows }: { days: FlowDay[] }) {
  const width = 320, height = 140, pad = 6;
  const top = Math.max(1, ...rows.map(d => FLOW_ORDER.reduce((sum, s) => sum + d[s], 0)));
  const x = (i: number) => pad + (rows.length <= 1 ? 0 : (i * (width - 2 * pad)) / (rows.length - 1));
  const y = (v: number) => height - pad - (v * (height - 2 * pad)) / top;
  const layers = FLOW_ORDER.map((status, layer) => {
    const below = (d: FlowDay) => FLOW_ORDER.slice(0, layer).reduce((sum, s) => sum + d[s], 0);
    const upper = rows.map((d, i) => `${x(i)},${y(below(d) + d[status])}`);
    const lower = rows.map((d, i) => `${x(i)},${y(below(d))}`).reverse();
    return { status, points: [...upper, ...lower].join(" ") };
  });
  const last = rows[rows.length - 1];
  return <figure className="min-w-0" data-flow>
    <figcaption className="mb-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground">
      {[...FLOW_ORDER].reverse().map(s => <span key={s} className="inline-flex items-center gap-1"><span className={cn("inline-block size-2.5 rounded-sm", flowSwatch[s])} />{ct(`status.${s}`)}{last ? ` ${last[s]}` : ""}</span>)}
    </figcaption>
    <svg viewBox={`0 0 ${width} ${height}`} role="img" aria-label={`${ct("report.flow")}: ${last ? FLOW_ORDER.map(s => `${ct(`status.${s}`)} ${last[s]}`).join(", ") : ""}`} className="h-36 w-full">
      {rows.length > 1 && layers.map(l => <polygon key={l.status} points={l.points} className={flowFill[l.status]} />)}
      <line x1={pad} x2={width - pad} y1={height - pad} y2={height - pad} className="stroke-border" />
    </svg>
    <div className="flex justify-between text-[11px] text-muted-foreground"><span>{rows[0]?.day.slice(5)}</span><span>{last?.day.slice(5)}</span></div>
  </figure>;
}

/** Median and 85th percentile, then how many items took how long. */
export function CycleChart({ data, buckets }: { data: CycleKind; buckets: number[] }) {
  const labels = [...buckets.map((limit, i) => `${i ? buckets[i - 1] : 0}–${limit}`), `${buckets[buckets.length - 1]}+`];
  const top = Math.max(1, ...data.cycle.buckets, ...data.lead.buckets);
  const row = (name: string, counts: number[], tone: string) => <div className="grid min-w-0 grid-cols-[4.5rem_minmax(0,1fr)] items-end gap-2">
    <span className="text-xs text-muted-foreground">{name}</span>
    <div className="flex h-16 min-w-0 items-end gap-1">
      {counts.map((count, i) => <div key={i} className="flex min-w-0 flex-1 flex-col items-center justify-end gap-0.5" title={`${labels[i]} ${ct("report.dayUnit")}: ${count}`}>
        <span className="text-[10px] tabular-nums text-muted-foreground">{count || ""}</span>
        <div className={cn("w-full rounded-sm", tone)} style={{ height: `${(count / top) * 3}rem` }} />
      </div>)}
    </div>
  </div>;
  return <div className="flex min-w-0 flex-col gap-3" data-cycle>
    <div className="grid min-w-0 grid-cols-2 gap-2 sm:grid-cols-4">
      <Tile label={ct("report.cycleMedian")} value={days(data.cycle.median_hours)} hint={ct("report.dayUnit")} />
      <Tile label={ct("report.cycleP85")} value={days(data.cycle.p85_hours)} hint={ct("report.dayUnit")} />
      <Tile label={ct("report.leadMedian")} value={days(data.lead.median_hours)} hint={ct("report.dayUnit")} />
      <Tile label={ct("report.leadP85")} value={days(data.lead.p85_hours)} hint={ct("report.dayUnit")} />
    </div>
    {row(ct("report.cycle"), data.cycle.buckets, "bg-primary")}
    {row(ct("report.lead"), data.lead.buckets, "bg-muted-foreground/40")}
    <div className="grid min-w-0 grid-cols-[4.5rem_minmax(0,1fr)] gap-2"><span className="text-[10px] text-muted-foreground">{ct("report.dayUnit")}</span>
      <div className="flex min-w-0 gap-1">{labels.map(l => <span key={l} className="min-w-0 flex-1 truncate text-center text-[10px] text-muted-foreground">{l}</span>)}</div>
    </div>
  </div>;
}

const PARTS: SprintPart[] = ["committed", "added", "completed", "carried_over", "removed", "defects_found"];

function ItemList({ items, openItem }: { items: ReportItem[]; openItem: (id: string) => void }) {
  if (!items.length) return <p className="px-2 py-1 text-xs text-muted-foreground">{ct("report.none")}</p>;
  return <ul className="divide-y">{items.map(item => <li key={item.id}>
    <button type="button" onClick={() => openItem(item.id)} className="flex min-h-11 w-full min-w-0 items-center gap-2 px-2 text-left text-sm hover:underline sm:min-h-8">
      <KindIcon kind={item.kind} className="size-4 shrink-0" /><span className="min-w-0 truncate">#{item.number} {item.title}</span>
      <span className="ml-auto shrink-0 text-xs text-muted-foreground">{ct(`status.${item.status}`)}</span>
    </button>
  </li>)}</ul>;
}

function IterationSection({ workspace, iterations, today, openItem, onLoaded }: { workspace: string; iterations: Iteration[]; today: string; openItem: (id: string) => void; onLoaded: (report: IterationReport | null) => void }) {
  const [picked, setPicked] = useQueryValue("iteration", "");
  const fallback = currentIteration(iterations, today) ?? [...iterations].sort((a, b) => b.due_date.localeCompare(a.due_date))[0];
  const id = iterations.some(i => i.id === picked) ? picked : fallback?.id ?? "";
  const [data, setData] = useState<IterationReport | null>(null);
  const [error, setError] = useState("");
  const load = useCallback(async () => {
    if (!id) { setData(null); onLoaded(null); return; }
    try { const next = await reportsApi.iteration(workspace, id); setData(next); onLoaded(next); setError(""); }
    catch (failure) { setError(errorText(failure)); }
  }, [workspace, id, onLoaded]);
  useEffect(() => { void load(); }, [load]);
  return <Card title={ct("report.iteration")} help={ct("report.iterationHelp")} marker="iteration-report">
    {!iterations.length ? <p className="text-sm text-muted-foreground">{ct("plan.noIterations")}</p> : <>
      <select aria-label={ct("plan.pick")} className={cn(selectClass, "sm:max-w-80")} value={id} onChange={event => setPicked(event.target.value)}>
        {[...iterations].sort((a, b) => b.start_date.localeCompare(a.start_date)).map(i => <option key={i.id} value={i.id}>{i.name} · {i.start_date.slice(5)}–{i.due_date.slice(5)}</option>)}
      </select>
      {error && <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert>}
      {data && <>
        <p data-iteration-summary className="text-sm whitespace-pre-line">{data.summary}</p>
        <div className="grid min-w-0 grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-6">
          <Tile label={ct("report.completion")} value={`${data.completion_percent}%`} hint={`${data.counts.completed}/${data.counts.planned}`} />
          {(["committed", "added", "carried_over", "removed", "defects_found"] as const).map(part => <Tile key={part} label={ct(`report.part.${part}`)} value={String(data.counts[part])} />)}
        </div>
        <div className="grid min-w-0 gap-3 md:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]">
          <BurndownChart data={data.burndown} />
          <div className="flex min-w-0 flex-col gap-1">
            {PARTS.map(part => <details key={part} className="min-w-0 rounded-md border" data-part={part}>
              <summary className="flex min-h-11 cursor-pointer items-center gap-2 px-2 text-sm sm:min-h-8">{ct(`report.part.${part}`)}<span className="ml-auto tabular-nums text-muted-foreground">{data.counts[part]}</span></summary>
              <ItemList items={data.items[part]} openItem={openItem} />
            </details>)}
          </div>
        </div>
        {data.logged_minutes > 0 && <p className="text-xs text-muted-foreground">{ct("report.loggedHint", { hours: (data.logged_minutes / 60).toFixed(1) })}</p>}
      </>}
    </>}
  </Card>;
}

/** Hands the numbers to an Agent as a task and starts it in a conversation. */
function Interpret({ workspace, report, iteration, assignees, conversationHref, openItem }: { workspace: string; report: Report; iteration: IterationReport | null; assignees: Assignee[]; conversationHref: (id: string) => string; openItem: (id: string) => void }) {
  const agents = useMemo(() => assignees.filter(a => a.kind === "agent"), [assignees]);
  const [agent, setAgent] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [handed, setHanded] = useState<{ id: string; number: number; conversation: string } | null>(null);
  const go = async () => {
    const [, agentId] = agent.split(":");
    if (!agentId) return;
    setBusy(true); setError("");
    let created: { id: string; number: number } | null = null;
    try {
      const item = await collaborationApi.create(workspace, {
        kind: "task",
        title: ct("report.interpretTitle", { from: report.from, to: report.to }),
        description: interpretBrief(ct("report.interpretBrief"), report, iteration),
        assignee_kind: "agent",
        assignee_id: agentId,
      });
      created = { id: item.id, number: item.number };
      const started = await collaborationApi.execute(workspace, item.id);
      setHanded({ ...created, conversation: started.conversation_id });
    } catch (failure) {
      setError(errorText(failure));
      if (created) setHanded({ ...created, conversation: "" });
    } finally { setBusy(false); }
  };
  return <AgentWritingPopover label={ct("report.interpret")}><div className="flex min-w-0 flex-col gap-3" data-interpret>
    <p className="text-sm text-muted-foreground">{ct("report.interpretHelp")}</p>
    {!agents.length ? <p className="text-sm text-muted-foreground">{ct("report.noAgents")}</p> : <div className="flex min-w-0 flex-col gap-2">
      <div className="min-w-0"><AssigneePicker id="report-agent" label={ct("report.pickAgent")} placeholder={ct("report.pickAgent")} value={agent} options={agents} onChange={setAgent} /></div>
      <Button type="button" className="min-h-11 sm:min-h-9" disabled={!agent || busy} onClick={() => void go()}><Bot className="size-4" />{ct("report.interpretGo")}</Button>
    </div>}
    {error && <InlineAlert>{error}</InlineAlert>}
    {handed && <p role="status" className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-sm">
      <span>{ct("report.handed", { number: handed.number })}</span>
      {handed.conversation && handed.conversation !== "0" && <a href={conversationHref(handed.conversation)} className="inline-flex min-h-11 items-center gap-1 text-primary underline-offset-2 hover:underline sm:min-h-8"><ExternalLink className="size-3.5" />{ct("report.openConversation")}</a>}
      <button type="button" onClick={() => openItem(handed.id)} className="min-h-11 text-primary underline-offset-2 hover:underline sm:min-h-8">{ct("report.openItem")}</button>
    </p>}
  </div></AgentWritingPopover>;
}

/**
 * Reports over tasks and defects, counted by items (hours only for
 * reference): a plain reading, velocity, cumulative flow, cycle/lead time and
 * one iteration's report; an Agent can write the analysis and weekly report.
 */
export function ReportsView({ workspace, permissions, today, iterations, assignees, conversationHref, openItem }: {
  workspace: string;
  permissions: Set<string>;
  today: string;
  iterations: Iteration[];
  assignees: Assignee[];
  conversationHref: (id: string) => string;
  openItem: (id: string) => void;
}) {
  const [period, setPeriod] = useQueryValue("period", "30");
  const [from, setFrom] = useQueryValue("from", "");
  const [to, setTo] = useQueryValue("to", "");
  const [kind, setKind] = useQueryValue("kind", "");
  const custom = period === "custom";
  const valid = !custom || (!!from && !!to && from <= to && daysBetween(from, to) < MAX_DAYS);
  const range = custom && valid ? { from, to } : { from: addDays(today, -(Number((PERIODS as readonly string[]).includes(period) ? period : "30") - 1)), to: today };
  const [data, setData] = useState<Report | null>(null);
  const [error, setError] = useState("");
  const [sprint, setSprint] = useState<IterationReport | null>(null);
  const load = useCallback(async () => {
    try { setData(await reportsApi.report(workspace, { from: range.from, to: range.to, kind: kind === "task" || kind === "defect" ? kind : "" })); setError(""); }
    catch (failure) { setError(errorText(failure)); }
  }, [workspace, range.from, range.to, kind]);
  useEffect(() => { void load(); }, [load]);
  const canInterpret = ["collaboration.create", "collaboration.update", "conversations.run"].every(p => permissions.has(p));
  const cycleKind = kind === "task" || kind === "defect" ? kind : "all";

  return <div className="mx-auto flex w-full min-w-0 max-w-screen-2xl flex-col gap-7 pb-8" data-reports>
    <section aria-label={ct("filters")} className="flex min-w-0 flex-wrap items-end gap-3 border-b pb-4 [&_select]:min-h-11">
      <label className="min-w-0 flex-1 space-y-1 text-sm sm:flex-none"><span className="font-medium">{ct("filter.range")}</span><select aria-label={ct("filter.range")} className={selectClass} value={custom ? "custom" : (PERIODS as readonly string[]).includes(period) ? period : "30"} onChange={event => setPeriod(event.target.value)}>
        {PERIODS.map(p => <option key={p} value={p}>{ct("report.lastDays", { count: Number(p) })}</option>)}
        <option value="custom">{ct("range.custom")}</option>
      </select></label>
      <label className="min-w-0 flex-1 space-y-1 text-sm sm:flex-none"><span className="font-medium">{ct("kind")}</span><select aria-label={ct("kind")} className={selectClass} value={kind} onChange={event => setKind(event.target.value)}>
        <option value="">{ct("report.tasksAndDefects")}</option>
        <option value="task">{ct("kind.task")}</option>
        <option value="defect">{ct("kind.defect")}</option>
      </select></label>
      {custom && <div className="grid w-full min-w-0 grid-cols-2 gap-2 sm:w-auto">
        <input type="date" aria-label={ct("range.from")} className={selectClass} value={from} max={to || undefined} onChange={event => setFrom(event.target.value)} />
        <input type="date" aria-label={ct("range.to")} className={selectClass} value={to} min={from || undefined} onChange={event => setTo(event.target.value)} />
      </div>}
      {!valid && <p role="status" data-range-invalid className="basis-full text-sm text-amber-700 dark:text-amber-400">{ct("report.rangeInvalid", { days: MAX_DAYS })}</p>}
    </section>
    {error && <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert>}
    {!data ? !error && <LoadingSkeleton variant="page" /> : <>
      <section aria-label={ct("report.reading")} data-summary className="min-w-0 overflow-hidden rounded-xl border bg-card">
        <header className="flex items-start justify-between gap-3 px-4 pt-4 sm:px-6 sm:pt-5">
          <div className="min-w-0">
            <h2 className="text-lg font-semibold sm:text-xl">{ct("report.reading")}</h2>
            <p className="mt-1 text-sm tabular-nums text-muted-foreground">{data.from} – {data.to}</p>
          </div>
          {canInterpret && <Interpret workspace={workspace} report={data} iteration={sprint} assignees={assignees} conversationHref={conversationHref} openItem={openItem} />}
        </header>
        <dl data-key-metrics className="grid min-w-0 grid-cols-1 gap-px bg-border sm:grid-cols-3 [&>div]:min-w-0 [&>div]:bg-card [&>div]:px-4 [&>div]:py-4 sm:[&>div]:px-6">
          <div><dt className="text-sm text-muted-foreground">{ct("report.finished")}</dt><dd className="break-words text-3xl font-semibold tabular-nums sm:text-4xl">{data.totals.finished}</dd><dd className="mt-1 text-xs text-muted-foreground">{ct("report.previous", { count: data.totals.previous.finished })}</dd></div>
          <div><dt className="text-sm text-muted-foreground">{ct("report.created")}</dt><dd className="break-words text-3xl font-semibold tabular-nums sm:text-4xl">{data.totals.created}</dd></div>
          <div><dt className="text-sm text-muted-foreground">{ct("report.open")}</dt><dd className="break-words text-3xl font-semibold tabular-nums sm:text-4xl">{data.totals.open_after}</dd><dd className="mt-1 text-xs text-muted-foreground">{ct("report.openBefore", { count: data.totals.open_before })}</dd></div>
        </dl>
        <div className="border-t bg-muted/35 px-4 py-4 sm:px-6">
          <p className="break-words whitespace-pre-line text-sm leading-relaxed" data-summary-text>{data.summary}</p>
          <dl className="mt-4 grid gap-3 text-sm sm:grid-cols-3 [&_dd]:mt-0.5 [&_dd]:font-medium [&_dd]:tabular-nums [&_dt]:text-xs [&_dt]:text-muted-foreground">
            <div><dt>{ct("report.wip")}</dt><dd>{data.totals.wip}</dd></div>
            <div><dt>{ct("report.defectsFound")}</dt><dd>{data.totals.defects_found} <span className="text-xs font-normal text-muted-foreground">· {ct("report.previous", { count: data.totals.previous.defects_found })}</span></dd></div>
            <div><dt>{ct("report.logged")}</dt><dd>{(data.totals.logged_minutes / 60).toFixed(1)} <span className="text-xs font-normal text-muted-foreground">· {ct("report.reference")}</span></dd></div>
          </dl>
        </div>
      </section>
      <section aria-label={ct("report.trends")} className="grid min-w-0 gap-3">
        <h2 className="text-lg font-semibold">{ct("report.trends")}</h2>
        <div className="grid min-w-0 gap-3 xl:grid-cols-2">
          <Card title={ct("report.flow")} help={ct("report.flowHelp")} className="p-4 sm:p-5"><FlowChart days={data.flow} /></Card>
          <Card title={ct("report.velocity")} help={ct("report.velocityHelp")} className="p-4 sm:p-5"><VelocityChart rows={data.velocity} /></Card>
        </div>
        <Card title={ct("report.cycleTime")} help={ct("report.cycleHelp", { count: data.cycle_time[cycleKind].count })} className="p-4 sm:p-5"><CycleChart data={data.cycle_time[cycleKind]} buckets={data.cycle_time.bucket_days} /></Card>
      </section>
    </>}
    <IterationSection workspace={workspace} iterations={iterations} today={today} openItem={openItem} onLoaded={setSprint} />
    <section aria-label={ct("report.tools")} className="min-w-0 space-y-3 border-t pt-5">
      <h2 className="text-lg font-semibold">{ct("report.tools")}</h2>
      <Standup workspace={workspace} permissions={permissions} iterations={iterations} today={today} assignees={assignees} conversationHref={conversationHref} openItem={openItem} />
    </section>
  </div>;
}
