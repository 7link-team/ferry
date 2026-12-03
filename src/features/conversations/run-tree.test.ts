import { describe, expect, it } from "vitest";
import { buildForest, mergeReads, nodeTimeline, stepSummary, withApprovers, type LiveEvent, type RunNode, type TimelineEntry } from "./run-tree";

const node = (id: string, parent: string | null, root: string, extra: Partial<RunNode> = {}): RunNode => ({
  id,
  kind: id.startsWith("sub:") ? "subagent" : "turn",
  parent,
  root_message_id: root,
  turn_id: id.split(":")[1] ?? "",
  agent_name: id,
  state: "running",
  current: null,
  waiting: null,
  steps: 0,
  started_at: 0,
  updated_at: 0,
  steer: false,
  ...extra,
});

let sequence = 0;
const ev = (turn_id: string, event: LiveEvent["event"], at?: number): LiveEvent => ({ sequence: at ?? ++sequence, turn_id, event });

describe("buildForest", () => {
  it("nests children under parents and groups by root message", () => {
    const forest = buildForest([
      node("turn:1", null, "m1"),
      node("turn:2", "turn:1", "m1"),
      node("sub:2:task", "turn:2", "m1"),
      node("turn:3", null, "m2"),
    ]);
    expect([...forest.keys()]).toEqual(["m1", "m2"]);
    const [top] = forest.get("m1")!;
    expect(top!.id).toBe("turn:1");
    expect(top!.children.map(c => c.id)).toEqual(["turn:2"]);
    expect(top!.children[0]!.children.map(c => c.id)).toEqual(["sub:2:task"]);
    expect(forest.get("m2")!.map(n => n.id)).toEqual(["turn:3"]);
  });

  it("treats a node whose parent is missing as a top-level node of its root", () => {
    const forest = buildForest([node("turn:9", "turn:8", "m1")]);
    expect(forest.get("m1")!.map(n => n.id)).toEqual(["turn:9"]);
  });
});

describe("nodeTimeline", () => {
  const events = [
    ev("1", { type: "text", item_id: "a", text: "Hel" }, 1),
    ev("1", { type: "tool", item_id: "t1", name: "Bash", state: "running", input: { command: "ls" } }, 2),
    ev("1", { type: "tool", item_id: "task", name: "Agent", state: "running", input: { subagent_type: "explorer" } }, 3),
    ev("1", { type: "tool", item_id: "s1", name: "Read", state: "running", input: { file_path: "a.rs" }, parent_item_id: "task" }, 4),
    ev("1", { type: "text", item_id: "sub-text", text: "inside", parent_item_id: "task" }, 5),
    ev("1", { type: "tool", item_id: "t1", name: "Bash", state: "finished", duration_ms: 12, output: { text: "ok", truncated: false, exit_code: 0 } }, 7),
    ev("1", { type: "text", item_id: "a", text: "lo" }, 6),
    ev("1", { type: "steer", steer_id: "99", text: "also tests", state: "delivered" }, 8),
    ev("2", { type: "tool", item_id: "x", name: "Bash", state: "running", input: { command: "other" } }, 9),
  ];

  it("keeps the turn's own thread, merges text deltas and orders by sequence", () => {
    const entries = nodeTimeline("turn:1", events);
    expect(entries).toEqual<TimelineEntry[]>([
      { kind: "text", itemId: "a", text: "Hello" },
      { kind: "step", itemId: "t1", name: "Bash", summary: "ls", state: "finished", durationMs: 12, output: { text: "ok", truncated: false, exit_code: 0 }, outputSequence: 7 },
      { kind: "step", itemId: "task", name: "Agent", summary: "explorer", state: "running" },
      { kind: "steer", text: "also tests", state: "delivered" },
    ]);
  });

  it("gives a sub-agent node only the events under its tool", () => {
    const entries = nodeTimeline("sub:1:task", events);
    expect(entries).toEqual<TimelineEntry[]>([
      { kind: "step", itemId: "s1", name: "Read", summary: "a.rs", state: "running" },
      { kind: "text", itemId: "sub-text", text: "inside" },
    ]);
  });

  it("places an approval request where it arrived", () => {
    const entries = nodeTimeline("turn:6", [
      ev("6", { type: "tool", item_id: "w", name: "Write", state: "running", input: { file_path: "x" } }, 1),
      ev("6", { type: "approval", request_id: "r1" }, 2),
      ev("6", { type: "text", item_id: "t", text: "after" }, 3),
    ]);
    expect(entries.map(e => e.kind)).toEqual(["step", "approval", "text"]);
    expect(entries[1]).toEqual({ kind: "approval", requestId: "r1" });
  });

  it("applies replace to text", () => {
    const entries = nodeTimeline("turn:5", [
      ev("5", { type: "text", item_id: "a", text: "draft" }, 1),
      ev("5", { type: "text", item_id: "a", text: "final", replace: true }, 2),
    ]);
    expect(entries).toEqual([{ kind: "text", itemId: "a", text: "final" }]);
  });
});

describe("mergeReads", () => {
  const step = (itemId: string, name: string): TimelineEntry => ({ kind: "step", itemId, name, summary: itemId, state: "finished" });
  it("merges only consecutive reads", () => {
    const merged = mergeReads([step("1", "Read"), step("2", "Grep"), step("3", "Glob"), step("4", "Bash"), step("5", "Read")]);
    expect(merged.map(e => (e.kind === "step" ? `${e.name}:${e.summary}` : e.kind))).toEqual(["read-group:3", "Bash:4", "Read:5"]);
  });
  it("leaves a single read alone", () => {
    expect(mergeReads([step("1", "Read")])).toEqual([step("1", "Read")]);
  });
});

describe("stepSummary", () => {
  it("prefers command, then file_path, then path, then the first text", () => {
    expect(stepSummary("Bash", { command: "ls", file_path: "x" })).toBe("ls");
    expect(stepSummary("Read", { file_path: "a.rs", path: "b" })).toBe("a.rs");
    expect(stepSummary("Glob", { path: "src", n: 1 })).toBe("src");
    expect(stepSummary("Agent", { subagent_type: "explorer" })).toBe("explorer");
    expect(stepSummary("X", "plain")).toBe("plain");
    expect(stepSummary("X", null)).toBe("");
  });
  it("cuts to 80 characters", () => {
    expect(stepSummary("Bash", { command: "y".repeat(200) })).toHaveLength(80);
  });
});

describe("withApprovers", () => {
  it("names the turn owner on waiting nodes for other viewers only", () => {
    const nodes = [node("turn:1", null, "m", { waiting: "approval" }), node("turn:2", null, "m")];
    const turns = [{ id: "1", owner_id: "5" }, { id: "2", owner_id: "5" }];
    const members = [{ id: "5", name: "Ann" }];
    expect(withApprovers(nodes, turns, members, "2").map(n => n.approver)).toEqual(["Ann", undefined]);
    expect(withApprovers(nodes, turns, members, "5").map(n => n.approver)).toEqual([undefined, undefined]);
  });
});
