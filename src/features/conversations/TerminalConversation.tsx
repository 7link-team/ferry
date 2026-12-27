import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { AlertDialog } from "radix-ui";
import { api, ApiError, errorText } from "../../shared/api/api";
import { base, listResource, queryString } from "../../shared/api/resource";
import { Button } from "../../shared/ui/button";
import { Input } from "../../shared/ui/input";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "../../shared/ui/select";
import { conversationText as t } from "./resource-config";
import { TerminalHistory } from "./TerminalHistory";
import { TerminalView, type TerminalPhase } from "./TerminalView";

const VIEW_KEY = "terminal-conversation-view";
type View = "chat" | "terminal";
type Detail = { title: string; cwd: string; generation: number; phase: TerminalPhase;
  record_state: "waiting" | "reading" | "blocked" | "complete" };

export function initialTerminalView(saved: string | null, wide: boolean): View {
  if (saved === "chat" || saved === "terminal") return saved;
  return wide ? "terminal" : "chat";
}

export function terminalStatus(detail: Detail) {
  if (detail.phase === "starting") return "terminalLoading";
  if (detail.phase === "stopping") return "terminalStopping";
  if (detail.phase === "unknown") return "terminalUnknown";
  if (detail.phase === "ended") return "terminalEnded";
  if (detail.record_state === "blocked") return "terminalBlocked";
  if (detail.record_state === "waiting") return "terminalWaiting";
  return "";
}

export const terminalEndpoint = (workspace: string) => base(workspace, "terminal-conversations");
export function terminalCapability(workspace: string, signal: AbortSignal) {
  return api<{ terminal_v1: boolean }>(`${terminalEndpoint(workspace)}/capability`, { signal })
    .then(result => result.terminal_v1, () => false);
}

export function TerminalConversation({ workspace, id, writable, navigationAction, appActions }: {
  workspace: string; id: string; writable: boolean; navigationAction?: ReactNode; appActions?: ReactNode;
}) {
  const endpoint = `${terminalEndpoint(workspace)}/${encodeURIComponent(id)}`;
  const [view, setView] = useState<View>(() => {
    let saved = null;
    try { saved = localStorage.getItem(VIEW_KEY); } catch { /* storage unavailable */ }
    return initialTerminalView(saved, matchMedia("(min-width: 1200px)").matches);
  });
  const [detail, setDetail] = useState<Detail>();
  const [revoked, setRevoked] = useState(false);
  const [offline, setOffline] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [history, setHistory] = useState(0);
  const [confirm, setConfirm] = useState(false);
  const [ending, setEnding] = useState(false);
  const [error, setError] = useState("");
  const stateVersion = useRef(0);

  useEffect(() => {
    if (revoked) return;
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    const load = async () => {
      const version = stateVersion.current;
      try {
        const result = await api<Detail>(endpoint, { signal: controller.signal });
        if (!controller.signal.aborted) {
          setDetail(previous => previous?.generation === result.generation && stateVersion.current !== version
            ? { ...result, phase: previous.phase } : result);
          setOffline(false);
        }
      } catch (cause) {
        if (controller.signal.aborted) return;
        if (cause instanceof ApiError && [401, 403, 404].includes(cause.status)) setRevoked(true);
        else setOffline(true);
      } finally {
        if (!controller.signal.aborted) timer = setTimeout(load, 3000);
      }
    };
    void load();
    return () => { controller.abort(); clearTimeout(timer); };
  }, [endpoint, refresh, revoked]);

  const choose = (next: View) => {
    setView(next);
    try { localStorage.setItem(VIEW_KEY, next); } catch { /* storage unavailable */ }
  };
  const end = async () => {
    if (!detail || ending) return;
    setEnding(true);
    setError("");
    try {
      await api(`${endpoint}/stops`, {
        method: "POST", body: JSON.stringify({ generation: detail.generation, confirmed: true }),
      });
      setConfirm(false);
      setRefresh(value => value + 1);
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setEnding(false);
    }
  };
  const state = offline ? "terminalOffline" : detail ? terminalStatus(detail) : "terminalLoading";

  return <div data-terminal-conversation className="flex h-full min-h-0 min-w-0 flex-col overflow-hidden">
    <header className="shrink-0 border-b p-2 pt-[max(.5rem,env(safe-area-inset-top))]">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        {navigationAction}
        <h1 className="min-w-0 flex-1 font-semibold [overflow-wrap:anywhere]">{revoked ? t("terminalView") : detail?.title ?? t("terminalView")}</h1>
        {appActions}
      </div>
      {!revoked && detail && <details className="min-w-0 text-sm text-muted-foreground">
        <summary className="w-fit min-h-11 cursor-pointer py-3 focus-visible:ring-2 focus-visible:ring-ring">{t("terminalDirectory")}</summary>
        <p className="[overflow-wrap:anywhere]">{detail.cwd}</p>
      </details>}
      {!revoked && <div className="flex flex-wrap items-center gap-2">
        <div role="group" aria-label={t("terminalSwitch")} className="flex flex-wrap gap-1">
          <Button type="button" aria-pressed={view === "chat"} variant={view === "chat" ? "default" : "outline"}
            className="min-h-11" onClick={() => choose("chat")}>{t("terminalChat")}</Button>
          <Button type="button" aria-pressed={view === "terminal"} variant={view === "terminal" ? "default" : "outline"}
            className="min-h-11" onClick={() => choose("terminal")}>{t("terminalView")}</Button>
        </div>
        {writable && detail && ["starting", "running", "unknown"].includes(detail.phase) &&
          <Button type="button" variant="outline" className="min-h-11" onClick={() => setConfirm(true)}>{t("terminalEnd")}</Button>}
      </div>}
      {revoked ? <p role="alert">{t("terminalRevoked")}</p> : state && <div className="flex flex-wrap items-center gap-2">
        <p role="status" className="text-sm">{t(state)}</p>
        {offline && <Button type="button" variant="outline" className="min-h-11"
          onClick={() => setRefresh(value => value + 1)}>{t("terminalRefresh")}</Button>}
      </div>}
      {!revoked && detail?.record_state === "blocked" && state !== "terminalBlocked" &&
        <p role="status" className="text-sm">{t("terminalBlocked")}</p>}
    </header>
    {!revoked && detail && <>
      <TerminalHistory key={endpoint} endpoint={endpoint} active={view === "chat"} revision={history}
        waiting={detail.record_state === "waiting"} onRevoked={() => setRevoked(true)} />
      <TerminalView key={detail.generation} endpoint={endpoint} generation={detail.generation}
        phase={detail.phase} active={view === "terminal"} writable={writable}
        onState={phase => {
          stateVersion.current++;
          setDetail(previous => previous ? { ...previous, phase } : previous);
        }}
        onHistory={() => { setHistory(value => value + 1); setRefresh(value => value + 1); }}
        onRevoked={() => setRevoked(true)} />
    </>}
    <AlertDialog.Root open={confirm && !revoked} onOpenChange={setConfirm}>
      <AlertDialog.Portal>
        <AlertDialog.Overlay className="fixed inset-0 z-50 bg-black/40" />
        <AlertDialog.Content className="fixed left-1/2 top-1/2 z-50 w-[min(28rem,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 space-y-3 rounded-lg border bg-background p-4 shadow-lg">
          <AlertDialog.Title className="font-semibold">{t("terminalEnd")}</AlertDialog.Title>
          <AlertDialog.Description>{t("terminalEndConfirm")}</AlertDialog.Description>
          {error && <InlineAlert>{error}</InlineAlert>}
          <div className="flex flex-wrap justify-end gap-2">
            <AlertDialog.Cancel asChild><Button variant="outline" className="min-h-11">{t("terminalCancel")}</Button></AlertDialog.Cancel>
            <Button type="button" variant="destructive" className="min-h-11" disabled={ending} onClick={() => void end()}>{t("terminalEnd")}</Button>
          </div>
        </AlertDialog.Content>
      </AlertDialog.Portal>
    </AlertDialog.Root>
  </div>;
}

export function terminalRequestId(now = Date.now()) {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  const prefix = now.toString(16).padStart(12, "0");
  bytes[6] = (bytes[6]! & 15) | 112;
  bytes[8] = (bytes[8]! & 63) | 128;
  const suffix = Array.from(bytes.slice(6), byte => byte.toString(16).padStart(2, "0")).join("");
  return `${prefix.slice(0, 8)}-${prefix.slice(8)}-${suffix.slice(0, 4)}-${suffix.slice(4, 8)}-${suffix.slice(8)}`;
}

interface Agent { id: string; name: string; revision_id: string; runtime: string }
interface Host { id: string; name: string }

async function choices<T>(workspace: string, resource: string, filters: Record<string, string>, signal: AbortSignal) {
  const items: T[] = [];
  for (let page = 1; ; page++) {
    const next = await listResource<T>(workspace, resource, { ...filters, page, page_size: 200 }, signal);
    items.push(...next.items);
    if (!next.items.length || items.length >= next.total) return items;
  }
}

export function NewTerminalConversation({ workspace, saved, cancel }: {
  workspace: string; saved: (id: string) => void; cancel: () => void;
}) {
  const [agents, setAgents] = useState<Agent[]>([]);
  const [target, setTarget] = useState<Host | null>();
  const [agent, setAgent] = useState<Agent>();
  const [host, setHost] = useState("");
  const [directory, setDirectory] = useState("");
  const [title, setTitle] = useState("");
  const allowed = target?.id === host;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const request = useRef<{ body: string; id: string }>(null);
  useEffect(() => {
    const controller = new AbortController();
    void choices<Agent>(workspace, "ai-agents", { for_use: "true" }, controller.signal)
      .then(rows => { if (!controller.signal.aborted) setAgents(rows.filter(row => row.runtime === "claude")); },
        cause => { if (!controller.signal.aborted) setError(errorText(cause)); });
    return () => controller.abort();
  }, [workspace]);
  useEffect(() => {
    if (!agent) return;
    const controller = new AbortController();
    void api<{ terminal_v1: boolean; host?: Host }>(`${terminalEndpoint(workspace)}/capability${queryString({ agent_id: agent.id })}`,
      { signal: controller.signal }).then(result => {
      if (!controller.signal.aborted) setTarget(result.terminal_v1 ? result.host ?? null : null);
    }, cause => { if (!controller.signal.aborted) { setTarget(null); setError(errorText(cause)); } });
    return () => controller.abort();
  }, [workspace, agent]);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!agent || !host || !allowed || !title.trim() || !directory.trim() || busy) return;
    const fields = { host_id: host, agent_id: agent.id, revision_id: agent.revision_id, title: title.trim(), cwd: directory.trim() };
    const body = JSON.stringify(fields);
    if (request.current?.body !== body) request.current = { body, id: terminalRequestId() };
    setBusy(true);
    setError("");
    try {
      const result = await api<{ id: string }>(terminalEndpoint(workspace), {
        method: "POST", body: JSON.stringify({ ...fields, request_id: request.current.id }),
      });
      saved(result.id);
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setBusy(false);
    }
  };
  return <form className="grid gap-3 pb-4" onSubmit={event => void submit(event)}>
    {error && <InlineAlert>{error}</InlineAlert>}
    <label htmlFor="terminal-agent">{t("terminalAgent")}</label>
    <Select value={agent?.id ?? ""} disabled={busy} onValueChange={value => {
      setAgent(agents.find(row => row.id === value)); setHost(""); setDirectory(""); setTarget(undefined); setError("");
    }}>
      <SelectTrigger id="terminal-agent" className="min-h-11 w-full"><SelectValue placeholder={t("terminalAgent")} /></SelectTrigger>
      <SelectContent>{agents.map(row => <SelectItem className="min-h-11" key={row.id} value={row.id}>{row.name}</SelectItem>)}</SelectContent>
    </Select>
    <label htmlFor="terminal-host">{t("terminalHost")}</label>
    <Select value={host} disabled={!target || busy} onValueChange={value => { setHost(value); setDirectory(""); }}>
      <SelectTrigger id="terminal-host" className="min-h-11 w-full"><SelectValue placeholder={t("terminalHost")} /></SelectTrigger>
      <SelectContent>{target && <SelectItem className="min-h-11" value={target.id}>{target.name}</SelectItem>}</SelectContent>
    </Select>
    {agent && !target && <p role="status">{t(target === null ? "terminalUnavailable" : "terminalLoading")}</p>}
    <label htmlFor="terminal-directory">{t("terminalDirectory")}</label>
    <Input id="terminal-directory" className="min-h-11" value={directory} disabled={!allowed || busy}
      onChange={event => setDirectory(event.target.value)} maxLength={4096} required />
    <label htmlFor="terminal-title">{t("terminalTitle")}</label>
    <Input id="terminal-title" className="min-h-11" value={title}
      onChange={event => setTitle(event.target.value)} disabled={busy} required />
    <div className="flex flex-wrap justify-end gap-2">
      <Button type="button" variant="outline" className="min-h-11" onClick={cancel}>{t("terminalCancel")}</Button>
      <Button type="submit" className="min-h-11" disabled={!allowed || busy || !directory.trim() || !title.trim()}>{t("terminalCreate")}</Button>
    </div>
  </form>;
}
