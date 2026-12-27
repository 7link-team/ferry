import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ConversationMarkdown } from "../conversations/ConversationMarkdown";
import { RichText } from "../collaboration/RichText";
import { select, tap, extend, rangeProblem } from "./selection";

const TEXT = "😀 first[^1]\n\n- loose\n\n  more\n\n```mermaid\ngraph TD; A-->B\n```\n\n<b>raw</b>\n\n[^1]: Note\n";
let host: HTMLDivElement, root: Root;
beforeEach(() => { vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} })); Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true }); host = document.createElement("div"); root = createRoot(host); });
afterEach(async () => { await act(async () => root.unmount()); vi.unstubAllGlobals(); });
const marked = async (view: ReactNode) => {
  await act(async () => root.render(view));
  return [...host.querySelectorAll("[data-source-start]")].map(item => `${item.tagName}:${item.getAttribute("data-source-start")}-${item.getAttribute("data-source-end")}`);
};

it("marks the same blocks in documents and conversation files, without the generated footnotes", async () => {
  expect(await marked(<ConversationMarkdown sourceLines>{TEXT}</ConversationMarkdown>)).toEqual(["P:1-1", "LI:3-5", "DIV:7-9", "P:11-11"]);
  expect(await marked(<RichText sourceLines>{TEXT}</RichText>)).toEqual(["P:1-1", "LI:3-5", "PRE:7-9", "P:11-11"]);
});

it("adds nothing unless asked", async () => {
  expect(await marked(<ConversationMarkdown>{TEXT}</ConversationMarkdown>)).toEqual([]);
  expect(await marked(<RichText>{TEXT}</RichText>)).toEqual([]);
});

it("extends either way, taps start then end, and limits the quote", () => {
  const block = (start: number, end = start) => ({ start, end });
  expect(extend(block(5, 7), block(1))).toMatchObject({ start: 1, end: 7 });
  const second = tap(tap(null, block(5)), block(2));
  expect(second).toMatchObject({ start: 2, end: 5 });
  expect(tap(second, block(9))).toEqual(select(block(9)));
  expect(rangeProblem(["x".repeat(8192)], block(1))).toBe("");
  expect(rangeProblem(["é".repeat(4097)], block(1))).toBe("tooLong");
  expect(rangeProblem(["", " "], block(1, 2))).toBe("emptyLines");
});
