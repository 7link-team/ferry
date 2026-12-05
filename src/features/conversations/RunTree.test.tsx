import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { RunStatusBar } from "./RunStatusBar";
import { RunTreeBlock, nodeStatus } from "./RunTreeBlock";
import { buildForest, type RunNode } from "./run-tree";
import { conversationText } from "./resource-config";

let root: Root;
let host: HTMLDivElement;
beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.restoreAllMocks(); });

const node = (id: string, extra: Partial<RunNode> = {}): RunNode => ({
  id, kind: id.startsWith("sub:") ? "subagent" : "turn", parent: null, root_message_id: "m1", turn_id: id.split(":")[1] ?? "",
  agent_name: `Agent ${id}`, state: "running", current: null, waiting: null, steps: 2, started_at: 0, updated_at: 0, steer: false, ...extra,
});
const text = (key: string, values: Record<string, string | number>) =>
  Object.entries(values).reduce((s, [k, v]) => s.replace(`{{${k}}}`, String(v)), conversationText(key));

it("lists the first three nodes of a group run and counts the rest", async () => {
  const nodes = ["turn:1", "turn:2", "turn:3", "turn:4", "turn:5"].map(id => node(id));
  const open = vi.fn();
  await act(async () => root.render(<RunTreeBlock roots={buildForest(nodes).get("m1")!} group onOpen={open} />));
  expect(host.querySelectorAll("[data-run-node]")).toHaveLength(3);
  const more = [...host.querySelectorAll("button")].find(b => b.textContent === text("runMore", { count: 2 }))!;
  expect(more).toBeDefined();
  await act(async () => (host.querySelector("[data-run-node]") as HTMLButtonElement).click());
  expect(open).toHaveBeenCalledWith("turn:1");
});

it("shows nested sub-agents under their turn", async () => {
  const nodes = [node("turn:1"), node("sub:1:t", { parent: "turn:1", agent_name: "explorer", current: { tool: "Read", summary: "a.rs" } })];
  await act(async () => root.render(<RunTreeBlock roots={buildForest(nodes).get("m1")!} group={false} onOpen={() => {}} />));
  const rows = [...host.querySelectorAll("[data-run-node]")];
  expect(rows.map(r => r.getAttribute("data-run-node"))).toEqual(["turn:1", "sub:1:t"]);
  expect(rows[1]!.getAttribute("data-depth")).toBe("1");
  expect(rows[1]!.textContent).toContain("a.rs");
});

it("collapses a finished run to one summary line", async () => {
  const nodes = [node("turn:1", { state: "completed", steps: 3 }), node("turn:2", { state: "completed", parent: "turn:1", steps: 4 })];
  const open = vi.fn();
  await act(async () => root.render(<RunTreeBlock roots={buildForest(nodes).get("m1")!} group onOpen={open} />));
  expect(host.querySelectorAll("[data-run-node]")).toHaveLength(0);
  const line = host.querySelector("[data-run-done]") as HTMLButtonElement;
  expect(line.textContent).toBe(text("runDone", { agents: 2, steps: 7 }));
  await act(async () => line.click());
  expect(open).toHaveBeenCalledWith("turn:1");
});

it("renders nothing for a lone private turn with no sub-agents", async () => {
  await act(async () => root.render(<RunTreeBlock roots={buildForest([node("turn:1")]).get("m1")!} group={false} onOpen={() => {}} />));
  expect(host.innerHTML).toBe("");
});

it("puts waiting nodes first in the status bar and highlights them", async () => {
  const nodes = [node("turn:1"), node("turn:2", { waiting: "approval" }), node("turn:3", { state: "completed" })];
  await act(async () => root.render(<RunStatusBar nodes={nodes} onOpen={() => {}} />));
  await act(async () => host.querySelector<HTMLButtonElement>("[data-run-pill]")?.click());
  const chips = [...host.querySelectorAll("[data-run-chip]")];
  expect(chips.map(c => c.getAttribute("data-run-chip"))).toEqual(["turn:2", "turn:1"]);
  expect(chips[0]!.hasAttribute("data-waiting")).toBe(true);
  expect(chips[0]!.textContent).toContain(conversationText("waitingApproval"));
});

it("renders no status bar when nothing runs", async () => {
  await act(async () => root.render(<RunStatusBar nodes={[node("turn:1", { state: "completed" })]} onOpen={() => {}} />));
  expect(host.innerHTML).toBe("");
});

it("folds into a count pill on phones that opens the list", async () => {
  const open = vi.fn();
  await act(async () => root.render(<RunStatusBar nodes={[node("turn:1"), node("turn:2")]} onOpen={open} />));
  const pill = host.querySelector("[data-run-pill]") as HTMLButtonElement;
  expect(pill.textContent).toContain(text("runActive", { count: 2 }));
  expect(host.querySelectorAll("[data-run-chip]")).toHaveLength(0);
  await act(async () => pill.click());
  const chips = [...document.querySelectorAll("[data-run-chip]")] as HTMLButtonElement[];
  expect(chips).toHaveLength(2);
  await act(async () => chips[1]!.click());
  expect(open).toHaveBeenCalledWith("turn:2");
});

it("shows how a stopped turn ended, not the step it was on", () => {
  const stopped = node("turn:1", { state: "cancelled", current: { tool: "Bash", summary: "npm test" } });
  expect(nodeStatus(stopped)).toBe(conversationText("cancelled"));
});

it("names who must approve for everyone else", () => {
  expect(nodeStatus(node("turn:1", { waiting: "approval", approver: "Ann" }))).toBe(text("waitingApprovalBy", { name: "Ann" }));
  expect(nodeStatus(node("turn:1", { waiting: "question", approver: "Ann" }))).toBe(text("waitingQuestionBy", { name: "Ann" }));
  expect(nodeStatus(node("turn:1", { waiting: "approval" }))).toBe(conversationText("waitingApproval"));
});

it("says when some running work did not fit in the status bar", async () => {
  await act(async () => root.render(<RunStatusBar nodes={[node("turn:1")]} truncated onOpen={() => {}} />));
  await act(async () => host.querySelector<HTMLButtonElement>("[data-run-pill]")?.click());
  expect(host.querySelector("[data-run-truncated]")?.textContent).toBe(conversationText("runTruncated"));
});
