import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { Conversation } from "./Conversation";
import * as apiModule from "../../shared/api/api";
import { conversationText } from "./resource-config";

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
const events: { sequence: number; turn_id: string; event: Record<string, unknown> }[] = [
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

function serve(current: () => unknown, live: () => { items?: unknown[]; nodes?: unknown[]; revision?: string } = () => ({})) {
  return vi.spyOn(apiModule, "api").mockImplementation(async path => {
    const url = String(path);
    if (/\/(events|live)\?|\/runs$/.test(url)) {
      const extra = live();
      const items = extra.items ?? events;
      return { items, next: items.length, has_more: false, revision: extra.revision ?? "1", nodes: extra.nodes ?? [] } as never;
    }
    if (/\/runs(\?|$)/.test(url)) return { items: [], next: null, has_more: false } as never;
    return structuredClone(current()) as never;
  });
}
const runNode = (id: string, extra: Record<string, unknown> = {}) => ({
  id, kind: "turn", parent: null, root_message_id: "10", turn_id: id.split(":")[1], agent_name: "Agent", state: "running",
  current: null, waiting: null, steps: 1, started_at: 0, updated_at: 0, steer: false, ...extra,
});
const permissions = new Set(["conversations.read", "conversations.run"]);

it("replaces the cached event history on a stream reset without losing the conversation", async () => {
  vi.useFakeTimers();
  try {
    let stream!: EventTarget;
    vi.stubGlobal("EventSource", class extends EventTarget {
      constructor() { super(); stream = this; }
      close() {}
    });
    let items = events;
    const snapshot = vi.fn();
    serve(() => row("running"), () => ({ items }));
    await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions} onSnapshotChange={snapshot} />));
    expect(snapshot.mock.calls.at(-1)![0].cursor).toBe(3);
    items = [{ ...events[0]!, event: { type: "text", item_id: "new", text: "Rebuilt" } }];
    snapshot.mockClear();
    await act(async () => {
      stream.dispatchEvent(new MessageEvent("events", { data: JSON.stringify({ items: [], next: 1, has_more: false, reset: true }) }));
    });
    expect(snapshot.mock.calls.at(-1)?.[0]).toMatchObject({ cursor: 1, events: items, data: { id: "2" } });
    expect(snapshot).not.toHaveBeenCalledWith(undefined);
  } finally {
    vi.useRealTimers();
  }
});

it.each(["private", "group"])("submits a plain draft to the running turn from the %s composer", async kind => {
  const nodes = [runNode("turn:10", { steer: true })];
  const snapshot = row("running");
  const api = serve(() => ({ ...snapshot, kind, turns: [{ ...snapshot.turns[0], agent_id: "1" }] }), () => ({ nodes }));
  await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions}
    initialDraft={{ prompt: "Also check the logs", attachments: [], targets: kind === "group" ? ["1"] : [] }} />));
  const submit = host.querySelector<HTMLButtonElement>(`button[aria-label="${conversationText("steerSend")}"]`)!;
  await act(async () => submit.click());
  expect(api.mock.calls.filter(([, options]) => options?.method === "POST")).toEqual([
    [expect.stringMatching(/\/conversations\/2\/turns\/10\/steers$/), {
      method: "POST", body: JSON.stringify({ text: "Also check the logs" }),
    }],
  ]);
  expect(host.querySelector<HTMLTextAreaElement>("textarea")?.value).toBe("");
});

it("sends a room message through normal routing when no agent was selected", async () => {
  const nodes = [runNode("turn:10", { steer: true })];
  const api = serve(() => ({ ...row("running"), kind: "group" }), () => ({ nodes }));
  await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions}
    initialDraft={{ prompt: "For the room", attachments: [] }} />));
  const submit = host.querySelector<HTMLButtonElement>(`button[aria-label="${conversationText("sendWithEnter")}"]`)!;
  await act(async () => submit.click());
  expect(api.mock.calls.filter(([, options]) => options?.method === "POST").map(([path]) => path))
    .toEqual([expect.stringMatching(/\/conversations\/2\/messages$/)]);
});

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

it("shows the run tree under its root message and a status bar above the composer", async () => {
  const nodes = [runNode("turn:10"), runNode("sub:10:t", { kind: "subagent", parent: "turn:10", agent_name: "explorer" })];
  serve(() => row("running"), () => ({ nodes }));
  await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions} />));
  const question = host.querySelector('article[data-message-id="10"]')!;
  expect([...question.querySelectorAll("[data-run-node]")].map(n => n.getAttribute("data-run-node"))).toEqual(["turn:10", "sub:10:t"]);
  await act(async () => host.querySelector<HTMLButtonElement>("[data-run-pill]")?.click());
  expect(host.querySelectorAll("[data-run-status] [data-run-chip]")).toHaveLength(2);
});

it("follows new steps only while the reader is at the bottom", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  try {
    let current = events.slice(0, 2);
    serve(() => row("running"), () => ({ items: current, nodes: [runNode("turn:10")] }));
    await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions} />));
    const feed = host.querySelector(".conversation-feed") as HTMLDivElement;
    let top = 0;
    Object.defineProperty(feed, "scrollHeight", { configurable: true, get: () => 2000 });
    Object.defineProperty(feed, "clientHeight", { configurable: true, get: () => 500 });
    Object.defineProperty(feed, "scrollTop", { configurable: true, get: () => top, set: (value: number) => { top = value; } });
    // Reading further up: new steps do not move the view.
    top = 100;
    await act(async () => { feed.dispatchEvent(new Event("scroll")); });
    current = [...events.slice(0, 2), { sequence: 3, turn_id: "10", event: { type: "tool", item_id: "x", name: "Bash", state: "running", input: { command: "ls" } } }];
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    expect(top).toBe(100);
    // At the bottom: new steps keep the latest in view.
    top = 1500;
    await act(async () => { feed.dispatchEvent(new Event("scroll")); });
    current = [...current, { sequence: 4, turn_id: "10", event: { type: "tool", item_id: "y", name: "Bash", state: "running", input: { command: "pwd" } } }];
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    expect(top).toBe(2000);
  } finally {
    vi.useRealTimers();
  }
});

it("opens the run thread from the address and removes it on close", async () => {
  history.replaceState({}, "", "/?run=10&node=turn%3A10");
  try {
    serve(() => row("running"), () => ({ nodes: [runNode("turn:10")] }));
    await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions} />));
    const panel = document.querySelector("[data-run-thread]");
    expect(panel).not.toBeNull();
    expect(panel!.querySelector("[data-node-timeline]")?.textContent).toContain("Checking.");
    const close = [...panel!.querySelectorAll("button")].find(b => b.getAttribute("aria-label") === conversationText("closeRunThread"))!;
    await act(async () => close.click());
    expect(document.querySelector("[data-run-thread]")).toBeNull();
    expect(new URLSearchParams(location.search).get("run")).toBeNull();
  } finally {
    history.replaceState({}, "", "/");
  }
});

it("never overwrites the main draft when the panel queues in a private chat", async () => {
  history.replaceState({}, "", "/?run=10&node=turn%3A10");
  try {
    serve(() => row("running"), () => ({ nodes: [runNode("turn:10")] }));
    await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions} />));
    const panel = document.querySelector("[data-run-thread]")!;
    const main = [...document.querySelectorAll("textarea")].find(area => !panel.contains(area))!;
    const typeInto = (area: HTMLTextAreaElement, value: string) => act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, value);
      area.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await typeInto(main, "my half-written thought");
    await typeInto(panel.querySelector("textarea")!, "from the panel");
    const queue = [...panel.querySelectorAll("button")].find(b => b.textContent?.trim() === conversationText("queueSend"))!;
    await act(async () => queue.click());
    expect(main.value).toBe("my half-written thought");
    expect(panel.querySelector("textarea")!.value).toBe("from the panel");
    expect(panel.querySelector("[role=alert]")?.textContent).toBe(conversationText("queueNotTaken"));
  } finally {
    history.replaceState({}, "", "/");
  }
});

it("pages finished runs back to the oldest loaded message", async () => {
  const done = (id: string, extra: Record<string, unknown> = {}) => runNode(id, { state: "completed", ...extra });
  const calls: string[] = [];
  vi.spyOn(apiModule, "api").mockImplementation(async path => {
    const url = String(path);
    calls.push(url);
    if (/\/(events|live)\?/.test(url)) return { items: [], next: 0, has_more: false, revision: "1", nodes: [] } as never;
    if (url.endsWith("/runs")) return { items: [done("turn:60", { root_message_id: "60" })], next: "60", has_more: true } as never;
    if (url.endsWith("/runs?before=60"))
      return { items: [done("turn:10"), done("sub:10:t", { kind: "subagent", parent: "turn:10", agent_name: "explorer" })], next: null, has_more: false } as never;
    return structuredClone(row("completed")) as never;
  });
  await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions} />));
  await vi.waitFor(() => expect(calls.some(url => url.endsWith("/runs?before=60"))).toBe(true));
  await vi.waitFor(() => expect(host.querySelector("[data-run-done]")).not.toBeNull());
});

it("opens a node from the status bar and goes back on close", async () => {
  history.replaceState({}, "", "/");
  serve(() => row("running"), () => ({ nodes: [runNode("turn:10")] }));
  await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions} />));
  await act(async () => host.querySelector<HTMLButtonElement>("[data-run-pill]")?.click());
  await act(async () => (host.querySelector('[data-run-chip="turn:10"]') as HTMLButtonElement).click());
  const query = new URLSearchParams(location.search);
  expect([query.get("run"), query.get("node")]).toEqual(["10", "turn:10"]);
  const panel = document.querySelector("[data-run-thread]")!;
  const close = [...panel.querySelectorAll("button")].find(b => b.getAttribute("aria-label") === conversationText("closeRunThread"))!;
  await act(async () => close.click());
  expect(document.querySelector("[data-run-thread]")).toBeNull();
  await vi.waitFor(() => expect(location.search).toBe(""));
});
