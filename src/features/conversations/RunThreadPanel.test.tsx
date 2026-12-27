import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import * as apiModule from "../../shared/api/api";
import { RunThreadPanel } from "./RunThreadPanel";
import { conversationText } from "./resource-config";
import type { LiveEvent, RunNode } from "./run-tree";

let root: Root;
let host: HTMLDivElement;
beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

const node = (id: string, extra: Partial<RunNode> = {}): RunNode => ({
  id, kind: id.startsWith("sub:") ? "subagent" : "turn", parent: null, root_message_id: "m1", turn_id: id.split(":")[1] ?? "",
  agent_name: `Agent ${id}`, state: "running", current: null, waiting: null, steps: 1, started_at: 0, updated_at: 0, steer: true, ...extra,
});
const events: LiveEvent[] = [
  { sequence: 1, turn_id: "1", event: { type: "text", item_id: "a", text: "main thread words" } },
  { sequence: 2, turn_id: "1", event: { type: "tool", item_id: "task", name: "Agent", state: "running", input: { subagent_type: "explorer" } } },
  { sequence: 3, turn_id: "1", event: { type: "tool", item_id: "s1", name: "Read", state: "running", input: { file_path: "inner.rs" }, parent_item_id: "task" } },
];
const tree = [node("turn:1"), node("sub:1:task", { parent: "turn:1", agent_name: "explorer", steer: false })];
const text = (key: string) => conversationText(key);
const button = (label: string) => [...host.querySelectorAll("button")].find(b => b.textContent?.trim() === label || b.getAttribute("aria-label") === label);

async function mount(extra: Partial<Parameters<typeof RunThreadPanel>[0]> = {}) {
  const props: Parameters<typeof RunThreadPanel>[0] = {
    endpoint: "/w/1/conversations/2", root: "m1", node: "turn:1", nodes: tree, events, canAct: () => true,
    onSelect: vi.fn(), onClose: vi.fn(), onQueue: vi.fn(async () => {}), onMessage: vi.fn(async () => true), ...extra,
  };
  await act(async () => root.render(<RunThreadPanel {...props} />));
  return props;
}
async function type(value: string) {
  const area = host.querySelector("textarea")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, value);
    area.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
const api = (handler: (path: string, init?: RequestInit) => unknown) =>
  vi.spyOn(apiModule, "api").mockImplementation(async (path, init) => handler(String(path), init) as never);

it("loads the whole tree, shows the selected node and switches on click", async () => {
  const calls = api(path => (path.includes("/runs?root=") ? { items: tree, next: null, has_more: false } : {}));
  const props = await mount();
  expect(calls).toHaveBeenCalledWith(expect.stringMatching(/\/runs\?root=m1$/), expect.anything());
  expect(host.querySelector('[data-thread-node="turn:1"]')!.getAttribute("aria-current")).toBe("true");
  expect(host.textContent).toContain("main thread words");
  expect(host.textContent).toContain("inner.rs");
  expect(host.querySelector('[data-execution-step="t:s1"]')).toBeNull();
  await act(async () => (host.querySelector('[data-thread-node="sub:1:task"]') as HTMLButtonElement).click());
  expect(props.onSelect).toHaveBeenCalledWith("sub:1:task");
});

it("steers a running turn and falls back to queueing on 409", async () => {
  const posts: string[] = [];
  let refuse = false;
  api((path, init) => {
    if (init?.method === "POST") {
      posts.push(path);
      if (refuse) throw new apiModule.ApiError("This turn is no longer running.", 409);
      return { id: "5", state: "pending" };
    }
    return { items: tree, next: null, has_more: false };
  });
  const props = await mount();
  await type("also run the tests");
  await act(async () => button(text("steerSend"))!.click());
  expect(posts).toEqual(["/w/1/conversations/2/turns/1/steers"]);
  expect(host.querySelector("textarea")!.value).toBe("");
  refuse = true;
  await type("and lint");
  await act(async () => button(text("steerSend"))!.click());
  expect(props.onQueue).toHaveBeenCalledWith("and lint", "1");
  // The server says why; the panel says what happened instead.
  const notice = host.querySelector("[role=status]")!.textContent!;
  expect(notice).toContain("This turn is no longer running.");
  expect(notice).toContain(text("steerQueuedState"));
});

it("offers queueing when the turn cannot be steered, and stop", async () => {
  const posts: string[] = [];
  api((path, init) => { if (init?.method === "POST") posts.push(path); return { items: [], next: null, has_more: false }; });
  const props = await mount({ nodes: [node("turn:1", { steer: false })] });
  expect(button(text("steerSend"))).toBeUndefined();
  await type("later");
  await act(async () => button(text("queueSend"))!.click());
  expect(props.onQueue).toHaveBeenCalledWith("later", "1");
  await act(async () => button(text("stopRun"))!.click());
  expect(posts).toEqual(["/w/1/conversations/2/turns/1/cancellations"]);
});

it("keeps the text and says so when queueing does not take it", async () => {
  api(() => ({ items: [], next: null, has_more: false }));
  await mount({ nodes: [node("turn:1", { steer: false })], onQueue: vi.fn(async () => false) });
  await type("do not lose me");
  await act(async () => button(text("queueSend"))!.click());
  expect(host.querySelector("textarea")!.value).toBe("do not lose me");
  expect(host.querySelector("[role=alert]")?.textContent).toBe(text("queueNotTaken"));
});

it("reassigns a recalled delegation through the selected room Agent", async () => {
  const calls = api((_path, init) => init?.method === "POST" ? { turn_id: "3" } : { items: [] });
  const props = await mount({
    node: "turn:2",
    nodes: [node("turn:1"), node("turn:2", {
      parent: "turn:1", state: "cancelled",
      delegation: { mode: "post_only", created_by: "member", revoked_at: 1, revoked_by: "member" },
    })],
    canAct: id => id === "1",
    reassignAgents: [{ id: "42", name: "Worker" }],
  });
  expect(button(text("workerReassign"))?.disabled).toBe(true);
  const select = host.querySelector("select")!;
  await act(async () => {
    select.value = "42";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await act(async () => button(text("workerReassign"))!.click());
  expect(calls).toHaveBeenCalledWith("/w/1/conversations/2/turns/2/reassignments", {
    method: "POST", body: JSON.stringify({ room_agent_id: "42" }),
  });
  expect(props.onSelect).toHaveBeenCalledWith("turn:3");
});

it("hides steering and stop from people who do not own the turn", async () => {
  api(() => ({ items: [], next: null, has_more: false }));
  await mount({ canAct: () => false });
  expect(button(text("steerSend"))).toBeUndefined();
  expect(button(text("stopRun"))).toBeUndefined();
  expect(host.querySelector("textarea")).toBeNull();
});

it("sends to the parent Agent when a sub-agent is selected", async () => {
  api(() => ({ items: [], next: null, has_more: false }));
  await mount({ node: "sub:1:task" });
  expect(host.textContent).toContain("inner.rs");
  expect(host.textContent).toContain(text("subagentComposer").replace("{{name}}", "Agent turn:1"));
  const posts: string[] = [];
  api((path, init) => { if (init?.method === "POST") posts.push(path); return { id: "1", state: "pending" }; });
  await type("focus on tests");
  await act(async () => button(text("steerSend"))!.click());
  expect(posts).toEqual(["/w/1/conversations/2/turns/1/steers"]);
});

it("sends a new message to a finished node's Agent", async () => {
  api(() => ({ items: [], next: null, has_more: false }));
  const props = await mount({ nodes: [node("turn:1", { state: "completed", steer: false })] });
  expect(button(text("stopRun"))).toBeUndefined();
  await type("one more change");
  await act(async () => button(text("send"))!.click());
  expect(props.onMessage).toHaveBeenCalledWith("one more change", "1");
});

it("stops following when the reader scrolls up and offers a way back", async () => {
  api(() => ({ items: [], next: null, has_more: false }));
  await mount();
  const body = host.querySelector("[data-thread-body]") as HTMLDivElement;
  let top = 0;
  Object.defineProperty(body, "scrollHeight", { configurable: true, get: () => 1000 });
  Object.defineProperty(body, "clientHeight", { configurable: true, get: () => 300 });
  Object.defineProperty(body, "scrollTop", { configurable: true, get: () => top, set: (v: number) => { top = v; } });
  expect(button(text("backToLatest"))).toBeUndefined();
  top = 100;
  await act(async () => { body.dispatchEvent(new Event("scroll")); });
  const back = button(text("backToLatest"))!;
  expect(back).toBeDefined();
  await act(async () => back.click());
  expect(top).toBe(1000);
  expect(button(text("backToLatest"))).toBeUndefined();
});

it("V5 restores each node's scroll position when switching threads", async () => {
  api(() => ({ items: [], next: null, has_more: false }));
  const props = await mount();
  const body = host.querySelector<HTMLElement>("[data-thread-body]")!;
  Object.defineProperty(body, "scrollHeight", { value: 1000 });
  Object.defineProperty(body, "clientHeight", { value: 300 });
  const switchTo = (node: string) => act(async () => root.render(<RunThreadPanel {...props} node={node} />));
  const scrollTo = (top: number) => act(async () => {
    body.scrollTop = top;
    body.dispatchEvent(new Event("scroll"));
  });
  await scrollTo(655);
  await switchTo("sub:1:task");
  await scrollTo(123);
  await switchTo("turn:1");
  expect(body.scrollTop).toBe(655);
  await switchTo("sub:1:task");
  expect(body.scrollTop).toBe(123);
});

it("closes from its close button", async () => {
  api(() => ({ items: [], next: null, has_more: false }));
  const props = await mount();
  await act(async () => button(text("closeRunThread"))!.click());
  expect(props.onClose).toHaveBeenCalled();
});

it("keeps an unsent draft: Escape while typing does not close, and reopening restores it", async () => {
  api(() => ({ items: [], next: null, has_more: false }));
  const props = await mount();
  await type("half a thought");
  const area = host.querySelector("textarea")!;
  await act(async () => area.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
  expect(props.onClose).not.toHaveBeenCalled();
  await act(async () => root.unmount());
  root = createRoot(host);
  await mount();
  expect(host.querySelector("textarea")!.value).toBe("half a thought");
});
