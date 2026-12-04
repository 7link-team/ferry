import { AlertCircle, Bot, Check, ChevronRight, Loader2, X } from "lucide-react";
import { conversationText as t } from "./resource-config";
import type { RunNode, TreeNode } from "./run-tree";

const ACTIVE = ["queued", "running", "stopping", "held", "waiting"];
/** Still working, or waiting for someone. */
export const isActive = (node: RunNode) => ACTIVE.includes(node.state) || !!node.waiting;
const fill = (key: string, values: Record<string, string | number>) =>
  Object.entries(values).reduce((text, [k, v]) => text.replace(`{{${k}}}`, String(v)), t(key));

/** "Waiting for approval", the running step, or the state. */
export function nodeStatus(node: RunNode) {
  const question = node.waiting === "question";
  if (node.waiting && node.approver) return fill(question ? "waitingQuestionBy" : "waitingApprovalBy", { name: node.approver });
  if (node.waiting) return t(question ? "waitingQuestion" : "waitingApproval");
  // A turn that ended shows how it ended, not the step it was on.
  if (node.current && ACTIVE.includes(node.state)) return node.current.summary ? `${node.current.tool} · ${node.current.summary}` : node.current.tool;
  return t(node.state === "finished" ? "completed" : node.state);
}

export function NodeIcon({ node }: { node: RunNode }) {
  if (node.waiting) return <AlertCircle aria-hidden className="size-3.5 shrink-0 text-amber-600 dark:text-amber-400" />;
  if (ACTIVE.includes(node.state)) return <Loader2 aria-hidden className="size-3.5 shrink-0 animate-spin text-primary" />;
  if (node.state === "failed" || node.state === "cancelled") return <X aria-hidden className="size-3.5 shrink-0 text-destructive" />;
  return <Check aria-hidden className="size-3.5 shrink-0 text-muted-foreground" />;
}

function flatten(nodes: TreeNode[], depth = 0): { node: TreeNode; depth: number }[] {
  return nodes.flatMap(node => [{ node, depth }, ...flatten(node.children, depth + 1)]);
}

/** The work one message started, under that message: live rows, then one summary line. */
export function RunTreeBlock({ roots, group, onOpen }: { roots: TreeNode[]; group: boolean; onOpen: (nodeId: string) => void }) {
  const rows = flatten(roots);
  const [first] = rows;
  // A private reply already shows its own steps inline.
  if (!first || (!group && rows.length === 1)) return null;
  if (!rows.some(row => isActive(row.node))) {
    const steps = rows.reduce((sum, row) => sum + row.node.steps, 0);
    return (
      <button type="button" data-run-done onClick={() => onOpen(first.node.id)}
        className="my-1 inline-flex min-h-8 max-w-full items-center gap-1.5 rounded-md px-2 text-xs text-muted-foreground hover:bg-muted hover:text-foreground">
        {fill("runDone", { agents: rows.length, steps })}
      </button>
    );
  }
  const shown = group ? rows.slice(0, 3) : rows;
  const rest = rows.length - shown.length;
  return (
    <div data-run-tree className="my-1 min-w-0 max-w-xl space-y-0.5 rounded-lg border bg-card/70 p-1.5 text-xs">
      {shown.map(({ node, depth }) => (
        <button key={node.id} type="button" data-run-node={node.id} data-depth={depth} onClick={() => onOpen(node.id)}
          style={{ paddingInlineStart: `${0.5 + depth * 1}rem` }}
          className={`flex min-h-9 w-full min-w-0 items-center gap-1.5 rounded-md pe-2 text-left hover:bg-muted ${node.waiting ? "bg-amber-500/10" : ""}`}>
          <NodeIcon node={node} />
          {node.kind === "subagent" && <Bot aria-label={t("subagent")} className="size-3.5 shrink-0 text-muted-foreground" />}
          <span className="min-w-0 max-w-[40%] truncate font-medium text-foreground">{node.agent_name || t("agent")}</span>
          <span className="min-w-0 flex-1 truncate text-muted-foreground">{nodeStatus(node)}</span>
          {node.steps > 0 && <span className="shrink-0 tabular-nums text-muted-foreground max-sm:hidden">{fill("runSteps", { count: node.steps })}</span>}
          <ChevronRight aria-hidden className="size-3.5 shrink-0 text-muted-foreground" />
        </button>
      ))}
      {rest > 0 && (
        <button type="button" onClick={() => onOpen(rows[shown.length]!.node.id)}
          className="min-h-8 w-full rounded-md px-2 text-left text-primary hover:bg-muted">
          {fill("runMore", { count: rest })}
        </button>
      )}
    </div>
  );
}
