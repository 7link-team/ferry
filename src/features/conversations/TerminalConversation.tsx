import { lazy, Suspense, useCallback, useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { AlertDialog } from "radix-ui";
import { Ellipsis } from "lucide-react";
import { api, ApiError, errorText } from "../../shared/api/api";
import { base, listResource, queryString } from "../../shared/api/resource";
import { AutoForm } from "../../shared/forms/auto-form";
import { Button } from "../../shared/ui/button";
import { Input } from "../../shared/ui/input";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel, DropdownMenuSeparator, DropdownMenuTrigger } from "../../shared/ui/dropdown-menu";
import { conversationText as t } from "./resource-config";
import { TerminalHistory } from "./TerminalHistory";
import type { TerminalActions, TerminalPhase } from "./TerminalView";
import { terminalRequestId, type ChatUpdate } from "./terminal-chat";
export { terminalRequestId } from "./terminal-chat";

const TerminalView = lazy(() => import("./TerminalView").then(module => ({ default: module.TerminalView })));
const VIEW_KEY = "terminal-conversation-view";
type View = "chat" | "terminal";
type Detail = { title: string; cwd: string; generation: number; phase: TerminalPhase; agent_id?: string; agent_name?: string;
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
  const [runnerOffline, setRunnerOffline] = useState(false);
  const [chat, setChat] = useState<ChatUpdate>();
  const [{ owned, available }, setWriter] = useState({ owned: false, available: false });
  const actions = useRef<TerminalActions>(null);
  const menu = useRef<HTMLButtonElement>(null);
  const focusAfterMenu = useRef(false);
  const writerChanged = useCallback((owned: boolean, available: boolean) => setWriter({ owned, available }), []);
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
      <div className="flex min-w-0 items-center gap-1">
        {navigationAction}
        <h1 className="min-w-0 flex-1 truncate font-semibold">{revoked ? t("terminalView") : detail?.title ?? t("terminalView")}</h1>
        {!revoked && <div role="group" aria-label={t("terminalSwitch")} className="flex shrink-0">
          <Button type="button" aria-pressed={view === "chat"} variant={view === "chat" ? "default" : "outline"}
            className="min-h-11 rounded-r-none px-2 sm:px-3" onClick={() => choose("chat")}>{t("terminalChat")}</Button>
          <Button type="button" aria-pressed={view === "terminal"} variant={view === "terminal" ? "default" : "outline"}
            className="min-h-11 rounded-l-none px-2 sm:px-3" onClick={() => choose("terminal")}>{t("terminalView")}</Button>
        </div>}
        {!revoked && <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button ref={menu} type="button" variant="ghost" size="icon" className="size-11 shrink-0" aria-label={t("conversationActions")}><Ellipsis /></Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="max-w-[min(20rem,calc(100vw-1rem))]"
            onCloseAutoFocus={event => {
              if (!focusAfterMenu.current) return;
              focusAfterMenu.current = false;
              event.preventDefault();
              actions.current?.focus();
            }}>
            {detail && <DropdownMenuLabel className="break-all"><span className="block text-muted-foreground">{t("terminalDirectory")}</span>{detail.cwd}</DropdownMenuLabel>}
            <DropdownMenuItem className="min-h-11 flex-wrap" onSelect={() => {
              focusAfterMenu.current = true;
              choose("terminal");
            }}>{t("terminalFocus")}<span className="w-full text-xs text-muted-foreground">{t("terminalKeyboardHelp")}</span></DropdownMenuItem>
            {writable && (owned || available) && <DropdownMenuItem className="min-h-11"
              onSelect={() => {
                if (owned) actions.current?.release();
                else { choose("terminal"); requestAnimationFrame(() => actions.current?.take()); }
              }}>{t(owned ? "terminalRelease" : "terminalTake")}</DropdownMenuItem>}
            {writable && detail && ["starting", "running", "unknown"].includes(detail.phase) &&
              <DropdownMenuItem variant="destructive" className="min-h-11" onSelect={() => setConfirm(true)}>{t("terminalEnd")}</DropdownMenuItem>}
            {appActions && <div className="md:hidden"><DropdownMenuSeparator /><div data-header-bar data-compact="" className="flex flex-wrap gap-1">{appActions}</div></div>}
          </DropdownMenuContent>
        </DropdownMenu>}
      </div>
      {revoked ? <p role="alert">{t("terminalRevoked")}</p> : state && <div className="flex flex-wrap items-center gap-2">
        <p role="status" className="text-sm">{t(state)}</p>
        {offline && <Button type="button" variant="outline" className="min-h-11"
          onClick={() => setRefresh(value => value + 1)}>{t("terminalRefresh")}</Button>}
      </div>}
      {!revoked && detail?.record_state === "blocked" && state !== "terminalBlocked" &&
        <p role="status" className="text-sm">{t("terminalBlocked")}</p>}
      {!revoked && !offline && runnerOffline && view === "chat" && detail?.phase === "running" &&
        <p role="status" className="text-sm">{t("terminalOffline")}</p>}
    </header>
    {!revoked && detail && <>
      <TerminalHistory key={`${endpoint}/${detail.generation}`} endpoint={endpoint} active={view === "chat"} revision={history}
        agentId={detail.agent_id} agentName={detail.agent_name}
        waiting={detail.record_state === "waiting"} onRevoked={() => setRevoked(true)}
        chat={chat} generation={detail.generation} writable={writable && detail.phase === "running" && !runnerOffline}
        goToTerminal={() => {
          choose("terminal");
          requestAnimationFrame(() => { actions.current?.take(); actions.current?.focus(); });
        }} />
      <Suspense fallback={view === "terminal" ? <p role="status">{t("terminalLoading")}</p> : null}>
        <TerminalView key={detail.generation} endpoint={endpoint} generation={detail.generation}
          phase={detail.phase} active={view === "terminal"} writable={writable}
          menu={menu} actionsRef={actions} onWriter={writerChanged} onOffline={offline => {
            setRunnerOffline(offline);
            if (offline) setChat(undefined);
          }}
          onChat={setChat}
          onState={phase => {
            stateVersion.current++;
            setDetail(previous => previous ? { ...previous, phase } : previous);
          }}
          onHistory={() => { setHistory(value => value + 1); setRefresh(value => value + 1); }}
          onRevoked={() => setRevoked(true)} />
      </Suspense>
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

interface Agent { id: string; name: string; revision_id: string; runtime: string; effective_model?: string; model?: string; host_name?: string; host_id?: string }
interface Host { id: string; name: string; state?: string; suitable?: boolean }

function exactChoice<T extends { id: string; name: string }>(items: T[], text: string) {
  const value = text.trim();
  if (!value) return undefined;
  const names = items.filter(item => item.name.toLocaleLowerCase() === value.toLocaleLowerCase());
  return items.find(item => item.id === value) ?? (names.length === 1 ? names[0] : undefined);
}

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
  const [agentText, setAgentText] = useState("");
  const [hostText, setHostText] = useState("");
  const agent = exactChoice(agents, agentText);
  const [agentHosts, setAgentHosts] = useState<Record<string, Host | null>>({});
  const query = agentText.trim().toLocaleLowerCase();
  const suggestions = agents.filter(row => !query || row.id.includes(query) ||
    row.name.toLocaleLowerCase().includes(query)).slice(0, 8);
  const suggestionIds = suggestions.map(row => row.id).join(",");
  const host = target && exactChoice([target], hostText);
  const [directory, setDirectory] = useState("");
  const [title, setTitle] = useState("");
  const allowed = !!host?.suitable;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const request = useRef<{ body: string; id: string }>(null);
  useEffect(() => {
    setAgentHosts({});
    const controller = new AbortController();
    void choices<Agent>(workspace, "ai-agents", { for_use: "true" }, controller.signal)
      .then(rows => { if (!controller.signal.aborted) setAgents(rows.filter(row => row.runtime === "claude")); },
        cause => { if (!controller.signal.aborted) setError(errorText(cause)); });
    return () => controller.abort();
  }, [workspace]);
  useEffect(() => {
    if (!suggestionIds) return;
    const controller = new AbortController();
    const timer = setTimeout(() => {
      for (const id of suggestionIds.split(",")) {
        void checkedHost(workspace, id, controller.signal).then(value => {
          if (!controller.signal.aborted) setAgentHosts(previous => ({ ...previous, [id]: value }));
        }, () => {
          if (!controller.signal.aborted) setAgentHosts(previous => ({ ...previous, [id]: null }));
        });
      }
    }, 150);
    return () => { clearTimeout(timer); controller.abort(); };
  }, [suggestionIds, workspace]);
  useEffect(() => {
    if (!agent) return;
    const controller = new AbortController();
    void checkedHost(workspace, agent.id, controller.signal).then(result => {
      if (!controller.signal.aborted) setTarget(result);
    }, cause => { if (!controller.signal.aborted) { setTarget(null); setError(errorText(cause)); } });
    return () => controller.abort();
  }, [workspace, agent]);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!agent || !host || !allowed || !title.trim() || !directory.trim() || busy) return;
    const fields = { host_id: host.id, agent_id: agent.id, revision_id: agent.revision_id, title: title.trim(), cwd: directory.trim() };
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
  const agentModel = (row: Agent) => row.effective_model || row.model || t("terminalDefaultModel");
  const agentPlace = (row: Agent) => row.host_name || row.host_id && row.host_id !== "0" && row.host_id || t("terminalHost");
  const hostStatus = (candidate?: Host | null) => candidate?.state === "online" || candidate?.suitable ? t("terminalHostOnline") :
    candidate?.state === "offline" ? t("terminalOffline") : t("terminalHostUnknown");
  const suitability = (candidate?: Host | null) => t(candidate === undefined ? "terminalLoading" :
    candidate?.suitable ? "terminalHostSuitable" : "terminalUnavailable");
  const targetDescription = target && [target.name, agent && agentModel(agent), hostStatus(target),
    t(target.suitable ? "terminalHostSuitable" : "terminalUnavailable")].filter(Boolean).join(" · ");
  return <AutoForm className="grid gap-3 pb-4" onSubmit={submit}>
    {error && <InlineAlert>{error}</InlineAlert>}
    <label htmlFor="terminal-agent">{t("terminalAgent")}</label>
    <Input id="terminal-agent" list="terminal-agents" className="min-h-11" autoComplete="off" disabled={busy}
      value={agentText} aria-invalid={!!agentText && !agent} onChange={event => {
        const value = event.target.value;
        setAgentText(value);
        if (exactChoice(agents, value)?.id !== agent?.id) {
          setHostText(""); setDirectory(""); setTarget(undefined);
        }
        setError("");
      }} required />
    <datalist id="terminal-agents">{suggestions.map(row => {
      const candidate = agentHosts[row.id];
      return <option key={row.id} value={row.id}
        label={[row.name, agentModel(row), candidate?.name || agentPlace(row), hostStatus(candidate), suitability(candidate)].join(" · ")} />;
    })}</datalist>
    {agent ? <p className="text-sm text-muted-foreground">{agent.name} · {agentModel(agent)} · {agentPlace(agent)}</p>
      : agentText && <p role="status">{t("terminalChoiceInvalid")}</p>}
    <label htmlFor="terminal-host">{t("terminalHost")}</label>
    <Input id="terminal-host" list="terminal-hosts" className="min-h-11" autoComplete="off" disabled={!agent || busy}
      value={hostText} aria-invalid={!!hostText && !host} onChange={event => {
        const value = event.target.value;
        setHostText(value);
        if (!target || exactChoice([target], value)?.id !== host?.id) setDirectory("");
      }} required />
    <datalist id="terminal-hosts">{target && <option value={target.id} label={targetDescription || undefined} />}</datalist>
    {targetDescription && <p className="break-words text-sm text-muted-foreground">{targetDescription}</p>}
    {hostText && !host && <p role="status">{t("terminalChoiceInvalid")}</p>}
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
  </AutoForm>;
}

async function checkedHost(workspace: string, agent: string, signal: AbortSignal) {
  const result = await api<{ terminal_v1: boolean; host?: Host }>(
    `${terminalEndpoint(workspace)}/capability${queryString({ agent_id: agent })}`, { signal },
  );
  return result.host ? { ...result.host, suitable: result.terminal_v1 } : null;
}
