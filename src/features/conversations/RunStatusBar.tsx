import { useEffect, useRef, useState } from "react";
import { Activity } from "lucide-react";
import { conversationText as t } from "./resource-config";
import type { RunNode } from "./run-tree";
import { NodeIcon, isActive, nodeStatus } from "./RunTreeBlock";

/** Everything in progress, in the conversation header. Nodes waiting for someone come first. */
export function RunStatusBar({ nodes, truncated = false, onOpen }: {
  nodes: RunNode[];
  /** The server left some nodes out; say so rather than hide them silently. */
  truncated?: boolean;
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
  const chip = (node: RunNode) => (
    <button key={node.id} type="button" data-run-chip={node.id} data-waiting={node.waiting ? "" : undefined}
      onClick={() => { setOpen(false); onOpen(node.id); }}
      className={`flex min-w-0 items-center gap-1.5 rounded-full border px-3 text-xs min-h-11 w-full ${node.waiting ? "border-amber-500/60 bg-amber-500/10 font-medium" : "bg-card hover:bg-muted"}`}>
      <NodeIcon node={node} />
      <span className="max-w-[45%] shrink-0 truncate font-medium">{node.agent_name || t("agent")}</span>
      <span className="min-w-0 truncate text-muted-foreground">{nodeStatus(node)}</span>
    </button>
  );
  return (
    <div ref={box} data-run-status className="relative shrink-0">
      <button type="button" data-run-pill aria-label={t("runProgress")} aria-expanded={open} onClick={() => setOpen(value => !value)}
        className={`inline-flex min-h-11 items-center gap-2 rounded-full border px-2 md:px-4 text-xs font-medium shadow-xs ${waiting ? "border-amber-500/60 bg-amber-500/10" : "bg-card"}`}>
        <span className={`size-2 rounded-full ${waiting ? "bg-amber-500" : "animate-pulse bg-primary"}`} />
        <span className="hidden md:inline">{t("runActive").replace("{{count}}", String(active.length))}</span><span className="md:hidden">{active.length}</span>
        <Activity aria-hidden className="size-3.5" />
      </button>
      {open && (
        <div role="dialog" aria-label={t("runProgress")}
          className="absolute right-0 top-full z-30 mt-1 max-h-[50dvh] w-[min(19rem,calc(100vw-4rem))] space-y-1 overflow-y-auto overscroll-y-contain rounded-xl border bg-popover p-2 shadow-lg">
          {active.map(chip)}
          {more}
        </div>
      )}
    </div>
  );
}
