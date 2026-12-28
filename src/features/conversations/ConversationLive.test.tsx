import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { Conversation, type ConversationSnapshot } from "./Conversation";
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
  sessionStorage.clear();
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

function serve(current: () => unknown, live: () => { items?: unknown[]; nodes?: unknown[]; revision?: string } = () => ({}),
  queue = () => ({ enabled: false, items: [] as unknown[], limit: 20, paused: false, reason: null, pause_version: 1 }),
) {
  return vi.spyOn(apiModule, "api").mockImplementation(async path => {
    const url = String(path);
    if (url.endsWith("/queue")) return queue() as never;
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

it("snapshots only rendered events while a text batch is waiting", async () => {
  vi.useFakeTimers();
  try {
    let stream!: EventTarget;
    vi.stubGlobal("EventSource", class extends EventTarget {
      constructor() { super(); stream = this; }
      close() {}
    });
    serve(() => row("running"), () => ({ items: [] }));
    const first = vi.fn();
    await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions} onSnapshotChange={first} />));
    await act(async () => stream.dispatchEvent(new MessageEvent("events", {
      data: JSON.stringify({ items: events.slice(0, 1), next: 1, has_more: false }),
    })));
    const saved = vi.fn<(snapshot: ConversationSnapshot | undefined) => void>();
    await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions} onSnapshotChange={saved} />));
    expect(saved.mock.lastCall?.[0]).toMatchObject({ events: [], cursor: 0 });
    await act(async () => { await vi.advanceTimersByTimeAsync(20); });
    expect(saved.mock.lastCall?.[0]).toMatchObject({ events: events.slice(0, 1), cursor: 1 });
  } finally {
    vi.useRealTimers();
  }
});

it.each(["completed", "running"])("V4 keeps a %s turn partial while its terminal page is in flight", async state => {
  vi.useFakeTimers();
  try {
    let status = state;
    let startHistory = false;
    let stream!: EventTarget;
    vi.stubGlobal("EventSource", class extends EventTarget {
      constructor() { super(); stream = this; }
      close() {}
    });
    const pages = [
      { items: [{ sequence: 1, turn_id: "10", event: { type: "tool", item_id: "cmd", name: "Bash", state: "running" } }], next: 1, has_more: true },
      { items: [{ sequence: 2, turn_id: "10", event: { type: "text", item_id: "a", text: "Working" } }], next: 2, has_more: true },
      { items: [
        { sequence: 3, turn_id: "10", event: { type: "tool", item_id: "cmd", name: "Bash", state: "finished" } },
        { sequence: 4, turn_id: "10", event: { type: "finished", state: "completed" } },
      ], next: 4, has_more: false },
    ];
    vi.spyOn(apiModule, "api").mockImplementation(async path => {
      const url = String(path);
      if (url.includes("/live?")) {
        const after = Number(url.split("after=")[1]);
        return { items: [], next: after, has_more: startHistory && after === 0, revision: status, nodes: [] } as never;
      }
      if (url.includes("/events?")) {
        const after = Number(url.split("after=")[1]);
        await new Promise(resolve => setTimeout(resolve, 1000));
        return (pages.find(page => page.items[0]?.sequence === after + 1) ??
          { items: [], next: after, has_more: false }) as never;
      }
      if (url.includes("/runs")) return { items: [] } as never;
      return row(status) as never;
    });
    await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions} />));
    const push = (type: string, data: unknown) => stream.dispatchEvent(new MessageEvent(type, { data: JSON.stringify(data) }));
    startHistory = true;
    await act(async () => { push("changed", status); });
    for (let i = 0; i < 3; i++) {
      await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
      if (i < 2) expect(host.querySelector('[data-execution-node="turn:10"]')?.getAttribute("data-partial")).toBe("true");
      expect(host.textContent).not.toContain(conversationText("execResultUnknown"));
      if (i === 0 && state === "running") {
        status = "completed";
        await act(async () => { push("changed", status); });
      }
    }
    expect(host.querySelector('[data-execution-node="turn:10"]')?.hasAttribute("data-partial")).toBe(false);
    await act(async () => { push("events", { items: [{ sequence: 5, turn_id: "20",
      event: { type: "text", item_id: "new", text: "Unrelated turn" } }], next: 5, has_more: true }); });
    expect(host.querySelector('[data-execution-node="turn:10"]')?.hasAttribute("data-partial")).toBe(false);
  } finally {
    vi.useRealTimers();
  }
});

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

it.each([
  ["to the running turn", 0, ["steers", "decisions"]],
  ["through the queue when it takes no steer", 409, ["steers", "queue", "decisions"]],
  ["nowhere, and then does not refuse", 500, ["steers"]],
] as const)("sends the person's own words %s before the refusal", async (_, status, routes) => {
  const posts: { path: string; body: Record<string, unknown> }[] = [];
  const mock = serve(() => row("running", { r1: write }), () => ({ nodes: [runNode("turn:10", { steer: true })] }),
    () => ({ enabled: true, items: [], limit: 20, paused: false, reason: null, pause_version: 1 }));
  const answer = mock.getMockImplementation()!;
  mock.mockImplementation(async (path, options) => {
    if (options?.method !== "POST") return answer(path, options);
    posts.push({ path: String(path).split("/").at(-1)!, body: JSON.parse(String(options.body)) });
    if (status && String(path).endsWith("/steers")) throw new apiModule.ApiError("no", status);
    return answer(path, options);
  });
  await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions} />));
  const card = host.querySelector("[data-pending-decision]")!;
  const label = (key: string) => [...card.querySelectorAll("button")].find(item => item.textContent === conversationText(key));
  expect(label("deny")).toBeDefined();
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(card.querySelector("textarea"), "Use b.rs instead");
    card.querySelector("textarea")!.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => label("deny")!.click());
  expect(posts.map(item => item.path)).toEqual(routes);
  expect(JSON.stringify(posts[0]!.body)).toContain("Use b.rs instead");
  if (status === 500) expect(host.querySelector<HTMLTextAreaElement>("[data-pending-decision] textarea")!.value).toBe("Use b.rs instead");
  else expect(posts.at(-1)!.body).toEqual({ request_id: "r1", allow: false });
});

it("explicitly continues a missing native session with the same receipt and keeps the draft", async () => {
  const original = { ...turn("failed"), can_continue_missing_session: true };
  const interrupted = { ...row("failed"), state: "interrupted", turns: [original] };
  let snapshot = interrupted;
  const posts: unknown[] = [];
  let loseResponse: () => void = () => {};
  const rpc = serve(() => snapshot, () => ({ items: [] }));
  const normal = rpc.getMockImplementation()!;
  rpc.mockImplementation(async (path, options) => {
    if (options?.method !== "POST") return normal(path, options);
    posts.push([path, JSON.parse(String(options.body))]);
    if (posts.length === 1) {
      await new Promise<void>(resolve => { loseResponse = resolve; });
      throw new apiModule.ApiError("Lost response", 0);
    }
    snapshot = { ...interrupted, state: "active", turns: [original, { ...original, id: "12", state: "queued" }] };
    return { id: "12" } as never;
  });
  await act(async () => root.render(<Conversation workspace="1" id="2"
    permissions={new Set([...permissions, "conversations.update"])}
    initialDraft={{ prompt: "My unsent draft", attachments: [] }} />));
  const findButton = (key: string) => [...host.querySelectorAll("button")]
    .find(button => button.textContent === conversationText(key));
  const action = () => findButton("continueInNewSession");
  expect(action()?.closest("[data-turn-failure]")?.getAttribute("data-turn-failure")).toBe("10");
  expect(findButton("retryLastTurn")).toBeUndefined();
  await act(async () => action()!.click());
  expect(action()?.disabled).toBe(true);
  await act(async () => loseResponse());
  expect(host.textContent).toContain("Lost response");
  expect(action()?.disabled).toBe(false);
  await act(async () => action()!.click());
  expect(posts).toEqual(Array.from({ length: 2 }, () => [
    "/workspaces/1/conversations/2/turns/10/continuations", { client_id: "native-continuation-10" },
  ]));
  expect(action()).toBeUndefined();
  expect(host.querySelector("textarea")?.value).toBe("My unsent draft");
});

it.each(["group", "not-owner", "older-turn", "no-update"])(
  "hides missing native session continuation when %s", async mismatch => {
    const eligible = { ...turn("failed"), can_continue_missing_session: true };
    serve(() => ({
      ...row("failed"),
      state: "interrupted",
      kind: mismatch === "group" ? "group" : "private",
      owner_id: mismatch === "not-owner" ? "3" : "2",
      turns: mismatch === "older-turn" ? [eligible, { ...turn("failed"), id: "12" }] : [eligible],
    }), () => ({ items: [] }));
    await act(async () => root.render(<Conversation workspace="1" id="2"
      permissions={new Set([...permissions, ...(mismatch === "no-update" ? [] : ["conversations.update"])])} />));
    expect([...host.querySelectorAll("button")].some(button =>
      button.textContent === conversationText("continueInNewSession"))).toBe(false);
  },
);

it("shows the plain reply once the turn has finished", async () => {
  serve(() => row("completed"));
  await act(async () => root.render(<Conversation workspace="1" id="2" permissions={new Set(["conversations.read"])} />));
  const reply = host.querySelector('article[data-turn-id="10"]')!;
  expect(reply.querySelector("[data-node-timeline] button[aria-expanded=false]")).not.toBeNull();
  expect(reply.querySelector("[data-agent-text]")?.textContent).toContain("Checking. Done");
});

it("V5 remembers a group across live appends, approval decisions and remount, scoped to the viewer", async () => {
  const command = (sequence: number) => ({
    sequence, turn_id: "10",
    event: { type: "tool", item_id: "cmd" + sequence, name: "Bash", state: "finished", input: { command: "echo " + sequence } },
  });
  let snapshot = row("running", { r1: write });
  let stream!: EventTarget;
  vi.stubGlobal("EventSource", class extends EventTarget {
    constructor() { super(); stream = this; }
    close() {}
  });
  let items = [command(1), command(2), events[2]!];
  let revision = "1";
  serve(() => snapshot, () => ({ items, revision }));
  const render = () => act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions} />));
  const group = () => host.querySelector<HTMLButtonElement>("[data-execution-group] > button")!;
  await render();
  expect(group().getAttribute("aria-expanded")).toBe("false");
  await act(async () => group().click());
  const extra = Array.from({ length: 200 }, (_, i) => command(i + 4));
  items = [...items, ...extra];
  await act(async () => {
    stream.dispatchEvent(new MessageEvent("events", { data: JSON.stringify({ items: extra, next: 203, has_more: false }) }));
  });
  expect(group().getAttribute("aria-expanded")).toBe("true");
  snapshot = row("running", { r1: { ...write, decision: true, sent: true } });
  revision = "2";
  await act(async () => { stream.dispatchEvent(new MessageEvent("changed")); });
  expect(host.querySelector("[data-pending-decision]")).toBeNull();
  expect(group().getAttribute("aria-expanded")).toBe("true");
  await act(async () => root.unmount());
  root = createRoot(host);
  await render();
  expect(group().getAttribute("aria-expanded")).toBe("true");
  snapshot = { ...snapshot, viewer_id: "3" };
  revision = "3";
  await act(async () => { stream.dispatchEvent(new MessageEvent("changed")); });
  expect(group().getAttribute("aria-expanded")).toBe("false");
});

it("keeps native questions out of closed groups and opens a background step in its own node", async () => {
  const input = { questions: [
    { question: "Which region?", header: "Region", options: [{ label: "East", description: "East region" }] },
    { question: "Which tier?", header: "Tier", options: [{ label: "Free", description: "Free tier" }] },
  ] };
  const items = [
    { type: "tool", item_id: "a", name: "Bash", state: "finished" },
    { type: "tool", item_id: "b", name: "Bash", state: "finished" },
    { type: "approval", request_id: "ask", tool: "ferry_ask_user", input },
    { type: "tool", item_id: "child", name: "Agent", state: "running" },
    { type: "tool", item_id: "nested", name: "Agent", state: "running", parent_item_id: "child" },
    { type: "tool", item_id: "bg", name: "Bash", state: "finished", parent_item_id: "nested",
      input: { command: "echo background", run_in_background: true } },
  ].map((event, i) => ({ sequence: i + 1, turn_id: "10", event }));
  serve(() => row("running", { ask: { ...write, tool: "ferry_ask_user", input } }), () => ({ items }));
  await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions} />));
  const question = host.querySelector("[data-user-question]")!;
  expect(question.textContent).toContain("Which region?");
  expect(question.textContent).toContain("Which tier?");
  expect(question.closest("[data-execution-group]")).toBeNull();
  const strip = host.querySelector("[data-execution-background]")!;
  await act(async () => strip.querySelector("button")!.click());
  const open = [...strip.querySelectorAll<HTMLButtonElement>("li button")].find(button => button.textContent?.includes("echo background"))!;
  const feed = host.querySelector<HTMLElement>(".conversation-feed")!;
  feed.scrollTop = 142;
  open.focus();
  await act(async () => open.click());
  expect(document.querySelector('[data-thread-node="sub:10:nested"]')?.getAttribute("aria-current")).toBe("true");
  const target = document.querySelector('[data-run-thread] [data-execution-step="t:bg"] button');
  expect(target).not.toBeNull();
  expect(document.activeElement).toBe(target);
  await act(async () => document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
  expect(document.querySelector("[data-run-thread]")).toBeNull();
  expect(document.activeElement).toBe(open);
  expect(feed.scrollTop).toBe(142);
});

it("shows the run tree under its root message and a status bar above the composer", async () => {
  const nodes = [runNode("turn:10"), runNode("sub:10:t", { kind: "subagent", parent: "turn:10", agent_name: "explorer" })];
  serve(() => row("running"), () => ({ nodes, items: [...events, { sequence: 4, turn_id: "10",
    event: { type: "tool", name: "Agent", item_id: "t", state: "running", input: { subagent_type: "explorer" } } }] }));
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
    let height = 2000;
    Object.defineProperty(feed, "scrollHeight", { configurable: true, get: () => height });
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
    height = 2200;
    current = [...current, { sequence: 4, turn_id: "10", event: { type: "tool", item_id: "y", name: "Bash", state: "running", input: { command: "pwd" } } }];
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    expect(top).toBe(1700);
  } finally {
    vi.useRealTimers();
  }
});

it.each(["feed", "existing control"])("restores %s focus after closing a run thread opened from the address", async destination => {
  history.replaceState({}, "", "/?run=10&node=turn%3A10");
  try {
    serve(() => row("running"), () => ({ nodes: [runNode("turn:10")] }));
    await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions} />));
    const panel = document.querySelector("[data-run-thread]");
    expect(panel).not.toBeNull();
    expect(panel!.querySelector("[data-node-timeline]")?.textContent).toContain("Checking.");
    const close = [...panel!.querySelectorAll("button")].find(b => b.getAttribute("aria-label") === conversationText("closeRunThread"))!;
    expect(panel!.contains(document.activeElement)).toBe(true);
    const feed = host.querySelector(".conversation-feed")!;
    const control = host.querySelector<HTMLButtonElement>("[data-conversation-header] button")!;
    if (destination === "existing control") control.focus();
    const expected = destination === "feed" ? feed : control;
    await act(async () => close.click());
    expect(document.querySelector("[data-run-thread]")).toBeNull();
    expect(new URLSearchParams(location.search).get("run")).toBeNull();
    expect(document.activeElement === expected).toBe(true);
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

it("reads the owner queue on load and on a changed conversation revision", async () => {
  let stream!: EventTarget;
  let revision = 1;
  vi.stubGlobal("EventSource", class extends EventTarget {
    constructor() { super(); stream = this; }
    close() {}
  });
  const fetch = serve(() => row("running"), () => ({ revision: String(revision) }), () => ({
    enabled: true, limit: 20, paused: false, reason: null, pause_version: revision,
    items: [{
      id: "21", client_id: "first", position: 1, version: revision, state: "queued",
      reason: "", options_changed: false, editing: false, approval_mode: "assisted",
      prompt: "Queue revision " + revision, attachments: [],
    }],
  }));
  const reads = () => fetch.mock.calls.filter(([path]) => String(path).endsWith("/queue"));
  await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions} />));
  expect(host.querySelector("[data-queue-item]")?.textContent).toContain("Queue revision 1");
  expect(reads()).toHaveLength(1);
  revision++;
  await act(async () => { stream.dispatchEvent(new MessageEvent("changed", { data: "2" })); });
  expect(host.querySelector("[data-queue-item]")?.textContent).toContain("Queue revision 2");
  expect(reads()).toHaveLength(2);
  await act(async () => { stream.dispatchEvent(new MessageEvent("changed", { data: "2" })); });
  expect(reads()).toHaveLength(2);
});
