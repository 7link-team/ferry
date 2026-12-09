import { Crosshair, Diamond, Maximize2, Plus, ZoomIn, ZoomOut } from "lucide-react";
import { Fragment, useCallback, useEffect, useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { cn } from "cn";
import { errorText } from "../../shared/api/api";
import { useAutoRefresh } from "../../shared/api/use-auto-refresh";
import { Button } from "../../shared/ui/button";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { usePhone } from "../../shared/ui/use-phone";
import { collaborationApi } from "./api";
import { addDays, dayLabel } from "./dates";
import { nextIteration } from "./IterationList";
import { ProgressBar, workText, type PlanKind, type PlanValue } from "./PlanDialog";
import { ct, type Iteration, type IterationDependency, type Milestone, type Roadmap } from "./types";

const dayNumber = (day: string) => Date.parse(`${day}T00:00:00Z`) / 86_400_000;
const short = (day: string) => dayLabel(day, { month: "short", day: "numeric" });

/**
 * One colour per milestone, repeated, kept apart from the health colours
 * (green, amber, red); iterations with no milestone are grey. The colour
 * marks which milestone an iteration belongs to: its left edge and rib.
 */
const TONES = [
  { edge: "border-l-sky-500", tint: "bg-sky-500/10", fill: "bg-sky-500/25", mark: "text-sky-600 dark:text-sky-400", line: "border-sky-500/50" },
  { edge: "border-l-violet-500", tint: "bg-violet-500/10", fill: "bg-violet-500/25", mark: "text-violet-600 dark:text-violet-400", line: "border-violet-500/50" },
  { edge: "border-l-indigo-500", tint: "bg-indigo-500/10", fill: "bg-indigo-500/25", mark: "text-indigo-600 dark:text-indigo-400", line: "border-indigo-500/50" },
  { edge: "border-l-fuchsia-500", tint: "bg-fuchsia-500/10", fill: "bg-fuchsia-500/25", mark: "text-fuchsia-600 dark:text-fuchsia-400", line: "border-fuchsia-500/50" },
  { edge: "border-l-cyan-500", tint: "bg-cyan-500/10", fill: "bg-cyan-500/25", mark: "text-cyan-600 dark:text-cyan-400", line: "border-cyan-500/50" },
] as const;
const LOOSE = { edge: "border-l-muted-foreground/50", tint: "bg-muted/60", fill: "bg-muted-foreground/20", mark: "text-muted-foreground", line: "border-border" };
type Tone = typeof TONES[number] | typeof LOOSE;

export const HEALTHS = ["done", "on_track", "behind", "overdue", "upcoming"] as const;
export type Health = typeof HEALTHS[number];
/** The body and progress fill of a bar by health; on track takes the milestone's light tint. */
const HEALTH_STYLE: Record<Health, { bar: string; fill?: string; swatch: string; text: string }> = {
  done: { bar: "border-emerald-500/60 bg-emerald-500/10", fill: "bg-emerald-500/30", swatch: "bg-emerald-500", text: "text-emerald-700 dark:text-emerald-400" },
  on_track: { bar: "border-border", swatch: "bg-sky-500", text: "text-muted-foreground" },
  behind: { bar: "border-amber-500/70 bg-amber-500/10", fill: "bg-amber-500/30", swatch: "bg-amber-500", text: "text-amber-700 dark:text-amber-400" },
  overdue: { bar: "border-red-500/70 bg-red-500/10", fill: "bg-red-500/30", swatch: "bg-red-500", text: "text-red-700 dark:text-red-400" },
  upcoming: { bar: "border-border bg-muted/50 text-muted-foreground", fill: "bg-muted-foreground/20", swatch: "bg-muted-foreground/40", text: "text-muted-foreground" },
};

/** How far behind the time already spent progress may fall before it counts as behind. */
const BEHIND_MARGIN = 0.2;

/**
 * Health of a planned span from its done/total work items (done and closed
 * count as done): all done; past the end with work left (overdue); not
 * started yet (upcoming); done share well under the share of time spent
 * (behind); otherwise on track.
 */
export function healthOf(stats: { total: number; done: number }, start: string, end: string, today: string): Health {
  if (stats.total > 0 && stats.done >= stats.total) return "done";
  // An ended iteration with nothing in it is neither late nor upcoming.
  if (end && today > end) return stats.total > 0 ? "overdue" : "on_track";
  if (!start || today < start) return "upcoming";
  if (!end || stats.total === 0) return "on_track";
  const elapsed = (dayNumber(today) - dayNumber(start) + 1) / (dayNumber(end) - dayNumber(start) + 1);
  return stats.done / stats.total < elapsed - BEHIND_MARGIN ? "behind" : "on_track";
}

/** A milestone's work: the sum of its iterations. */
export function milestoneStats(iterations: Pick<Iteration, "stats">[]): { total: number; done: number; progress: number } {
  const total = iterations.reduce((sum, i) => sum + i.stats.total, 0);
  const done = iterations.reduce((sum, i) => sum + i.stats.done, 0);
  return { total, done, progress: total ? Math.floor((done * 100) / total) : 0 };
}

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

/**
 * Rows for iteration bars: each goes into the first row it does not overlap,
 * so iterations run in parallel only when their dates really overlap.
 */
export function laneOf<T extends { start_date: string; due_date: string }>(items: T[]): { item: T; lane: number }[] {
  const ends: string[] = [];
  return [...items].sort((a, b) => a.start_date.localeCompare(b.start_date) || a.due_date.localeCompare(b.due_date)).map(item => {
    let lane = ends.findIndex(end => end < item.start_date);
    if (lane < 0) { lane = ends.length; ends.push(item.due_date); } else ends[lane] = item.due_date;
    return { item, lane };
  });
}

function months(from: string, to: string) {
  const out: string[] = [];
  const date = new Date(`${from.slice(0, 8)}01T00:00:00Z`);
  while (date.toISOString().slice(0, 10) <= to) { out.push(date.toISOString().slice(0, 10)); date.setUTCMonth(date.getUTCMonth() + 1); }
  return out;
}

const label = (name: string, version: string) => version ? `${name} · ${version}` : name;

/** Mondays from `from` through `to`, for week ticks when zoomed in. */
function mondays(from: string, to: string) {
  const out: string[] = [];
  const date = new Date(`${from}T00:00:00Z`);
  date.setUTCDate(date.getUTCDate() + ((8 - date.getUTCDay()) % 7));
  while (date.toISOString().slice(0, 10) <= to) { out.push(date.toISOString().slice(0, 10)); date.setUTCDate(date.getUTCDate() + 7); }
  return out;
}

/** Narrowest the chart gets (px), matching the old fixed minimum. */
const MIN_CHART = 896;
/** Zoom limits in pixels per day. */
const MAX_DAY_PX = 48;
/** Below this many pixels per day the whole range is too cramped to read, so the chart opens zoomed in on today. */
const CRAMPED_DAY_PX = 5;
const OPEN_DAY_PX = 10;

/**
 * Zoom and pan for the time line. `dayPx` null means "fit everything". Zoom
 * keeps the day under the pointer (or the centre) in place; Ctrl/⌘ + wheel
 * and trackpad pinch zoom, dragging across the date scale zooms to that
 * range, and dragging the background pans.
 */
export function useTimelineZoom(span: number, todayAt: number | null) {
  const [scroller, setScroller] = useState<HTMLDivElement | null>(null);
  const [view, setView] = useState(0);
  const [dayPx, setDayPx] = useState<number | null>(null);
  const [picking, setPicking] = useState<{ from: number; to: number } | null>(null);
  /** The visible window in chart pixels, so labels can stay inside it. */
  const [visible, setVisible] = useState({ left: 0, width: 0 });
  const anchor = useRef<{ at: number; x: number } | null>(null);
  const opened = useRef(false);
  const fit = Math.max(view || MIN_CHART, MIN_CHART) / span;
  const current = dayPx ?? fit;
  const live = useRef({ current, fit, span });
  live.current = { current, fit, span };

  useEffect(() => {
    if (!scroller) return;
    let frame = 0;
    const track = () => { cancelAnimationFrame(frame); frame = requestAnimationFrame(() => setVisible({ left: scroller.scrollLeft, width: scroller.clientWidth })); };
    const measure = () => { setView(scroller.clientWidth); track(); };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(scroller);
    scroller.addEventListener("scroll", track, { passive: true });
    return () => { observer.disconnect(); scroller.removeEventListener("scroll", track); cancelAnimationFrame(frame); };
  }, [scroller]);

  /** Zoom to `next` px/day keeping the point `x` px into the view where it is. */
  const zoomTo = useCallback((next: number, x?: number, at?: number) => {
    if (!scroller) return;
    const { current: now, fit: whole, span: days } = live.current;
    const offset = x ?? scroller.clientWidth / 2;
    anchor.current = { at: at ?? (scroller.scrollLeft + offset) / (days * now), x: offset };
    const clamped = Math.min(MAX_DAY_PX, next);
    setDayPx(clamped <= whole * 1.001 ? null : clamped);
  }, [scroller]);

  // Open zoomed in on today when the whole range would be a smear.
  useEffect(() => {
    if (opened.current || !scroller || !view || todayAt == null) return;
    opened.current = true;
    if (fit < CRAMPED_DAY_PX) zoomTo(OPEN_DAY_PX, scroller.clientWidth / 2, todayAt);
  }, [scroller, view, fit, todayAt, zoomTo]);

  useLayoutEffect(() => {
    if (!scroller || !anchor.current) return;
    scroller.scrollLeft = anchor.current.at * span * current - anchor.current.x;
    anchor.current = null;
  }, [scroller, current, span]);

  useEffect(() => {
    if (!scroller) return;
    const wheel = (event: WheelEvent) => {
      if (!event.ctrlKey && !event.metaKey) return;
      event.preventDefault();
      zoomTo(live.current.current * Math.exp(-event.deltaY * 0.0025), event.clientX - scroller.getBoundingClientRect().left);
    };
    scroller.addEventListener("wheel", wheel, { passive: false });
    return () => scroller.removeEventListener("wheel", wheel);
  }, [scroller, zoomTo]);

  const contentX = (event: { clientX: number }) => scroller ? scroller.scrollLeft + event.clientX - scroller.getBoundingClientRect().left : 0;

  /** Drag across the date scale: pick a range to zoom into. */
  const pickStart = (event: ReactPointerEvent<HTMLElement>) => {
    if (event.button !== 0) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    const x = contentX(event);
    setPicking({ from: x, to: x });
  };
  const pickMove = (event: ReactPointerEvent<HTMLElement>) => { if (picking) setPicking({ ...picking, to: contentX(event) }); };
  const pickEnd = () => {
    if (!picking || !scroller) return;
    const left = Math.min(picking.from, picking.to), width = Math.abs(picking.to - picking.from);
    setPicking(null);
    if (width < 8) return;
    const total = span * current;
    zoomTo(scroller.clientWidth / ((width / total) * span), 0, left / total);
  };

  /** Drag the background to pan. */
  const pan = useRef<{ x: number; left: number } | null>(null);
  const panStart = (event: ReactPointerEvent<HTMLElement>) => {
    if (event.button !== 0 || !scroller || scroller.scrollWidth <= scroller.clientWidth) return;
    if ((event.target as HTMLElement).closest("button, a, [data-roadmap-scale]")) return;
    pan.current = { x: event.clientX, left: scroller.scrollLeft };
    event.currentTarget.setPointerCapture(event.pointerId);
  };
  const panMove = (event: ReactPointerEvent<HTMLElement>) => {
    if (pan.current && scroller) scroller.scrollLeft = pan.current.left - (event.clientX - pan.current.x);
  };
  const panEnd = () => { pan.current = null; };

  const showDay = (at: number) => {
    if (scroller) scroller.scrollTo({ left: at * span * current - scroller.clientWidth / 2, behavior: "smooth" });
  };

  return {
    setScroller, dayPx: current, visible, zoomed: dayPx != null, width: dayPx != null ? span * dayPx : null, picking,
    zoomIn: () => zoomTo(current * 1.6), zoomOut: () => zoomTo(current / 1.6), fitAll: () => zoomTo(0), canZoomIn: current < MAX_DAY_PX,
    showDay, scale: { onPointerDown: pickStart, onPointerMove: pickMove, onPointerUp: pickEnd, onPointerCancel: () => setPicking(null) },
    body: { onPointerDown: panStart, onPointerMove: panMove, onPointerUp: panEnd, onPointerCancel: panEnd },
  };
}

/**
 * The roadmap as a fishbone: milestones are the points on one time line, the
 * iterations leading to each hang below it as bars in that milestone's
 * colour, in parallel rows when their dates overlap. Everything is edited
 * from here; the milestone and iteration lists are the next tabs.
 */
export function RoadmapView({ workspace, permissions, refreshKey, plan, openIteration }: {
  workspace: string;
  permissions: Set<string>;
  refreshKey: number;
  plan: (kind: PlanKind, value: PlanValue) => void;
  openIteration: (id: string) => void;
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
  const range = map ? roadmapRange(map) : { from: "2000-01-01", to: "2000-01-02" };
  const span = Math.max(1, dayNumber(range.to) - dayNumber(range.from));
  const zoom = useTimelineZoom(span, map ? (dayNumber(map.today) - dayNumber(range.from)) / span : null);

  if (!map) return error ? <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert> : <LoadingSkeleton />;
  const milestones = [...map.milestones].sort((a, b) => (a.due_date || "9999").localeCompare(b.due_date || "9999"));
  const iterations = [...milestones.flatMap(m => m.iterations), ...map.loose_iterations];
  const toneOf = new Map<string, Tone>(milestones.map((m, index) => [m.id, TONES[index % TONES.length]!]));
  const tone = (i: Iteration) => toneOf.get(i.milestone_id) ?? LOOSE;
  const addIteration = (m?: Milestone) => plan("iterations", nextIteration(iterations, milestones, map.today, m));

  const toolbar = <div className="flex flex-wrap items-center gap-2">
    {canCreate && <Button className="min-h-11 sm:min-h-9" onClick={() => plan("milestones", {})}><Plus className="size-4" />{ct("plan.newMilestone")}</Button>}
    {canCreate && <Button variant="outline" className="min-h-11 sm:min-h-9" onClick={() => addIteration()}><Plus className="size-4" />{ct("plan.newIteration")}</Button>}
  </div>;
  const alert = error && <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert>;

  if (!milestones.length && !iterations.length) return <div className="flex min-w-0 flex-col gap-3 pb-4">
    {alert}
    <div className="flex flex-col items-start gap-3 rounded-lg border border-dashed p-6"><p className="text-sm text-muted-foreground">{ct("plan.roadmapEmpty")}</p>{toolbar}</div>
  </div>;

  const addTo = (m: Milestone) => canCreate && <Button variant="ghost" size="icon" className="size-11 shrink-0 sm:size-7" aria-label={ct("plan.addIterationTo", { name: m.name })} title={ct("plan.addIterationTo", { name: m.name })} onClick={() => addIteration(m)}><Plus className="size-3.5" /></Button>;
  const summary = new Map(milestones.map(m => {
    const stats = milestoneStats(m.iterations);
    const start = [m.start_date, ...m.iterations.map(i => i.start_date)].filter(Boolean).sort()[0] ?? "";
    return [m.id, { ...stats, health: healthOf(stats, start, m.due_date, map.today) }];
  }));
  const status = (m: Milestone) => {
    const sum = summary.get(m.id)!;
    return `${ct(`plan.status.${m.status}`)}${m.due_date ? ` · ${short(m.due_date)}` : ""}${sum.total ? ` · ${ct("plan.items", { done: sum.done, total: sum.total })} · ${sum.progress}%` : ""}`;
  };
  const healthBadge = (m: Milestone) => {
    const h = summary.get(m.id)!.health;
    return h === "on_track" || h === "upcoming" ? null : <span data-health={h} className={cn("shrink-0 text-[11px] font-medium", HEALTH_STYLE[h].text)}>{ct(`plan.health.${h}`)}</span>;
  };
  const healthOfIteration = (i: Iteration) => healthOf(i.stats, i.start_date, i.due_date, map.today);
  const byId = new Map(iterations.map(i => [i.id, i]));
  // Only dependencies between iterations on the roadmap.
  const dependencies = (map.dependencies ?? []).filter(d => byId.has(d.from) && byId.has(d.to));
  const dependencyText = (d: IterationDependency) => ct(d.conflict ? "plan.dependencyConflict" : "plan.dependency", { from: byId.get(d.from)!.name, to: byId.get(d.to)!.name, count: d.count });
  const dependencyList = dependencies.length > 0 && <section data-roadmap-dependencies aria-label={ct("plan.dependencies")} className="rounded-lg border">
    <h2 className="border-b px-3 py-2 text-sm font-semibold">{ct("plan.dependencies")}</h2>
    <ul className="divide-y text-sm">{dependencies.map(d => <li key={`${d.from}-${d.to}`} data-dependency={`${d.from}-${d.to}`} data-conflict={d.conflict} className={cn("px-3 py-2", d.conflict && "text-red-700 dark:text-red-400")}>{dependencyText(d)}</li>)}</ul>
  </section>;

  if (phone) return <div className="flex min-w-0 flex-col gap-3 pb-4" data-roadmap>
    {toolbar}
    {alert}
    {[...milestones.map(m => ({ m, list: m.iterations, t: toneOf.get(m.id)! as Tone })), ...(map.loose_iterations.length ? [{ m: null, list: map.loose_iterations, t: LOOSE as Tone }] : [])].map(({ m, list, t }) =>
      <section key={m?.id ?? "loose"} data-roadmap-milestone={m?.id ?? "0"} className="flex min-w-0 flex-col gap-2 rounded-lg border p-3">
        {m ? <div className="flex min-w-0 items-center gap-1">
          <button type="button" onClick={() => plan("milestones", m)} className="flex min-h-11 min-w-0 flex-1 flex-col items-start text-left">
            <span className="flex min-w-0 max-w-full items-center gap-1.5 text-sm font-semibold"><Diamond className={cn("size-3.5 shrink-0", t.mark, m.status === "done" && "fill-current")} /><span className="truncate">{label(m.name, m.version)}</span></span>
            <span className="flex flex-wrap items-center gap-x-2 text-xs text-muted-foreground">{status(m)}{healthBadge(m)}</span>
          </button>
          {addTo(m)}
        </div> : <h2 className="text-sm font-semibold text-muted-foreground">{ct("plan.looseIterations")}</h2>}
        {[...list].sort((a, b) => a.start_date.localeCompare(b.start_date)).map(i => {
          const h = healthOfIteration(i);
          return <button key={i.id} type="button" data-roadmap-iteration={i.id} data-health={h} onClick={() => openIteration(i.id)} className={cn("flex min-h-11 min-w-0 flex-col gap-1 rounded-md border border-l-4 px-2 py-1.5 text-left", HEALTH_STYLE[h].bar, h === "on_track" && t.tint, t.edge)}>
            <span className="flex min-w-0 justify-between gap-2 text-sm"><span className="truncate">{label(i.name, i.version)}</span><span className="shrink-0 text-xs text-muted-foreground">{i.start_date.slice(5)}–{i.due_date.slice(5)}</span></span>
            <span className="flex min-w-0 items-center gap-2 text-xs">{i.stats.total ? <><ProgressBar value={i.stats.progress} label={i.name} className="flex-1" /><span className="shrink-0 tabular-nums text-muted-foreground">{i.stats.done}/{i.stats.total} · {i.stats.progress}%</span></> : <span className="flex-1 text-muted-foreground">{ct("plan.noWork")}</span>}{h !== "on_track" && <span className={cn("shrink-0", HEALTH_STYLE[h].text)}>{ct(`plan.health.${h}`)}</span>}</span>
          </button>;
        })}
      </section>)}
    {dependencyList}
  </div>;

  const at = (day: string) => `${((dayNumber(day) - dayNumber(range.from)) / span) * 100}%`;
  const width = (from: string, to: string) => `${Math.max(0.8, ((dayNumber(to) - dayNumber(from) + 1) / span) * 100)}%`;
  const lanes = laneOf(iterations);
  const view = zoom.visible.width ? zoom.visible : { left: 0, width: Infinity };
  const px = (day: string) => (dayNumber(day) - dayNumber(range.from)) * zoom.dayPx;
  const barPx = (from: string, to: string) => (dayNumber(to) - dayNumber(from) + 1) * zoom.dayPx;
  /** Where the next bar in the same row starts, so outside labels never run into it. */
  const nextInLane = new Map<string, number>();
  for (const { item, lane: row } of lanes) {
    const next = lanes.filter(l => l.lane === row && l.item.start_date > item.due_date).map(l => px(l.item.start_date)).sort((a, b) => a - b)[0];
    if (next != null) nextInLane.set(item.id, next);
  }
  const laneCount = Math.max(1, ...lanes.map(l => l.lane + 1));
  // Rows (rem): month scale, two rows of milestone labels, the spine, then the iteration rows.
  const scale = 2, labels = 5.5, spine = scale + labels + 0.75, firstLane = spine + 1.5, lane = 2.25;
  const height = firstLane + laneCount * lane + 0.75;
  const dated = milestones.filter(m => m.due_date);
  // Month labels thin out when months get narrow; week ticks appear when weeks get wide.
  const monthPx = 30.4 * zoom.dayPx;
  const monthStep = monthPx >= 64 ? 1 : monthPx * 3 >= 64 ? 3 : monthPx * 6 >= 64 ? 6 : 12;
  const weeks = zoom.dayPx * 7 >= 44 ? mondays(range.from, range.to) : [];
  const todayAt = (dayNumber(map.today) - dayNumber(range.from)) / span;
  const zoomBar = <div data-roadmap-zoom className="flex flex-wrap items-center gap-1">
    <Button variant="outline" size="icon" className="size-11 sm:size-8" aria-label={ct("plan.zoomOut")} title={ct("plan.zoomOut")} disabled={!zoom.zoomed} onClick={zoom.zoomOut}><ZoomOut className="size-4" /></Button>
    <Button variant="outline" size="icon" className="size-11 sm:size-8" aria-label={ct("plan.zoomIn")} title={ct("plan.zoomIn")} disabled={!zoom.canZoomIn} onClick={zoom.zoomIn}><ZoomIn className="size-4" /></Button>
    <Button variant="outline" size="icon" className="size-11 sm:size-8" aria-label={ct("plan.zoomFit")} title={ct("plan.zoomFit")} disabled={!zoom.zoomed} onClick={zoom.fitAll}><Maximize2 className="size-4" /></Button>
    <Button variant="outline" className="min-h-11 sm:min-h-8" onClick={() => zoom.showDay(todayAt)}><Crosshair className="size-4" />{ct("plan.today")}</Button>
    <span className="hidden text-xs text-muted-foreground lg:inline">{ct("plan.zoomHelp")}</span>
  </div>;

  return <div className="flex min-w-0 flex-col gap-3 pb-4">
    <div className="flex flex-wrap items-center justify-between gap-2">{toolbar}{zoomBar}</div>
    {alert}
    <div ref={zoom.setScroller} className="min-w-0 overflow-x-auto rounded-lg border" data-roadmap data-zoomed={zoom.zoomed}>
      <div {...zoom.body} className={cn("relative overflow-hidden select-none", zoom.zoomed ? "cursor-grab active:cursor-grabbing" : "min-w-[56rem]")} style={{ height: `${height}rem`, width: zoom.width ?? undefined }}>
        {weeks.map(week => <span key={`w-${week}`} aria-hidden className="absolute bottom-0 border-l border-dotted border-border/50 pl-0.5 text-[10px] leading-4 whitespace-nowrap text-muted-foreground/80" style={{ left: at(week), top: "1rem" }}>{week.slice(8) === "01" ? "" : String(Number(week.slice(8)))}</span>)}
        {months(range.from, range.to).map(month => <span key={month} className="absolute top-0 bottom-0 border-l border-dashed border-border/70 pl-1 text-xs leading-5 whitespace-nowrap text-muted-foreground" style={{ left: at(month) }}>{Number(month.slice(5, 7)) % monthStep === 1 % monthStep ? dayLabel(month, { year: "2-digit", month: "short" }) : ""}</span>)}
        {/* The date scale: drag across it to zoom to that range. */}
        <div data-roadmap-scale {...zoom.scale} title={ct("plan.zoomPick")} className="absolute inset-x-0 top-0 z-10 cursor-col-resize" style={{ height: `${scale}rem` }} />
        {zoom.picking && <span aria-hidden className="absolute top-0 bottom-0 z-10 border-x border-primary bg-primary/10" style={{ left: Math.min(zoom.picking.from, zoom.picking.to), width: Math.abs(zoom.picking.to - zoom.picking.from) }} />}
        <span aria-hidden className="absolute bottom-0 border-l-2 border-primary/60" style={{ left: at(map.today), top: `${scale}rem` }} />
        <span className="absolute -translate-x-1/2 rounded bg-primary px-1 text-[10px] leading-4 text-primary-foreground" style={{ left: at(map.today), top: `${spine + 0.5}rem` }}>{ct("plan.today")}</span>
        {/* The spine. */}
        <span aria-hidden className="absolute inset-x-0 border-t-2 border-foreground/70" style={{ top: `${spine}rem` }} />
        {dated.map(m => {
          const t = toneOf.get(m.id)!;
          const first = [m.start_date, ...m.iterations.map(i => i.start_date)].filter(Boolean).sort()[0];
          return first && first < m.due_date ? <span key={`span-${m.id}`} aria-hidden className={cn("absolute h-1.5 -translate-y-1/2 rounded-full opacity-60", t.fill)} style={{ left: at(first), width: width(first, m.due_date), top: `${spine}rem` }} /> : null;
        })}
        {/* Ribs: each iteration hangs from the spine at its end. */}
        {lanes.map(({ item: i, lane: row }) => <span key={`rib-${i.id}`} aria-hidden className={cn("absolute border-l", tone(i).line)} style={{ left: at(i.due_date), top: `${spine}rem`, height: `${firstLane - spine + row * lane + 0.25}rem` }} />)}
        {lanes.map(({ item: i, lane: row }) => {
          const t = tone(i), h = healthOfIteration(i), style = HEALTH_STYLE[h];
          const text = <>{i.version ? <b className="font-semibold">{i.version} </b> : null}{i.name} · {i.stats.total ? <span className="tabular-nums">{i.stats.done}/{i.stats.total} · {i.stats.progress}%</span> : <span className="text-muted-foreground">{ct("plan.noWork")}</span>}</>;
          // Keep the text on the part of the bar in view; a bar too short for
          // it puts the text after the bar when the row has room there.
          const left = px(i.start_date), right = left + Math.max(barPx(i.start_date, i.due_date), 8);
          const shownFrom = Math.max(left, view.left), shownTo = Math.min(right, view.left + view.width);
          const inset = Math.max(0, Math.min(shownFrom - left, right - left - 48));
          const room = (nextInLane.get(i.id) ?? Infinity) - right - 8;
          const outside = right - left < 96 && room >= 72 && right < view.left + view.width;
          return <Fragment key={i.id}><button type="button" data-roadmap-iteration={i.id} data-health={h} onClick={() => openIteration(i.id)}
            title={`${label(i.name, i.version)} · ${i.start_date} – ${i.due_date} · ${workText(i.stats)}${i.stats.total ? ` · ${i.stats.progress}%` : ""} · ${ct(`plan.health.${h}`)}`}
            className={cn("absolute h-7 overflow-hidden rounded-md border border-l-4 text-left text-xs hover:brightness-95", style.bar, h === "on_track" && t.tint, t.edge)}
            style={{ left: at(i.start_date), width: width(i.start_date, i.due_date), top: `${firstLane + row * lane}rem` }}>
            <span className={cn("absolute inset-y-0 left-0", style.fill ?? t.fill)} style={{ width: `${i.stats.progress}%` }} />
            {!outside && <span data-bar-label className="relative block truncate px-1.5 leading-[1.625rem]" style={{ marginLeft: inset, maxWidth: Math.max(48, shownTo - Math.max(shownFrom, left + inset)) }}>{text}</span>}
          </button>
          {outside && <button type="button" tabIndex={-1} data-bar-label-outside={i.id} onClick={() => openIteration(i.id)} className="absolute h-7 truncate px-1 text-left text-xs leading-7 text-foreground/80 hover:underline" style={{ left: right + 4, maxWidth: Math.min(room, 320), top: `${firstLane + row * lane}rem` }}>{text}</button>}
          </Fragment>;
        })}
        {/* Dependencies: from the blocking iteration's end to the blocked one's start. */}
        {dependencies.length > 0 && <svg aria-hidden className="pointer-events-none absolute inset-0 size-full overflow-visible" viewBox={`0 0 100 ${height * 16}`} preserveAspectRatio="none">
          {dependencies.map(d => {
            const from = lanes.find(l => l.item.id === d.from)!, to = lanes.find(l => l.item.id === d.to)!;
            const x1 = ((dayNumber(from.item.due_date) - dayNumber(range.from) + 1) / span) * 100, x2 = ((dayNumber(to.item.start_date) - dayNumber(range.from)) / span) * 100;
            const y1 = (firstLane + from.lane * lane + 0.875) * 16, y2 = (firstLane + to.lane * lane + 0.875) * 16;
            const bend = Math.max(1.5, Math.abs(x2 - x1) / 2);
            return <path key={`${d.from}-${d.to}`} data-dependency-line={`${d.from}-${d.to}`} data-conflict={d.conflict} d={`M ${x1} ${y1} C ${x1 + bend} ${y1}, ${x2 - bend} ${y2}, ${x2} ${y2}`} fill="none" vectorEffect="non-scaling-stroke" strokeWidth={2} strokeDasharray={d.conflict ? "5 4" : undefined} className={d.conflict ? "stroke-red-500" : "stroke-muted-foreground/70"} />;
          })}
        </svg>}
        {dependencies.map(d => {
          const to = lanes.find(l => l.item.id === d.to)!;
          return <span key={`head-${d.from}-${d.to}`} title={dependencyText(d)} className={cn("absolute size-2.5 -translate-x-full -translate-y-1/2 rotate-45 border-t-2 border-r-2", d.conflict ? "border-red-500" : "border-muted-foreground/70")} style={{ left: at(to.item.start_date), top: `${firstLane + to.lane * lane + 0.875}rem` }} />;
        })}
        {dated.map((m, index) => {
          const t = toneOf.get(m.id)!;
          const top = scale + 0.25 + (index % 2) * 2.6;
          // Centred on its date, but pinned inside the view near either edge.
          const x = px(m.due_date), half = 144;
          const edge = x - view.left < half ? "start" : view.left + view.width - x < half ? "end" : "centre";
          // A milestone just past an edge still gets its label pinned in view;
          // one far outside keeps it at its own date.
          const inView = x >= view.left - half && x <= view.left + view.width + half;
          const shift = !inView ? 0 : edge === "start" ? Math.max(view.left + 4 - x, -16) : edge === "end" ? Math.min(view.left + view.width - 4 - x, 16) : 0;
          return <div key={m.id} data-roadmap-milestone={m.id} className="absolute" style={{ left: at(m.due_date), top: 0, bottom: 0 }}>
            <span aria-hidden className={cn("absolute border-l border-dashed", t.line)} style={{ top: `${top + 2.2}rem`, height: `${spine - top - 2.2}rem` }} />
            <Diamond aria-hidden className={cn("absolute size-4 -translate-x-1/2 -translate-y-1/2 bg-background", t.mark, m.status === "done" && "fill-current")} style={{ top: `${spine}rem` }} />
            <div data-milestone-label={edge} className={cn("absolute flex max-w-[18rem] items-center gap-0.5 rounded-md border bg-background pl-2 shadow-sm", edge === "centre" ? "-translate-x-1/2" : edge === "end" && "-translate-x-full")} style={{ top: `${top}rem`, left: shift }}>
              <button type="button" onClick={() => plan("milestones", m)} className="flex min-w-0 flex-col py-0.5 text-left">
                <span className={cn("truncate text-sm font-semibold", t.mark)}>{label(m.name, m.version)}</span>
                <span className="flex min-w-0 items-center gap-1.5 text-[11px] text-muted-foreground"><span className="truncate">{status(m)}</span>{healthBadge(m)}</span>
              </button>
              {addTo(m)}
            </div>
          </div>;
        })}
      </div>
    </div>
    <div data-roadmap-legend className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground">
      {HEALTHS.map(h => <span key={h} className="inline-flex items-center gap-1"><span className={cn("inline-block size-2.5 rounded-sm", HEALTH_STYLE[h].swatch)} />{ct(`plan.health.${h}`)}</span>)}
      <span>{ct("plan.healthHelp")}</span>
    </div>
    {dependencyList}
    {(milestones.some(m => !m.due_date) || map.loose_iterations.length > 0) && <div className="flex min-w-0 flex-wrap items-center gap-2 text-xs text-muted-foreground">
      {milestones.filter(m => !m.due_date).map(m => <button key={m.id} type="button" data-roadmap-milestone={m.id} onClick={() => plan("milestones", m)} className="inline-flex min-h-8 items-center gap-1 rounded-md border px-2 hover:bg-accent">
        <Diamond className={cn("size-3", toneOf.get(m.id)!.mark)} />{label(m.name, m.version)} · {ct("plan.noDueDate")}
      </button>)}
      {map.loose_iterations.length > 0 && <span className="inline-flex items-center gap-1"><span className={cn("inline-block size-3 rounded-sm border border-l-4", LOOSE.edge)} />{ct("plan.looseIterations")}</span>}
    </div>}
  </div>;
}
