import { useWorkspaceTimezone, dayKey, nextDayAt } from "../../shared/timezone";
import { useCallback, useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { useAutoRefresh } from "../../shared/api/use-auto-refresh";
import { RefreshControl } from "../../shared/ui/refresh-control";
import { useTranslation } from "react-i18next";
import { analysisConfig, analysisFilters, analysisReport } from "../../features/code-insights/analysis-config";
import { InsightAnalyzer } from "./InsightAnalyzer";
import { AnalysisOverview } from "../../features/code-insights/AnalysisOverview";
import { insightText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { ResourceForm } from "../resources/ResourceForm";
import { readFilters, ResourceTable, writeFilters } from "../resources/ResourceTable";
import { useQueryValue } from "../router";
export * from "../../features/code-insights/analysis-config";

const filterKeys = [...analysisFilters.map(filter => filter.key), "period"];

/** gitinsight's three views; earlier report links open the analyzer. */
export const analysisViews = [["overview", "贡献排名"], ["analyzer", "分析器"], ["contributors", "贡献者"]] as const;

export function RepositoryAnalysis({ workspace, connectionId, permissions, scope = "connection", refreshVersion = 0, refreshContainer }: {
  workspace: string; connectionId: string; permissions: Set<string>; scope?: "connection" | "insight";
  refreshVersion?: number; refreshContainer?: HTMLElement | null;
}) {
  useTranslation("insight-domain");
  const timezone = useWorkspaceTimezone();
  const [report, setReport] = useQueryValue("analysis_report", "overview");
  const view = report === "overview" || report === "contributors" ? report : "analyzer";
  const [conditions, setConditions] = useState(() => readFilters(filterKeys));
  const [refreshKey, setRefreshKey] = useState(0);
  const [interval, setIntervalSeconds] = useState(0);
  const refresh = useCallback(() => setRefreshKey(value => value + 1), []);
  const remaining = useAutoRefresh(interval, refresh);
  useEffect(() => { if (refreshVersion) setRefreshKey(value => value + 1); }, [refreshVersion]);
  const [utcDay, setUtcDay] = useState(() => dayKey(new Date(), timezone));
  useEffect(() => {
    setUtcDay(dayKey(new Date(), timezone));
    const timer = window.setTimeout(() => setUtcDay(dayKey(new Date(), timezone)), nextDayAt(Date.now(), timezone) - Date.now() + 100);
    return () => clearTimeout(timer);
  }, [timezone, utcDay]);
  useEffect(() => {
    const sync = () => setConditions(readFilters(filterKeys));
    window.addEventListener("popstate", sync);
    return () => window.removeEventListener("popstate", sync);
  }, []);
  const form = useMemo(() => analysisConfig(workspace, connectionId, permissions), [workspace, connectionId, permissions]);
  const contributors = useMemo(() => {
    const { summary: _summary, ...config } = analysisReport(workspace, connectionId, "contributors", scope, timezone);
    return { ...config, queryPrefix: "analysis.contributors", filters: [], filterPresets: [], defaultRefresh: 0 };
  }, [workspace, connectionId, scope, timezone]);
  const commit = (next: Record<string, string>) => {
    const clean = Object.fromEntries(Object.entries(next).filter(([, value]) => value !== ""));
    setConditions(clean); writeFilters(Object.fromEntries(filterKeys.map(key => [key, clean[key] ?? ""])));
    setRefreshKey(value => value + 1);
  };
  const none = useMemo(() => ({}), []);
  const fixedAnalyzer = scope === "insight" && view === "analyzer";
  const refreshControl = <RefreshControl loading={false} interval={interval} remaining={remaining} onRefresh={refresh} onIntervalChange={setIntervalSeconds} compact={!!refreshContainer} />;
  return <div className={scope === "insight" ? `flex min-w-0 shrink-0 flex-col gap-4 ${fixedAnalyzer ? "min-[75rem]:min-h-0 min-[75rem]:flex-1" : ""}` : "flex min-h-0 flex-1 flex-col gap-4 overflow-auto"}>
    {scope === "connection" && <ResourceForm config={form} workspace={workspace} permissions={permissions} showViewNavigation={false} />}
    <section className={`flex min-w-0 flex-col gap-4 ${fixedAnalyzer ? "min-[75rem]:min-h-0 min-[75rem]:flex-1" : ""}`} aria-label={insightText("贡献分析报告")}>
      {refreshContainer ? createPortal(refreshControl, refreshContainer) : <div className="sticky top-0 z-10 flex shrink-0 flex-wrap items-center gap-1 bg-background" aria-label={insightText("报告维度")}>
        {scope === "connection" && analysisViews.map(([key, label]) => <Button key={key} size="sm" variant={view === key ? "secondary" : "ghost"} aria-pressed={view === key} onClick={() => setReport(key)}>{insightText(label)}</Button>)}
        <div className="ml-auto">{refreshControl}</div>
      </div>}
      {view === "overview" ? <AnalysisOverview workspace={workspace} connectionId={connectionId} scope={scope} day={utcDay} conditions={none} refreshKey={refreshKey} onOpen={(_kind, dates) => { commit({ ...conditions, since: dates.since!, until: dates.until! }); setReport("analyzer"); }} />
        : view === "analyzer" ? <InsightAnalyzer workspace={workspace} connectionId={connectionId} scope={scope} conditions={conditions} refreshKey={refreshKey} onChange={commit} />
        : <div className="flex min-h-[28rem] flex-col"><ResourceTable key={`${connectionId}/contributors`} config={contributors} workspace={workspace} permissions={permissions} conditions={none} refreshKey={refreshKey} hideToolbar /></div>}
    </section>
  </div>;
}
