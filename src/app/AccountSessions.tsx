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

export type Session = { id: string; ip: string; user_agent: string; created_at: number; seen_at: number; current: boolean; location?: IpLocation | null };

const browsers: [RegExp, string][] = [[/Edg\//, "Edge"], [/OPR\/|Opera/, "Opera"], [/Firefox\//, "Firefox"], [/Chrome\/|CriOS\//, "Chrome"], [/Safari\//, "Safari"], [/curl\//, "curl"]];
const systems: [RegExp, string][] = [[/iPhone|iPad|iPod/, "iOS"], [/Android/, "Android"], [/Windows/, "Windows"], [/Mac OS X|Macintosh/, "macOS"], [/CrOS/, "ChromeOS"], [/Linux/, "Linux"]];

/** A short "browser · system" label; the full User-Agent stays in the tooltip. */
export function deviceSummary(agent: string): string {
  const browser = browsers.find(([pattern]) => pattern.test(agent))?.[1];
  const system = systems.find(([pattern]) => pattern.test(agent))?.[1];
  return [browser, system].filter(Boolean).join(" · ") || t("security:unknownDevice");
}

/** Signed-in devices; `onRevoke` signs one out. Shared with the platform's user page. */
export function SessionRows({ items, onRevoke }: { items: Session[]; onRevoke: (item: Session) => void }) {
  return <ul className="grid min-w-0 gap-2">
    {items.map(item => <li key={item.id} className="flex min-w-0 flex-col gap-3 rounded-md border p-3 sm:flex-row sm:items-center">
      <div className="min-w-0 flex-1 space-y-1">
        <p className="flex min-w-0 flex-wrap items-center gap-2 text-sm font-medium">
          <span className="min-w-0 break-words [overflow-wrap:anywhere]" title={item.user_agent}>{deviceSummary(item.user_agent)}</span>
          {item.current && <Badge variant="secondary">{t("security:currentSession")}</Badge>}
        </p>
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
      {confirm !== "others" && <p className="break-words text-sm [overflow-wrap:anywhere]">{deviceSummary(confirm.user_agent)} · {confirm.ip || "—"}</p>}
      {error && <InlineAlert>{error}</InlineAlert>}
    </SecurityDialog>}
  </div>;
}
