import { act, useRef } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import * as apiModule from "../../shared/api/api";
import { useLive } from "./use-live";
import type { RunNode } from "./run-tree";

let root: Root;
let host: HTMLDivElement;
let hidden: ReturnType<typeof vi.fn<() => boolean>>;
beforeEach(() => {
  vi.useFakeTimers();
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  hidden = vi.fn(() => false);
  vi.spyOn(document, "hidden", "get").mockImplementation(() => hidden());
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.restoreAllMocks(); vi.useRealTimers(); });

const running: RunNode = {
  id: "turn:1", kind: "turn", parent: null, root_message_id: "1", turn_id: "1", agent_name: "A", state: "running",
  current: null, waiting: null, steps: 0, started_at: 0, updated_at: 0, steer: false,
};
const advance = async (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

function mockLive(state: { nodes: RunNode[]; revision: string; truncated?: boolean }) {
  return vi.spyOn(apiModule, "api").mockImplementation(async path =>
    String(path).includes("/live?")
      ? ({ nodes: state.nodes, truncated: !!state.truncated, revision: state.revision, items: [], next: 0, has_more: false } as never)
      : ({ items: [], next: 0, has_more: false } as never));
}
const lives = (mock: ReturnType<typeof mockLive>) => mock.mock.calls.filter(([path]) => String(path).includes("/live?")).length;

function Probe({ load }: { load: () => Promise<void> }) {
  const cursor = useRef(0);
  const { nodes, truncated } = useLive("/api/w/conversations/2", { cursor, load, onEvents: () => {}, onLost: () => {} });
  return <span data-nodes={nodes.length} data-truncated={String(truncated)} />;
}

it("polls every 500ms while a node runs and every 3s when idle", async () => {
  const state = { nodes: [running], revision: "a" };
  const mock = mockLive(state);
  const load = vi.fn(async () => {});
  await act(async () => root.render(<Probe load={load} />));
  await advance(1000);
  expect(lives(mock)).toBeGreaterThanOrEqual(2);
  expect(mock.mock.calls.length).toBeLessThanOrEqual(4);
  state.nodes = [];
  const before = lives(mock);
  await advance(600);
  const settled = lives(mock);
  await advance(3000);
  expect(lives(mock) - settled).toBe(1);
  expect(settled - before).toBeLessThanOrEqual(2);
});

it("does not poll while hidden and refreshes at once on pageshow", async () => {
  hidden.mockReturnValue(true);
  const mock = mockLive({ nodes: [], revision: "a" });
  await act(async () => root.render(<Probe load={async () => {}} />));
  await advance(10_000);
  expect(lives(mock)).toBe(0);
  hidden.mockReturnValue(false);
  await act(async () => { window.dispatchEvent(new Event("pageshow")); });
  expect(lives(mock)).toBe(1);
});

it("reloads details only when the revision changes", async () => {
  const state = { nodes: [running], revision: "a" };
  mockLive(state);
  const load = vi.fn(async () => {});
  await act(async () => root.render(<Probe load={load} />));
  await advance(1600);
  expect(load).toHaveBeenCalledTimes(1);
  state.revision = "b";
  await advance(600);
  expect(load).toHaveBeenCalledTimes(2);
  await advance(1200);
  expect(load).toHaveBeenCalledTimes(2);
});

it("reports when the server left nodes out", async () => {
  const state = { nodes: [running], revision: "1", truncated: true };
  mockLive(state);
  await act(async () => root.render(<Probe load={async () => {}} />));
  await advance(0);
  expect(host.querySelector("span")!.getAttribute("data-truncated")).toBe("true");
  state.truncated = false;
  await advance(500);
  expect(host.querySelector("span")!.getAttribute("data-truncated")).toBe("false");
});

class FakeStream {
  static last: FakeStream | undefined;
  listeners = new Map<string, () => void>();
  onerror: (() => void) | null = null;
  closed = false;
  constructor(public url: string) { FakeStream.last = this; }
  addEventListener(name: string, listener: () => void) { this.listeners.set(name, listener); }
  emit(name: string) { this.listeners.get(name)?.(); }
  close() { this.closed = true; }
}

it("polls slowly while the change stream is open and refreshes when it signals", async () => {
  vi.stubGlobal("EventSource", FakeStream);
  try {
    const state = { nodes: [] as RunNode[], revision: "a" };
    const mock = mockLive(state);
    const load = vi.fn(async () => {});
    await act(async () => root.render(<Probe load={load} />));
    const stream = FakeStream.last!;
    expect(stream.url).toBe("/api/api/w/conversations/2/changes");
    await act(async () => stream.emit("ready"));
    await advance(3100);
    const settled = lives(mock);
    await advance(6000);
    expect(lives(mock)).toBe(settled);
    state.revision = "b";
    await act(async () => stream.emit("changed"));
    await advance(10);
    expect(lives(mock)).toBe(settled + 1);
    expect(load).toHaveBeenCalledTimes(2);
    // A dropped stream falls back to the normal idle pace.
    await act(async () => stream.onerror?.());
    await advance(20000);
    const after = lives(mock);
    await advance(3100);
    expect(lives(mock)).toBe(after + 1);
    await act(async () => root.unmount());
    root = createRoot(host);
    expect(stream.closed).toBe(true);
  } finally {
    vi.unstubAllGlobals();
  }
});
