import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { LibraryView, size } from "./LibraryView";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const files = [
  { id: "3", source: "library", name: "手册.md", mime: "text/markdown", size: 2048, created_at: 1, owner_id: "1", owner_name: "张三", url: "/api/workspaces/1/collaboration-files/3", conversation_id: "0", index_state: "ready" },
  { id: "8", source: "conversation", name: "截图.png", mime: "image/png", size: 10, created_at: 1, owner_id: "1", url: "/api/workspaces/1/conversations/4/files/8", conversation_id: "4", conversation_title: "排查登录" },
];

it("sizes files", () => {
  expect(size(10)).toBe("10 B");
  expect(size(2048)).toBe("2.0 KB");
  expect(size(3 * 1024 * 1024)).toBe("3.0 MB");
});

it("lists every file with where it came from and filters by source", async () => {
  const fetch = vi.fn(async (url: string) => {
    if (url.includes("/files?")) return json({ items: url.includes("source=library") ? [files[0]] : files, total: 2, page: 1, page_size: 50 });
    return json({}, 404);
  });
  vi.stubGlobal("fetch", fetch);
  await act(async () => root.render(<LibraryView workspace="1" permissions={new Set(["collaboration.read", "collaboration.create"])} conversationHref={id => `/chat/${id}`} />));
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 250)); });
  const rows = host.querySelectorAll("[data-file]");
  expect(rows.length).toBe(2);
  expect(rows[0]!.textContent).toContain("文件库上传");
  expect(rows[0]!.textContent).toContain("2.0 KB");
  expect(rows[0]!.querySelector('[data-index-state="ready"]')?.textContent).toBe("可语义检索");
  expect(rows[1]!.querySelector('a[href="/chat/4"]')?.textContent).toBe("排查登录");
  // Without delete permission there is no delete button; conversation files are never deleted here.
  expect(host.querySelector('button[aria-label^="删除"]')).toBeNull();
  expect(host.querySelector("[data-library-input]")).not.toBeNull();

  const select = host.querySelector<HTMLSelectElement>('select[aria-label="来源"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!.call(select, "library");
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 250)); });
  expect(fetch).toHaveBeenLastCalledWith(expect.stringContaining("source=library"), expect.anything());
  expect(host.querySelectorAll("[data-file]").length).toBe(1);
});
