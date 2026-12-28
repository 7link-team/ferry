import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import * as apiModule from "../../shared/api/api";
import { NodeTimeline } from "./NodeTimeline";
import { StepOutputFeed, outputKey } from "./step-output-feed";
import { conversationText } from "./resource-config";
import type { LiveEvent } from "./run-tree";

let root: Root;
let host: HTMLDivElement;
beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

let sequence = 0;
const ev = (event: LiveEvent["event"]): LiveEvent => ({ sequence: ++sequence, turn_id: "1", event });
const tool = (item_id: string, name: string, state: string, extra: Partial<LiveEvent["event"]> = {}) =>
  ev({ type: "tool", item_id, name, state, input: { command: `${name} ${item_id}`, file_path: `${item_id}.rs` }, ...extra });
const kinds = () => [...host.querySelectorAll("[data-timeline-entry]")].map(e => e.getAttribute("data-timeline-entry"));
const render = (events: LiveEvent[], extra: Partial<Parameters<typeof NodeTimeline>[0]> = {}) =>
  act(async () => root.render(<NodeTimeline nodeId="turn:1" events={events} endpoint="/w/1/conversations/2" {...extra} />));

it("tells the user a steer that could not be sent or queued failed", async () => {
  await render([ev({ type: "steer", steer_id: "s1", text: "use pnpm", state: "failed" })]);
  const steer = host.querySelector("[data-steer]")!;
  expect(steer.getAttribute("data-steer")).toBe("failed");
  expect(steer.textContent).toContain(conversationText("steerFailed"));
  expect(steer.textContent).not.toContain(conversationText("steerPending"));
});

it("interleaves text and steps in event order", async () => {
  await render([ev({ type: "text", item_id: "a", text: "Looking" }), tool("t1", "Bash", "finished"), ev({ type: "text", item_id: "b", text: "Done" })]);
  expect(kinds()).toEqual(["text", "step", "text"]);
  expect(host.textContent).toContain("Looking");
  expect(host.textContent).toContain("Bash t1");
});

it("keeps a tool group open and focused when older events arrive", async () => {
  const older = [tool("old-a", "Bash", "finished"), tool("old-b", "Bash", "finished")];
  const boundary = ev({ type: "text", item_id: "between", text: "Earlier check complete" });
  const first = tool("old-c", "Bash", "finished");
  const shown = [tool("shown-a", "Bash", "finished"), tool("shown-b", "Bash", "finished")];
  const headings = () => [...host.querySelectorAll<HTMLButtonElement>("[data-execution-group] > button")];

  await render(shown);
  const [heading] = headings();
  expect(heading!.getAttribute("aria-expanded")).toBe("false");
  heading!.focus();
  await act(async () => heading!.click());
  await render([...older, boundary, first, ...shown, tool("new", "Bash", "finished")]);

  expect(headings()).toHaveLength(2);
  expect(headings()[0]!.getAttribute("aria-expanded")).toBe("false");
  expect(headings()[1]).toBe(heading);
  expect(document.activeElement).toBe(heading);
  expect(heading!.getAttribute("aria-expanded")).toBe("true");
});

it("updates the open web search step with its final action", async () => {
  const started = tool("search-a", "WebSearch", "running", { input: undefined });
  await render([started]);
  const disclosure = host.querySelector<HTMLButtonElement>("[data-step] button[aria-expanded]")!;
  expect(disclosure.textContent).toContain(conversationText("webSearchTool"));
  if (disclosure.getAttribute("aria-expanded") === "false") await act(async () => disclosure.click());
  expect(disclosure.getAttribute("aria-expanded")).toBe("true");

  await render([started, tool("search-a", "WebSearch", "finished", {
    input: { url: "https://example.test/releases", action: { type: "openPage" } },
  })]);
  expect(host.querySelectorAll("[data-step]")).toHaveLength(1);
  expect(host.querySelector("[data-step]")?.getAttribute("data-state")).toBe("finished");
  expect(disclosure.getAttribute("aria-expanded")).toBe("true");
  expect(host.querySelector("[data-step-input]")?.textContent).toContain("openPage");
});

it("puts an approval card right after the step that asked", async () => {
  await render([tool("w", "Write", "running"), ev({ type: "approval", request_id: "r1" }), ev({ type: "text", item_id: "a", text: "later" })],
    { renderApproval: id => <div data-card={id} /> });
  expect(kinds()).toEqual(["step", "approval", "text"]);
  expect(host.querySelector("[data-timeline-entry=approval] [data-card=r1]")).not.toBeNull();
});

it("marks a failed step with its exit code", async () => {
  await render([tool("t", "Bash", "running"), tool("t", "Bash", "failed", { output: { text: "boom", truncated: false, exit_code: 2 } })]);
  const row = host.querySelector("[data-step]")!;
  expect(row.getAttribute("data-state")).toBe("failed");
  expect(row.textContent).toContain(conversationText("exitCode").replace("{{code}}", "2"));
});

it("scrolls a long single-line output inside its box instead of widening the page", async () => {
  await render([tool("t", "Bash", "finished", { output: { text: "x".repeat(5000), truncated: false, exit_code: 0 } })]);
  const pre = host.querySelector("[data-step-output]")!;
  expect(pre.className).toContain("overflow-x-auto");
  expect(host.querySelector("[data-step]")!.className).toContain("min-w-0");
});

it("fetches the whole output only when asked", async () => {
  const full = vi.spyOn(apiModule, "api").mockResolvedValue({ event: { output: { text: "all of it", truncated: false } } } as never);
  await render([tool("t", "Bash", "finished", { output: { text: "head", truncated: true, exit_code: 0 } })]);
  expect(full).not.toHaveBeenCalled();
  const more = [...host.querySelectorAll("button")].find(b => b.textContent === conversationText("outputAll"))!;
  await act(async () => more.click());
  expect(full).toHaveBeenCalledWith(expect.stringMatching(/\/events\/\d+$/), { signal: expect.any(AbortSignal) });
  expect(host.querySelector("[data-step-output]")!.textContent).toBe("all of it");
});

it.each([
  { target: "sequence", late: "error" },
  { target: "sequence", late: "output" },
  { target: "endpoint", late: "output" },
])("ignores stale full-output $late after a command changes $target", async ({ target, late }) => {
  let finishOldRequest!: () => void;
  const fullOutput = (text: string) => ({ event: { output: { text, truncated: false } } });
  const read = vi.spyOn(apiModule, "api")
    .mockImplementationOnce(() => new Promise((resolve, reject) => {
      finishOldRequest = () => {
        if (late === "error") reject(new Error("old request failed"));
        else resolve(fullOutput("old full output") as never);
      };
    }))
    .mockResolvedValueOnce(fullOutput("new full output") as never);
  const command = (text: string) => tool("command", "commandExecution", "finished", {
    output: { text, truncated: true },
  });
  const first = command("old preview");
  const more = () => [...host.querySelectorAll("button")].find(b => b.textContent === conversationText("outputAll"))!;
  const pane = () => host.querySelector("[data-step-output]");
  await render([first]);
  await act(async () => host.querySelector<HTMLButtonElement>("[data-step] button[aria-expanded]")!.click());
  const originalPane = pane();
  await act(async () => more().click());
  const oldSignal = read.mock.calls[0]?.[1]?.signal;
  expect(more().disabled).toBe(true);

  const next = target === "sequence" ? command("new preview") : first;
  const endpoint = target === "sequence" ? "/w/1/conversations/2" : "/w/1/conversations/3";
  await render(next === first ? [first] : [first, next], { endpoint });
  expect(pane()).toBe(originalPane);
  expect(pane()?.textContent).toBe(next.event.output?.text);
  expect(oldSignal?.aborted).toBe(true);
  expect(more().disabled).toBe(false);
  await act(async () => more().click());
  expect(read).toHaveBeenLastCalledWith(`${endpoint}/events/${next.sequence}`, { signal: expect.any(AbortSignal) });
  expect(pane()?.textContent).toBe("new full output");

  await act(async () => finishOldRequest());
  expect(pane()?.textContent).toBe("new full output");
  expect(host.querySelector('[role="alert"]')).toBeNull();
});

it("expands a long group in batches of 100", async () => {
  await render(Array.from({ length: 250 }, (_, i) => tool(`s${i}`, "Bash", "finished")));
  const heading = host.querySelector<HTMLButtonElement>("[data-execution-group] > button")!;
  expect(host.querySelectorAll("[data-step]")).toHaveLength(1);
  await act(async () => heading.click());
  const first = host.querySelectorAll("[data-step]").length;
  expect(first).toBeGreaterThanOrEqual(100);
  expect(first).toBeLessThanOrEqual(101);
  const earlier = [...host.querySelectorAll("button")].find(b => b.textContent === conversationText("execMoreSteps"))!;
  await act(async () => earlier.click());
  expect(host.querySelectorAll("[data-step]")).toHaveLength(first + 100);
  await act(async () => earlier.click());
  expect(host.querySelectorAll("[data-step]")).toHaveLength(250);
});

it("keeps a collapsed 5000-step finished turn below 300 DOM nodes", async () => {
  await render([
    ...Array.from({ length: 5000 }, (_, i) => tool(`s${i}`, "Bash", "finished")),
    ev({ type: "text", item_id: "a", text: "Done" }),
  ], { turn: { id: "1", state: "completed" }, compact: true });
  expect(host.querySelectorAll("*").length).toBeLessThanOrEqual(300);
  expect(host.querySelectorAll("[data-step]")).toHaveLength(0);
});

it("moves the default desktop output preview to the newly finished command", async () => {
  const output = { text: "command output", truncated: false, exit_code: 0 };
  const first = tool("first", "Bash", "finished", { output });
  const second = tool("second", "Bash", "running");
  await render([first, second]);
  const preview = (id: string) => host.querySelector(`[data-execution-step="t:${id}"] [data-step-output]`);
  expect(preview("first")).not.toBeNull();
  expect(preview("second")).toBeNull();
  await render([first, second, tool("second", "Bash", "finished", { output })]);
  expect(preview("first")).toBeNull();
  expect(preview("second")).not.toBeNull();
});

it("keeps each read, search and file match accessible in the group", async () => {
  const path = (id: string) => ({ input: { file_path: `${id}.rs` } });
  await render([tool("1", "Read", "finished", path("1")), tool("2", "Grep", "finished", path("2")), tool("3", "Glob", "finished", path("3")), tool("4", "Bash", "finished")]);
  const heading = host.querySelector<HTMLButtonElement>("[data-execution-group] > button")!;
  await act(async () => heading.click());
  expect(host.querySelectorAll("[data-step]")).toHaveLength(4);
  for (const path of ["1.rs", "2.rs", "3.rs"]) expect(host.textContent).toContain(path);
});

it("opens the diff of a step that has no text output", async () => {
  await render([tool("p", "Edit", "finished", { output: { text: "", truncated: false, diff: "+const ttl = 3;" } })]);
  expect(host.querySelector("[data-step] button[aria-expanded]")).not.toBeNull();
  expect(host.textContent).toContain("+const ttl = 3;");
});

it("shows what the model thought as a folded thinking step with its first line", async () => {
  const text = "**Plan the change**\n\nRead the config, then patch it.";
  await render([
    ev({ type: "tool", item_id: "m:thinking:1", name: "thinking", state: "finished", output: { text, truncated: false } }),
    tool("t1", "Bash", "finished"),
  ]);
  const heading = host.querySelector<HTMLButtonElement>("[data-execution-group] > button")!;
  await act(async () => heading.click());
  const step = host.querySelector('[data-execution-step="t:m:thinking:1"]')!;
  expect(step.textContent).toContain(conversationText("thinking"));
  expect(step.textContent).toContain("Plan the change");
  expect(step.textContent).not.toContain("**");
  // Folded until asked, then shown as prose.
  expect(step.querySelector("[data-step-output]")).toBeNull();
  await act(async () => step.querySelector<HTMLButtonElement>("button[aria-expanded]")!.click());
  const output = step.querySelector("[data-step-output]")!;
  expect(output.tagName).toBe("P");
  expect(output.textContent).toContain("Read the config, then patch it.");
});


it("subscribes on open, stays still while reading, then replaces the tail on the same output element", async () => {
  const stop = vi.fn();
  const open = vi.fn(() => stop);
  const start = tool("command", "commandExecution", "running");
  const final = tool("command", "commandExecution", "finished", {
    output: { text: "full final output\nextra line\nlast live output\nanchor 1\nanchor 2\nanchor 3\n", truncated: false },
  });
  const show = (text: string, ended = false, capable = true) => act(async () => {
    root.render(<StepOutputFeed.Provider value={{
      open, active: new Set(capable ? ["1"] : []),
      items: new Map(text ? [[outputKey("1", "command"), {
        turn_id: "1", item_id: "command", text, truncated: true, updated_at: 1780000000000,
      }]] : []),
    }}>
      <NodeTimeline nodeId="turn:1" events={ended ? [start, final] : [start]} endpoint="/w/1/conversations/2" />
    </StepOutputFeed.Provider>);
  });
  await show("unrequested");
  expect(open).not.toHaveBeenCalled();
  expect(host.textContent).not.toContain("unrequested");
  await act(async () => host.querySelector<HTMLButtonElement>("[data-step] button")!.click());
  expect(open).toHaveBeenCalledExactlyOnceWith("1", "command");
  await show("");
  expect(host.textContent).toContain(conversationText("execWaitingLine"));
  await show("first live output");
  const pane = host.querySelector<HTMLPreElement>("[data-live-output]")!;
  Object.defineProperties(pane, { scrollHeight: { value: 300 }, clientHeight: { value: 100 } });
  pane.scrollTop = 100;
  await act(async () => pane.dispatchEvent(new Event("scroll")));
  const latest = "last live output\nanchor 1\nanchor 2\nanchor 3\n";
  await show(latest);
  expect(pane.textContent).toBe("first live output");
  expect(pane.scrollTop).toBe(100);
  pane.scrollTop = 200;
  await act(async () => pane.dispatchEvent(new Event("scroll")));
  expect(pane.textContent).toBe(latest);
  expect(host.textContent).toContain(conversationText("execLiveTruncated"));
  pane.style.lineHeight = "10px";
  pane.scrollTop = 10;
  await act(async () => pane.dispatchEvent(new Event("scroll")));
  await show("late live output", true);
  expect(host.querySelector("[data-step-output]")).toBe(pane);
  expect(pane.textContent).toBe("full final output\nextra line\n" + latest);
  expect(pane.scrollTop).toBe(30);
  expect(host.querySelector("[data-live-output]")).toBeNull();
  expect(stop).toHaveBeenCalledOnce();
  await show("", false, false);
  expect(host.textContent).toContain(conversationText("execOutputLater"));
});
