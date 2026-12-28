import { act, createRef } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import * as apiModule from "../../shared/api/api";
import { conversationText as t } from "./resource-config";
import { MessageSearch } from "./MessageSearch";
import { Conversation } from "./Conversation";

const hit = { id: "9", role: "user", created_at: 123, snippet: "😀Hello", start: 2, length: 5 };
function typeQuery(input: HTMLInputElement, query: string) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, query);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

function setup() {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.useFakeTimers();
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const api = vi.spyOn(apiModule, "api");
  const input = createRef<HTMLInputElement>();
  const close = vi.fn(), choose = vi.fn();
  const render = async (query: string, endpoint = "/room") => {
    await act(async () => {
      root.render(<MessageSearch endpoint={endpoint} input={input}
        onClose={close} onChoose={choose} sender={() => "Alice"} />);
    });
    await act(async () => typeQuery(input.current!, query));
  };
  const tick = (ms = 300) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
  const key = (key: string, isComposing = false) => act(async () => {
    input.current!.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key, isComposing }));
  });
  const dispose = async () => {
    await act(async () => root.unmount());
    host.remove(); api.mockRestore(); vi.useRealTimers();
  };
  return { host, api, render, tick, key, close, choose, dispose };
}

it("debounces, distinguishes partial from empty, and continues at the returned anchor", async () => {
  const { host, api, render, tick, dispose } = setup();
  try {
    api.mockResolvedValueOnce({ items: [], complete: false, next: "42" })
      .mockResolvedValueOnce({ items: [], complete: true, next: null });
    await render(" a&b ");
    await tick(299);
    expect(api).not.toHaveBeenCalled();
    await tick(1);
    expect(api.mock.calls[0]![0]).toBe("/room/message-search?q=a%26b");
    expect(host.textContent).toContain(t("searchIncomplete"));
    expect(host.textContent).not.toContain(t("searchEmpty"));
    await act(async () => [...host.querySelectorAll("button")].find(b => b.textContent === t("searchOlder"))!.click());
    expect(api.mock.calls[1]![0]).toBe("/room/message-search?q=a%26b&before=42");
    expect(host.textContent).toContain(t("searchEmpty"));
  } finally { await dispose(); }
});

it.each([["new", "/room"], ["old", "/other"]])("ignores stale results after %s in %s", async (q, room) => {
  const { api, host, render, tick, dispose } = setup();
  try {
    let resolve!: (value: unknown) => void;
    api.mockImplementationOnce(() => new Promise<unknown>(done => { resolve = done; }) as Promise<never>)
      .mockResolvedValueOnce({ items: [], complete: true, next: null });
    await render("old"); await tick();
    await render(q, room); await tick();
    await act(async () => resolve({ items: [hit], complete: true, next: null }));
    expect(host.querySelector("mark")).toBeNull();
    expect(host.textContent).toContain(t("searchEmpty"));
  } finally { await dispose(); }
});

it("highlights UTF-16 spans, moves both ways and opens a thread hit by keyboard", async () => {
  const { api, host, render, tick, key, close, choose, dispose } = setup();
  try {
    const second = { ...hit, id: "8", thread_id: "4" };
    api.mockResolvedValueOnce({ items: [hit, second], complete: true, next: null });
    await render("hello"); await tick();
    expect(host.querySelector("mark")?.textContent).toBe("Hello");
    expect(host.textContent).toContain("Alice");
    await key("ArrowDown"); await key("ArrowDown"); await key("ArrowUp");
    expect(host.querySelector('[aria-selected="true"]')).toBe(host.querySelectorAll('[role="option"]')[0]);
    await key("ArrowUp");
    await key("Enter");
    expect(choose).toHaveBeenCalledWith(second);
    await key("Escape", true);
    expect(close).not.toHaveBeenCalled();
    await key("Escape");
    expect(close).toHaveBeenCalled();
  } finally { await dispose(); }
});

it.each([
  { inThread: false, stop: undefined },
  { inThread: true, stop: undefined },
  { inThread: false, stop: "empty" },
  { inThread: false, stop: "stalled" },
])("loads smaller pages for the chosen hit ($inThread, $stop)", async ({ inThread, stop }) => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const thread_id = inThread ? "4" : null;
  const message = (id: string) => ({
    id, role: "user", reply_to: null, turn_id: null, agent_id: "1", sender_name: "Alice", owner_id: "2",
    prompt: id === "9" ? "😀Hello" : "other", attachments: [], targets: [], created_at: 123,
    thread_id: id === "9" ? thread_id : null,
  });
  const room = {
    id: "2", title: "History", kind: "group", state: "active", viewer_id: "2", owner_id: "2",
    can_manage: true, members: [], agents: [], messages: [message("12")], has_earlier: true, turns: [],
    threads: inThread ? [{ id: "4", name: "Thread", kind: "pipeline", resource_id: "1" }] : [],
    version: 1, revision_id: "1", members_version: "1",
    config: { name: "Agent", runtime: "api", model: "", cwd: "" }, binding: null, host: null,
  };
  const pages: string[] = [];
  const api = vi.spyOn(apiModule, "api").mockImplementation(async path => {
    if (path.includes("/message-search?")) return { items: [{ ...hit, thread_id }], complete: true, next: null } as never;
    if (path.includes("/earlier?")) {
      pages.push(path.split("before=")[1]!);
      const cursor = pages.at(-1);
      const messages = cursor === "12" ? [message("11")]
        : cursor === "11" ? [message("10")]
        : stop === "empty" ? []
        : [message(stop === "stalled" ? "10" : "9")];
      return { messages, turns: [], has_earlier: stop !== undefined || cursor !== "10" } as never;
    }
    if (/\/(events|live)\?|\/runs$/.test(path)) return { items: [], next: 0, has_more: false } as never;
    return structuredClone(room) as never;
  });
  try {
    await act(async () => root.render(<Conversation workspace="1" id="2" permissions={new Set(["conversations.read"])} />));
    await act(async () => host.querySelector<HTMLButtonElement>(`button[aria-label="${t("searchMessages")}"]`)!.click());
    const field = host.querySelector<HTMLInputElement>('input[role="combobox"]')!;
    await act(async () => typeQuery(field, "hello"));
    expect(host.querySelector('[data-message-id="12"]')).not.toBeNull();
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 350)); });
    await act(async () => host.querySelector<HTMLButtonElement>('[role="option"]')!.click());
    expect(pages).toEqual(["12", "11", "10"]);
    expect(host.querySelector('[role="listbox"]')).toBeNull();
    if (stop) {
      expect(host.querySelector('[data-message-id="10"]')).not.toBeNull();
      expect(host.querySelector('[data-message-id="9"]')).toBeNull();
      return;
    }
    const selector = inThread ? "[data-thread-panel] article" : '[data-message-id="9"]';
    await vi.waitFor(() => expect(document.activeElement?.matches(selector)).toBe(true));
    expect(document.activeElement?.textContent).toContain("Hello");
  } finally {
    await act(async () => root.unmount());
    host.remove(); api.mockRestore(); vi.unstubAllGlobals();
  }
});
