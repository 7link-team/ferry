import { useEffect, useMemo, useState, type ReactNode } from "react";
import { ChevronDown, Filter, GitCommitHorizontal, Search, Users } from "lucide-react";
import { errorText } from "../../shared/api/api";
import { listResource, type Envelope } from "../../shared/api/resource";
import { commonText, insightText } from "../../shared/i18n/i18n";
import { useWorkspaceTimezone, WorkspaceDate } from "../../shared/timezone";
import { currentLocale } from "../../shared/i18n/locale";
import { Button } from "../../shared/ui/button";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { AutoForm } from "../../shared/forms/auto-form";
import { AutoTable } from "../../shared/tables/auto-table";
import { FilterField } from "../resources/ResourceTable";
import { metricClass } from "../../features/code-insights/AnalysisTooltip";
import { AnalysisTotals } from "../../features/code-insights/AnalysisOverview";
import { AnalysisSummary, analysisDatePresets, analysisDateRange, analysisFilters, analysisReport, type Row } from "../../features/code-insights/analysis-config";

type Scope = "connection" | "insight";
type Conditions = Record<string, string>;
type Load = { data?: Envelope<Row>; error?: string; loading: boolean };

/** Loads one report page; reloads when the inputs change. */
export function useInsightReport(workspace: string, connectionId: string, scope: Scope, kind: string, params: Conditions, refreshKey: number): Load {
  const timezone = useWorkspaceTimezone();
  const config = useMemo(() => analysisReport(workspace, connectionId, kind, scope, timezone), [workspace, connectionId, kind, scope, timezone]);
  const key = JSON.stringify(params);
  const [state, setState] = useState<Load>({ loading: true });
  useEffect(() => {
    const controller = new AbortController();
    setState(previous => ({ ...previous, loading: true, error: "" }));
    void listResource<Row>(workspace, config.resource, { ...config.fixed, ...JSON.parse(key) as Conditions }, controller.signal, config.endpoint)
      .then(data => { if (!controller.signal.aborted) setState({ data, loading: false }); })
      .catch(error => { if (!controller.signal.aborted) setState(previous => ({ ...previous, error: errorText(error), loading: false })); });
    return () => controller.abort();
  }, [workspace, config, key, refreshKey]);
  return state;
}

const list = (value: string | undefined) => (value ?? "").split(",").map(item => item.trim()).filter(Boolean);
const number = (value: unknown) => Number(value ?? 0).toLocaleString();
const author = (row: Row) => String(row.nickname || row.name || row.email || "—");
/** The analyzer's own keys; the rest of the shared filters live under "More conditions". */
const own = new Set(["since", "until", "authors", "repos", "geEffective", "leEffective"]);

function Panel({ title, icon, children, open: initial = true }: { title: string; icon: ReactNode; children: ReactNode; open?: boolean }) {
  const [open, setOpen] = useState(initial);
  return <section className="overflow-hidden rounded-xl border bg-card">
    <button type="button" aria-expanded={open} onClick={() => setOpen(value => !value)}
      className="flex min-h-10 w-full items-center gap-2 bg-primary px-3 text-sm font-medium text-primary-foreground">
      {icon}<span className="flex-1 text-left">{title}</span><ChevronDown aria-hidden className={`size-4 transition-transform ${open ? "" : "-rotate-90"}`} />
    </button>
    {open && <div className="space-y-2 p-3">{children}</div>}
  </section>;
}

/** A checkbox list whose "All" entry clears the selection. */
function Choices({ label, options, selected, onChange }: { label: string; options: { value: string; label: string; hint?: string }[]; selected: string[]; onChange: (next: string[]) => void }) {
  const picked = new Set(selected);
  // A selected entry with no activity in the range stays visible so it can be cleared.
  const all: { value: string; label: string; hint?: string }[] = [...options, ...selected.filter(value => !options.some(option => option.value === value)).map(value => ({ value, label: value }))];
  return <div role="group" aria-label={label} className="max-h-64 space-y-1 overflow-y-auto text-sm">
    <label className="flex min-h-7 items-center gap-2"><input type="checkbox" checked={!picked.size} onChange={() => onChange([])} />{insightText("全部")}</label>
    {all.map(option => <label key={option.value} className="flex min-h-7 min-w-0 items-center gap-2">
      <input type="checkbox" checked={picked.has(option.value)} onChange={() => onChange(picked.has(option.value) ? selected.filter(value => value !== option.value) : [...selected, option.value])} />
      <span className="min-w-0 truncate" title={option.label}>{option.label}</span>
      {option.hint && <span className="shrink-0 text-xs text-muted-foreground">{option.hint}</span>}
    </label>)}
  </div>;
}

function Filters({ workspace, connectionId, scope, conditions, refreshKey, onChange }: { workspace: string; connectionId: string; scope: Scope; conditions: Conditions; refreshKey: number; onChange: (next: Conditions) => void }) {
  const timezone = useWorkspaceTimezone();
  // Candidates come from the selected time range only, never from the selection itself.
  const range = { since: conditions.since ?? "", until: conditions.until ?? "", page: "1", page_size: "500" };
  const people = useInsightReport(workspace, connectionId, scope, "ranking", range, refreshKey);
  const projects = useInsightReport(workspace, connectionId, scope, "repositories", range, refreshKey);
  const [effective, setEffective] = useState({ geEffective: conditions.geEffective ?? "", leEffective: conditions.leEffective ?? "" });
  useEffect(() => setEffective({ geEffective: conditions.geEffective ?? "", leEffective: conditions.leEffective ?? "" }), [conditions.geEffective, conditions.leEffective]);
  const set = (patch: Conditions) => onChange({ ...conditions, ...patch });
  const more = analysisFilters.filter(filter => !own.has(filter.key));
  const extra = JSON.stringify(more.map(filter => conditions[filter.key] ?? ""));
  const [draft, setDraft] = useState<Conditions>({});
  useEffect(() => setDraft(Object.fromEntries(more.map(filter => [filter.key, conditions[filter.key] ?? ""]))), [extra]);
  const presets = analysisDatePresets.filter(([key]) => key !== "default");
  return <aside aria-label={insightText("条件过滤")} className="space-y-3">
    <Panel title={insightText("时间范围")} icon={<Filter aria-hidden className="size-4" />}>
      <div role="group" aria-label={timezone ? commonText("resource-domain:workspace.dateRange", { zone: timezone }) : insightText("日期快捷条件（UTC）")} className="grid grid-cols-3 gap-1">{presets.map(([key, label]) => {
        const values = analysisDateRange(key, new Date(), timezone);
        const active = (conditions.since ?? "") === values.since && (conditions.until ?? "") === values.until;
        return <Button key={key} type="button" size="xs" variant={active ? "secondary" : "ghost"} aria-pressed={active} onClick={() => set(values)}>{insightText(label)}</Button>;
      })}</div>
      {(["since", "until"] as const).map(key => <label key={key} className="block space-y-1 text-xs text-muted-foreground">
        <span>{timezone ? commonText(`resource-domain:workspace.${key}`, { zone: timezone }) : insightText(key === "since" ? "起始日期（UTC）" : "截止日期（UTC）")}</span>
        <input type="date" value={conditions[key] ?? ""} onChange={event => set({ [key]: event.target.value })} className="h-9 w-full rounded-md border bg-background px-2 text-sm text-foreground" />
      </label>)}
      <AutoForm aria-label={insightText("有效变更")} className="grid grid-cols-2 gap-2" onSubmit={event => { event.preventDefault(); set(effective); }}>
        {(["geEffective", "leEffective"] as const).map(key => <label key={key} className="space-y-1 text-xs text-muted-foreground">
          <span>{key === "geEffective" ? insightText("有效≥") : insightText("有效≤")}</span>
          <input type="number" min={0} inputMode="numeric" value={effective[key]} onChange={event => setEffective(value => ({ ...value, [key]: event.target.value }))}
            onBlur={() => effective[key] !== (conditions[key] ?? "") && set(effective)}
            onKeyDown={event => { if (event.key === "Enter") { event.preventDefault(); set(effective); } }} className="h-9 w-full rounded-md border bg-background px-2 text-sm text-foreground" />
        </label>)}
      </AutoForm>
    </Panel>
    <Panel title={insightText("贡献者")} icon={<Users aria-hidden className="size-4" />}>
      {people.error && <InlineAlert>{people.error}</InlineAlert>}
      <Choices label={insightText("贡献者")} selected={list(conditions.authors)} onChange={next => set({ authors: next.join(",") })}
        options={(people.data?.items ?? []).map(row => ({ value: String(row.authorKey ?? row.id), label: author(row) }))} />
    </Panel>
    <Panel title={insightText("项目")} icon={<GitCommitHorizontal aria-hidden className="size-4" />}>
      {projects.error && <InlineAlert>{projects.error}</InlineAlert>}
      <Choices label={insightText("项目")} selected={list(conditions.repos)} onChange={next => set({ repos: next.join(",") })}
        options={(projects.data?.items ?? []).map(row => ({ value: String(row.id), label: String(row.repository ?? row.id), hint: insightText("contributorCount", { count: Number(row.contributors ?? 0) }) }))} />
    </Panel>
    <Panel title={insightText("更多条件")} icon={<Filter aria-hidden className="size-4" />} open={more.some(filter => !!conditions[filter.key])}>
      <AutoForm aria-label={insightText("更多条件")} className="space-y-2" onSubmit={event => { event.preventDefault(); set(draft); }}>
        {more.map(filter => <FilterField key={filter.key} filter={filter} value={draft[filter.key] ?? ""} onChange={value => setDraft(previous => ({ ...previous, [filter.key]: value }))} />)}
        <Button type="submit" size="sm" className="w-full"><Search />{commonText("common.search")}</Button>
      </AutoForm>
    </Panel>
  </aside>;
}

const columns = [["commits", "提交"], ["additions", "新增"], ["deletions", "删除"], ["effectives", "有效"], ["projects", "项目"]] as const;

function Contributors({ state, conditions }: { state: Load; conditions: Conditions }) {
  const since = conditions.since || "…", until = conditions.until || "…";
  const range = conditions.since || conditions.until ? insightText("timeRange", { since, until }) : insightText("timeRangeAll");
  return <section aria-label={insightText("贡献者统计")} className="overflow-hidden rounded-xl border bg-card">
    <h3 className="px-4 pt-3 pb-2 font-semibold">{insightText("贡献者")}</h3>
    {state.error && <InlineAlert className="mx-4 mb-2">{state.error}</InlineAlert>}
    {state.loading && !state.data ? <LoadingSkeleton variant="inline" className="px-4 pb-3" label={insightText("正在加载分析数据")} /> :
      <AutoTable<Row> data={state.data?.items ?? []} rowKey={row => String(row.authorKey ?? row.id)} pageSize={500} pagination={false} layout="auto" minWidth={0} className="[&>div]:rounded-none [&>div]:border-x-0" empty={insightText("暂无已采集数据")} defaultSort={{ field: "effectives", direction: "desc" }}
        columns={[
          { field: "nickname", name: insightText("姓名"), render: (_value, row) => <span className="block max-w-40 truncate font-medium text-primary" title={[row.name, row.email].filter(Boolean).join(" · ")}>{author(row)}</span> },
          ...columns.map(([key, label]) => ({ field: key, name: insightText(label), sortable: true, align: "right" as const,
            render: (value: unknown) => <span className={`font-semibold tabular-nums ${metricClass(key)}`}>{number(value)}</span> })),
        ]} />}
    <p className="border-t px-4 py-2 text-xs text-muted-foreground">{range}</p>
  </section>;
}

function CommitLog({ workspace, connectionId, scope, conditions, refreshKey }: { workspace: string; connectionId: string; scope: Scope; conditions: Conditions; refreshKey: number }) {
  const [size, setSize] = useState(50);
  useEffect(() => setSize(50), [conditions]);
  const state = useInsightReport(workspace, connectionId, scope, "commits", { ...conditions, page: "1", page_size: String(size) }, refreshKey);
  const rows = state.data?.items ?? [];
  return <section aria-label={insightText("提交日志")} className={`flex min-h-0 flex-col overflow-hidden rounded-xl border bg-card ${scope === "insight" ? "min-[75rem]:h-full" : "xl:max-h-[calc(100dvh-10rem)]"}`}>
    <h3 className="flex shrink-0 items-center gap-2 border-b px-4 py-3 font-semibold"><GitCommitHorizontal aria-hidden className="size-4" />{insightText("提交日志")}<span className="ml-auto text-xs font-normal text-muted-foreground tabular-nums">{state.data ? number(state.data.total) : ""}</span></h3>
    {state.error && <InlineAlert className="m-3">{state.error}</InlineAlert>}
    <ol className="min-h-0 flex-1 divide-y overflow-y-auto overscroll-y-contain">
      {state.loading && !state.data && <li className="p-4"><LoadingSkeleton variant="inline" label={insightText("正在加载分析数据")} /></li>}
      {state.data && !rows.length && <li className="p-6 text-center text-sm text-muted-foreground">{insightText("暂无已采集数据")}</li>}
      {rows.map(row => {
        const sha = String(row.commitHash ?? "");
        const safe = typeof row.commitUrl === "string" && /^https?:\/\//i.test(row.commitUrl) ? row.commitUrl : "";
        return <li key={String(row.id)} data-commit className="space-y-1 px-4 py-2.5 text-xs">
          {safe ? <a href={safe} target="_blank" rel="noopener noreferrer" className="block truncate font-mono text-primary underline-offset-4 hover:underline" aria-label={insightText("viewCommit", { sha })}>{sha}</a>
            : <span className="block truncate font-mono text-primary">{sha}</span>}
          <p className="line-clamp-2 text-sm break-words text-foreground">{String(row.message ?? "").split("\n")[0]}</p>
          <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-muted-foreground">
            <span className="min-w-0 truncate">{String(row.repository ?? "—")}</span>
            <span className="ml-auto flex gap-2 tabular-nums"><span className={metricClass("additions")}>+{number(row.additions)}</span><span className={metricClass("deletions")}>-{number(row.deletions)}</span><span className={metricClass("effectives")}>{number(row.effectives)}</span></span>
          </div>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="rounded bg-primary px-1.5 py-0.5 font-medium text-primary-foreground">{author(row)}</span>
            <span className="tabular-nums text-muted-foreground">{typeof row.committerDate === "number" && row.committerDate > 0 ? <WorkspaceDate value={row.committerDate} locale={currentLocale()} /> : "—"}</span>
          </div>
        </li>;
      })}
    </ol>
    {state.data && rows.length < state.data.total && <div className="shrink-0 border-t p-2"><Button type="button" size="sm" variant="ghost" className="w-full" disabled={state.loading} onClick={() => setSize(value => Math.min(500, value + 50))}>{insightText("加载更多")}</Button></div>}
  </section>;
}

function Trend({ workspace, connectionId, scope, conditions, refreshKey }: { workspace: string; connectionId: string; scope: Scope; conditions: Conditions; refreshKey: number }) {
  const [period, setPeriod] = useState(conditions.period || "day");
  const trend = useInsightReport(workspace, connectionId, scope, "period", { ...conditions, period, page: "1", page_size: "1" }, refreshKey);
  const heatmap = useInsightReport(workspace, connectionId, scope, "heatmap", { ...conditions, page: "1", page_size: "1" }, refreshKey);
  return <>
    <section aria-label={insightText("提交统计")} className="space-y-2 rounded-xl border bg-card p-3">
      <div className="flex flex-wrap items-center gap-1" role="group" aria-label={insightText("统计周期")}>
        {(["day", "week", "month"] as const).map(value => <Button key={value} type="button" size="xs" variant={period === value ? "secondary" : "ghost"} aria-pressed={period === value} onClick={() => setPeriod(value)}>{insightText(value === "day" ? "日" : value === "week" ? "周" : "月")}</Button>)}
      </div>
      {trend.error && <InlineAlert>{trend.error}</InlineAlert>}
      {trend.data ? <AnalysisSummary data={{ ...trend.data, coverage: undefined }} kind="period" /> : trend.loading && <LoadingSkeleton variant="inline" label={insightText("正在加载分析数据")} />}
    </section>
    {heatmap.error && <InlineAlert>{heatmap.error}</InlineAlert>}
    {heatmap.data && <AnalysisSummary data={{ ...heatmap.data, coverage: undefined }} kind="heatmap" />}
  </>;
}

/** Three columns: filters, statistics, commit log (gitinsight's analyzer). */
export function InsightAnalyzer({ workspace, connectionId, scope, conditions, refreshKey, onChange }: { workspace: string; connectionId: string; scope: Scope; conditions: Conditions; refreshKey: number; onChange: (next: Conditions) => void }) {
  const ranking = useInsightReport(workspace, connectionId, scope, "ranking", { ...conditions, page: "1", page_size: "500" }, refreshKey);
  const totals = useInsightReport(workspace, connectionId, scope, "overview", { ...conditions, page: "1", page_size: "10" }, refreshKey);
  const desktopPane = scope === "insight" ? "min-[75rem]:min-h-0 min-[75rem]:overflow-y-auto min-[75rem]:overscroll-y-contain" : "";
  return <div className={`grid min-w-0 gap-4 lg:grid-cols-[15rem_minmax(0,1fr)] ${scope === "insight"
    ? "min-[75rem]:min-h-0 min-[75rem]:flex-1 min-[75rem]:grid-cols-[15rem_minmax(0,1fr)_20rem] min-[75rem]:grid-rows-[minmax(0,1fr)]"
    : "items-start xl:grid-cols-[15rem_minmax(0,1fr)_20rem]"}`}>
    <div className={`min-w-0 ${desktopPane}`}><Filters {...{ workspace, connectionId, scope, conditions, refreshKey, onChange }} /></div>
    <div className={`min-w-0 space-y-4 ${desktopPane}`}>
      <AnalysisTotals state={totals} />
      <Contributors state={ranking} conditions={conditions} />
      <Trend {...{ workspace, connectionId, scope, conditions, refreshKey }} />
    </div>
    <div className={`min-h-0 min-w-0 lg:col-span-2 ${scope === "insight" ? "min-[75rem]:col-span-1" : "xl:col-span-1"}`}><CommitLog {...{ workspace, connectionId, scope, conditions, refreshKey }} /></div>
  </div>;
}
