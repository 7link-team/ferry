import { useEffect, useState } from "react";
import { Loader2 } from "lucide-react";
import { toast } from "sonner";
import { api, errorText } from "../shared/api/api";
import { commonText as t, useCommonTranslation } from "../shared/i18n/i18n";
import { type IpLocation, LocationAttribution, locationText } from "../shared/ip-location";
import { formatDate } from "../shared/timezone";
import { Badge } from "../shared/ui/badge";
import { Button } from "../shared/ui/button";
import { InlineAlert } from "../shared/ui/inline-alert";
import { SecurityDialog } from "./AccountOtp";

type Client = {
  kind: "desktop" | "android" | "ios" | "web" | null;
  version: string | null; build: string | null; os: string | null; os_version: string | null;
  arch: string | null; device: string | null; language: string | null; source: "ua" | "reported" | null;
  changed_at: number; changed_by: string;
};
export type Session = { client?: Client | null; id: string; ip: string; user_agent: string; created_at: number; seen_at: number; current: boolean; location?: IpLocation | null };

const browsers: [RegExp, string][] = [[/Edg\//, "Edge"], [/OPR\/|Opera/, "Opera"], [/Firefox\//, "Firefox"], [/Chrome\/|CriOS\//, "Chrome"], [/Safari\//, "Safari"], [/curl\//, "curl"]];
const systems: [RegExp, string][] = [[/iPhone|iPad|iPod/, "iOS"], [/Android/, "Android"], [/Windows/, "Windows"], [/Mac OS X|Macintosh/, "macOS"], [/CrOS/, "ChromeOS"], [/Linux/, "Linux"]];

/** A short "browser · system" label; the full User-Agent stays in the tooltip. */
export function deviceSummary(agent: string): string {
  const browser = browsers.find(([pattern]) => pattern.test(agent))?.[1];
  const system = systems.find(([pattern]) => pattern.test(agent))?.[1];
  return [browser, system].filter(Boolean).join(" · ") || t("security:unknownDevice");
}

const label = (key: string) => t("security:updates." + key);

export function TokenApplicability() {
  return <p className="text-sm text-muted-foreground">{t("security:device")} · {label("version")} — {label("na")}</p>;
}

export function kindLabel(kind: Client["kind"]) {
  switch (kind) {
    case "android": return "Android";
    case "ios": return "iOS";
    case "desktop": return label("desktop");
    case "web": return label("browser");
    default: return label("unspecified");
  }
}

export function sessionName(item: Session) {
  return item.client?.device || deviceSummary(item.user_agent);
}

export function ClientDetails({ item }: { item: Session }) {
  const client = item.client;
  const field = (key: string, value?: string | null) => <div className="min-w-0"><dt className="inline">{label(key)}: </dt><dd className="inline">{value || label("unspecified")}</dd></div>;
  return <details onClick={event => event.stopPropagation()} className="min-w-0 whitespace-normal text-xs [overflow-wrap:anywhere]">
    <summary className="min-h-11 cursor-pointer py-3">
      {kindLabel(client?.kind ?? null)} · {client?.version || label("unknown")} · {label("build")} {client?.build || label("unspecified")}
    </summary>
    <dl className="grid gap-1 pb-2 text-muted-foreground">
      {field("device", client?.device)}
      {field("os", [client?.os, client?.os_version].filter(Boolean).join(" "))}
      {field("arch", client?.arch)}
      {field("language", client?.language)}
      {field("source", client?.source === "ua" ? label("guess") : client?.source === "reported" ? label("reported") : null)}
      {field("changed", client?.changed_at ? formatDate(client.changed_at, null) : null)}
    </dl>
  </details>;
}

/** Signed-in devices; `onRevoke` signs one out. Shared with the platform's user page. */
export function SessionRows({ items, onRevoke }: { items: Session[]; onRevoke: (item: Session) => void }) {
  return <ul className="grid min-w-0 gap-2">
    {items.map(item => <li key={item.id} className="flex min-w-0 flex-col gap-3 rounded-md border p-3 sm:flex-row sm:items-center">
      <div className="min-w-0 flex-1 space-y-1">
        <p className="flex min-w-0 flex-wrap items-center gap-2 text-sm font-medium">
          <span className="min-w-0 break-words [overflow-wrap:anywhere]" title={item.user_agent}>{sessionName(item)}</span>
          {item.current && <Badge variant="secondary">{t("security:currentSession")}</Badge>}
        </p>
        <ClientDetails item={item} />
        <dl className="grid grid-cols-1 gap-x-4 gap-y-1 text-xs text-muted-foreground sm:grid-cols-2">
          <div className="min-w-0"><dt className="inline">{t("security:ip")}: </dt><dd className="inline break-all font-mono">{item.ip || "—"}</dd></div>
          <div className="min-w-0"><dt className="inline">{t("security:location")}: </dt><dd className="inline break-words">{locationText(item.location) || "—"}</dd></div>
          <div className="min-w-0"><dt className="inline">{t("security:signedInAt")}: </dt><dd className="inline">{formatDate(item.created_at, null)}</dd></div>
          <div className="min-w-0"><dt className="inline">{t("security:lastActive")}: </dt><dd className="inline">{formatDate(item.seen_at, null)}</dd></div>
        </dl>
      </div>
      {!item.current && <Button type="button" variant="outline" className="min-h-11 shrink-0 self-start sm:self-center" onClick={() => onRevoke(item)}>{t("security:revokeSession")}</Button>}
    </li>)}
  </ul>;
}

export function AccountSessions() {
  useCommonTranslation();
  const [items, setItems] = useState<Session[]>();
  const [sources, setSources] = useState<string[]>();
  const [loadError, setLoadError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [confirm, setConfirm] = useState<"others" | Session>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    let live = true; setLoadError("");
    void api<{ items: Session[]; location_sources?: string[] }>("/profile/sessions", { cache: "no-store" })
      .then(value => { if (live) { setItems(value.items); setSources(value.location_sources); } })
      .catch(cause => { if (live) setLoadError(errorText(cause)); });
    return () => { live = false; };
  }, [attempt]);
  const close = () => { if (!busy) { setConfirm(undefined); setError(""); } };
  const revoke = async () => {
    if (!confirm || busy) return;
    setBusy(true); setError("");
    try {
      if (confirm === "others") {
        const result = await api<{ revoked: number }>("/profile/sessions", { method: "DELETE" });
        toast.success(t("security:revokedOthers", { count: result.revoked }));
      } else await api(`/profile/sessions/${confirm.id}`, { method: "DELETE" });
      setConfirm(undefined); setAttempt(n => n + 1);
    } catch (cause) { setError(errorText(cause)); } finally { setBusy(false); }
  };
  const others = items?.filter(item => !item.current).length ?? 0;
  return <div className="min-w-0 space-y-3">
    <p className="text-sm text-muted-foreground">{t("security:sessionsHelp")}</p>
    {loadError ? <div role="alert" className="space-y-2"><p className="text-sm text-destructive">{loadError}</p><Button type="button" variant="outline" className="min-h-11" onClick={() => setAttempt(n => n + 1)}>{t("security:retry")}</Button></div>
      : !items ? <div role="status" aria-label={t("security:loading")} className="h-20 animate-pulse rounded-md bg-muted" />
      : <>
        <SessionRows items={items} onRevoke={setConfirm} />
        <LocationAttribution names={sources} />
        <div className="flex flex-wrap items-center gap-3">
          <Button type="button" variant="outline" className="min-h-11" disabled={!others} onClick={() => setConfirm("others")}>{t("security:revokeOthers")}</Button>
          {!others && <span className="text-sm text-muted-foreground">{t("security:noOtherSessions")}</span>}
        </div>
      </>}
    {confirm && <SecurityDialog title={t(confirm === "others" ? "security:revokeOthers" : "security:revokeSession")} help={t(confirm === "others" ? "security:revokeOthersHelp" : "security:revokeSessionHelp")} close={close} footer={<>
      <Button type="button" variant="outline" disabled={busy} onClick={close}>{t("security:cancel")}</Button>
      <Button type="button" variant="destructive" disabled={busy} onClick={() => void revoke()}>{busy && <Loader2 className="size-4 animate-spin" />}{t("security:confirm")}</Button>
    </>}>
      {confirm !== "others" && <p className="break-words text-sm [overflow-wrap:anywhere]">{sessionName(confirm)} · {confirm.ip || "—"}</p>}
      {error && <InlineAlert>{error}</InlineAlert>}
    </SecurityDialog>}
  </div>;
}
