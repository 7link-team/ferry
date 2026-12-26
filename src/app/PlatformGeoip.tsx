import { Loader2, RefreshCw } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { api, errorText } from "../shared/api/api";
import { useAutoRefresh } from "../shared/api/use-auto-refresh";
import { commonText, type TextValues, useCommonTranslation } from "../shared/i18n/i18n";
import { LocationAttribution } from "../shared/ip-location";
import { formatDate } from "../shared/timezone";
import { Badge } from "../shared/ui/badge";
import { Button } from "../shared/ui/button";
import { InlineAlert, RetryButton } from "../shared/ui/inline-alert";
import { LoadingSkeleton } from "../shared/ui/loading-skeleton";
import { RefreshControl } from "../shared/ui/refresh-control";
import { href, navigate, type Route } from "./router";

const t = (key: string, values?: TextValues) => commonText(`security:geoip.${key}`, values);

type GeoDatabase = { name: string; loaded: boolean; built_at: number; updated_at: number; checked_at: number; next_at: number; size: number | null; error: string; outdated: boolean };
type GeoNode = {
  worker_id: number; hostname?: string; instance_id: string; version?: string; online: boolean; current: boolean;
  reported_at: number; updating: boolean; databases: GeoDatabase[] | null;
};
export type GeoStatus = { enabled: boolean; update_hours: number; requested_at: number; nodes: GeoNode[] };

const names: Record<string, string> = { geolite2: "GeoLite2 City", dbip: "DB-IP City Lite", ip2location: "IP2Location LITE", "ip2region-v4": "ip2region IPv4", "ip2region-v6": "ip2region IPv6" };
/** A request nobody answered in this time is not waited for any longer. */
const REQUEST_MS = 10 * 60_000;

/** Whether an online node is still to report on, or is working on, the last request. */
export function checking({ requested_at, nodes }: GeoStatus): boolean {
  const reporting = nodes.filter(node => node.online && node.databases);
  // The newest report is the server's clock; the browser's may be off.
  const now = Math.max(0, ...reporting.map(node => node.reported_at));
  return reporting.some(node => node.updating || (node.reported_at < requested_at && now - requested_at < REQUEST_MS));
}

function PlatformLink({ to, query = {}, children }: { to: Partial<Route>; query?: Record<string, string>; children: ReactNode }) {
  const target = { workspace: "_platform", mode: "view", ...to } as Route;
  return <a className="text-sm underline underline-offset-4" href={href(target, query)} onClick={event => {
    if (event.button || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault(); navigate(target, query);
  }}>{children}</a>;
}
const external = (url: string, key: string) => <a className="text-sm underline underline-offset-4" href={url} target="_blank" rel="noreferrer">{t(key)}</a>;

/** What the settings page says beside the fields: privacy, accounts and where the state is. */
export function GeoipSettingsHelp() {
  useCommonTranslation();
  return <div className="space-y-2 text-sm text-muted-foreground">
    <p>{t("privacy")}</p>
    <p>{t("accounts")}</p>
    <div className="flex flex-wrap gap-x-4 gap-y-2 text-foreground">
      {external("https://www.maxmind.com/en/geolite2/signup", "getMaxmind")}
      {external("https://lite.ip2location.com/sign-up", "getIp2location")}
      <PlatformLink to={{ item: "monitor", id: "geoip" }}>{t("openMonitor")}</PlatformLink>
    </div>
  </div>;
}

const moment = (value: number) => value ? formatDate(value, null) : "—";
const size = (value: number | null) => value == null ? "—" : `${(value / 1024 / 1024).toLocaleString(undefined, { maximumFractionDigits: 1 })} MiB`;

function State({ database }: { database: GeoDatabase }) {
  if (database.error) return <Badge variant="destructive">{t("failed")}</Badge>;
  if (database.outdated) return <Badge variant="outline" className="border-warning bg-warning text-warning-foreground">{t("outdated")}</Badge>;
  return <Badge variant={database.loaded ? "secondary" : "outline"}>{t(database.loaded ? "inUse" : "notDownloaded")}</Badge>;
}

function Node({ node }: { node: GeoNode }) {
  const title = node.hostname || node.instance_id;
  return <section aria-label={title} className="min-w-0 rounded-lg border">
    <header className="flex min-w-0 flex-wrap items-center gap-2 border-b p-3">
      <h4 className="min-w-0 break-words font-medium [overflow-wrap:anywhere]">{title}</h4>
      <span className="text-xs text-muted-foreground">workerId {node.worker_id}</span>
      <Badge variant="outline">{t("serverVersion", { version: node.version || "—" })}</Badge>
      <Badge variant={node.online ? "secondary" : "outline"}>{t(node.online ? "online" : "offline")}</Badge>
      {node.current && <Badge variant="outline">{t("current")}</Badge>}
      {node.updating && node.online && <span role="status" className="flex items-center gap-1 text-xs text-muted-foreground"><Loader2 aria-hidden className="size-3.5 animate-spin" />{t("updating")}</span>}
      <span className="text-xs text-muted-foreground sm:ml-auto">{t("reportedAt", { time: moment(node.reported_at) })}</span>
    </header>
    {!node.databases ? <p className="p-3 text-sm text-muted-foreground">{t("notReported")}</p>
      : <ul className="divide-y">{node.databases.map(database => <li key={database.name} className="min-w-0 space-y-2 p-3">
        <div className="flex flex-wrap items-center gap-2 text-sm font-medium">{names[database.name] ?? database.name}<State database={database} /></div>
        <dl className="grid grid-cols-2 gap-x-4 gap-y-2 text-sm lg:grid-cols-5">
          {([["dataVersion", database.built_at ? formatDate(database.built_at, "UTC", "date") : "—"], ["size", size(database.size)], ["updatedAt", moment(database.updated_at)], ["checkedAt", moment(database.checked_at)], ["nextAt", moment(database.next_at)]] as const)
            .map(([key, value]) => <div key={key} className="min-w-0"><dt className="text-xs text-muted-foreground">{t(key)}</dt><dd className="break-words tabular-nums">{value}</dd></div>)}
        </dl>
        {database.error && <p className="break-words text-sm text-destructive [overflow-wrap:anywhere]">{t(database.loaded ? "failedKept" : "failedRetry")} {database.error}</p>}
      </li>)}</ul>}
  </section>;
}

type GeoUpdate = {
  id: string; worker_id: number; hostname: string; name: string; origin: "manual" | "schedule"; result: "updated" | "unchanged" | "failed";
  built_before: number; built_at: number; source: string; detail: string; duration_ms: number; created_at: number;
};
type GeoUpdates = { items: GeoUpdate[]; total: number };
const HISTORY_PAGE = 10;
const release = (value: number) => value ? formatDate(value, "UTC", "date") : "—";

/** What each check led to; `refresh` changes whenever the page has read the nodes again. */
function UpdateHistory({ refresh }: { refresh: unknown }) {
  const [data, setData] = useState<GeoUpdates>();
  const [error, setError] = useState("");
  const [page, setPage] = useState(1);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let live = true;
    void api<GeoUpdates>(`/platform/monitor/geoip/updates?page=${page}&page_size=${HISTORY_PAGE}`, { cache: "no-store" })
      .then(value => { if (live) { setData(value); setError(""); } })
      .catch(cause => { if (live) setError(errorText(cause)); });
    return () => { live = false; };
  }, [page, attempt, refresh]);
  const pages = Math.max(1, Math.ceil((data?.total ?? 0) / HISTORY_PAGE));
  // Records expire, so the page being read can disappear.
  useEffect(() => { if (page > pages) setPage(pages); }, [page, pages]);
  return <section aria-label={t("history")} className="min-w-0 space-y-3">
    <h4 className="font-medium">{t("history")}</h4>
    {error && <InlineAlert action={<RetryButton onClick={() => setAttempt(count => count + 1)} />}>{error}</InlineAlert>}
    {data && !data.total && <p className="rounded-md border border-dashed p-3 text-sm text-muted-foreground">{t("historyEmpty")}</p>}
    {!!data?.items.length && <ul className="min-w-0 divide-y rounded-lg border">{data.items.map(row => <li key={row.id} className="min-w-0 space-y-1 p-3">
      <div className="flex min-w-0 flex-wrap items-center gap-2 text-sm">
        <Badge variant={row.result === "failed" ? "destructive" : row.result === "updated" ? "default" : "secondary"}>{t(`result.${row.result}`)}</Badge>
        <span className="font-medium">{names[row.name] ?? row.name}</span>
        <span className="min-w-0 break-words text-muted-foreground [overflow-wrap:anywhere]">{row.hostname || `workerId ${row.worker_id}`}</span>
        <time className="text-xs text-muted-foreground sm:ml-auto" dateTime={new Date(row.created_at).toISOString()}>{formatDate(row.created_at, null)}</time>
      </div>
      <p className="break-words text-xs text-muted-foreground [overflow-wrap:anywhere]">
        {[t(`origin.${row.origin}`), row.result !== "failed" && `${t("dataVersion")} ${row.result === "updated" ? `${release(row.built_before)} → ${release(row.built_at)}` : release(row.built_at)}`,
          row.source, t("took", { seconds: (row.duration_ms / 1000).toLocaleString(undefined, { maximumFractionDigits: 1 }) })].filter(Boolean).join(" · ")}
      </p>
      {row.detail && <p className={`break-words text-xs [overflow-wrap:anywhere] ${row.result === "failed" ? "text-destructive" : "text-muted-foreground"}`}>{row.result !== "failed" && `${t("fallback")} `}{row.detail}</p>}
    </li>)}</ul>}
    {pages > 1 && <div className="flex flex-wrap items-center gap-3">
      <Button type="button" variant="outline" className="min-h-11" disabled={page <= 1} onClick={() => setPage(page - 1)}>{commonText("security:previousPage")}</Button>
      <span className="text-sm tabular-nums text-muted-foreground">{page} / {pages}</span>
      <Button type="button" variant="outline" className="min-h-11" disabled={page >= pages} onClick={() => setPage(page + 1)}>{commonText("security:nextPage")}</Button>
    </div>}
  </section>;
}

export function PlatformGeoip() {
  useCommonTranslation();
  const [data, setData] = useState<GeoStatus>();
  const [error, setError] = useState("");
  const [pending, setPending] = useState(false);
  const [asking, setAsking] = useState(false);
  const [interval, setInterval] = useState(30);
  const sequence = useRef(0);
  const load = useCallback(async () => {
    const current = ++sequence.current;
    setPending(true);
    try {
      const value = await api<GeoStatus>("/platform/monitor/geoip", { cache: "no-store" });
      if (current === sequence.current) { setData(value); setError(""); }
    } catch (cause) { if (current === sequence.current) setError(errorText(cause)); }
    finally { if (current === sequence.current) setPending(false); }
  }, []);
  useEffect(() => { void load(); return () => { sequence.current++; }; }, [load]);
  const busy = !!data && checking(data);
  // A check under way is followed closely, whatever interval was chosen.
  const remaining = useAutoRefresh(busy ? 3 : interval, load, pending);
  const started = useRef(false);
  useEffect(() => { if (started.current && !asking && !busy) { started.current = false; toast.success(t("checked")); } }, [asking, busy]);
  const check = async () => {
    setAsking(true);
    try {
      await api("/platform/monitor/geoip/updates", { method: "POST", body: "{}" });
      await load(); started.current = true;
    } catch (cause) { setError(errorText(cause)); } finally { setAsking(false); }
  };
  const online = data?.nodes.filter(node => node.online) ?? [];
  const versions = [...new Set(online.map(node => node.version || "—"))];
  const behind = online.some(node => node.databases?.some(database => database.outdated));
  const empty = !!data?.enabled && online.every(node => !node.databases?.some(database => database.updated_at || database.checked_at || database.error));
  const families = [...new Set(online.flatMap(node => node.databases ?? []).filter(database => database.loaded).map(database => database.name.replace(/-v[46]$/, "")))];
  return <div className="min-h-0 min-w-0 flex-1 space-y-4 overflow-auto pb-4">
    <div className="flex flex-wrap items-center gap-3">
      <h3 className="mr-auto font-semibold">{commonText("resource-domain:monitor.geoip")}</h3>
      <PlatformLink to={{ item: "settings", id: "1", mode: "edit" }} query={{ section: "geoip" }}>{t("openSettings")}</PlatformLink>
      <Button type="button" variant="outline" size="sm" className="max-lg:min-h-11" disabled={!data?.enabled || asking || busy} onClick={() => void check()}>
        {asking || busy ? <Loader2 className="size-4 animate-spin" /> : <RefreshCw className="size-4" />}{t(asking || busy ? "checking" : "checkNow")}
      </Button>
      <RefreshControl loading={pending} interval={interval} remaining={remaining} onRefresh={() => void load()} onIntervalChange={setInterval} />
    </div>
    <p className="text-sm text-muted-foreground">{t("help", { hours: data?.update_hours ?? 8 })}</p>
    {error && <InlineAlert action={<RetryButton disabled={pending} onClick={() => void load()} />}>{error}</InlineAlert>}
    {!data && pending && <LoadingSkeleton variant="page" />}
    {data && !data.enabled && <p role="status" className="rounded-md border border-dashed p-3 text-sm">{t("disabled")}</p>}
    {empty && !busy && <p role="status" className="rounded-md border border-dashed p-3 text-sm text-muted-foreground">{t("empty")}</p>}
    {versions.length > 1 && <InlineAlert className="border-warning/60 bg-warning/10 text-foreground">{t("mixedServers", { versions: versions.join(" / ") })}</InlineAlert>}
    {behind && <InlineAlert className="border-warning/60 bg-warning/10 text-foreground">{t("mixedData")}</InlineAlert>}
    {data?.nodes.map(node => <Node key={node.worker_id} node={node} />)}
    {data && <UpdateHistory refresh={data} />}
    <LocationAttribution names={families} />
  </div>;
}
