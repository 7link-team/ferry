import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowDown, ArrowLeft, Bot, Square } from "lucide-react";
import { ApiError, api, errorText } from "../../shared/api/api";
import { Button } from "../../shared/ui/button";
import { NodeTimeline } from "./NodeTimeline";
import { executionRunNodes, type ExecutionCard, type ExecutionNavigate, type ExecutionTarget } from "./ExecutionRows";
import type { ExecutionIndex } from "./execution-view";
import type { ExecutionOpen } from "./execution-open";
import { commonText } from "../../shared/i18n/i18n";
import { conversationText as t } from "./resource-config";
import { buildForest, type LiveEvent, type RunNode, type TreeNode } from "./run-tree";
import { NodeIcon, nodeStatus } from "./RunTreeBlock";

const RUNNING = ["queued", "running", "stopping", "held", "waiting"];
/** Unsent panel text per run, so closing (Esc, back key) never loses it. */
const drafts = new Map<string, string>();
const flatten = (nodes: TreeNode[], depth = 0): { node: TreeNode; depth: number }[] =>
  nodes.flatMap(node => [{ node, depth }, ...flatten(node.children, depth + 1)]);

/**
 * One run, like a chat thread: the tree of Agents and sub-agents it started,
 * the selected node's live steps, and a way to steer, queue, stop or follow up.
 */
export function RunThreadPanel({ endpoint, root, node, nodes, events, indexes, turnEvents, openState, target,
  scrollPositions, canAct, reassignAgents, onSelect, onClose, onQueue, onMessage, onOpenNode, approval, question }: {
  endpoint: string;
  /** The root message id. */
  root: string;
  node: string;
  /** Nodes the page already knows (live ones win over the fetched tree). */
  nodes: RunNode[];
  events: readonly LiveEvent[];
  indexes?: ReadonlyMap<string, ExecutionIndex>;
  turnEvents?: ReadonlyMap<string, readonly LiveEvent[]>;
  openState?: ExecutionOpen;
  target?: ExecutionTarget | undefined;
  scrollPositions?: Map<string, number>;
  onOpenNode?: ExecutionNavigate;
  approval?: (turn: string) => ExecutionCard;
  question?: (turn: string) => ExecutionCard;
  /** Whether the viewer may steer, stop and follow up on this turn. */
  canAct: (turnId: string) => boolean;
  reassignAgents?: readonly { id: string; name: string }[];
  onSelect: (nodeId: string) => void;
  onClose: () => void;
  /** Send after the turn ends (rooms queue on the server, private chats in the page).
   *  `false` means it was not taken; the panel keeps the text. */
  onQueue: (text: string, turnId: string) => Promise<boolean | void> | boolean | void;
  /** A new message to the turn's Agent. */
  onMessage: (text: string, turnId: string) => Promise<boolean | void>;
}) {
  const [fetched, setFetched] = useState<RunNode[]>([]);
  const draftKey = `${endpoint}|${root}`;
  const [text, setTextState] = useState(() => drafts.get(draftKey) ?? "");
  const setText = (value: string) => {
    if (value) drafts.set(draftKey, value);
    else drafts.delete(draftKey);
    setTextState(value);
  };
  const [busy, setBusy] = useState(false);
  const [recipient, setRecipient] = useState("");
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [following, setFollowingState] = useState(true);
  const follow = useRef(true);
  const paused = useRef(false);
  const setFollowing = (value: boolean) => {
    if (value) paused.current = false;
    follow.current = value;
    setFollowingState(value);
  };
  const body = useRef<HTMLDivElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const localPositions = useRef(new Map<string, number>());
  const positions = scrollPositions ?? localPositions.current;
  const jumped = useRef<ExecutionTarget | undefined>(undefined);
  useEffect(() => {
    const controller = new AbortController();
    api<{ items?: unknown }>(`${endpoint}/runs?root=${encodeURIComponent(root)}`, { signal: controller.signal })
      .then(page => { if (!controller.signal.aborted && Array.isArray(page?.items)) setFetched(page.items as RunNode[]); })
      .catch(() => {});
    return () => controller.abort();
  }, [endpoint, root]);
  const tree = useMemo(() => {
    const byId = new Map(fetched.filter(n => n.root_message_id === root).map(n => [n.id, n]));
    for (const n of nodes) if (n.root_message_id === root) byId.set(n.id, n);
    for (const item of [...byId.values()]) {
      const index = indexes?.get(item.turn_id);
      if (item.kind !== "turn" || !index || !turnEvents?.get(item.turn_id)?.length) continue;
      if (!index.partial) {
        for (const [id, child] of byId) if (child.kind === "subagent" && child.turn_id === item.turn_id) byId.delete(id);
      }
      for (const child of executionRunNodes(index, item, new Map([...fetched, ...nodes].map(n => [n.id, n])))) byId.set(child.id, child);
    }
    return flatten(buildForest([...byId.values()]).get(root) ?? []);
  }, [fetched, indexes, nodes, root, turnEvents]);
  const selected = tree.find(row => row.node.id === node)?.node;
  const turn = selected?.kind === "subagent" ? tree.find(row => row.node.id === `turn:${selected.turn_id}`)?.node ?? selected : selected;
  const turnId = selected?.turn_id ?? "";
  const running = !!turn && RUNNING.includes(turn.state);
  const steerable = running && turn.state === "running" && turn.steer;
  const allowed = !!turnId && canAct(turnId);
  const parent = turn?.parent && tree.find(row => row.node.id === turn.parent)?.node;
  const canStop = allowed || (!!parent && canAct(parent.turn_id));
  const canReassign = turn?.state === "cancelled" && !!turn.delegation?.revoked_at &&
    !turn.delegation.replacement_turn_id && !!parent && canAct(parent.turn_id) && !!reassignAgents?.length;
  const selectedEvents = useMemo(() => turnEvents?.get(turnId) ?? events.filter(item => item.turn_id === turnId),
    [events, turnEvents, turnId]);
  const count = selectedEvents.length;
  const mode = running ? (steerable ? "steer" : "queue") : "message";
  useLayoutEffect(() => {
    const el = body.current;
    if (!el) return;
    const top = positions.get(node);
    el.scrollTop = top ?? el.scrollHeight;
    const atEnd = top === undefined || el.scrollHeight - el.scrollTop - el.clientHeight <= 0;
    follow.current = atEnd;
    paused.current = false;
    setFollowingState(atEnd);
  }, [node, positions]);
  useLayoutEffect(() => {
    const el = body.current;
    if (follow.current && el) el.scrollTop = el.scrollHeight;
  }, [count, node]);
  useLayoutEffect(() => close.current?.focus({ preventScroll: true }), []);
  useLayoutEffect(() => {
    const el = body.current;
    if (!target || target.node !== node || jumped.current === target || !el) return;
    const row = Array.from(el.querySelectorAll<HTMLElement>("[data-execution-step]"))
      .find(item => item.dataset.executionStep === target.step);
    if (!row) return;
    jumped.current = target;
    setFollowing(false);
    el.scrollTop += row.getBoundingClientRect().top - el.getBoundingClientRect().top;
    paused.current = true;
    positions.set(node, el.scrollTop);
    row.querySelector("button")?.focus({ preventScroll: true });
  }, [node, count, target, selected, positions]);
  useEffect(() => {
    const escape = (event: KeyboardEvent) => {
      // Escape while typing leaves the text alone; close with the button.
      const typing = event.target instanceof HTMLElement
        && (event.target.matches("textarea, input, [contenteditable=true]") || event.target.isContentEditable);
      if (event.key === "Escape" && !event.defaultPrevented && !event.isComposing && !typing
        && !(event.target instanceof HTMLElement && event.target.closest("[role=dialog]"))) onClose();
    };
    document.addEventListener("keydown", escape);
    return () => document.removeEventListener("keydown", escape);
  }, [onClose]);

  async function submit(mode: "steer" | "queue" | "message") {
    const value = text.trim();
    if (!value || busy) return;
    setBusy(true);
    setError("");
    setNotice("");
    try {
      if (mode === "steer") {
        try {
          await api(`${endpoint}/turns/${turnId}/steers`, { method: "POST", body: JSON.stringify({ text: value }) });
          setNotice(t("steerSent"));
        } catch (cause) {
          if (!(cause instanceof ApiError && cause.status === 409)) throw cause;
          if ((await onQueue(value, turnId)) === false) return setError(t("queueNotTaken"));
          // The server says why it could not steer; say what happened instead.
          setNotice(`${cause.message} ${t("steerQueuedState")}`);
        }
      } else if (mode === "queue") {
        if ((await onQueue(value, turnId)) === false) return setError(t("queueNotTaken"));
      } else if ((await onMessage(value, turnId)) === false) {
        return;
      }
      setText("");
      setFollowing(true);
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setBusy(false);
    }
  }
  async function stop() {
    setBusy(true);
    setError("");
    try {
      await api(`${endpoint}/turns/${turnId}/cancellations`, { method: "POST", body: "{}" });
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setBusy(false);
    }
  }

  async function reassign() {
    if (!recipient || busy) return;
    setBusy(true);
    setError("");
    try {
      const replacement = await api<{ turn_id: string }>(`${endpoint}/turns/${turnId}/reassignments`, {
        method: "POST", body: JSON.stringify({ room_agent_id: recipient }),
      });
      onSelect(`turn:${replacement.turn_id}`);
      setRecipient("");
      setNotice(t("workerReassigned"));
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setBusy(false);
    }
  }

  return (
    <aside data-run-thread aria-label={t("runThread")}
      className="fixed inset-x-0 top-0 z-40 flex h-dvh min-w-0 flex-col bg-background pt-[env(safe-area-inset-top)] md:start-auto md:w-[min(80vw,32rem)] md:border-s md:pt-0 md:shadow-xl motion-reduce:[&_svg]:animate-none">
      <header className="flex min-h-14 shrink-0 items-center gap-2 border-b px-2">
        <Button ref={close} type="button" variant="ghost" size="icon" className="size-11" aria-label={t("closeRunThread")} onClick={onClose}>
          <ArrowLeft className="size-5" />
        </Button>
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-sm font-semibold">{selected?.agent_name || t("runThread")}</h2>
          <p className="break-words text-xs text-muted-foreground">
            {selected ? nodeStatus(selected) : ""}
            {turn?.delegation && <> · {t(turn.delegation.revoked_at ? "workerDelegationRevoked" : turn.delegation.mode === "post_only" ? "workerDelegationPostOnly" : "workerDelegationReadWrite")}</>}
          </p>
        </div>
        {canStop && running && (
          <Button type="button" variant="outline" size="sm" className="min-h-11 gap-1.5" disabled={busy || turn?.state === "stopping"} onClick={() => void stop()}>
            <Square className="size-3.5" />
            {t(turn?.delegation ? "revokeWorkerDelegation" : "stopRun")}
          </Button>
        )}
      </header>
      {canReassign && (
        <div className="flex shrink-0 flex-wrap items-center gap-2 border-b p-2">
          <select key={turnId} aria-label={t("workerReassignRecipient")} value={recipient} onChange={(event) => setRecipient(event.target.value)}
            className="min-h-11 min-w-0 flex-1 rounded-md border bg-background px-2 text-sm">
            <option value="">{t("workerReassignRecipient")}</option>
            {reassignAgents?.map(agent => <option key={agent.id} value={agent.id}>{agent.name}</option>)}
          </select>
          <Button type="button" className="min-h-11" size="sm" disabled={!recipient || busy} onClick={() => void reassign()}>{t("workerReassign")}</Button>
        </div>
      )}
      {tree.length > 1 && (
        <nav aria-label={t("runThread")} className="max-h-[30vh] shrink-0 overflow-y-auto border-b p-1.5 text-xs">
          {tree.map(({ node: item, depth }) => (
            <button key={item.id} type="button" data-thread-node={item.id} aria-current={item.id === selected?.id ? "true" : undefined}
              onClick={() => onSelect(item.id)} style={{ paddingInlineStart: `${0.5 + depth}rem` }}
              className={`flex min-h-11 w-full min-w-0 items-center gap-1.5 rounded-md pe-2 text-left min-[1200px]:min-h-9 ${item.id === selected?.id ? "bg-muted font-medium" : "hover:bg-muted/60"} ${item.waiting ? "text-amber-700 dark:text-amber-300" : ""}`}>
              <NodeIcon node={item} />
              {item.kind === "subagent" && <Bot aria-label={t("subagent")} className="size-3.5 shrink-0 text-muted-foreground" />}
              <span className="max-w-[45%] shrink-0 truncate">{item.agent_name || t("agent")}</span>
              <span className="min-w-0 flex-1 truncate text-muted-foreground">{nodeStatus(item)}</span>
              {item.steps > 0 && <span className="shrink-0 text-muted-foreground tabular-nums">
                {commonText("conversations:runSteps", { count: item.steps })}
              </span>}
            </button>
          ))}
        </nav>
      )}
      {tree.length === 1 && selected && <span hidden data-thread-node={selected.id} aria-current="true" />}
          <div className="relative min-h-0 flex-1">
        <div ref={body} data-thread-body className="h-full overflow-y-auto overscroll-contain px-3 py-3"
          onScroll={() => {
            const el = body.current!;
            positions.set(node, el.scrollTop);
            if (!paused.current) setFollowing(el.scrollHeight - el.scrollTop - el.clientHeight < 80);
          }}>
          {selected ? <NodeTimeline key={selected.id} nodeId={selected.id} events={selectedEvents} endpoint={endpoint}
            streaming={running} turn={{ id: turnId, state: turn?.state ?? selected.state }}
            index={indexes?.get(turnId)} openState={openState}
            target={target?.node === selected.id ? target.step : undefined}
            renderApproval={approval?.(turnId)} renderQuestion={question?.(turnId)} onOpenNode={onOpenNode}
            onInteraction={() => {
              paused.current = true;
              setFollowing(false);
            }} />
            : <p className="text-xs text-muted-foreground">{t("execLoading")}</p>}
        </div>
        {!following && (
          <Button type="button" variant="secondary" size="sm" className="absolute bottom-3 left-1/2 min-h-11 -translate-x-1/2 shadow-sm"
            onClick={() => {
              const el = body.current;
              if (el) el.scrollTop = el.scrollHeight;
              setFollowing(true);
            }}>
            <ArrowDown className="size-3.5" />
            {t("backToLatest")}
          </Button>
        )}
      </div>
      {allowed && (
        <div data-thread-composer className="shrink-0 space-y-2 border-t p-2 pb-[max(0.5rem,env(safe-area-inset-bottom))]">
          {selected?.kind === "subagent" && turn && (
            <p className="text-xs text-muted-foreground">{t("subagentComposer").replace("{{name}}", turn.agent_name || t("agent"))}</p>
          )}
          {notice && <p role="status" className="text-xs text-muted-foreground">{notice}</p>}
          {error && <p role="alert" className="text-xs text-destructive">{error}</p>}
          <div className="flex items-end gap-2">
            <textarea value={text} rows={2} aria-label={t("runThread")}
              onChange={event => setText(event.target.value)}
              onKeyDown={event => { if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) { event.preventDefault(); void submit(mode); } }}
              className="min-h-11 min-w-0 flex-1 resize-none rounded-lg border bg-background px-3 py-2 text-base md:text-sm" />
            <Button type="button" className="min-h-11 shrink-0" disabled={busy || !text.trim()} onClick={() => void submit(mode)}>
              {running ? t(steerable ? "steerSend" : "queueSend") : t("send")}
            </Button>
          </div>
        </div>
      )}
    </aside>
  );
}
