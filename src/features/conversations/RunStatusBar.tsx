import { useEffect, useRef, useState } from "react";
import { ChevronUp } from "lucide-react";
import { conversationText as t } from "./resource-config";
import type { RunNode } from "./run-tree";
import { NodeIcon, isActive, nodeStatus } from "./RunTreeBlock";

/** Everything in progress, above the composer. Nodes waiting for someone come first. */
export function RunStatusBar({ nodes, truncated = false, compact, onOpen }: {
  nodes: RunNode[];
  /** The server left some nodes out; say so rather than hide them silently. */
  truncated?: boolean;
  compact: boolean;
  onOpen: (nodeId: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const active = nodes.filter(isActive).sort((a, b) => Number(!!b.waiting) - Number(!!a.waiting));
  useEffect(() => {
    if (!open) return;
    const close = (event: PointerEvent) => { if (!box.current?.contains(event.target as Node)) setOpen(false); };
    const escape = (event: KeyboardEvent) => { if (event.key === "Escape") setOpen(false); };
    document.addEventListener("pointerdown", close);
    document.addEventListener("keydown", escape);
    return () => { document.removeEventListener("pointerdown", close); document.removeEventListener("keydown", escape); };
  }, [open]);
  if (!active.length) return null;
  const waiting = active.some(node => node.waiting);
  const more = truncated && <span data-run-truncated className="shrink-0 self-center px-1 text-xs text-muted-foreground">{t("runTruncated")}</span>;
  const chip = (node: RunNode, large: boolean) => (
    <button key={node.id} type="button" data-run-chip={node.id} data-waiting={node.waiting ? "" : undefined}
      onClick={() => { setOpen(false); onOpen(node.id); }}
      className={`flex min-w-0 items-center gap-1.5 rounded-full border px-3 text-xs ${large ? "min-h-11 w-full" : "min-h-8 max-w-[18rem] shrink-0"} ${node.waiting ? "border-amber-500/60 bg-amber-500/10 font-medium" : "bg-card hover:bg-muted"}`}>
      <NodeIcon node={node} />
      <span className="max-w-[45%] shrink-0 truncate font-medium">{node.agent_name || t("agent")}</span>
      <span className="min-w-0 truncate text-muted-foreground">{nodeStatus(node)}</span>
    </button>
  );
  if (compact) {
    return (
      <div ref={box} data-run-status className="relative px-2 pb-1">
        <button type="button" data-run-pill aria-expanded={open} onClick={() => setOpen(value => !value)}
          className={`inline-flex min-h-11 items-center gap-2 rounded-full border px-4 text-xs font-medium shadow-xs ${waiting ? "border-amber-500/60 bg-amber-500/10" : "bg-card"}`}>
          <span className={`size-2 rounded-full ${waiting ? "bg-amber-500" : "animate-pulse bg-primary"}`} />
          {t("runActive").replace("{{count}}", String(active.length))}
          <ChevronUp aria-hidden className={`size-3.5 transition-transform ${open ? "" : "rotate-180"}`} />
        </button>
        {!open && more}
        {open && (
          <div role="dialog" aria-label={t("runProgress")}
            className="absolute bottom-full left-2 right-2 z-30 mb-1 max-h-[50vh] space-y-1 overflow-y-auto rounded-xl border bg-popover p-2 shadow-lg">
            {active.map(node => chip(node, true))}
            {more}
          </div>
        )}
      </div>
    );
  }
  return (
    <div data-run-status role="status" aria-label={t("runProgress")} className="flex min-w-0 gap-1.5 overflow-x-auto px-2 pb-1.5 sm:px-6">
      {active.map(node => chip(node, false))}
      {more}
    </div>
  );
}
