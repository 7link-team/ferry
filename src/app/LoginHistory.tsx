import { UserRound } from "lucide-react";
import { useEffect, useState } from "react";
import { api, errorText } from "../shared/api/api";
import { commonText as t, useCommonTranslation } from "../shared/i18n/i18n";
import { type IpLocation, LocationAttribution, locationText } from "../shared/ip-location";
import type { ListConfig } from "../shared/resources/types";
import { formatDate } from "../shared/timezone";
import { Badge } from "../shared/ui/badge";
import { Button } from "../shared/ui/button";
import { InlineAlert, RetryButton } from "../shared/ui/inline-alert";
import { usePhone } from "../shared/ui/use-phone";
import { useQueryValue } from "./router";
import { ClientDetails, deviceSummary, kindLabel, sessionName, type Session } from "./AccountSessions";
import { ResourceTable } from "./resources/ResourceTable";

export type LoginRecord = {
  id: string; user_id: string; user_name?: string | null; user_email?: string | null;
  result: "success" | "failed"; method: string; reason: string;
  ip: string; user_agent: string; location: IpLocation | null; created_at: number;
};
type Page = { items: LoginRecord[]; total: number; page: number; page_size: number; location_sources?: string[] };

const PAGE_SIZE = 10;
const methodText = (row: LoginRecord) => t(`security:loginMethod.${row.method}`);
const Result = ({ row }: { row: LoginRecord }) => <Badge variant={row.result === "success" ? "secondary" : "destructive"}>{t(row.result === "success" ? "security:loginSuccess" : "security:loginFailed")}</Badge>;

/** One account's sign-in history; `endpoint` decides whose. */
export function LoginHistory({ endpoint }: { endpoint: string }) {
  useCommonTranslation();
  const [data, setData] = useState<Page>();
  const [error, setError] = useState("");
  const [page, setPage] = useState(1);
  const [attempt, setAttempt] = useState(0);
  const [loading, setLoading] = useState(true);
  useEffect(() => {
    let live = true; setError(""); setLoading(true);
    void api<Page>(`${endpoint}${endpoint.includes("?") ? "&" : "?"}page=${page}&page_size=${PAGE_SIZE}`, { cache: "no-store" })
      .then(value => { if (live) setData(value); })
      .catch(cause => { if (live) setError(errorText(cause)); })
      .finally(() => { if (live) setLoading(false); });
    return () => { live = false; };
  }, [endpoint, page, attempt]);
  if (error) return <InlineAlert action={<RetryButton onClick={() => setAttempt(count => count + 1)} />}>{error}</InlineAlert>;
  if (!data) return <div role="status" aria-label={t("security:loading")} className="h-20 animate-pulse rounded-md bg-muted" />;
  if (!data.total) return <p className="rounded-md border border-dashed p-3 text-sm text-muted-foreground">{t("security:noLogins")}</p>;
  const pages = Math.max(1, Math.ceil(data.total / PAGE_SIZE));
  return <div className="min-w-0 space-y-3" aria-busy={loading}>
    <ul className="min-w-0 divide-y rounded-md border">
      {data.items.map(row => <li key={row.id} className="min-w-0 space-y-1 p-3">
        <div className="flex min-w-0 flex-wrap items-center gap-2 text-sm">
          <Result row={row} />
          <span className="min-w-0 break-words font-medium [overflow-wrap:anywhere]" title={row.user_agent}>{deviceSummary(row.user_agent)}</span>
          <time className="text-xs text-muted-foreground sm:ml-auto" dateTime={new Date(row.created_at).toISOString()}>{formatDate(row.created_at, null)}</time>
        </div>
        <p className="break-words text-xs text-muted-foreground [overflow-wrap:anywhere]">
          {methodText(row)}{row.reason && ` · ${t(`security:loginReason.${row.reason}`)}`} · <span className="font-mono">{row.ip || "—"}</span>{locationText(row.location) && ` · ${locationText(row.location)}`}
        </p>
      </li>)}
    </ul>
    {pages > 1 && <div className="flex flex-wrap items-center gap-3">
      <Button type="button" variant="outline" className="min-h-11" disabled={loading || page <= 1} onClick={() => setPage(page - 1)}>{t("security:previousPage")}</Button>
      <span className="text-sm tabular-nums text-muted-foreground">{page} / {pages}</span>
      <Button type="button" variant="outline" className="min-h-11" disabled={loading || page >= pages} onClick={() => setPage(page + 1)}>{t("security:nextPage")}</Button>
    </div>}
    <LocationAttribution names={data.location_sources} />
  </div>;
}

const config: ListConfig<LoginRecord> = {
  resource: "platform-logins", endpoint: "/platform/monitor/logins", queryPrefix: "platform_logins", rowKey: row => row.id,
  toolbar: { create: false, import: false, export: false },
  filters: [
    { key: "q", label: "Name, email or IP", labelKey: "security:loginSearch", type: "text" },
    { key: "result", label: "Result", labelKey: "security:loginResult", type: "select", options: [
      { value: "success", label: "Success", labelKey: "security:loginSuccess" }, { value: "failed", label: "Failed", labelKey: "security:loginFailed" },
    ] },
  ],
  columns: [
    { key: "created_at", label: "Time", labelKey: "security:loginTime", sortable: true, render: row => formatDate(row.created_at, null) },
    { key: "user_name", label: "User", labelKey: "security:loginUser", render: row => <div className="min-w-0">{row.user_name || row.user_id}<p className="break-all text-xs text-muted-foreground">{row.user_email}</p></div> },
    { key: "result", label: "Result", labelKey: "security:loginResult", render: row => <div className="space-y-1"><Result row={row} />{row.reason && <p className="text-xs text-muted-foreground">{t(`security:loginReason.${row.reason}`)}</p>}</div> },
    { key: "method", label: "Method", labelKey: "security:loginMethodLabel", render: methodText },
    { key: "ip", label: "IP address", labelKey: "security:ip", render: row => <span className="break-all font-mono">{row.ip || "—"}</span> },
    { key: "location", label: "Location", labelKey: "security:location", render: row => locationText(row.location) || "—" },
    { key: "user_agent", label: "Device", labelKey: "security:device", render: row => <span title={row.user_agent}>{deviceSummary(row.user_agent)}</span> },
  ],
  actions: [{ label: "View user", labelKey: "security:viewUser", icon: <UserRound />, to: row => ({ workspace: "_platform", item: "users", id: row.user_id, mode: "view" }) }],
  footerSummary: data => <LocationAttribution names={data.location_sources} />,
  empty: "No sign-ins yet", emptyKey: "security:noLogins",
};
/** A phone row holds a title and two details, so each carries more than one column's worth. */
const phoneConfig: ListConfig<LoginRecord> = {
  ...config,
  columns: [
    { key: "user_name", label: "User", labelKey: "security:loginUser", render: row => `${row.user_name || row.user_id} · ${formatDate(row.created_at, null)}` },
    { key: "result", label: "Result", labelKey: "security:loginResult", render: row => <><Result row={row} /> {methodText(row)}{row.reason && ` · ${t(`security:loginReason.${row.reason}`)}`}</> },
    { key: "ip", label: "IP address", labelKey: "security:ip", render: row => [locationText(row.location), row.ip].filter(Boolean).join(" · ") || "—" },
  ],
};
type ActiveSession = Session & { user_id: string; name: string; email: string };
const activeConfig: ListConfig<ActiveSession> = {
  resource: "platform-sessions", endpoint: "/platform/monitor/sessions", queryPrefix: "platform_sessions",
  rowKey: row => row.id, defaultPageSize: 20,
  toolbar: { create: false, import: false, export: false },
  filters: [
    { key: "kind", label: "Client type", labelKey: "security:updates.kind", type: "select", options: [
      { value: "web", label: "Browser", labelKey: "security:updates.browser" },
      { value: "desktop", label: "Desktop", labelKey: "security:updates.desktop" },
      { value: "android", label: "Android" }, { value: "ios", label: "iOS" },
      { value: "unknown", label: "Unknown", labelKey: "security:updates.unspecified" },
    ] },
    { key: "version", label: "Version", labelKey: "security:updates.version", type: "text", placeholderKey: "security:updates.versionFilter" },
  ],
  columns: [
    { key: "name", label: "User", labelKey: "security:loginUser", render: row =>
      <span className="block whitespace-normal [overflow-wrap:anywhere]">{row.name || row.user_id}<span className="block text-xs text-muted-foreground">{row.email}</span></span> },
    { key: "client", label: "Client type", labelKey: "security:updates.kind", render: row => <ClientDetails item={row} /> },
    { key: "seen_at", label: "Last active", labelKey: "security:lastActive", render: row => formatDate(row.seen_at, null) },
    { key: "user_agent", label: "Device", labelKey: "security:device", render: sessionName },
    { key: "ip", label: "IP address", labelKey: "security:ip", render: row => row.ip || "—" },
  ],
  actions: [{ label: "View user", labelKey: "security:viewUser", icon: <UserRound />, to: row => ({ workspace: "_platform", item: "users", id: row.user_id, mode: "view" }) }],
  emptyKey: "security:noSessions",
};

// The shared phone "load more" grows page_size indefinitely. Keep bounded pages
// for this endpoint, using the same URL state and envelope as the desktop table.
function SessionPages({ total, size }: { total: number; size: number }) {
  const [page, setPage] = useQueryValue("platform_sessions.page", 1);
  const pages = Math.max(1, Math.ceil(total / size));
  if (pages === 1 && page === 1) return null;
  return <div className="flex flex-wrap items-center gap-2">
    <Button variant="outline" className="min-h-11" disabled={page <= 1} onClick={() => setPage(page - 1)}>{t("security:previousPage")}</Button>
    {page} / {pages}
    <Button variant="outline" className="min-h-11" disabled={page >= pages} onClick={() => setPage(page + 1)}>{t("security:nextPage")}</Button>
  </div>;
}
const activePhone: ListConfig<ActiveSession> = {
  ...activeConfig,
  summary: data => <SessionPages total={data.total} size={data.page_size} />,
  columns: [
    activeConfig.columns[0]!,
    { key: "client", label: "Client", labelKey: "security:updates.kind", render: row =>
      <span className="block whitespace-normal [overflow-wrap:anywhere]">{kindLabel(row.client?.kind ?? null)} · {row.client?.version || t("security:updates.unknown")} · {row.client?.build || "—"}</span> },
    { key: "seen_at", label: "Last active", labelKey: "security:lastActive", render: row =>
      <span className="block whitespace-normal [overflow-wrap:anywhere]">{sessionName(row)} · {row.ip} · {formatDate(row.seen_at, null)}</span> },
  ],
};

const permissions = new Set<string>();
/** Every account's sign-ins, for platform administrators. */
export function PlatformLogins() {
  useCommonTranslation();
  const phone = usePhone();
  const [view, setView] = useQueryValue("sessions", "history");
  const active = view === "active";
  const toolbar: ListConfig<LoginRecord>["toolbar"] = {
    ...config.toolbar,
    content: { render: reload => <>
      <Button className="min-h-11!" aria-pressed={!active} variant={active ? "outline" : "secondary"} onClick={() => setView("history")}>{t("security:loginHistory")}</Button>
      <Button data-active-sessions className="min-h-11!" aria-pressed={active} variant={active ? "secondary" : "outline"} onClick={() => setView("active")}>{t("security:updates.active")}</Button>
      {phone && active && <Button className="min-h-11!" variant="outline" onClick={reload}>{t("security:retry")}</Button>}
    </> },
  };
  return active ? <div className="flex min-h-0 min-w-0 flex-1 flex-col [&_[data-phone-list]>button]:hidden [&_[data-phone-list]]:overflow-y-auto">
    <ResourceTable config={{ ...(phone ? activePhone : activeConfig), toolbar }} workspace="_platform" permissions={permissions} />
  </div> : <ResourceTable config={{ ...(phone ? phoneConfig : config), toolbar }} workspace="_platform" permissions={permissions} />;
}
