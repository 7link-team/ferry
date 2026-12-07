import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { fileMarkdown, docIdOf } from "./knowledge-api";
import RichTextEditor from "./RichTextEditor";
import { RichText } from "./RichText";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  // jsdom has no layout; ProseMirror measures to scroll the selection into view.
  const rects = () => Object.assign([] as DOMRect[], { item: () => null }) as unknown as DOMRectList;
  for (const proto of [Range.prototype, Element.prototype, Text.prototype] as unknown as { getClientRects?: () => DOMRectList; getBoundingClientRect?: () => DOMRect }[]) {
    proto.getClientRects ??= rects;
    proto.getBoundingClientRect ??= () => new DOMRect();
  }
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const file = (id: string) => `/api/workspaces/1/collaboration-files/${id}`;

it("puts uploads into Markdown by type and reads doc links", () => {
  expect(fileMarkdown({ name: "shot.png", mime: "image/png", url: file("3") })).toBe(`![shot.png](${file("3")})`);
  expect(fileMarkdown({ name: "demo.mp4", mime: "video/mp4", url: file("4") })).toBe(`[demo.mp4](${file("4")})`);
  expect(fileMarkdown({ name: "plan[v2].xlsx", mime: "application/octet-stream", url: file("5") })).toBe(`[planv2.xlsx](${file("5")})`);
  expect(docIdOf("doc:42")).toBe("42");
  expect(docIdOf("doc:42x")).toBeNull();
});

it("shows images, playable videos, attachments and document links", async () => {
  const text = `# 验收\n\n![截图](${file("3")})\n\n[demo.mp4](${file("4")})\n\n[report.pdf](${file("5")})\n\n见 [验收指南](doc:9)\n\n[bad](javascript:alert(1))`;
  await act(async () => root.render(<RichText docHref={id => `/kb?doc=${id}`}>{text}</RichText>));
  expect(host.querySelector("h1")?.textContent).toBe("验收");
  expect(host.querySelector("img")?.getAttribute("src")).toBe(file("3"));
  expect(host.querySelector("video")?.getAttribute("src")).toBe(file("4"));
  const attachment = host.querySelector<HTMLAnchorElement>("[data-file-link]")!;
  expect(attachment.getAttribute("href")).toBe(`${file("5")}?download=true`);
  expect(host.querySelector('[data-doc-link="9"]')?.getAttribute("href")).toBe("/kb?doc=9");
  expect([...host.querySelectorAll("a")].some(a => a.getAttribute("href")?.startsWith("javascript"))).toBe(false);
});

it("edits rich text as Markdown, switches to the source and uploads files", async () => {
  const changes: string[] = [];
  let value = "**粗体** 文本";
  const fetch = vi.fn(async () => new Response(JSON.stringify({ file_id: "8", name: "a.png", mime: "image/png", size: 3, url: file("8") }), { status: 201, headers: { "content-type": "application/json" } }));
  vi.stubGlobal("fetch", fetch);
  const render = () => root.render(<RichTextEditor workspace="1" label="描述" value={value} onChange={next => { value = next; changes.push(next); render(); }} />);
  await act(async () => render());
  expect(host.querySelector(".tiptap strong")?.textContent).toBe("粗体");
  expect(host.querySelector('[role="toolbar"]')?.getAttribute("aria-label")).toBe("格式");

  const input = host.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(input, "files", { configurable: true, value: [new File(["png"], "a.png", { type: "image/png" })] });
  await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
  await act(async () => {});
  expect(fetch).toHaveBeenCalledWith("/api/workspaces/1/collaboration-files", expect.objectContaining({ method: "POST" }));
  expect(value).toContain(`![a.png](${file("8")})`);
  expect(value).toContain("**粗体**");

  const tabs = [...host.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
  await act(async () => tabs.find(t => t.textContent === "Markdown")!.click());
  const source = host.querySelector<HTMLTextAreaElement>("textarea")!;
  expect(source.value).toBe(value);
  expect(changes.length).toBeGreaterThan(0);
});
