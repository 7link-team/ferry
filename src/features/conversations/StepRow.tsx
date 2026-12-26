import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { AlertCircle, Brain, Check, ChevronRight, Copy, Loader2, X } from "lucide-react";
import { api, errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { formatDate, useWorkspaceTimezone } from "../../shared/timezone";
import { conversationText as t } from "./resource-config";
import { stepSummary, type ToolOutput } from "./run-tree";
import type { ExecutionStep } from "./execution-view";
import { toggleAt } from "./execution-open";

type State = ExecutionStep["state"];

export function ExecutionStatus({ state, raw }: { state: State; raw?: string | null }) {
  const Icon = state === "running" ? Loader2 : state === "failed" ? X : state === "finished" ? Check : AlertCircle;
  const label = state === "not_reported" ? t("execBackgroundUnknown")
    : state === "unknown" ? raw || t("execResultUnknown")
    : state === "loading" ? t("execLoading")
    : state === "waiting" ? t("waitingApproval")
    : state === "undecided" ? t("decisionEnded")
    : t(state === "finished" ? "completed" : state);
  return <span className={"inline-flex min-w-0 items-center gap-1 [overflow-wrap:anywhere] " +
    (state === "failed" ? "text-destructive" : "text-muted-foreground")}>
    <Icon aria-hidden className={"size-3.5 shrink-0 " + (state === "running" ? "motion-safe:animate-spin" : "")} />
    <span>{label}</span>
  </span>;
}

export function formatDuration(ms: number) {
  if (ms < 1000) return ms + "ms";
  const seconds = ms / 1000;
  return seconds < 60 ? seconds.toFixed(seconds < 10 ? 1 : 0) + "s"
    : Math.floor(seconds / 60) + "m" + Math.round(seconds % 60) + "s";
}

function firstLine(text: string) {
  const line = text.split("\n").map(part => part.trim()).find(Boolean) ?? "";
  return line.replace(/^\*\*(.+)\*\*$/, "$1");
}

function Output({ output, sequence, endpoint, thinking }: {
  output: ToolOutput;
  sequence: number | null;
  endpoint: string;
  thinking: boolean;
}) {
  const [full, setFull] = useState<ToolOutput>();
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const current = useRef<AbortController | undefined>(undefined);
  useEffect(() => () => current.current?.abort(), []);
  const displayed = full ?? output;
  async function load() {
    if (sequence === null || current.current) return;
    const controller = new AbortController();
    current.current = controller;
    setLoading(true);
    setError("");
    try {
      const detail = await api<{ event?: { output?: ToolOutput } }>(endpoint + "/events/" + sequence, { signal: controller.signal });
      if (!controller.signal.aborted && detail.event?.output) setFull(detail.event.output);
    } catch (cause) {
      if (!controller.signal.aborted) setError(errorText(cause));
    } finally {
      if (!controller.signal.aborted) {
        current.current = undefined;
        setLoading(false);
      }
    }
  }
  return <>
    {displayed.text && (thinking
      ? <p data-step-output className="max-h-72 max-w-full overflow-y-auto border-s-2 ps-2 italic whitespace-pre-wrap [overflow-wrap:anywhere]">{displayed.text}</p>
      : <pre data-step-output tabIndex={0} className="max-h-72 max-w-full overflow-x-auto overflow-y-auto rounded border bg-muted/50 p-2 font-mono text-[11px] whitespace-pre focus-visible:ring-2">{displayed.text}</pre>)}
    {displayed.diff && <pre data-step-diff tabIndex={0} className="max-h-72 max-w-full overflow-auto rounded border bg-muted/50 p-2 font-mono text-[11px] whitespace-pre focus-visible:ring-2">{displayed.diff}</pre>}
    {output.truncated && !full && sequence !== null &&
      <button type="button" disabled={loading} className="min-h-11 rounded px-2 text-primary hover:underline focus-visible:ring-2" onClick={() => void load()}>
        {t("outputAll")}
      </button>}
    {error && <p role="alert" className="text-destructive">{error}</p>}
  </>;
}

export function StepRow({ id, step, endpoint, input, output, open, preview = false, onOpen, onInteraction, current, childDetail, openNode, timezone }: {
  id: string;
  step: ExecutionStep;
  endpoint: string;
  input: unknown;
  output?: ToolOutput | undefined;
  open: boolean;
  /** Closed, but with its output below. */
  preview?: boolean;
  onOpen: (open: boolean) => void;
  onInteraction?: (() => void) | undefined;
  current?: ExecutionStep | undefined;
  childDetail?: ReactNode;
  openNode?: ((nodeId: string) => void) | undefined;
  timezone?: string | null | undefined;
}) {
  const content = useId();
  const defaultTimezone = useWorkspaceTimezone();
  const [copyError, setCopyError] = useState("");
  const thinking = step.kind === "thinking";
  const command = step.kind === "command" || step.kind === "background_command";
  const label = thinking ? t("thinking") : step.name === "compaction" ? t("contextCompacted")
    : step.agent_name || step.name || t(step.kind === "subagent" ? "subagent" : "toolCall");
  const summary = thinking ? firstLine(output?.text ?? "")
    : step.name === "compaction" ? stepSummary(step.name, input) : step.title;
  const commandInput = typeof input === "string" ? input
    : (input && typeof input === "object" && "command" in input ? input.command : undefined);
  const rawInput = typeof input === "string" ? input : input == null ? "" : JSON.stringify(input, null, 2);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(command && typeof commandInput === "string" ? commandInput : rawInput);
      setCopyError("");
    } catch (cause) {
      setCopyError(errorText(cause));
    }
  };
  const time = step.duration_ms === null ? "" : formatDuration(step.duration_ms);
  const result = output && <Output key={step.output_sequence ?? "current"} output={output} sequence={step.output_sequence} endpoint={endpoint} thinking={thinking} />;
  const exit = step.exit_code === null ? null : commonText("conversations:exitCode", { code: step.exit_code });
  return (
    <div data-step data-execution-step={id} data-state={step.state} className="group/step min-w-0 rounded-md text-xs">
      <div className="flex min-w-0 items-start gap-1">
        <button type="button" aria-expanded={open} aria-controls={content}
          className="flex min-h-11 min-w-0 flex-1 flex-wrap items-center gap-x-2 gap-y-1 rounded-md p-1.5 text-start hover:bg-muted/50 focus-visible:ring-2"
          onClick={event => toggleAt(event.currentTarget, () => onOpen(!open), onInteraction)}>
          {thinking ? <Brain aria-hidden className="size-3.5 shrink-0 text-muted-foreground" />
            : <ChevronRight aria-hidden className={"size-3.5 shrink-0 " + (open ? "rotate-90" : "")} />}
          <span className="min-w-0 font-medium [overflow-wrap:anywhere]">{label}</span>
          {summary && <span title={summary} className={"min-w-0 flex-1 basis-28 text-muted-foreground " +
            (thinking ? "truncate italic" : "font-mono [overflow-wrap:anywhere] min-[1200px]:truncate")}>{summary}</span>}
          {current && <span className="min-w-0 text-muted-foreground [overflow-wrap:anywhere]">{[current.name, current.title].filter(Boolean).join(" · ")}</span>}
          {step.node_id && <span className="text-muted-foreground">{commonText("conversations:runSteps", { count: step.children })}</span>}
          {step.failed_inside > 0 && <span className="text-destructive">{commonText("conversations:execFailedInside", { count: step.failed_inside })}</span>}
          <span className="ms-auto flex max-w-full flex-wrap items-center gap-x-2">
            <ExecutionStatus state={step.state} raw={step.raw_state} />
            {exit && step.exit_code !== 0 && <span className="text-destructive">{exit}</span>}
            {time && <span data-step-duration className="basis-full text-muted-foreground tabular-nums min-[768px]:basis-auto">
              {step.duration_source === "measured" ? commonText("conversations:execAbout", { time }) : time}
            </span>}
          </span>
        </button>
        {step.node_id && openNode && <button type="button" className="min-h-11 max-w-[45%] rounded-md px-2 text-primary [overflow-wrap:anywhere] hover:bg-muted focus-visible:ring-2"
          onClick={() => openNode(step.node_id!)}>{t("execOpenFull")}</button>}
        {rawInput && <button type="button" className="inline-flex size-11 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-muted focus-visible:ring-2 min-[1200px]:opacity-0 min-[1200px]:group-hover/step:opacity-100 min-[1200px]:group-focus-within/step:opacity-100"
          aria-label={t("execCopyInput")} title={t("execCopyInput")} onClick={() => void copy()}><Copy aria-hidden className="size-4" /></button>}
      </div>
      {copyError && <p role="alert" className="text-destructive">{copyError}</p>}
      {!open && preview && (output?.text || output?.diff) && <div className="ms-3 min-w-0 space-y-1.5 border-s ps-2 pb-2">{result}</div>}
      <div id={content} hidden={!open} className="ms-3 min-w-0 space-y-1.5 border-s ps-2 pb-2">
        {open && <>
          {step.started_at !== null && <p className="text-muted-foreground">
            {commonText("conversations:execStartedAt", { time: formatDate(step.started_at, timezone ?? defaultTimezone) })}
          </p>}
          {step.workdir && <p className="[overflow-wrap:anywhere]">{t("directory")} · <code>{step.workdir}</code></p>}
          {command && <p>{exit ?? t("execExitUnreported")}</p>}
          {rawInput && <pre data-step-input tabIndex={0} className="max-h-64 max-w-full overflow-auto rounded bg-muted/60 p-2 font-mono whitespace-pre-wrap [overflow-wrap:anywhere] focus-visible:ring-2">{rawInput}</pre>}
          {result}
          {!output && command && step.state === "running" && <p className="text-muted-foreground">{t("execOutputLater")}</p>}
          {childDetail}
        </>}
      </div>
    </div>
  );
}
