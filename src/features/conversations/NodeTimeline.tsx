import { useMemo, useState, type ReactNode } from "react";
import { ConversationMessage } from "./ConversationMarkdown";
import { conversationText as t } from "./resource-config";
import { mergeReads, nodeTimeline, type LiveEvent } from "./run-tree";
import { StepRow } from "./StepRow";

/** Past this many entries only the latest are rendered until asked. */
export const TIMELINE_WINDOW = 200;

/** One node's words, steps, steers and approval requests as they happened. */
export function NodeTimeline({ nodeId, events, endpoint, merge = false, streaming = false, renderApproval }: {
  nodeId: string;
  events: readonly LiveEvent[];
  endpoint: string;
  /** Fold consecutive reads (for finished runs). */
  merge?: boolean;
  streaming?: boolean;
  renderApproval?: (requestId: string) => ReactNode;
}) {
  const [all, setAll] = useState(false);
  const entries = useMemo(() => {
    const list = nodeTimeline(nodeId, events);
    return merge ? mergeReads(list) : list;
  }, [nodeId, events, merge]);
  const hidden = all ? 0 : Math.max(0, entries.length - TIMELINE_WINDOW);
  return (
    <div data-node-timeline className="min-w-0 space-y-1.5">
      {hidden > 0 && (
        <button type="button" className="min-h-8 text-xs text-primary hover:underline" onClick={() => setAll(true)}>
          {t("stepsEarlier")}
        </button>
      )}
      {entries.slice(hidden).map((entry, index) => {
        const key = entry.kind === "text" || entry.kind === "step" ? `${entry.kind}:${entry.itemId}` : `${entry.kind}:${hidden + index}`;
        return (
          <div key={key} data-timeline-entry={entry.kind} className="min-w-0">
            {entry.kind === "text" ? (
              <div className="min-w-0 text-sm leading-relaxed break-words">
                <ConversationMessage streaming={streaming} endpoint={endpoint}>{entry.text}</ConversationMessage>
              </div>
            ) : entry.kind === "step" ? (
              <StepRow entry={entry} endpoint={endpoint} />
            ) : entry.kind === "steer" ? (
              <p data-steer={entry.state} className="ml-auto w-fit max-w-[85%] rounded-lg border border-primary/30 bg-primary/10 px-2.5 py-1.5 text-xs whitespace-pre-wrap break-words">
                {entry.text}
                <span className={`ml-2 text-[10px] ${entry.state === "failed" ? "text-destructive" : "text-muted-foreground"}`}>
                  {t(entry.state === "queued" ? "steerQueuedState" : entry.state === "delivered" ? "steerDelivered" : entry.state === "failed" ? "steerFailed" : "steerPending")}
                </span>
              </p>
            ) : (
              renderApproval?.(entry.requestId) ?? null
            )}
          </div>
        );
      })}
    </div>
  );
}
