import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { Conversation } from "./Conversation";
import * as apiModule from "../../shared/api/api";

const write = { tool: "Write", input: { file_path: "a.rs" }, decision: null, dispatching: false, sent: false };
const turn = (state: string, decisions: Record<string, unknown> = {}) =>
  ({ id: "10", owner_id: "2", state, prompt: "fix it", attachments: [], error: "", usage: null, decisions });
const chat = (id: string, role: string, prompt: string) =>
  ({ id, role, reply_to: null, turn_id: "10", agent_id: "1", sender_name: role, owner_id: "2", prompt, attachments: [], targets: [], created_at: 1 });
const row = (state: string, decisions: Record<string, unknown> = {}) => ({
  id: "2", title: "Live", kind: "private", state: "active", viewer_id: "2", owner_id: "2", can_manage: true,
  members: [{ id: "2", name: "Ann" }], agents: [], version: 1, revision_id: "1", members_version: "1",
  messages: [chat("10", "user", "fix it"), chat("11", "assistant", "Checking. Done")], turns: [turn(state, decisions)],
  config: { name: "Agent", runtime: "claude", model: "", cwd: "/tmp" }, binding: { execution_user: "u", canonical_directory: "/tmp" },
});
const events = [
  { sequence: 1, turn_id: "10", event: { type: "text", item_id: "a", text: "Checking." } },
  { sequence: 2, turn_id: "10", event: { type: "tool", item_id: "w", name: "Write", state: "running", input: { file_path: "a.rs" } } },
  { sequence: 3, turn_id: "10", event: { type: "approval", request_id: "r1", tool: "Write", input: { file_path: "a.rs" } } },
];

let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

function serve(current: () => unknown) {
  vi.spyOn(apiModule, "api").mockImplementation(async path => (/\/(events|live)\?/.test(String(path))
    ? { items: events, next: 3, has_more: false, revision: "1", nodes: [] }
    : structuredClone(current())) as never);
}

it("shows a running reply as text and steps in order, with the approval after its step", async () => {
  serve(() => row("running", { r1: write }));
  await act(async () => root.render(<Conversation workspace="1" id="2" permissions={new Set(["conversations.read", "conversations.run"])} />));
  const reply = host.querySelector('article[data-turn-id="10"]')!;
  const timeline = reply.querySelector("[data-node-timeline]");
  expect(timeline).not.toBeNull();
  const kinds = [...timeline!.querySelectorAll("[data-timeline-entry]")].map(e => e.getAttribute("data-timeline-entry"));
  expect(kinds).toEqual(["text", "step", "approval"]);
  expect(timeline!.querySelector("[data-timeline-entry=approval] [data-pending-decision]")).not.toBeNull();
  // The pending card is not shown a second time outside the timeline.
  expect(reply.querySelectorAll("[data-pending-decision]")).toHaveLength(1);
  // The streamed text is not repeated as a separate reply block.
  expect(reply.querySelector("[data-agent-text]")).toBeNull();
});

it("shows the plain reply once the turn has finished", async () => {
  serve(() => row("completed"));
  await act(async () => root.render(<Conversation workspace="1" id="2" permissions={new Set(["conversations.read"])} />));
  const reply = host.querySelector('article[data-turn-id="10"]')!;
  expect(reply.querySelector("[data-node-timeline]")).toBeNull();
  expect(reply.querySelector("[data-agent-text]")?.textContent).toContain("Checking. Done");
});
