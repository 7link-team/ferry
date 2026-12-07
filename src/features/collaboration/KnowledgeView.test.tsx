import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { KnowledgeView } from "./KnowledgeView";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const tree = [
  { id: "1", parent_id: "0", kind: "folder", title: "测试空间", updated_at: 1, updated_by: "1" },
  { id: "2", parent_id: "1", kind: "doc", title: "验收指南", updated_at: 1, updated_by: "1" },
];
const guide = { ...tree[1], body: "运行 **冒烟** 用例", created_at: 1, created_by: "1", path: [{ id: "1", title: "测试空间" }], children: [], referenced_by: [{ id: "30", number: 12, kind: "task", title: "上线", status: "todo" }] };

it("shows the tree, a document, where it is used, and searches", async () => {
  const fetch = vi.fn(async (url: string) => {
    if (url.includes("?q=")) return json({ items: [{ ...tree[1], snippet: "运行 冒烟 用例" }] });
    if (url.endsWith("/knowledge-docs")) return json({ items: tree });
    if (url.endsWith("/knowledge-docs/2")) return json(guide);
    return json({}, 404);
  });
  vi.stubGlobal("fetch", fetch);
  const select = vi.fn();
  await act(async () => root.render(<KnowledgeView workspace="1" permissions={new Set(["collaboration.read", "collaboration.create", "collaboration.update"])} selected="2" select={select} docHref={id => `/kb/${id}`} itemHref={id => `/items/${id}`} />));
  await act(async () => {});
  expect(host.querySelector('[data-node="1"]')?.textContent).toBe("测试空间");
  expect(host.querySelector('[data-node="2"]')?.getAttribute("aria-current")).toBe("page");
  expect(host.querySelector("article strong")?.textContent).toBe("冒烟");
  expect(host.querySelector('a[href="/items/30"]')?.textContent).toContain("#12 上线");
  expect(host.textContent).toContain("智能体可通过平台工具检索和读取这些文档");

  const search = host.querySelector<HTMLInputElement>('input[aria-label="搜索文档"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(search, "冒烟");
    search.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 300)); });
  expect(fetch).toHaveBeenCalledWith(expect.stringContaining("/knowledge-docs?q=%E5%86%92%E7%83%9F"), expect.anything());
  expect(host.textContent).toContain("运行 冒烟 用例");
});
