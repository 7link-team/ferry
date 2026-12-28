import { validOutputItem } from "./step-output-feed";
import { useEffect, useId, useMemo, useState, type ReactNode } from "react";
import { ChevronRight } from "lucide-react";
import { commonText } from "../../shared/i18n/i18n";
import { ConversationMessage } from "./ConversationMarkdown";
import { ExecutionStatus, formatDuration, StepRow } from "./StepRow";
import { conversationText as t } from "./resource-config";
import { nodeView, type ExecutionIndex, type ExecutionView } from "./execution-view";
import { toggleAt, type ExecutionOpen } from "./execution-open";
import type { LiveEvent, RunNode } from "./run-tree";

type Group = Extract<ExecutionView["rows"][number], { type: "group" }>;
type CountKind = Parameters<ExecutionView["counts"]["get"]>[0];
export type ExecutionNavigate = (node: string, step?: string) => void;
export type ExecutionCard = (id: string) => ReactNode;
export type ExecutionTarget = { node: string; step: string };

const countLabels: Record<CountKind, string> = {
  command: "execCommands", edit: "execEdits", read: "execReads", search: "execSearches",
  web: "execWeb", mcp: "execMcp", platform: "execPlatform", platform_request: "execPlatformRequests",
  agent_control: "execControl", other: "execOther", thinking: "execThoughts",
  subagent: "execSubagents", background_command: "execBackground",
};
export const countText = (key: string, count: number) => commonText("conversations:" + key, { count });
const countList = (counts: ExecutionView["counts"]) =>
  [...counts].map(([kind, count]) => countText(countLabels[kind], count));

function stats(data: Pick<ExecutionView, "counts" | "failed" | "failed_inside" | "unknown">) {
  return [...countList(data.counts),
    ...(data.failed ? [countText("execFailed", data.failed)] : []),
    ...(data.failed_inside ? [countText("execFailedInside", data.failed_inside)] : []),
    ...(data.unknown ? [countText("execNoResult", data.unknown)] : []),
  ];
}

export function executionRunNodes(index: ExecutionIndex, root: RunNode, server: ReadonlyMap<string, RunNode>): RunNode[] {
  if (!index.subagents.length) return [];
  const steps = new Map([...index.nodes].map(([id, node]) =>
    [id, new Map(node.steps.map(item => [item.id, item.step]))]));
  return index.subagents.flatMap(({ node_id, parent, step: id }) => {
    const step = steps.get(parent)?.get(id);
    if (!step) return [];
    const child = steps.get(node_id);
    const current = step.current ? child?.get(step.current) : undefined;
    const pending = index.nodes.get(node_id)?.waiting ?? [];
    const waiting = pending.some(id => child?.get(id)?.kind === "question") ? "question"
      : pending.length ? "approval" : null;
    return [{
      ...root, id: node_id, kind: "subagent", parent, agent_name: step.agent_name || step.name,
      state: step.state, current: current ? { tool: current.name, summary: current.title } : null,
      waiting, steps: step.children, started_at: step.started_at ?? root.started_at,
      updated_at: step.finished_at ?? step.started_at ?? root.updated_at, steer: false,
      ...(server.get(node_id)?.approver ? { approver: server.get(node_id)!.approver } : {}),
    }];
  });
}

function eventDetails(events: readonly LiveEvent[]) {
  const outputs = new Map<number, LiveEvent["event"]>();
  const inputs = new Map<string, unknown>();
  const sorted = events.filter(({ event }) => event.type === "tool" || event.type === "approval"
    || event.type === "platform_result").sort((a, b) => a.sequence - b.sequence);
  const seen = new Set<number>();
  for (const { sequence, event } of sorted) {
    if (seen.has(sequence)) continue;
    seen.add(sequence);
    if (event.output || event.type === "platform_result") outputs.set(sequence, event);
    const id = event.type === "tool" && event.item_id ? "t:" + event.item_id
      : event.type === "approval" && event.request_id ? "r:" + event.request_id : undefined;
    if (id && event.input != null && event.input !== "" &&
      (typeof event.input !== "object" || Object.keys(event.input).length > 0)) inputs.set(id, event.input);
  }
  return { outputs, inputs };
}

function useDesktopPreview() {
  const [desktop, setDesktop] = useState(() => typeof matchMedia !== "function" || matchMedia("(min-width: 768px)").matches);
  useEffect(() => {
    if (typeof matchMedia !== "function") return;
    const media = matchMedia("(min-width: 768px)");
    const update = () => setDesktop(media.matches);
    update();
    media.addEventListener?.("change", update);
    return () => media.removeEventListener?.("change", update);
  }, []);
  return desktop;
}

function Announcements({ waiting, failed, inside }: { waiting: number; failed: number; inside: number }) {
  const [text, setText] = useState("");
  useEffect(() => {
    const next = [waiting && countText("execWaiting", waiting), failed && countText("execFailed", failed),
      inside && countText("execFailedInside", inside)].filter(Boolean).join(" · ");
    const timeout = setTimeout(() => setText(next), 5000);
    return () => clearTimeout(timeout);
  }, [waiting, failed, inside]);
  return <span aria-live="polite" aria-atomic="true" className="sr-only">{text}</span>;
}

function ExecutionGroup({ group, open, onOpen, onInteraction, renderStep, isQuestion, target, showPreview }: {
  group: Group;
  open: boolean;
  onOpen: (next: boolean) => void;
  onInteraction?: (() => void) | undefined;
  renderStep: (id: string, preview?: boolean) => ReactNode;
  isQuestion: (id: string) => boolean;
  target?: string | undefined;
  showPreview: boolean;
}) {
  const content = useId();
  const [limit, setLimit] = useState(100);
  const items = group.steps.filter(id => !isQuestion(id));
  const pinned = new Set(group.pinned.filter(id => !isQuestion(id)));
  if (target && items.includes(target)) pinned.add(target);
  const shown = open ? new Set(items.slice(0, limit)) : new Set<string>();
  for (const id of pinned) shown.add(id);
  const overflow = items.length > shown.size;
  return (
    <section data-execution-group={group.id} data-timeline-entry="group" className="min-w-0 rounded-lg border bg-card/50">
      <button type="button" aria-expanded={open} aria-controls={content}
        className="flex min-h-11 w-full min-w-0 flex-wrap items-center gap-x-2 gap-y-1 rounded-lg px-2 py-1.5 text-start text-xs hover:bg-muted/60 focus-visible:ring-2"
        onClick={event => toggleAt(event.currentTarget, () => onOpen(!open), onInteraction)}>
        <ChevronRight aria-hidden className={"size-4 shrink-0 " + (open ? "rotate-90" : "")} />
        <span className="min-w-0 flex-1 basis-36 font-medium [overflow-wrap:anywhere]">{stats(group).join(" · ")}</span>
        <ExecutionStatus state={group.state} />
        {!open && group.more_running > 0 && <span>{countText("execMoreRunning", group.more_running)}</span>}
        {!open && group.more_failed > 0 && <span>{countText("execMoreFailed", group.more_failed)}</span>}
      </button>
      <div id={content} className="min-w-0 space-y-1 px-1">
        {items.filter(id => shown.has(id)).map(id => renderStep(id, showPreview || open))}
        {open && overflow && <button type="button" className="min-h-11 rounded px-2 text-xs text-primary hover:bg-muted focus-visible:ring-2"
          onClick={event => {
            const anchor = event.currentTarget.closest("section")?.querySelector("button");
            if (anchor) toggleAt(anchor, () => setLimit(limit + 100), onInteraction);
          }}>{t("execMoreSteps")}</button>}
      </div>
    </section>
  );
}

function TimelineText({ row, endpoint, streaming, excerpt, open, onOpen, onInteraction }: {
  row: Extract<ExecutionView["rows"][number], { type: "text" }>;
  endpoint: string;
  streaming: boolean;
  excerpt: boolean;
  open: boolean;
  onOpen: (open: boolean) => void;
  onInteraction?: (() => void) | undefined;
}) {
  const id = useId();
  return <div data-timeline-entry="text" className="min-w-0 text-sm [overflow-wrap:anywhere]">
    {excerpt && <button type="button" aria-expanded={open} aria-controls={id}
      className="flex min-h-11 w-full min-w-0 items-center gap-2 rounded py-1 text-start text-muted-foreground hover:bg-muted/60 focus-visible:ring-2"
      aria-label={t("execOpenText")} onClick={event => toggleAt(event.currentTarget, () => onOpen(!open), onInteraction)}>
      <ChevronRight aria-hidden className={"size-3.5 shrink-0 " + (open ? "rotate-90" : "")} />
      <span className="truncate">{row.text}</span>
    </button>}
    <div id={id} hidden={excerpt && !open}>
      {(!excerpt || open) && <ConversationMessage streaming={streaming} endpoint={endpoint}>{row.text}</ConversationMessage>}
    </div>
  </div>;
}

export interface ExecutionRowsProps {
  index: ExecutionIndex;
  view: ExecutionView;
  events: readonly LiveEvent[];
  endpoint: string;
  openState: ExecutionOpen;
  streaming?: boolean | undefined;
  compact?: boolean | undefined;
  excerptText?: boolean | undefined;
  onInteraction?: (() => void) | undefined;
  onOpenNode?: ExecutionNavigate | undefined;
  renderApproval?: ExecutionCard | undefined;
  renderQuestion?: ExecutionCard | undefined;
  target?: string | undefined;
}

export function ExecutionRows({ index, view, events, endpoint, openState, streaming = false, compact = false,
  excerptText = false, onInteraction, onOpenNode, renderApproval, renderQuestion, target }: ExecutionRowsProps) {
  const content = useId();
  const desktop = useDesktopPreview();
  const { inputs, outputs } = useMemo(() => eventDetails(events), [events]);
  const liveCommands = useMemo(() => {
    const ids = new Set<string>();
    for (const { event } of events) {
      if (event.type === "tool" && event.state === "running" && event.name === "commandExecution"
        && event.item_id && validOutputItem(event.item_id)) ids.add(event.item_id);
      if (ids.size === 8) break;
    }
    return ids;
  }, [events]);
  const turn = index.root.slice("turn:".length);
  const node = view.node_id;
  const remember = (id: string) => [turn, node, id] as const;
  const latest = index.nodes.get(node)?.latestTerminal?.id;
  const userExpanded = (id: string) => openState.get(remember(id));
  const isQuestion = (id: string) => view.steps.get(id)?.kind === "question";
  const groups = new Map(view.rows.flatMap(row => row.type === "group"
    ? [[row.id, openState.group(turn, node, row)] as const] : []));
  const compactOpen = userExpanded("timeline") ?? (target !== undefined || [...view.steps.keys()].some(id => userExpanded(id) === true)
    || [...groups.values()].some(group => group.open === true));
  const findView = (id: string) => id === node ? view : nodeView(index, id);
  const renderStep = (id: string, showPreview = false) => {
    const step = view.steps.get(id);
    if (!step || step.kind === "question") return null;
    const request = id.startsWith("r:") ? id.slice(2) : undefined;
    const card = request && step.state === "waiting" ? renderApproval?.(request) : null;
    const data = step.output_sequence === null ? undefined : outputs.get(step.output_sequence);
    const child = step.node_id ? findView(step.node_id) : undefined;
    const current = child && step.current ? child.steps.get(step.current) : undefined;
    const chosen = userExpanded(id);
    const open = chosen ?? (target === id || (desktop && step.state === "failed"));
    // What nobody opened shows its output only; parameters and times are one click away.
    const preview = !open && chosen === undefined && desktop && step.kind !== "thinking" && (showPreview || id === latest);
    let childDetail: ReactNode;
    if (open && child) {
      const recent = [...child.steps.entries()].slice(-3);
      const words = [...child.rows].reverse().find(row => row.type === "text");
      childDetail = <>
        {recent.length > 0 && <ol className="space-y-1">
          {recent.map(([id, item]) => <li key={id} className="flex flex-wrap items-center gap-x-2 [overflow-wrap:anywhere]">
            <span>{[item.name, item.title].filter(Boolean).join(" · ")}</span>
            <ExecutionStatus state={item.state} raw={item.raw_state} />
          </li>)}
        </ol>}
        {!data?.output?.text && words?.type === "text" && <ConversationMessage streaming={false} endpoint={endpoint}>{words.text}</ConversationMessage>}
      </>;
    }
    const result = data?.result;
    const output = data?.output ?? (data?.type === "platform_result" && result !== undefined
      ? { text: JSON.stringify(result, null, 2), truncated: false } : undefined);
    return <div key={id} id={target === id ? content + "-target" : undefined} data-execution-step={card ? id : undefined} data-timeline-entry={card ? "approval" : "step"} className="min-w-0">
      {card || <StepRow id={id} turn={turn} liveEligible={liveCommands.has(id.slice(2))} step={step} endpoint={endpoint} input={inputs.get(id)} output={output}
        open={open} preview={preview} onOpen={next => openState.set(remember(id), next)} onInteraction={onInteraction}
        current={current} childDetail={childDetail} openNode={onOpenNode} />}
    </div>;
  };
  const directQuestions = view.rows.flatMap(row =>
    row.type === "step" && isQuestion(row.id) ? [row.id] : row.type === "group" ? row.steps.filter(isQuestion) : []);
  const showTimeline = !compact || compactOpen;
  return <section data-node-timeline data-execution-node={node} data-partial={view.partial || undefined} className="min-w-0 space-y-1.5">
    <Announcements waiting={view.waiting.length} failed={view.failed} inside={view.failed_inside} />
    {view.partial && <p className="text-xs text-muted-foreground">{t("execPartial")}</p>}
    {compact && <button type="button" aria-expanded={compactOpen} aria-controls={content}
      className="flex min-h-11 w-full min-w-0 flex-wrap items-center gap-x-2 gap-y-1 rounded-lg border bg-card/50 px-2 py-1.5 text-start text-xs hover:bg-muted focus-visible:ring-2"
      onClick={event => toggleAt(event.currentTarget, () => openState.set(remember("timeline"), !compactOpen), onInteraction)}>
      <ChevronRight aria-hidden className={"size-4 shrink-0 " + (compactOpen ? "rotate-90" : "")} />
      <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{stats(view).join(" · ") || t("runThread")}</span>
      {view.elapsed_ms !== null && <span className="text-muted-foreground tabular-nums">{formatDuration(view.elapsed_ms)}</span>}
    </button>}
    {compact && view.failed_rows.length > 0 && <div className="min-w-0 space-y-1">
      {view.failed_rows.map(failure => {
        const location = findView(failure.node_id);
        const step = location.steps.get(failure.step_id);
        if (!step) return null;
        return <button type="button" key={failure.node_id + "|" + failure.step_id} data-execution-failure={failure.step_id}
          className="flex min-h-11 w-full min-w-0 flex-wrap gap-x-2 rounded px-2 py-1 text-start text-xs text-destructive hover:bg-muted focus-visible:ring-2"
          onClick={event => {
            if (onOpenNode) onOpenNode(failure.node_id, failure.step_id);
            else toggleAt(event.currentTarget, () => openState.set(remember("timeline"), true), onInteraction);
          }}>
          <ExecutionStatus state="failed" />
          <span className="min-w-0 [overflow-wrap:anywhere]">{[step.name || t("platformResult"), step.title].filter(Boolean).join(" · ")}</span>
        </button>;
      })}
      {view.failed_more > 0 && <button type="button" className="min-h-11 rounded px-2 text-xs text-primary focus-visible:ring-2"
        onClick={event => toggleAt(event.currentTarget, () => openState.set(remember("timeline"), true), onInteraction)}>
        {countText("execMoreFailures", view.failed_more)}
      </button>}
    </div>}
    <div id={content} hidden={!showTimeline} className="min-w-0 space-y-1.5">
      {showTimeline && view.rows.map(row => {
        if (row.type === "text") return <TimelineText key={row.id} row={row} endpoint={endpoint} streaming={streaming}
          excerpt={excerptText} open={userExpanded(row.id) ?? false}
          onOpen={next => openState.set(remember(row.id), next)} onInteraction={onInteraction} />;
        if (row.type === "steer") return <p key={row.id} data-timeline-entry="steer" data-steer={row.state}
          className="ms-auto w-fit max-w-[85%] rounded-lg border border-primary/30 bg-primary/10 px-2.5 py-1.5 text-xs whitespace-pre-wrap [overflow-wrap:anywhere]">
          {row.text}{" "}
          <span className={row.state === "failed" ? "text-destructive" : "text-muted-foreground"}>
            {t(row.state === "queued" ? "steerQueuedState" : row.state === "delivered" ? "steerDelivered"
              : row.state === "failed" ? "steerFailed" : "steerPending")}
          </span>
        </p>;
        if (row.type === "step") return renderStep(row.id, compact);
        const preferred = row.steps.some(id => userExpanded(id) === true);
        const choice = groups.get(row.id)!;
        const open = choice.open ?? (preferred || compact || (!!target && row.steps.includes(target)));
        return <ExecutionGroup key={choice.key[2]} group={row} open={open} onOpen={next => openState.set(choice.key, next)}
          onInteraction={onInteraction} renderStep={renderStep} isQuestion={isQuestion} target={target} showPreview={compact} />;
      })}
    </div>
    {directQuestions.map(id => {
      const card = renderQuestion?.(id.slice(2));
      return card || view.steps.get(id)?.state === "waiting" ? <div key={id} data-timeline-question={id}>
        {card || <p className="text-xs text-muted-foreground">{t("waitingQuestion")}</p>}
      </div> : null;
    })}
  </section>;
}
