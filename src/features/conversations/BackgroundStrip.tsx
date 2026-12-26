import { useId, useState } from "react";
import { ChevronRight } from "lucide-react";
import { commonText } from "../../shared/i18n/i18n";
import { countText, type ExecutionNavigate } from "./ExecutionRows";
import { conversationText as t } from "./resource-config";
import { ExecutionStatus } from "./StepRow";
import type { ExecutionIndex, ExecutionStep } from "./execution-view";

export interface BackgroundItem {
  turn: string;
  node: string;
  id: string;
  step: ExecutionStep;
}

export function backgroundItems(index: ExecutionIndex): BackgroundItem[] {
  const active = new Set(index.active);
  if (!active.size) return [];
  const items: BackgroundItem[] = [];
  for (const [node, data] of index.nodes) {
    for (const { id, step } of data.steps) {
      if (active.has(id)) items.push({ turn: index.root, node, id, step });
    }
  }
  return items.sort((a, b) => (a.step.sequence ?? Infinity) - (b.step.sequence ?? Infinity));
}

export function BackgroundStrip({ items, onOpen, queued }: {
  items: readonly BackgroundItem[];
  onOpen: ExecutionNavigate;
  queued: boolean;
}) {
  const id = useId();
  const [open, setOpen] = useState(false);
  if (!items.length) return null;
  const agents = items.filter(item => item.step.kind === "subagent").length;
  const commands = items.filter(item => item.step.kind === "background_command");
  const running = commands.filter(item => item.step.state === "running").length;
  const unreported = commands.length - running;
  const summary = [
    agents && countText("execSubagents", agents) + " · " + t("running"),
    running && commonText("conversations:execBackgroundRunning", { commands: countText("execBackground", running) }),
    unreported && countText("execBackground", unreported) + ": " + t("execBackgroundUnknown"),
  ].filter(Boolean).join(" · ");
  return <section data-execution-background className={"mx-auto mb-2 w-full min-w-0 max-w-4xl overflow-auto rounded-lg border bg-card/80 " +
    (queued ? "max-h-[min(30dvh,calc(45dvh-5.5rem))]" : "max-h-[30dvh]")}>
    <button type="button" aria-expanded={open} aria-controls={id}
      className="flex min-h-11 w-full min-w-0 items-center gap-2 rounded-md px-2 py-1.5 text-start text-xs hover:bg-muted focus-visible:ring-2"
      onClick={() => setOpen(!open)}>
      <ChevronRight aria-hidden className={"size-4 shrink-0 " + (open ? "rotate-90" : "")} />
      <span className="min-w-0 [overflow-wrap:anywhere]">{summary}</span>
    </button>
    <ul id={id} hidden={!open} className="min-w-0 border-t px-1">
      {open && items.map(({ turn, node, id, step }) => <li key={turn + "|" + node + "|" + id}>
        <button type="button" className="flex min-h-11 w-full min-w-0 flex-wrap items-center gap-x-2 rounded px-2 text-start text-xs hover:bg-muted focus-visible:ring-2"
          onClick={() => onOpen(node, id)}>
          <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{[step.agent_name || step.name, step.title].filter(Boolean).join(" · ")}</span>
          <ExecutionStatus state={step.state} />
        </button>
      </li>)}
    </ul>
  </section>;
}
