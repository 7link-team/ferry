import { useState } from "react";
import { Brain, Check, ChevronRight, Loader2, X } from "lucide-react";
import { api, errorText } from "../../shared/api/api";
import { conversationText as t } from "./resource-config";
import type { TimelineEntry } from "./run-tree";

type Step = Extract<TimelineEntry, { kind: "step" }>;
const phone = () => typeof window !== "undefined" && !!window.matchMedia?.("(max-width: 639px)").matches;

/** One tool call: name, what it touched, how it ended, and its output. */
export function StepRow({ entry, endpoint }: { entry: Step; endpoint: string }) {
  // Desktop shows the output preview at once; phones, and thinking, start folded.
  const [open, setOpen] = useState(() => entry.name !== "thinking" && !phone());
  const [full, setFull] = useState<string>();
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const failed = entry.state === "failed";
  const running = entry.state === "running" || !entry.state;
  const output = full ?? entry.output?.text ?? "";
  // A file change may carry only a diff; it still has something to show.
  const diff = full === undefined ? entry.output?.diff ?? "" : "";
  const detail = !!output || !!diff;
  const exit = entry.output?.exit_code;
  // What the model thought: prose, not tool output; its first line stands for it.
  const thinking = entry.name === "thinking";
  const label = entry.name === "read-group" ? t("readGroup").replace("{{count}}", entry.summary) : thinking ? t("thinking") : entry.name === "compaction" ? t("contextCompacted") : entry.name;
  const summary = entry.name === "read-group" ? "" : thinking ? firstLine(entry.output?.text ?? "") : entry.summary;
  const loadAll = async () => {
    if (entry.outputSequence === undefined) return;
    setLoading(true);
    setError("");
    try {
      const detail = await api<{ event?: { output?: { text?: string } } }>(`${endpoint}/events/${entry.outputSequence}`);
      setFull(detail.event?.output?.text ?? output);
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setLoading(false);
    }
  };
  return (
    <div data-step data-state={entry.state} className="min-w-0 text-xs">
      <div className="flex min-h-7 min-w-0 flex-wrap items-center gap-x-1.5 gap-y-0.5">
        {thinking ? <Brain aria-hidden className="size-3.5 shrink-0 text-muted-foreground" />
          : running ? <Loader2 aria-hidden className="size-3.5 shrink-0 animate-spin text-primary" />
          : failed ? <X aria-hidden className="size-3.5 shrink-0 text-destructive" />
            : <Check aria-hidden className="size-3.5 shrink-0 text-muted-foreground" />}
        <span className={`shrink-0 font-medium ${failed ? "text-destructive" : "text-foreground"}`}>{label}</span>
        {summary && (thinking
          ? <span className="min-w-0 max-w-full truncate italic text-muted-foreground" title={summary}>{summary}</span>
          : <code className="min-w-0 max-w-full truncate font-mono text-muted-foreground" title={summary}>{summary}</code>)}
        {exit !== undefined && exit !== 0 && <span className="shrink-0 text-destructive">{t("exitCode").replace("{{code}}", String(exit))}</span>}
        {entry.durationMs !== undefined && <span className="ml-auto shrink-0 tabular-nums text-muted-foreground">{formatDuration(entry.durationMs)}</span>}
        {detail && (
          <button type="button" aria-expanded={open} aria-label={open ? t("outputHide") : t("outputShow")}
            className={`inline-flex size-7 shrink-0 items-center justify-center rounded text-muted-foreground hover:text-foreground ${entry.durationMs === undefined ? "ml-auto" : ""}`}
            onClick={() => setOpen(value => !value)}>
            <ChevronRight aria-hidden className={`size-3.5 transition-transform ${open ? "rotate-90" : ""}`} />
          </button>
        )}
      </div>
      {open && detail && (
        <div className="ml-5 mt-1 min-w-0">
          {!!output && (thinking
            ? <p data-step-output className="max-h-72 max-w-full overflow-y-auto border-l-2 pl-2 text-xs leading-relaxed whitespace-pre-wrap break-words text-muted-foreground italic">{output}</p>
            : <pre data-step-output className={`max-h-72 max-w-full overflow-x-auto overflow-y-auto rounded border bg-muted/50 p-2 font-mono text-[11px] leading-snug whitespace-pre ${failed ? "border-destructive/40" : ""}`}>{output}</pre>)}
          {!!diff && <pre className="mt-1 max-h-72 max-w-full overflow-auto rounded border bg-muted/50 p-2 font-mono text-[11px] whitespace-pre">{diff}</pre>}
          {entry.output?.truncated && full === undefined && entry.outputSequence !== undefined && (
            <button type="button" disabled={loading} className="mt-1 min-h-7 text-primary hover:underline disabled:opacity-60" onClick={() => void loadAll()}>
              {t("outputAll")}
            </button>
          )}
          {error && <p role="alert" className="mt-1 text-destructive">{error}</p>}
        </div>
      )}
    </div>
  );
}

function firstLine(text: string) {
  const line = text.split("\n").map((part) => part.trim()).find(Boolean) ?? "";
  return line.replace(/^\*\*(.+)\*\*$/, "$1");
}

function formatDuration(ms: number) {
  if (ms < 1000) return `${ms}ms`;
  const seconds = ms / 1000;
  return seconds < 60 ? `${seconds.toFixed(seconds < 10 ? 1 : 0)}s` : `${Math.floor(seconds / 60)}m${Math.round(seconds % 60)}s`;
}
