import type { ActivityEvent } from "./TurnActivity";

export interface RunNode {
  id: string;
  kind: "turn" | "subagent";
  parent: string | null;
  root_message_id: string;
  turn_id: string;
  agent_name: string;
  state: string;
  current: { tool: string; summary: string } | null;
  waiting: "approval" | "question" | null;
  steps: number;
  started_at: number;
  updated_at: number;
  steer: boolean;
  live_output?: boolean;
  delegation?: {
    mode: "read_write" | "post_only";
    created_by: string;
    revoked_at: number;
    revoked_by: string;
    replacement_turn_id?: string | null;
  } | null;
  /** Who must answer, shown to everyone else while the node waits. */
  approver?: string;
}

/** Names the turn owner on waiting nodes, for viewers who are not that owner. */
export function withApprovers(
  nodes: RunNode[],
  turns: readonly { id: string; owner_id: string }[],
  members: readonly { id: string; name: string }[],
  viewer: string,
): RunNode[] {
  return nodes.map(node => {
    if (!node.waiting) return node;
    const owner = turns.find(turn => turn.id === node.turn_id)?.owner_id;
    const name = owner && owner !== viewer ? members.find(member => member.id === owner)?.name : undefined;
    return name ? { ...node, approver: name } : node;
  });
}
export type TreeNode = RunNode & { children: TreeNode[] };
export interface ToolOutput { text: string; truncated: boolean; exit_code?: number; diff?: string }
export interface LiveEvent {
  sequence: number;
  turn_id: string;
  created_at?: number;
  event: ActivityEvent & {
    text?: string;
    replace?: boolean;
    parent_item_id?: string;
    output?: ToolOutput;
    duration_ms?: number;
    steer_id?: string;
    tool?: string;
    allowed?: boolean;
  };
}
export type TimelineEntry =
  | { kind: "text"; itemId: string; text: string }
  | {
      kind: "step"; itemId: string; name: string; summary: string; state: string; durationMs?: number; output?: ToolOutput;
      /** The event holding the output, for fetching it in full. */
      outputSequence?: number;
    }
  | { kind: "steer"; text: string; state: string }
  | { kind: "approval"; requestId: string };

/** Trees per root message, in the order roots first appear. */
export function buildForest(nodes: RunNode[]): Map<string, TreeNode[]> {
  const byId = new Map<string, TreeNode>(nodes.map(n => [n.id, { ...n, children: [] }]));
  const forest = new Map<string, TreeNode[]>();
  for (const n of byId.values()) {
    const parent = n.parent ? byId.get(n.parent) : undefined;
    if (parent) {
      parent.children.push(n);
      continue;
    }
    let roots = forest.get(n.root_message_id);
    if (!roots) forest.set(n.root_message_id, (roots = []));
    roots.push(n);
  }
  return forest;
}

/** Which node an event belongs to: its sub-agent, else the turn's own thread. */
const ownerOf = ({ turn_id, event }: LiveEvent) =>
  event.parent_item_id ? `sub:${turn_id}:${event.parent_item_id}` : `turn:${turn_id}`;

/** One node's text, steps and steers, in event order. */
export function nodeTimeline(nodeId: string, events: readonly LiveEvent[]): TimelineEntry[] {
  const entries: TimelineEntry[] = [];
  const texts = new Map<string, Extract<TimelineEntry, { kind: "text" }>>();
  const steps = new Map<string, Extract<TimelineEntry, { kind: "step" }>>();
  const inputs = new Map<string, unknown>();
  for (const item of [...events].sort((a, b) => a.sequence - b.sequence)) {
    if (ownerOf(item) !== nodeId) continue;
    const { event } = item;
    if (event.type === "text" && event.item_id) {
      const known = texts.get(event.item_id);
      if (known) known.text = event.replace ? (event.text ?? "") : known.text + (event.text ?? "");
      else {
        const entry = { kind: "text" as const, itemId: event.item_id, text: event.text ?? "" };
        texts.set(event.item_id, entry);
        entries.push(entry);
      }
    } else if (event.type === "tool" && event.item_id) {
      if (event.input !== undefined && event.input !== null) inputs.set(event.item_id, event.input);
      let step = steps.get(event.item_id);
      if (!step) {
        step = { kind: "step", itemId: event.item_id, name: "", summary: "", state: "" };
        steps.set(event.item_id, step);
        entries.push(step);
      }
      if (event.name) step.name = event.name;
      if (event.state) step.state = event.state;
      step.summary = stepSummary(step.name, inputs.get(event.item_id));
      if (event.duration_ms !== undefined) step.durationMs = event.duration_ms;
      if (event.output) {
        step.output = event.output;
        step.outputSequence = item.sequence;
      }
    } else if (event.type === "steer") {
      entries.push({ kind: "steer", text: event.text ?? "", state: event.state ?? "" });
    } else if (event.type === "approval" && event.request_id) {
      entries.push({ kind: "approval", requestId: event.request_id });
    }
  }
  return entries;
}

const READS = new Set(["Read", "Glob", "Grep"]);
/** Runs of two or more reads become one "read-group" step whose summary is the count. */
export function mergeReads(entries: TimelineEntry[]): TimelineEntry[] {
  const out: TimelineEntry[] = [];
  let run: TimelineEntry[] = [];
  const flush = () => {
    const [first] = run;
    if (run.length > 1 && first?.kind === "step") {
      out.push({ kind: "step", itemId: first.itemId, name: "read-group", summary: String(run.length), state: "finished" });
    } else out.push(...run);
    run = [];
  };
  for (const entry of entries) {
    if (entry.kind === "step" && READS.has(entry.name)) run.push(entry);
    else {
      flush();
      out.push(entry);
    }
  }
  flush();
  return out;
}

/** The command, the file, or the first text argument; at most 80 characters. */
export function stepSummary(name: string, input: unknown): string {
  let text = "";
  if (name === "compaction") {
    const { before, after } = (input ?? {}) as { before?: number; after?: number };
    return [before, after].filter(size => typeof size === "number").map(size => size!.toLocaleString()).join(" → ");
  }
  if (typeof input === "string") text = input;
  else if (input && typeof input === "object") {
    const record = input as Record<string, unknown>;
    const pick = ["command", "file_path", "path"].map(k => record[k]).find(v => typeof v === "string");
    text = (pick ?? Object.values(record).find(v => typeof v === "string") ?? "") as string;
  }
  return [...text].slice(0, 80).join("");
}
