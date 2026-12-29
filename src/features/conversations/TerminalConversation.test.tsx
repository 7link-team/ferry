import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import * as api from "../../shared/api/api";
import { conversationText as t } from "./resource-config";
import { TerminalConversation } from "./TerminalConversation";

const xterm = vi.hoisted(() => ({
  data: undefined as ((text: string) => void) | undefined,
  user: undefined as (() => void) | undefined,
  painting: undefined as (() => void) | undefined,
  pause: false,
}));
vi.mock("../hosts/HostTerminal", () => ({
  terminalTheme: () => ({}),
  openTerminalSurface: () => ({
    fit: { proposeDimensions: () => ({ cols: 120, rows: 30 }) },
    terminal: {
      options: {}, cols: 120, rows: 30, resize() {}, clear() {}, reset() {}, dispose() {},
      _core: { coreService: { onUserInput(callback: () => void) { xterm.user = callback; return { dispose() {} }; } } },
      attachCustomKeyEventHandler() {},
      onData(callback: (text: string) => void) { xterm.data = callback; return { dispose() {} }; },
      write(_: Uint8Array, done: () => void) {
        xterm.data?.("\x1b[1;1R");
        if (xterm.pause) xterm.painting = done;
        else done();
      },
    },
  }),
}));

class Socket {
  static OPEN = 1;
  static all: Socket[] = [];
  readyState = 0;
  bufferedAmount = 0;
  sent: Record<string, unknown>[] = [];
  onopen?: () => void;
  onclose?: () => void;
  onmessage?: (event: { data: string }) => void;
  constructor() { Socket.all.push(this); }
  send(text: string) { this.sent.push(JSON.parse(text)); }
  open() { this.readyState = Socket.OPEN; this.onopen?.(); }
  close() { this.readyState = 3; this.onclose?.(); }
  frame(type: string, fields: Record<string, unknown> = {}) {
    this.onmessage?.({ data: JSON.stringify({ type, generation: 1, ...fields }) });
  }
  snapshot(seq: number) {
    this.frame("snapshot", { seq, part: 0, parts: 2, bytes: [120, 0, 30, 0] });
    this.frame("snapshot", { seq, part: 1, parts: 2, bytes: [120] });
  }
}

let host: HTMLDivElement;
let root: Root;
let phase: string;
let record: string;
let offline: boolean;
let wide: boolean;

beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.useFakeTimers();
  vi.stubGlobal("matchMedia", (media: string) => ({ matches: wide && media.includes("1200"), addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.stubGlobal("WebSocket", Socket);
  Socket.all = [];
  localStorage.removeItem("terminal-conversation-view");
  wide = true;
  phase = "running";
  record = "reading";
  offline = false;
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  vi.spyOn(api, "api").mockImplementation(async path => {
    if (offline) throw new Error("offline");
    return (String(path).includes("/messages")
      ? { items: record === "waiting" ? [] : [{ role: "user", body: "Fixture transcript", line_offset: 0, block_no: 0 }] }
      : { generation: 1, title: "Fixture", cwd: "C:/fixture", phase, record_state: record }) as never;
  });
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const mount = async () => {
  await act(async () => root.render(<TerminalConversation workspace="1" id="2" writable />));
  await act(async () => { await vi.dynamicImportSettled(); });
};
const button = (key: string) => [...host.querySelectorAll("button")].find(button => button.textContent === t(key))!;
const status = () => [...host.querySelectorAll('[role="status"]')].map(element => element.textContent);

it.each([[true, "terminalView"], [false, "terminalChat"]] as const)("defaults at the wide-screen breakpoint (%s)", async (isWide, key) => {
  wide = isWide;
  await mount();
  expect(button(key).getAttribute("aria-pressed")).toBe("true");
});

it("remembers the view and keeps the writer, socket and transcript while switching", async () => {
  localStorage.setItem("terminal-conversation-view", "chat");
  await mount();
  expect(button("terminalChat").getAttribute("aria-pressed")).toBe("true");
  const chat = host.querySelector(".conversation-feed")!;
  chat.scrollTop = 42;
  const socket = Socket.all[0]!;
  await act(async () => { socket.open(); socket.snapshot(1); socket.frame("writer_state", { epoch: 2 }); });
  await act(async () => button("terminalView").click());
  expect(localStorage.getItem("terminal-conversation-view")).toBe("terminal");
  await act(async () => button("terminalChat").click());
  expect(host.querySelector(".conversation-feed")).toBe(chat);
  expect(chat.scrollTop).toBe(42);
  expect(Socket.all).toHaveLength(1);
  expect(socket.sent.map(item => item.type)).toEqual(["subscribe", "ack"]);
  await act(async () => vi.advanceTimersByTimeAsync(1000));
  expect(socket.sent.at(-1)).toMatchObject({ type: "renew", epoch: 2 });
  expect(api.api).not.toHaveBeenCalledWith(expect.stringContaining("/stops"), expect.anything());
});

it.each([
  ["starting", "waiting", false, "terminalLoading"],
  ["running", "waiting", false, "terminalWaiting"],
  ["unknown", "reading", false, "terminalUnknown"],
  ["running", "blocked", false, "terminalBlocked"],
  ["stopping", "reading", false, "terminalStopping"],
  ["ended", "complete", false, "terminalEnded"],
  ["running", "reading", true, "terminalOffline"],
] as const)("renders %s/%s with the corresponding status", async (state, transcript, unreachable, key) => {
  phase = state;
  record = transcript;
  offline = unreachable;
  await mount();
  expect(status()).toContain(t(key));
  if (state === "ended" || state === "stopping") expect(button("terminalEnd")).toBeUndefined();
});

it("shows another writer before acquisition and drops buffered input on disconnect", async () => {
  await mount();
  const socket = Socket.all[0]!;
  await act(async () => { socket.open(); socket.snapshot(1); });
  await act(async () => socket.frame("writer_state", { epoch: null, occupied: true }));
  expect(status()).toContain(t("terminalAnotherWindow"));
  expect(socket.sent.some(frame => frame.type === "acquire")).toBe(false);
  await act(async () => button("terminalTake").click());
  await act(async () => { socket.frame("writer_state", { epoch: 2 }); xterm.user?.(); xterm.data?.("a"); socket.close(); });
  expect(socket.sent.at(-1)).toMatchObject({ type: "input", epoch: 2, seq: 1, text: "a" });
  await act(async () => vi.advanceTimersByTimeAsync(250));
  const replacement = Socket.all[1]!;
  await act(async () => { replacement.open(); replacement.frame("state", { phase: "running" }); });
  expect(replacement.sent).toEqual([{ type: "subscribe", generation: 1, after: 1 }]);
  expect(status()).toContain(t("terminalInputUnknown"));
});

it("queues real keystrokes in order through a paint and drops parser replies", async () => {
  await mount();
  const socket = Socket.all[0]!;
  await act(async () => { socket.open(); socket.snapshot(1); socket.frame("writer_state", { epoch: 2 }); });
  xterm.pause = true;
  try {
    await act(async () => {
      socket.frame("output", { seq: 2, bytes: [120] });
      xterm.user?.(); xterm.data?.("a");
      xterm.user?.(); xterm.data?.("\r");
    });
    expect(socket.sent.filter(frame => frame.type === "input")).toEqual([]);
    await act(async () => xterm.painting?.());
    expect(socket.sent.filter(frame => frame.type === "input").map(frame => frame.text)).toEqual(["a", "\r"]);
  } finally {
    xterm.pause = false;
    xterm.painting = undefined;
  }
});

it("waits for the initial snapshot before acquiring and sending the first typed key", async () => {
  wide = true;
  await mount();
  const socket = Socket.all[0]!;
  xterm.pause = true;
  try {
    await act(async () => {
      socket.open(); socket.snapshot(1);
      xterm.user?.(); xterm.data?.("a");
    });
    expect(socket.sent.map(frame => frame.type)).toEqual(["subscribe"]);
    await act(async () => xterm.painting?.());
    expect(socket.sent.map(frame => frame.type)).toEqual(["subscribe", "ack", "acquire"]);
    await act(async () => socket.frame("writer_state", { epoch: 2, occupied: false }));
    expect(socket.sent.at(-1)).toMatchObject({ type: "input", epoch: 2, seq: 1, text: "a" });
  } finally {
    xterm.pause = false;
    xterm.painting = undefined;
  }
});

it("shows the Runner disconnect in chat even while detail reads still work", async () => {
  localStorage.setItem("terminal-conversation-view", "chat");
  await mount();
  const socket = Socket.all[0]!;
  await act(async () => { socket.open(); socket.close(); });
  expect(host.querySelector("header")?.textContent).toContain(t("terminalOffline"));
});

it("reconnects after a gap with a new snapshot and acknowledges it only after the last part", async () => {
  await mount();
  const socket = Socket.all[0]!;
  await act(async () => { socket.open(); socket.snapshot(1); socket.frame("gap", { seq: 7 });
    socket.frame("snapshot", { seq: 7, part: 0, parts: 2, bytes: [120, 0, 30, 0] }); socket.close(); });
  expect(socket.sent.map(item => item.seq).filter(Boolean)).toEqual([1]);
  await act(async () => vi.advanceTimersByTimeAsync(250));
  const replacement = Socket.all[1]!;
  await act(async () => { replacement.open(); replacement.snapshot(9); });
  expect(replacement.sent).toEqual([
    { type: "subscribe", generation: 1, after: null }, { type: "ack", generation: 1, seq: 9 },
  ]);
  await act(async () => { replacement.frame("writer_state", { epoch: 3 }); replacement.frame("output", { seq: 10, bytes: [120] }); });
  expect(replacement.sent.at(-1)).toEqual({ type: "ack", generation: 1, seq: 10 });
  expect(replacement.sent.some(frame => frame.type === "input")).toBe(false);
});
