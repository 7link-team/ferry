import { act } from "react";
import * as session from "../../shared/api/session";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import * as apiModule from "../../shared/api/api";
import { useLive } from "./use-live";
import type { RunNode } from "./run-tree";
import { useStepOutputSelection } from "./step-output-feed";

let root: Root;
let host: HTMLDivElement;
let hidden: ReturnType<typeof vi.fn<() => boolean>>;
beforeEach(() => {
  vi.useFakeTimers();
  FakeStream.last = undefined;
  vi.stubGlobal("EventSource", FakeStream);
  cursor.current = 0;
  received.length = 0;
  lost.mockClear();
  reset.mockClear();
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  hidden = vi.fn(() => false);
  vi.spyOn(document, "hidden", "get").mockImplementation(() => hidden());
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.restoreAllMocks(); vi.unstubAllGlobals(); vi.useRealTimers(); });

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

const cursor = { current: 0 };
const received: number[] = [];
const reset = vi.fn(() => { received.length = 0; });
const lost = vi.fn();
let watching = true;
function Probe({ load, id = 2, outputQuery }: { load: () => Promise<void>; id?: number; outputQuery?: string }) {
  const { nodes, truncated, stepOutputs } = useLive(`/w/conversations/${id}`, {
    cursor, load, onEvents: fresh => received.push(...fresh.map(item => item.sequence)), onLost: lost, onReset: reset,
    watching: () => watching, outputQuery,
  });
  return <span data-nodes={nodes.length} data-truncated={String(truncated)}>{[...stepOutputs.values()].map(item => item.text).join("")}</span>;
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
  expect(FakeStream.last).toBeUndefined();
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
  listeners = new Map<string, (message: MessageEvent) => void>();
  onerror: (() => void) | null = null;
  closed = false;
  constructor(public url: string) { FakeStream.last = this; }
  addEventListener(name: string, listener: (message: MessageEvent) => void) { this.listeners.set(name, listener); }
  emit(name: string, data = "") { this.listeners.get(name)?.(new MessageEvent(name, { data })); }
  send(page: object) { this.emit("events", JSON.stringify(page)); }
  close() { this.closed = true; }
}

const page = (...ids: number[]) => ({
  items: ids.map(sequence => ({ sequence, turn_id: "1", event: { type: "text" } })),
  next: ids.at(-1) ?? 0, has_more: false,
});
function hold(mock: ReturnType<typeof mockLive>) {
  let finish!: (value: object) => void;
  mock.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  return (value: object) => act(async () => finish(value));
}
async function mount(load = vi.fn(async () => {})) {
  await act(async () => root.render(<Probe load={load} />));
  return FakeStream.last!;
}

it("keeps legacy polling through ready and ping until the first page", async () => {
  const state = { nodes: [running], revision: "a" };
  const mock = mockLive(state);
  const stream = await mount();
  expect(stream.url).toBe("/api/w/conversations/2/changes?after=0");
  await act(async () => stream.emit("ready", "a"));
  await advance(1000);
  expect(lives(mock)).toBe(3);
  state.nodes = [];
  await advance(3500);
  expect(lives(mock)).toBe(5);
  await advance(15000);
  stream.emit("ping");
  await advance(5499);
  expect(stream.closed).toBe(false);
  await advance(1);
  expect(stream.closed).toBe(true);
});

it("checks running snapshots every 20s during text pushes and times out 25s after ping", async () => {
  const mock = mockLive({ nodes: [running], revision: "a" });
  const stream = await mount();
  await act(async () => stream.send(page()));
  await advance(10000);
  await act(async () => stream.send(page(1, 2)));
  await advance(9999);
  expect(lives(mock)).toBe(1);
  await advance(1);
  expect(lives(mock)).toBe(2);
  stream.emit("ping");
  await advance(24999);
  expect(stream.closed).toBe(false);
  await advance(1);
  expect(stream.closed).toBe(true);
  const count = lives(mock);
  await advance(500);
  expect(lives(mock)).toBe(count + 1);
});

it("coalesces mixed tool updates within two seconds without delaying changed", async () => {
  const mock = mockLive({ nodes: [], revision: "a" });
  const stream = await mount();
  const tool = (id: number) => {
    const batch = page(id, id + 1);
    batch.items[1]!.event.type = "tool";
    stream.send(batch);
  };
  await act(async () => tool(1));
  await advance(2000);
  const before = lives(mock);
  expect(before).toBe(2);
  await act(async () => { tool(3); tool(5); });
  await advance(1999);
  expect(lives(mock) - before).toBeLessThanOrEqual(1);
  await advance(1);
  expect(lives(mock)).toBe(before + 1);
  await act(async () => stream.emit("changed", "b"));
  expect(lives(mock)).toBe(before + 2);
});

it("compares reconnect ready with the applied revision and queues one read while busy", async () => {
  const state = { nodes: [], revision: "a" };
  const mock = mockLive(state);
  const load = vi.fn(async () => {});
  const old = await mount(load);
  await act(async () => old.onerror?.());
  await advance(1000);
  const stream = FakeStream.last!;
  expect(stream).not.toBe(old);
  const before = lives(mock);
  const finish = hold(mock);
  await act(async () => stream.emit("ready", "b"));
  expect(lives(mock)).toBe(before + 1);
  await act(async () => { stream.emit("changed", "c"); stream.emit("changed", "d"); });
  expect(mock.mock.calls.at(-1)![1]?.signal?.aborted).toBe(false);
  expect(lives(mock)).toBe(before + 1);
  state.revision = "d";
  await finish({ ...page(), revision: "b" });
  expect(lives(mock)).toBe(before + 2);
  expect(load).toHaveBeenCalledTimes(3);
});

it("ignores old sequences and never resets on a slow live next", async () => {
  const mock = mockLive({ nodes: [], revision: "a" });
  const finish = hold(mock);
  const stream = await mount();
  await act(async () => stream.send(page(1, 1, 2, 3)));
  await advance(3000);
  await finish({ ...page(1), revision: "a" });
  expect(cursor.current).toBe(3);
  await act(async () => stream.emit("changed", "b"));
  expect(mock.mock.calls.at(-1)![0]).toMatch(/live\?after=3$/);
  expect(reset).not.toHaveBeenCalled();
  expect(received).toEqual([1, 2, 3]);
});

it("stops at the first hole and shares one paginated repair across repeated pushes", async () => {
  const mock = mockLive({ nodes: [], revision: "a" });
  const stream = await mount();
  const finish = hold(mock);
  await act(async () => { stream.send(page(1, 3, 4)); stream.send(page(4)); });
  await advance(20);
  expect(received).toEqual([1]);
  expect(mock).toHaveBeenCalledTimes(2);
  expect(mock.mock.calls[1]![0]).toMatch(/events\?after=1$/);
  mock.mockResolvedValueOnce(page(3, 4) as never);
  await finish({ ...page(2), has_more: true });
  expect(mock.mock.calls[2]![0]).toMatch(/events\?after=2$/);
  expect(received).toEqual([1, 2, 3, 4]);
});

it("batches same-frame text, throttles the next batch, and flushes its final words on finish", async () => {
  mockLive({ nodes: [running], revision: "a" });
  const stream = await mount();
  await act(async () => { stream.send(page(1)); stream.send(page(2)); });
  expect(received).toEqual([]);
  expect(cursor.current).toBe(2);
  await advance(20);
  expect(received).toEqual([1, 2]);
  await act(async () => stream.send(page(3)));
  await advance(40);
  expect(received).toEqual([1, 2]);
  const finished = page(4);
  finished.items[0]!.event.type = "finished";
  await act(async () => stream.send(finished));
  expect(received).toEqual([1, 2, 3, 4]);
  await advance(120);
  expect(received).toEqual([1, 2, 3, 4]);
});

it("draws text out of sight less often, but its end at once", async () => {
  mockLive({ nodes: [running], revision: "a" });
  watching = false;
  try {
    const stream = await mount();
    await act(async () => stream.send(page(1)));
    await advance(20);
    expect(received).toEqual([1]);
    await act(async () => stream.send(page(2)));
    await advance(200);
    expect(received).toEqual([1]);
    await advance(200);
    expect(received).toEqual([1, 2]);
    const finished = page(3);
    finished.items[0]!.event.type = "finished";
    await act(async () => stream.send(finished));
    expect(received).toEqual([1, 2, 3]);
  } finally {
    watching = true;
  }
});

it("resets once on the current first page, aborting the older snapshot", async () => {
  cursor.current = 9;
  const mock = mockLive({ nodes: [], revision: "a" });
  const finish = hold(mock);
  const load = vi.fn(async () => {});
  const stream = await mount(load);
  const rewind = { ...page(), next: 2, reset: true };
  mock.mockResolvedValueOnce({ ...page(1, 2), revision: "b" } as never);
  await act(async () => stream.send(rewind));
  await act(async () => stream.send(rewind));
  expect(reset).toHaveBeenCalledTimes(1);
  expect(mock.mock.calls.map(([url]) => url)).toEqual(["/w/conversations/2/live?after=9", "/w/conversations/2/live?after=0"]);
  await finish({ ...page(3), nodes: [running], revision: "old" });
  expect(received).toEqual([1, 2]);
  expect(load).toHaveBeenCalledTimes(1);
  expect(host.querySelector("span")!.dataset.nodes).toBe("0");
});

it("closes on hide and rejects old callbacks and repairs after resume, switch and unmount", async () => {
  const mock = mockLive({ nodes: [], revision: "a" });
  const old = await mount();
  const finish = hold(mock);
  await act(async () => old.send(page(1, 3)));
  hidden.mockReturnValue(true);
  await act(async () => { document.dispatchEvent(new Event("visibilitychange")); });
  expect(old.closed).toBe(true);
  await advance(30000);
  expect(mock).toHaveBeenCalledTimes(2);
  hidden.mockReturnValue(false);
  await act(async () => { document.dispatchEvent(new Event("visibilitychange")); });
  const resumed = FakeStream.last!;
  expect(resumed.url).toMatch(/after=1$/);
  await finish(page(2));
  await act(async () => { old.send({ ...page(), reset: true }); old.send(page(2)); old.onerror?.(); });
  expect(reset).not.toHaveBeenCalled();
  expect(resumed.closed).toBe(false);
  const switched = hold(mock);
  await act(async () => resumed.emit("changed", "b"));
  await act(async () => root.render(<Probe id={3} load={async () => {}} />));
  await switched(page(2));
  expect(resumed.closed).toBe(true);
  const current = FakeStream.last!;
  const unmounted = hold(mock);
  await act(async () => current.emit("changed", "c"));
  await act(async () => root.render(null));
  await unmounted(page(2));
  current.send(page(2));
  expect(current.closed).toBe(true);
  expect(received).toEqual([1]);
  expect(vi.getTimerCount()).toBe(0);
});

it("waits for live recovery after a renewable 401 and backs off from 1 to 30s", async () => {
  vi.spyOn(session, "canResumeSession").mockReturnValue(true);
  const mock = mockLive({ nodes: [], revision: "a" });
  let stream = await mount();
  mock.mockRejectedValueOnce(new apiModule.ApiError("renew", 401));
  await act(async () => stream.onerror?.());
  await advance(3000);
  expect(lost).not.toHaveBeenCalled();
  for (const delay of [1, 2, 4, 8, 16, 30, 30]) {
    await advance(delay * 1000 - 1);
    expect(FakeStream.last).toBe(stream);
    await advance(1);
    expect(FakeStream.last).not.toBe(stream);
    stream = FakeStream.last!;
    await act(async () => stream.onerror?.());
  }
});

it.each([401, 403, 404])("closes and clears on final %i", async status => {
  vi.spyOn(session, "canResumeSession").mockReturnValue(false);
  const mock = mockLive({ nodes: [], revision: "a" });
  const stream = await mount();
  mock.mockRejectedValueOnce(new apiModule.ApiError("lost", status));
  await act(async () => stream.emit("changed", "b"));
  expect(stream.closed).toBe(true);
  expect(lost).toHaveBeenCalledTimes(1);
  stream.send(page(1));
  expect(received).toEqual([]);
});

it("repairs a live hole and catches a later push beyond the repair's snapshot", async () => {
  const mock = mockLive({ nodes: [], revision: "a" });
  mock.mockResolvedValueOnce({ ...page(1, 3), revision: "a" } as never);
  const finish = hold(mock);
  const stream = await mount();
  expect(received).toEqual([1]);
  await act(async () => stream.send(page(5)));
  expect(mock).toHaveBeenCalledTimes(2);
  mock.mockResolvedValueOnce(page(4, 5) as never);
  await finish(page(2, 3));
  expect(received).toEqual([1, 2, 3, 4, 5]);
  expect(mock.mock.calls[2]![0]).toMatch(/events\?after=3$/);
});

it("drops a silent proxy even without ready and ignores its delayed snapshot and reset", async () => {
  const mock = mockLive({ nodes: [], revision: "a" });
  const finish = hold(mock);
  const stream = await mount();
  await advance(24999);
  expect(stream.closed).toBe(false);
  await advance(1);
  expect(stream.closed).toBe(true);
  await finish({ ...page(1), revision: "stale" });
  stream.send({ ...page(), reset: true });
  expect(received).toEqual([]);
  expect(reset).not.toHaveBeenCalled();
  expect(lives(mock)).toBe(2);
});

it("does not bypass recovery backoff on session renewal", async () => {
  vi.spyOn(session, "canResumeSession").mockReturnValue(true);
  const mock = mockLive({ nodes: [], revision: "a" });
  const stream = await mount();
  mock.mockRejectedValueOnce(new apiModule.ApiError("renew", 401));
  await act(async () => stream.onerror?.());
  await act(async () => { window.dispatchEvent(new Event("session:renewed")); });
  await advance(999);
  expect(FakeStream.last).toBe(stream);
  await advance(1);
  expect(FakeStream.last).not.toBe(stream);
});

it("gives up a read that never answers so later changes are still read", async () => {
  let reads = 0;
  const load = vi.fn(async () => {});
  vi.spyOn(apiModule, "api").mockImplementation(path => {
    if (!String(path).includes("/live?")) return Promise.resolve({ items: [], next: 0, has_more: false } as never);
    reads++;
    return reads === 2 ? new Promise(() => {}) : Promise.resolve({ nodes: [], revision: `r${reads}`, items: [], next: 0, has_more: false } as never);
  });
  await act(async () => root.render(<Probe load={load} />));
  const source = FakeStream.last!;
  await act(async () => { source.emit("ready", "r1"); source.emit("events", JSON.stringify({ items: [], next: 0, has_more: false })); });
  await act(async () => source.emit("changed", "r2"));
  expect(reads).toBe(2);
  for (let i = 0; i < 2; i++) { await advance(10_000); await act(async () => source.emit("ping", "")); }
  expect(reads).toBe(2);
  await advance(10_000);
  expect(reads).toBe(3);
  expect(load).toHaveBeenCalledTimes(2);
  await act(async () => root.unmount());
  await advance(60_000);
  expect(reads).toBe(3);
  root = createRoot(host);
});


it("subscribes to at most two turns and eight open commands per turn", async () => {
  const selection: { current?: ReturnType<typeof useStepOutputSelection> } = {};
  function Selection() {
    selection.current = useStepOutputSelection();
    return null;
  }
  await act(async () => root.render(<Selection />));
  const { open } = selection.current!;
  const closeThird: (() => void)[] = [];
  await act(async () => {
    open("1", "previous");
    for (let i = 0; i < 9; i++) open("2", "command-" + i);
    closeThird.push(open("3", "current"));
  });
  const commands = Array.from({ length: 8 }, (_, index) => "command-" + (8 - index));
  expect(JSON.parse(selection.current!.query)).toEqual([["3", ["current"]], ["2", commands]]);
  await act(async () => closeThird.forEach(close => close()));
  expect(JSON.parse(selection.current!.query)).toEqual([["2", commands], ["1", ["previous"]]]);
});

it("reads only selected commands from the one live stream and suppresses stale frames", async () => {
  const mock = mockLive({ nodes: [running], revision: "r" });
  const load = async () => {};
  await act(async () => root.render(<Probe load={load} />));
  const previous = FakeStream.last!;
  const outputQuery = JSON.stringify([["1", ["cmd"]]]);
  await act(async () => root.render(<Probe load={load} outputQuery={outputQuery} />));
  const source = FakeStream.last!;
  expect(previous.closed).toBe(true);
  expect(source.url).toContain("/live?after=0&output=" + encodeURIComponent(outputQuery));
  const item = { turn_id: "1", item_id: "cmd", text: "current tail", updated_at: 20, truncated: false };
  const events = { items: [], next: 0, has_more: false, step_outputs: [item] };
  await act(async () => {
    previous.send({ ...events, step_outputs: [{ ...item, text: "old source" }] });
    source.send({ ...events, step_outputs: [item, { ...item, item_id: "unselected", text: "private" }] });
  });
  expect(host.textContent).toBe("current tail");
  const before = mock.mock.calls.length;
  await act(async () => source.emit("step_outputs", JSON.stringify([{ ...item, text: "older", updated_at: 19 }])));
  expect(mock.mock.calls.length).toBe(before);
  expect(host.textContent).toBe("current tail");
  await act(async () => source.emit("step_outputs", "[]"));
  expect(host.textContent).toBe("");
  await act(async () => source.emit("step_outputs", JSON.stringify([item])));
  await act(async () => source.send({
    ...events, next: 1, items: [{ sequence: 1, turn_id: "1", event: { type: "tool", state: "finished", item_id: "cmd" } }],
    step_outputs: [],
  }));
  await act(async () => source.emit("step_outputs", JSON.stringify([{ ...item, text: "late", updated_at: 21 }])));
  expect(host.textContent).not.toContain("late");
  await act(async () => {
    hidden.mockReturnValue(true);
    document.dispatchEvent(new Event("visibilitychange"));
  });
  expect(source.closed).toBe(true);
  expect(host.textContent).toBe("");
});

it("keeps the selected tail through stream renewal and clears it on lost access", async () => {
  const mock = mockLive({ nodes: [running], revision: "r" });
  await act(async () => root.render(<Probe load={async () => {}} outputQuery={'[["1",["cmd"]]]'} />));
  const first = FakeStream.last!;
  const item = { turn_id: "1", item_id: "cmd", text: "before renewal", updated_at: 20, truncated: false };
  await act(async () => {
    first.emit("ready", "r");
    first.send({ ...page(), step_outputs: [item] });
  });
  expect(host.textContent).toBe("before renewal");
  await act(async () => first.onerror?.());
  expect(first.closed).toBe(true);
  expect(host.textContent).toBe("before renewal");
  await advance(1000);
  const renewed = FakeStream.last!;
  expect(renewed).not.toBe(first);
  await act(async () => {
    renewed.emit("ready", "r");
    renewed.send({ ...page(), step_outputs: [{ ...item, text: "after renewal", updated_at: 19 }] });
    first.emit("step_outputs", JSON.stringify([{ ...item, text: "closed stream", updated_at: 21 }]));
  });
  expect(host.textContent).toBe("after renewal");
  mock.mockRejectedValueOnce(new apiModule.ApiError("lost", 403));
  await act(async () => renewed.onerror?.());
  expect(host.textContent).toBe("");
  expect(lost).toHaveBeenCalledWith(403);
});

it("applies recovered final events before retiring their live node", async () => {
  const mock = mockLive({ nodes: [running], revision: "r" });
  let finishDetails!: () => void;
  const load = vi.fn(async () => {});
  await act(async () => root.render(<Probe load={load} outputQuery={'[["1",["cmd"]]]'} />));
  const stream = FakeStream.last!;
  await act(async () => {
    stream.emit("ready", "r");
    stream.send(page());
  });
  load.mockImplementationOnce(() => new Promise(resolve => { finishDetails = resolve; }));
  mock.mockResolvedValueOnce({
    nodes: [], revision: "finished", next: 1, has_more: false,
    items: [{ sequence: 1, turn_id: "1", event: { type: "tool", state: "finished", item_id: "cmd" } }],
  } as never);
  await act(async () => stream.onerror?.());
  expect(host.querySelector("span")?.dataset.nodes).toBe("1");
  expect(received).toEqual([]);
  await act(async () => finishDetails());
  expect(received).toEqual([1]);
  expect(host.querySelector("span")?.dataset.nodes).toBe("0");
});

it("falls back to the historical stream on a node without SSE support on live", async () => {
  mockLive({ nodes: [running], revision: "r" });
  await act(async () => root.render(<Probe load={async () => {}} outputQuery={'[["1",["cmd"]]]'} />));
  const old = FakeStream.last!;
  expect(old.url).toContain("/live?after=");
  await act(async () => old.onerror?.());
  await advance(1200);
  expect(old.closed).toBe(true);
  expect(FakeStream.last!.url).toContain("/changes?after=");
  expect(host.textContent).toBe("");
});

it("negotiates output again after a legacy connection drops", async () => {
  mockLive({ nodes: [running], revision: "r" });
  await act(async () => root.render(<Probe load={async () => {}} outputQuery={'[["1",["cmd"]]]'} />));
  const first = FakeStream.last!;
  await act(async () => first.onerror?.());
  const legacy = FakeStream.last!;
  expect(legacy.url).toContain("/changes?");
  await act(async () => legacy.onerror?.());
  await advance(1200);
  expect(FakeStream.last!.url).toContain("/live?after=0&output=");
});
