import { useEffect, useState } from "react";
import { cn } from "cn";
import { api, errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { currentLocale } from "../../shared/i18n/locale";
import { useQueryValue } from "../../shared/routing/url-state";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { ChartCard, ColumnChart, DonutChart, Heatmap, LineChart, niceDuration, type Slice } from "./charts";

type Counts = { succeeded: number; failed: number; other: number };
type Kind = { succeeded: number[]; failed: number[]; other: number[]; duration_ms: (number | null)[]; duration_total: { count: number; ms: number }; previous: Counts };
export type Statistics = {
  timezone: string; dates: string[]; series: Record<string, Kind>; heatmap: number[][]; alerts: number[] | null;
  work_items: Record<string, number> | null; failing_pipelines: { id: string; name: string; total: number; failed: number }[] | null;
};
const RANGES = [7, 30, 90] as const;
/** Colour follows the kind of execution, never its position in the response. */
const kinds = [
  ["pipeline-runs", "dashboard.pipelineRuns", "var(--viz-1)"],
  ["deployment-revisions", "dashboard.revisions", "var(--viz-2)"],
  ["workflow-executions", "dashboard.workflowRuns", "var(--viz-3)"],
  ["cron-runs", "dashboard.cronRuns", "var(--viz-4)"],
] as const;
const results = [
  ["succeeded", "dashboard.succeeded", "var(--viz-good)"],
  ["failed", "dashboard.failed", "var(--viz-bad)"],
  ["other", "dashboard.otherResult", "var(--viz-muted)"],
] as const;
const hostStates = [["online", "dashboard.online", "var(--viz-good)"], ["offline", "dashboard.offline", "var(--viz-bad)"], ["unknown", "dashboard.unknown", "var(--viz-muted)"]] as const;
const workStates = [["todo", "var(--viz-muted)"], ["in_progress", "var(--viz-1)"], ["review", "var(--viz-2)"], ["done", "var(--viz-3)"], ["closed", "var(--viz-4)"]] as const;

const sum = (values: number[]) => values.reduce((total, value) => total + value, 0);
export function formatDuration(ms: number): string {
  if (ms > 0 && ms < 1000) return `${Math.round(ms)} ms`;
  const seconds = Math.round(ms / 1000);
  if (seconds < 60) return `${seconds} s`;
  const minutes = Math.floor(seconds / 60);
  return minutes < 60 ? `${minutes} m${seconds % 60 ? ` ${seconds % 60} s` : ""}` : `${Math.floor(minutes / 60)} h${minutes % 60 ? ` ${minutes % 60} m` : ""}`;
}
const rate = (row: Pick<Counts, "succeeded" | "failed">) => row.succeeded + row.failed ? `${(row.succeeded / (row.succeeded + row.failed) * 100).toFixed(1)}%` : "—";
/** Monday first, matching the server's rows. */
const weekdays = () => Array.from({ length: 7 }, (_, index) => new Date(Date.UTC(2024, 0, 1 + index)).toLocaleDateString(currentLocale(), { weekday: "short", timeZone: "UTC" }));

function Tile({ label, value, help, previous }: { label: string; value: string; help?: string; previous?: string }) {
  return <div className="min-w-0 rounded-md border bg-card p-3" title={help}>
    <h3 className="truncate text-xs text-muted-foreground">{label}</h3>
    <p className="mt-1 text-2xl font-semibold tabular-nums">{value}</p>
    <p className="truncate text-xs text-muted-foreground">{previous === undefined ? help : commonText("dashboard.previous", { value: previous })}</p>
  </div>;
}

export function DashboardStatistics({ workspace, attempt, hosts }: { workspace: string; attempt: number; hosts?: Record<string, number> | undefined }) {
  const [saved, setDays] = useQueryValue("days", 30);
  const days = RANGES.find(value => value === saved) ?? 30;
  const [data, setData] = useState<Statistics>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(true);
  useEffect(() => {
    const controller = new AbortController();
    setBusy(true); setError("");
    void api<Statistics>(`/workspaces/${workspace}/dashboard/statistics?days=${days}`, { signal: controller.signal })
      .then(setData)
      .catch(cause => { if (!controller.signal.aborted) setError(errorText(cause)); })
      .finally(() => { if (!controller.signal.aborted) setBusy(false); });
    return () => controller.abort();
  }, [workspace, days, attempt]);

  const shown = data ? kinds.flatMap(([key, label, color]) => data.series[key] ? [{ key, label: commonText(label), color, row: data.series[key]! }] : []) : [];
  const totals = { succeeded: 0, failed: 0, other: 0 }, previous = { succeeded: 0, failed: 0, other: 0 };
  let timed = 0, elapsed = 0;
  for (const { row } of shown) {
    for (const [key] of results) { totals[key] += sum(row[key]); previous[key] += row.previous[key]; }
    timed += row.duration_total.count; elapsed += row.duration_total.ms;
  }
  const all = totals.succeeded + totals.failed + totals.other;
  const daily = (key: keyof Counts) => data!.dates.map((_, index) => sum(shown.map(({ row }) => row[key][index]!)));
  const slices = <T extends readonly (readonly [string, string, string])[]>(rows: T, values: Record<string, number>): Slice[] => rows.map(([key, label, color]) => ({ key, label: commonText(label), color, value: values[key] ?? 0 }));
  const durations = shown.filter(({ row }) => row.duration_ms.some(value => value !== null));
  const worst = data?.failing_pipelines ?? [];
  return <section data-dashboard-statistics aria-label={commonText("dashboard.trends")} className="dashboard-viz min-w-0 space-y-4">
    <div className="flex flex-wrap items-center gap-3">
      <h2 className="font-medium">{commonText("dashboard.trends")}</h2>
      <div role="group" aria-label={commonText("dashboard.range")} className="flex rounded-md border p-0.5">
        {RANGES.map(value => <button key={value} type="button" aria-pressed={days === value} onClick={() => setDays(value)}
          className={cn("min-h-11 rounded px-3 text-sm sm:min-h-8", days === value ? "bg-accent font-medium" : "text-muted-foreground hover:bg-accent/50")}>{commonText("dashboard.days", { count: value })}</button>)}
      </div>
      {data && <span className="text-xs text-muted-foreground">{commonText("dashboard.zone", { zone: data.timezone })}</span>}
    </div>
    {error && <InlineAlert>{error}</InlineAlert>}
    {!data && busy && !error && <LoadingSkeleton variant="page" />}
    {data && <div aria-busy={busy} className={cn("space-y-4 transition-opacity", busy && "opacity-60")}>
      {!!shown.length && <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
        <Tile label={commonText("dashboard.totalRuns")} value={all.toLocaleString()} previous={(previous.succeeded + previous.failed + previous.other).toLocaleString()} />
        <Tile label={commonText("dashboard.successRate")} value={rate(totals)} help={commonText("dashboard.successRateHelp")} previous={rate(previous)} />
        <Tile label={commonText("dashboard.failedRuns")} value={totals.failed.toLocaleString()} previous={previous.failed.toLocaleString()} />
        <Tile label={commonText("dashboard.averageDuration")} value={timed ? formatDuration(elapsed / timed) : "—"} help={commonText("dashboard.averageDurationHelp")} />
      </div>}
      {!!shown.length && !all && <p className="rounded-md border p-4 text-sm text-muted-foreground">{commonText("dashboard.noRuns")}</p>}
      <div className="grid min-w-0 gap-4 lg:grid-cols-2">
        {all > 0 && <>
          <ChartCard title={commonText("dashboard.runsPerDay")}><LineChart label={commonText("dashboard.runsPerDay")} dates={data.dates}
            series={shown.map(({ key, label, color, row }) => ({ key, label, color, values: data.dates.map((_, index) => row.succeeded[index]! + row.failed[index]! + row.other[index]!) }))} /></ChartCard>
          <ChartCard title={commonText("dashboard.resultsPerDay")}><ColumnChart label={commonText("dashboard.resultsPerDay")} dates={data.dates}
            series={results.map(([key, label, color]) => ({ key, label: commonText(label), color, values: daily(key) }))} /></ChartCard>
          {!!durations.length && <ChartCard title={commonText("dashboard.durationPerDay")}><LineChart label={commonText("dashboard.durationPerDay")} dates={data.dates} format={formatDuration} bound={niceDuration}
            series={durations.map(({ key, label, color, row }) => ({ key, label, color, values: row.duration_ms }))} /></ChartCard>}
          <ChartCard title={commonText("dashboard.resultShare")}><DonutChart label={commonText("dashboard.resultShare")} slices={slices(results, totals)} /></ChartCard>
          <ChartCard className="lg:col-span-2" title={commonText("dashboard.activityHeatmap")} help={commonText("dashboard.activityHeatmapHelp")}><Heatmap label={commonText("dashboard.activityHeatmap")} values={data.heatmap} days={weekdays()} /></ChartCard>
        </>}
        {data.failing_pipelines && all > 0 && <ChartCard title={commonText("dashboard.failingPipelines")}>
          {worst.length ? <ul className="space-y-3">{worst.map(row => <li key={row.id} className="min-w-0 text-sm">
            <div className="flex min-w-0 items-baseline justify-between gap-3"><span className="min-w-0 truncate" title={row.name}>{row.name || row.id}</span><span className="shrink-0 text-xs tabular-nums text-muted-foreground">{commonText("dashboard.failedOfTotal", { failed: row.failed, total: row.total })}</span></div>
            <div aria-hidden="true" className="mt-1 h-2 rounded-sm bg-muted"><div className="h-full rounded-sm" style={{ width: `${row.failed / worst[0]!.failed * 100}%`, background: "var(--viz-bad)" }} /></div>
          </li>)}</ul> : <p className="text-sm text-muted-foreground">{commonText("dashboard.noFailures")}</p>}
        </ChartCard>}
        {data.alerts && <ChartCard title={commonText("dashboard.alertsPerDay")}><ColumnChart label={commonText("dashboard.alertsPerDay")} dates={data.dates}
          series={[{ key: "alerts", label: commonText("dashboard.count"), color: "var(--viz-2)", values: data.alerts }]} /></ChartCard>}
        {hosts && <ChartCard title={commonText("dashboard.hostShare")}><DonutChart label={commonText("dashboard.hostShare")} slices={slices(hostStates, hosts)} /></ChartCard>}
        {data.work_items && <ChartCard title={commonText("dashboard.workShare")}><DonutChart label={commonText("dashboard.workShare")}
          slices={slices(workStates.map(([key, color]) => [key, `dashboard.work.${key}`, color] as const), data.work_items)} /></ChartCard>}
      </div>
    </div>}
  </section>;
}
