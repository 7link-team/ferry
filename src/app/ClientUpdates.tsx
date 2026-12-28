import { useEffect, useRef, useState } from "react";
import { Dialog } from "radix-ui";
import { channels, compareVersions, normalizeVersion, pageInfo, versionChannel, type Channel } from "../shared/api/clientInfo";
import { commonText as t, useCommonTranslation } from "../shared/i18n/i18n";
import { Button } from "../shared/ui/button";
import { canReload, useCanReload, useUpdateGuard } from "../shared/api/updateSafety";

declare const __CLIENT_UPDATE_FEEDBACK_URL__: string;

const text = (key: string) => t("security:updates." + key);
const request: RequestInit = { credentials: "omit", mode: "same-origin", redirect: "error", cache: "no-store", referrerPolicy: "no-referrer" };
const target = { kind: "web", os: "any", arch: "any", package: "web" };
type Result = {
  state: "checking" | "latest" | "unknown" | "disabled" | "unsupported" | "invalidRequest" | "offline" | "legacy" | "limited" | "available";
  server?: string | undefined;
  retryAt?: number;
  candidate?: { version: string; build: string; notes: string };
};

export async function verifyEntry(version: string, build: string, signal: AbortSignal) {
  const response = await fetch("/", { ...request, signal });
  if (!response.ok) return false;
  // An inert template never loads scripts, frames or images from the response.
  const template = document.createElement("template");
  template.innerHTML = await response.text();
  const info = pageInfo(template.content);
  return info.version === version && info.build === build;
}

export async function checkWeb(channel: Channel, version?: string, build?: string): Promise<Result> {
  const legacy: Result = { state: "legacy" };
  try {
    const signal = AbortSignal.timeout(15_000);
    const response = await fetch("/api/client-updates?kind=web&os=any&arch=any&channel=" + channel + "&package=web", { ...request, signal });
    if (response.status === 429) {
      const delay = Number(response.headers.get("Retry-After"));
      return Number.isSafeInteger(delay) && delay > 0 ? { state: "limited", retryAt: Date.now() + delay * 1000 } : { state: "offline" };
    }
    if ([404, 405].includes(response.status) || !response.headers.get("content-type")?.includes("application/json")) return legacy;
    const data = await response.json().catch(() => null);
    if (data?.schema !== 1 || !["state","server_version","channel","target","latest","build","notes","action","url"].every(key => Object.hasOwn(data, key))) return legacy;
    if (response.status === 400 && data.state === "invalid_request") return { state: "invalidRequest" };
    if (data.channel !== channel || !Object.entries(target).every(([key, value]) => data.target?.[key] === value)) return legacy;
    const server = normalizeVersion(data.server_version);
    if (response.status === 503 && data.state === "unavailable") return { state: "offline", server };
    if (response.status !== 200) return legacy;
    if (data.state === "disabled" || data.state === "unsupported") return { state: data.state, server };
    const latest = normalizeVersion(data.latest);
    if (data.state !== "ok" || !latest || versionChannel(latest) !== channel || data.action !== "reload" || data.url !== null ||
        typeof data.build !== "string" || !/^[a-f0-9]{64}$/.test(data.build) ||
        (data.notes !== null && typeof data.notes !== "string")) return legacy;
    if (!version || (version === latest && !build)) return { state: "unknown", server };
    const diff = compareVersions(latest, version);
    if (diff < 0 || (!diff && build === data.build)) return { state: "latest", server };
    if (!await verifyEntry(latest, data.build, signal)) return { state: "offline", server };
    return { state: "available", server, candidate: {
      version: latest, build: data.build, notes: [...(data.notes ?? "")].slice(0, 2000).join(""),
    } };
  } catch { return { state: "offline" }; }
}

const scope = ["updates", location.origin, target.kind, target.os, target.arch, target.package].join(":");
function read(key: string, tab = false) {
  try { return (tab ? sessionStorage : localStorage).getItem(scope + ":" + key); } catch { return null; }
}
function save(key: string, value: string, tab = false) {
  try { (tab ? sessionStorage : localStorage).setItem(scope + ":" + key, value); } catch { /* Optional preference. */ }
}
function selectedChannel() {
  const saved = read("channel");
  return channels.find(value => value === saved) ?? (current.version ? versionChannel(current.version) : undefined);
}
const current = pageInfo();
const inFlight = new Map<Channel, Promise<Result>>();
let startup: Promise<Result> | undefined;
let limitedUntil = 0;
function check(channel: Channel | undefined): Promise<Result> {
  if (!channel) return Promise.resolve({ state: "unknown" });
  if (Date.now() < limitedUntil) return Promise.resolve({ state: "limited", retryAt: limitedUntil });
  const existing = inFlight.get(channel);
  if (existing) return existing;
  const pending = checkWeb(channel, current.version, current.build).then(result => {
    if (result.retryAt) limitedUntil = result.retryAt;
    return result;
  }).finally(() => inFlight.delete(channel));
  inFlight.set(channel, pending);
  return pending;
}

const openEvent = "client-updates:open";
const buttonStyle = "min-h-11 h-auto max-w-full whitespace-normal [overflow-wrap:anywhere]";
export function VersionButton() {
  useCommonTranslation();
  return <Button type="button" data-version-entry variant="outline" className={buttonStyle}
    onClick={() => window.dispatchEvent(new Event(openEvent))}>
    {text("__CLIENT_SHELL__" in window ? "web" : "version")} · {current.version ?? text("unknown")}
  </Button>;
}

function UpdateFeedback() {
  const [draft, setDraft] = useState("");
  const [copyStatus, setCopyStatus] = useState<"" | "copied" | "copyFailed">("");
  const destination = __CLIENT_UPDATE_FEEDBACK_URL__;
  useUpdateGuard(() => Boolean(draft.trim()));
  async function copy() {
    try {
      await navigator.clipboard.writeText(draft);
      setCopyStatus("copied");
    } catch {
      setCopyStatus("copyFailed");
    }
  }
  return <details className="space-y-2">
    <summary className="min-h-11 cursor-pointer py-3">{text("feedbackTitle")}</summary>
    {destination && <p>{text("feedbackHelp")}</p>}
    <label className="grid gap-1">{text("feedbackLabel")}
      <textarea rows={4} value={draft} onChange={event => {
        setDraft(event.target.value);
        setCopyStatus("");
      }} className="w-full min-w-0 resize-y rounded-md border bg-background p-2" />
    </label>
    <div className="flex flex-wrap items-center gap-2">
      <Button type="button" variant="outline" className={buttonStyle} disabled={!draft.trim()} onClick={() => void copy()}>{text("feedbackCopy")}</Button>
      {destination && <Button asChild variant="outline" className={buttonStyle}>
        <a href={destination} target="_blank" rel="noopener noreferrer">{text("feedbackOpen")}</a>
      </Button>}
    </div>
    {copyStatus && <p role="status">{t("security:" + copyStatus)}</p>}
  </details>;
}

export function ClientUpdates() {
  useCommonTranslation();
  const [channel, setChannel] = useState<Channel | undefined>(selectedChannel);
  const [result, setResult] = useState<Result>({ state: "checking" });
  const [open, setOpen] = useState(false);
  const [verifying, setVerifying] = useState(false);
  const sequence = useRef(0);
  const [now, setNow] = useState(Date.now);

  function run(next: Channel | undefined, automatic = false) {
    const id = ++sequence.current;
    setVerifying(false);
    setResult({ state: "checking" });
    if (!automatic) setOpen(true);
    const operation = automatic ? (startup ??= check(next)) : check(next);
    void operation.then(value => {
      if (id !== sequence.current) return;
      setNow(Date.now());
      setResult(value);
      if (automatic && value.candidate) {
        const key = value.candidate.version + ":" + value.candidate.build;
        if (read("skip:" + next) !== key && read("reload:" + next, true) !== key) setOpen(true);
      }
    });
  }

  useEffect(() => {
    if (window.top !== window) return;
    const manual = () => run(channel);
    window.addEventListener(openEvent, manual);
    if (sequence.current === 0) run(channel, true);
    return () => { window.removeEventListener(openEvent, manual); };
  }, [channel]);

  const seconds = Math.max(0, Math.ceil(((result.retryAt ?? 0) - now) / 1000));
  useEffect(() => {
    if (!open || !seconds) return;
    const timer = window.setTimeout(() => setNow(Date.now()), 1000);
    return () => window.clearTimeout(timer);
  }, [open, seconds, result]);

  if (!open) return null;
  const candidate = result.candidate;
  const difference = result.server && current.version ? compareVersions(result.server, current.version) : 0;
  const close = () => { sequence.current++; setOpen(false); setVerifying(false); };
  const reload = async () => {
    if (!candidate || verifying || !canReload()) return;
    const id = ++sequence.current;
    const url = location.href;
    setVerifying(true);
    let verified = false;
    try { verified = await verifyEntry(candidate.version, candidate.build, AbortSignal.timeout(15_000)); }
    catch { /* Never reload after an inconclusive check. */ }
    if (id !== sequence.current) return;
    setVerifying(false);
    if (!verified) {
      save("reload:" + channel, candidate.version + ":" + candidate.build, true);
      setResult({ state: "offline", server: result.server });
      return;
    }
    if (url !== location.href || !canReload()) return;
    save("reload:" + channel, candidate.version + ":" + candidate.build, true);
    location.reload();
  };
  const shell = window.__CLIENT_SHELL__;
  const field = (label: string, value: string) => <div><dt className="text-muted-foreground">{text(label)}</dt><dd>{value}</dd></div>;
  return <Dialog.Root open onOpenChange={value => { if (!value) close(); }}><Dialog.Portal>
    <Dialog.Overlay className="fixed inset-0 z-50 bg-black/50" />
    <Dialog.Content data-client-updates aria-describedby={undefined} className="fixed left-1/2 top-1/2 z-50 max-h-[90dvh] w-[min(30rem,calc(100vw-1rem))] -translate-x-1/2 -translate-y-1/2 space-y-4 overflow-y-auto rounded-xl border bg-background p-4 pb-[max(1rem,env(safe-area-inset-bottom))] text-sm text-foreground shadow-lg [overflow-wrap:anywhere]">
      <Dialog.Title className="text-lg font-semibold">{text("check")}</Dialog.Title>
      <dl className="grid gap-2">
        {field("__CLIENT_SHELL__" in window ? "web" : "version", current.version ?? text("unknown"))}
        {field("build", current.build ?? text("unspecified"))}
        {"__CLIENT_SHELL__" in window && <>
          {field("version", normalizeVersion(shell?.version) ?? text("unknown"))}
          {field("build", typeof shell?.build === "string" ? shell.build : text("unspecified"))}
        </>}
        {field("server", result.server ?? text("unknown"))}
      </dl>
      {!!difference && <p>{text(difference < 0 ? "older" : "newer")}</p>}
      <label className="grid gap-1">{text("channel")}
        <select className="min-h-11 rounded-md border bg-background px-2" value={channel ?? ""} onChange={event => {
          const next = event.target.value as Channel;
          if (!window.confirm(text("switch"))) return;
          save("channel", next);
          setChannel(next);
          run(next);
        }}>
          {!channel && <option value="" disabled>{text("unspecified")}</option>}
          {channels.map(item => <option key={item}>{item}</option>)}
        </select>
      </label>
      <p role="status" className="font-medium">{result.state === "limited" ? seconds ? t("security:updates.limited", { s: seconds }) : t("security:retry") : text(result.state)}</p>
      {candidate && <>
        <dl>{field("target", candidate.version)}{field("build", candidate.build)}</dl>
        <p className="whitespace-pre-wrap">{candidate.notes || text("notes")}</p>
        <ReloadAction verifying={verifying} reload={reload} />
      </>}
      <div className="flex flex-col gap-2 sm:flex-row sm:flex-wrap">
        <Button type="button" className={buttonStyle} variant="outline" onClick={() => run(channel)}>{text("check")}</Button>
        {candidate && <Button type="button" className={buttonStyle} variant="outline" onClick={() => {
          save("skip:" + channel, candidate.version + ":" + candidate.build);
          close();
        }}>{text("skip")}</Button>}
        <Button type="button" className={buttonStyle} variant="ghost" onClick={close}>{candidate ? text("later") : t("security:close")}</Button>
      </div>
      <UpdateFeedback />
    </Dialog.Content>
  </Dialog.Portal></Dialog.Root>;
}

function ReloadAction({ verifying, reload }: { verifying: boolean; reload: () => void }) {
  return useCanReload() ? <Button type="button" data-reload className={buttonStyle} disabled={verifying} onClick={reload}>
    {text(verifying ? "checking" : "reload")}
  </Button> : <p data-save-first>{text("draft")}</p>;
}
