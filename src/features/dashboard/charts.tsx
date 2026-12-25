import { useId, useState, type ReactNode } from "react";
import { cn } from "cn";
import { AutoTable } from "../../shared/tables/auto-table";
import { commonText } from "../../shared/i18n/i18n";

export type Series = { key: string; label: string; color: string; values: (number | null)[] };
type Format = (value: number) => string;
const plain: Format = value => value.toLocaleString();
const WIDTH = 600, HEIGHT = 160;

export function ChartCard({ title, help, children, className }: { title: string; help?: string; children: ReactNode; className?: string }) {
  return <section aria-label={title} className={cn("flex min-w-0 flex-col gap-3 rounded-md border bg-card p-4", className)}>
    <header className="min-w-0"><h3 className="text-sm font-medium">{title}</h3>{help && <p className="mt-0.5 text-xs text-muted-foreground">{help}</p>}</header>
    {children}
  </section>;
}

/** A round upper bound at least as large as the value. */
export function niceMax(value: number): number {
  if (value <= 4) return 4;
  const step = 10 ** Math.floor(Math.log10(value));
  return [1, 2, 4, 5, 10].map(factor => factor * step).find(bound => bound >= value)!;
}

const MINUTE = 60_000, HOUR = 60 * MINUTE;
/** Bounds whose half is also a round time, so the middle tick reads well. */
export function niceDuration(ms: number): number {
  return [2000, 10_000, 20_000, MINUTE, 2 * MINUTE, 4 * MINUTE, 10 * MINUTE, 20 * MINUTE, HOUR, 2 * HOUR, 4 * HOUR, 12 * HOUR, 24 * HOUR].find(bound => bound >= ms) ?? niceMax(Math.ceil(ms / HOUR)) * HOUR;
}

function Legend({ series, line }: { series: Pick<Series, "key" | "label" | "color">[]; line?: boolean }) {
  return <ul className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
    {series.map(row => <li key={row.key} className="inline-flex items-center gap-1.5">
      <span aria-hidden="true" className={line ? "h-0.5 w-3 rounded" : "size-2.5 rounded-sm"} style={{ background: row.color }} />{row.label}</li>)}
  </ul>;
}

function DataTable({ dates, series, format }: { dates: string[]; series: Series[]; format: Format }) {
  return <details className="text-xs"><summary className="cursor-pointer py-1 text-muted-foreground">{commonText("dashboard.showData")}</summary>
    <div className="rounded-lg border"><AutoTable rowKey={row => String(row.date)} pageSize={10}
      data={dates.map((date, index) => ({ date, ...Object.fromEntries(series.map(row => [row.key, row.values[index]])) }) as Record<string, unknown>)}
      columns={[{ field: "date", name: commonText("dashboard.date") }, ...series.map(row => ({ field: row.key, name: row.label, render: (value: unknown) => typeof value === "number" ? format(value) : "—" }))]} /></div>
  </details>;
}

/** Shared frame of the daily charts: axis, legend, pointer and keyboard readout, data table. */
function DailyChart({ label, dates, series, max, format = plain, line, marks }: {
  label: string; dates: string[]; series: Series[]; max: number; format?: Format; line?: boolean; marks: (active: number | undefined) => ReactNode;
}) {
  const [active, setActive] = useState<number>();
  const slot = WIDTH / dates.length;
  const ends = [0, Math.floor((dates.length - 1) / 2), dates.length - 1];
  const at = (event: React.PointerEvent<SVGSVGElement>) => {
    const box = event.currentTarget.getBoundingClientRect();
    if (box.width) setActive(Math.max(0, Math.min(dates.length - 1, Math.floor((event.clientX - box.left) / box.width * dates.length))));
  };
  return <figure className="min-w-0 space-y-2">
    {series.length > 1 && <Legend series={series} line={!!line} />}
    <div className="relative pl-12">
      <div aria-hidden="true" className="absolute inset-y-0 left-0 flex w-11 flex-col justify-between pr-1 text-right text-xs tabular-nums text-muted-foreground"><span>{format(max)}</span><span>{format(max / 2)}</span><span>{format(0)}</span></div>
      <svg role="img" tabIndex={0} viewBox={`0 0 ${WIDTH} ${HEIGHT}`} preserveAspectRatio="none" className="h-40 w-full touch-pan-y rounded-sm outline-none focus-visible:ring-2 focus-visible:ring-ring"
        aria-label={`${label}: ${series.map(row => `${row.label} ${row.values.filter(value => value !== null).length ? format(Math.max(...row.values.map(value => value ?? 0))) : "—"}`).join(", ")}`}
        onPointerMove={at} onPointerDown={at} onPointerLeave={() => setActive(undefined)} onBlur={() => setActive(undefined)} onFocus={() => setActive(current => current ?? dates.length - 1)}
        onKeyDown={event => {
          const move = event.key === "ArrowLeft" ? -1 : event.key === "ArrowRight" ? 1 : 0;
          if (!move) return;
          event.preventDefault(); setActive(current => Math.max(0, Math.min(dates.length - 1, (current ?? dates.length - 1) + move)));
        }}>
        {[0, HEIGHT / 2, HEIGHT].map(y => <line key={y} x1={0} x2={WIDTH} y1={y} y2={y} className="stroke-border" vectorEffect="non-scaling-stroke" />)}
        {active !== undefined && (line
          ? <line x1={(active + 0.5) * slot} x2={(active + 0.5) * slot} y1={0} y2={HEIGHT} className="stroke-muted-foreground" vectorEffect="non-scaling-stroke" />
          : <rect x={active * slot} width={slot} y={0} height={HEIGHT} className="fill-muted" />)}
        {marks(active)}
      </svg>
      {active !== undefined && <div role="status" className="pointer-events-none absolute top-1 z-10 max-w-56 rounded-md border bg-popover p-2 text-xs text-popover-foreground shadow-md"
        style={active < dates.length / 2 ? { right: 4 } : { left: 52 }}>
        <p className="mb-1 text-muted-foreground">{dates[active]}</p>
        {series.map(row => <p key={row.key} className="flex items-center gap-2"><span aria-hidden="true" className="h-0.5 w-3 shrink-0 rounded" style={{ background: row.color }} />
          <strong className="tabular-nums">{row.values[active] === null ? "—" : format(row.values[active]!)}</strong><span className="min-w-0 truncate text-muted-foreground">{row.label}</span></p>)}
      </div>}
    </div>
    <div aria-hidden="true" className="flex justify-between pl-12 text-xs tabular-nums text-muted-foreground">{ends.map((index, position) => <span key={position}>{dates[index]?.slice(5)}</span>)}</div>
    <DataTable dates={dates} series={series} format={format} />
  </figure>;
}

export function LineChart({ label, dates, series, format, bound = niceMax }: { label: string; dates: string[]; series: Series[]; bound?: (value: number) => number; format?: Format }) {
  const max = bound(Math.max(0, ...series.flatMap(row => row.values.map(value => value ?? 0))));
  const slot = WIDTH / dates.length;
  const x = (index: number) => (index + 0.5) * slot, y = (value: number) => HEIGHT - value / max * HEIGHT;
  return <DailyChart line label={label} dates={dates} series={series} max={max} {...(format ? { format } : {})} marks={() => series.map(row => {
    // A day without a value leaves a gap instead of a false zero.
    const runs: number[][] = [];
    row.values.forEach((value, index) => { if (value === null) return; if (index && row.values[index - 1] !== null) runs.at(-1)!.push(index); else runs.push([index]); });
    return <g key={row.key} data-line={row.key} style={{ stroke: row.color }} fill="none" strokeWidth={2} strokeLinecap="round" strokeLinejoin="round">
      {runs.map(run => <path key={run[0]} vectorEffect="non-scaling-stroke" d={run.length === 1
        ? `M${x(run[0]!) - slot / 4},${y(row.values[run[0]!]!)}h${slot / 2}`
        : run.map((index, position) => `${position ? "L" : "M"}${x(index)},${y(row.values[index]!)}`).join("")} />)}
    </g>;
  })} />;
}

/** One series is a plain column chart; several are stacked in the given order. */
export function ColumnChart({ label, dates, series, format }: { label: string; dates: string[]; series: Series[]; format?: Format }) {
  const max = niceMax(Math.max(0, ...dates.map((_, index) => series.reduce((sum, row) => sum + (row.values[index] ?? 0), 0))));
  const slot = WIDTH / dates.length, width = Math.max(1, slot * 0.7);
  return <DailyChart label={label} dates={dates} series={series} max={max} {...(format ? { format } : {})} marks={() => dates.map((date, index) => {
    let top = HEIGHT;
    return <g key={date}>{series.map(row => {
      const height = (row.values[index] ?? 0) / max * HEIGHT;
      if (!height) return null;
      top -= height;
      return <rect key={row.key} data-column={row.key} x={index * slot + (slot - width) / 2} width={width} y={top} height={Math.max(0.5, height - (top + height < HEIGHT ? 1.5 : 0))} style={{ fill: row.color }} />;
    })}</g>;
  })} />;
}

export type Slice = { key: string; label: string; color: string; value: number };
/** Shares are always written beside the ring, so colour never carries the value. */
export function DonutChart({ label, slices, unit }: { label: string; slices: Slice[]; unit?: string }) {
  const [active, setActive] = useState<string>();
  const total = slices.reduce((sum, row) => sum + row.value, 0);
  if (!total) return <p className="text-sm text-muted-foreground">{commonText("common.noRecords")}</p>;
  const radius = 40, length = 2 * Math.PI * radius, shown = slices.filter(row => row.value > 0);
  const percent = (value: number) => `${(value / total * 100).toFixed(value && value / total < 0.1 ? 1 : 0)}%`;
  const chosen = slices.find(row => row.key === active);
  let offset = 0;
  return <div className="flex min-w-0 flex-wrap items-center gap-4">
    <svg role="img" aria-label={`${label}: ${shown.map(row => `${row.label} ${row.value} (${percent(row.value)})`).join(", ")}`} viewBox="0 0 100 100" className="size-32 shrink-0">
      {shown.map(row => {
        const size = row.value / total * length, gap = shown.length > 1 ? Math.min(1.5, size / 2) : 0, start = offset;
        offset += size;
        return <circle key={row.key} data-slice={row.key} cx={50} cy={50} r={radius} fill="none" strokeWidth={active === row.key ? 17 : 14} style={{ stroke: row.color }}
          strokeDasharray={`${size - gap} ${length - size + gap}`} strokeDashoffset={-start} transform="rotate(-90 50 50)" onPointerEnter={() => setActive(row.key)} onPointerLeave={() => setActive(undefined)} />;
      })}
      <text x={50} y={50} textAnchor="middle" className="fill-foreground text-[15px] font-semibold">{(chosen?.value ?? total).toLocaleString()}</text>
      <text x={50} y={62} textAnchor="middle" className="fill-muted-foreground text-[8px]">{chosen ? percent(chosen.value) : unit}</text>
    </svg>
    <ul className="min-w-36 flex-1 space-y-1 text-sm">{slices.map(row => <li key={row.key} className={cn("flex items-center gap-2 rounded px-1", active === row.key && "bg-muted")} onPointerEnter={() => setActive(row.key)} onPointerLeave={() => setActive(undefined)}>
      <span aria-hidden="true" className="size-2.5 shrink-0 rounded-sm" style={{ background: row.color }} /><span className="min-w-0 flex-1 break-words text-muted-foreground">{row.label}</span>
      <span className="shrink-0 tabular-nums">{row.value.toLocaleString()}</span><span className="w-12 shrink-0 text-right text-xs tabular-nums text-muted-foreground">{percent(row.value)}</span></li>)}</ul>
  </div>;
}

/** Weekday rows (Monday first) by hour columns, one hue from light to dark. */
export function Heatmap({ label, values, days }: { label: string; values: number[][]; days: string[] }) {
  const help = useId();
  const [active, setActive] = useState<[number, number]>();
  const max = Math.max(1, ...values.flat());
  const shade = (value: number) => value ? `color-mix(in srgb, var(--viz-1) ${Math.round(20 + value / max * 80)}%, var(--card))` : "var(--muted)";
  const hour = (value: number) => `${String(value).padStart(2, "0")}:00`;
  const text = (day: number, at: number) => `${days[day]} ${hour(at)} · ${values[day]![at]!.toLocaleString()}`;
  return <div className="min-w-0 space-y-2">
    <div className="overflow-x-auto pb-1"><div role="grid" aria-label={label} aria-describedby={help} className="grid min-w-[34rem] grid-cols-[3.5rem_repeat(24,minmax(0,1fr))] gap-0.5 text-xs">
      {values.map((row, day) => <div key={day} role="row" className="contents">
        <span role="rowheader" className="sticky left-0 z-10 truncate bg-card pr-1 leading-6 text-muted-foreground">{days[day]}</span>
        {row.map((value, at) => <span key={at} role="gridcell" data-heat={value} tabIndex={day === (active?.[0] ?? 0) && at === (active?.[1] ?? 0) ? 0 : -1} aria-label={text(day, at)}
          className="h-6 rounded-sm outline-none hover:ring-2 hover:ring-ring focus-visible:ring-2 focus-visible:ring-ring" style={{ background: shade(value) }}
          onPointerEnter={() => setActive([day, at])} onFocus={() => setActive([day, at])}
          onKeyDown={event => {
            const [y, x] = { ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1] }[event.key] ?? [0, 0];
            if (!y && !x) return;
            event.preventDefault();
            const cells = event.currentTarget.closest('[role="grid"]')!.querySelectorAll<HTMLElement>('[role="gridcell"]');
            cells[Math.max(0, Math.min(6, day + y!)) * 24 + Math.max(0, Math.min(23, at + x!))]?.focus();
          }} />)}
      </div>)}
      <span />{Array.from({ length: 24 }, (_, at) => <span key={at} aria-hidden="true" className="text-center text-[10px] tabular-nums text-muted-foreground">{at % 3 ? "" : at}</span>)}
    </div></div>
    <div id={help} className="flex min-h-5 flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
      <span role="status" className="tabular-nums text-foreground">{active ? text(...active) : ""}</span>
      <span className="inline-flex items-center gap-1">{commonText("dashboard.less")}{[0, 0.25, 0.5, 0.75, 1].map(step => <span key={step} aria-hidden="true" className="size-3 rounded-sm" style={{ background: shade(step * max) }} />)}{commonText("dashboard.more")}</span>
    </div>
  </div>;
}
