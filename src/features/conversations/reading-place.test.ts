import { beforeEach, expect, it, vi } from "vitest";
import {
  followsScroll, forgetPlaces, readMark, readPlace, visibleMessages, READING_PLACE_KEY, READING_PLACE_LIMIT, savePlace,
  type ReadingScope,
} from "./reading-place";

const scope: ReadingScope = ["1", "45", "8"];
const place = { messageId: "999999999999999999", offset: -28.5, following: false };

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
});

it("scopes places by account, workspace and conversation and prefers this tab's place", () => {
  savePlace(scope, place);
  expect(readPlace(["2", "45", "8"])).toBeUndefined();
  expect(readPlace(["1", "46", "8"])).toBeUndefined();
  expect(readPlace(["1", "45", "9"])).toBeUndefined();
  const thisTab = sessionStorage.getItem(READING_PLACE_KEY)!;
  sessionStorage.clear();
  expect(readPlace(scope)).toEqual(place);
  const newer = { ...place, following: true, offset: -100 };
  savePlace(scope, newer);
  sessionStorage.setItem(READING_PLACE_KEY, thisTab);
  expect(readPlace(scope)).toEqual(place);
  sessionStorage.clear();
  expect(readPlace(scope)).toEqual(newer);
});

it("bounds storage and deletes just the requested conversation or account", () => {
  savePlace(scope, place);
  for (let n = 1; n <= READING_PLACE_LIMIT; n++) savePlace(["2", "45", String(n)], place);
  expect(readPlace(scope)).toBeUndefined();
  expect(JSON.parse(localStorage.getItem(READING_PLACE_KEY)!)).toHaveLength(READING_PLACE_LIMIT);
  expect(JSON.parse(sessionStorage.getItem(READING_PLACE_KEY)!)).toHaveLength(READING_PLACE_LIMIT);
  savePlace(scope, place);
  forgetPlaces(([account, workspace, id]) => account === "2" && workspace === "45" && id === "2");
  expect(readPlace(["2", "45", "2"])).toBeUndefined();
  expect(readPlace(["2", "45", "3"])).toEqual(place);
  forgetPlaces(([account]) => account === "2");
  expect(readPlace(scope)).toEqual(place);
  expect(readPlace(["2", "45", "3"])).toBeUndefined();
});

it("ignores invalid records, malformed JSON and inaccessible storage", () => {
  for (const store of [localStorage, sessionStorage]) {
    store.setItem(READING_PLACE_KEY, JSON.stringify([[scope, { ...place, offset: "100" }]]));
  }
  expect(readPlace(scope)).toBeUndefined();
  localStorage.setItem(READING_PLACE_KEY, "{");
  expect(readPlace(scope)).toBeUndefined();
  const blocked = vi.spyOn(window, "localStorage", "get").mockImplementation(() => { throw new Error("blocked"); });
  try {
    expect(readPlace(scope)).toBeUndefined();
    expect(() => savePlace(scope, place)).not.toThrow();
    expect(() => forgetPlaces(() => true)).not.toThrow();
  } finally {
    blocked.mockRestore();
  }
});

it("pauses on any upward movement and resumes only when moving down to within one pixel", () => {
  expect(followsScroll(100, 99.5, 0.5, true)).toBe(false);
  expect(followsScroll(100, 100, 0, false)).toBe(false);
  expect(followsScroll(100, 101, 1.01, false)).toBe(false);
  expect(followsScroll(100, 101, 1, false)).toBe(true);
  expect(followsScroll(100, 101, 0, false)).toBe(true);
});

it("marks only unread rows intersecting the open panel's viewport", () => {
  const panel = document.createElement("section");
  const geometry = (top: number, bottom: number) => ({ top, bottom, left: 0, right: 100 }) as DOMRect;
  vi.spyOn(panel, "getBoundingClientRect").mockReturnValue(geometry(20, 100));
  for (const [id, top, bottom] of [["offscreen", -10, 20], ["visible", 64, 120], ["already-read", 30, 60]] as const) {
    const row = panel.appendChild(document.createElement("article"));
    row.dataset.messageId = id;
    vi.spyOn(row, "getBoundingClientRect").mockReturnValue(geometry(top, bottom));
  }
  const thread = document.createElement("section");
  vi.spyOn(thread, "getBoundingClientRect").mockReturnValue(geometry(20, 100));
  const reply = thread.appendChild(document.createElement("article"));
  reply.dataset.messageId = "reply";
  vi.spyOn(reply, "getBoundingClientRect").mockReturnValue(geometry(40, 70));
  const unread = new Set(["offscreen", "visible", "reply"]);
  expect(visibleMessages(panel, unread)).toEqual(["visible"]);
  expect(visibleMessages(thread, unread)).toEqual(["reply"]);
});

it("moves the mark to the newest visible message, and a thread never past an unread message outside it", () => {
  expect(readMark(["9", "10", "2"], [])).toBe("10");
  expect(readMark([], [])).toBeUndefined();
  expect(readMark(["12", "8"], ["11", "20"])).toBe("8");
  expect(readMark(["12"], ["11"])).toBeUndefined();
});
