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
    if (url.includes("/knowledge-search?")) return json({ mode: "hybrid", items: [
      { kind: "doc", id: "2", title: "验收指南", snippet: "运行 冒烟 用例", score: 1, matched: ["meaning", "words"] },
      { kind: "file", id: "9", title: "smoke.md", snippet: "冒烟清单", score: 0.8, matched: ["meaning"], url: "/api/workspaces/1/collaboration-files/9" },
    ] });
    if (url.endsWith("/knowledge-docs?drafts=true")) return json({ items: [] });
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

  const search = host.querySelector<HTMLInputElement>('input[aria-label="搜索文档和文件"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(search, "冒烟");
    search.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 300)); });
  expect(fetch).toHaveBeenCalledWith(expect.stringContaining("/knowledge-search?limit=20&q=%E5%86%92%E7%83%9F"), expect.anything());
  expect(host.querySelector("[data-search-mode]")?.textContent).toContain("按含义和关键词匹配");
  expect(host.textContent).toContain("运行 冒烟 用例");
  expect(host.querySelector('[data-hit="file"] a')?.getAttribute("href")).toBe("/api/workspaces/1/collaboration-files/9");
  expect(host.querySelectorAll('[data-hit="doc"] [data-matched]').length).toBe(2);
});

it("lists drafts from accepted work and publishes one", async () => {
  const draft = { id: "5", parent_id: "0", kind: "doc", title: "登录修复", updated_at: 1, updated_by: "1", status: "draft", source_item_id: "30" };
  let status = "draft";
  const fetch = vi.fn(async (url: string, init?: RequestInit) => {
    if (url.endsWith("/knowledge-docs?drafts=true")) return json({ items: status === "draft" ? [draft] : [] });
    if (url.endsWith("/knowledge-docs")) return json({ items: tree });
    if (url.endsWith("/knowledge-docs/5")) {
      if (init?.method === "PATCH") { expect(JSON.parse(String(init.body))).toEqual({ status: "published" }); status = "published"; }
      return json({ ...draft, status, body: "结论", created_at: 1, created_by: "1", path: [], children: [], referenced_by: [] });
    }
    return json({}, 404);
  });
  vi.stubGlobal("fetch", fetch);
  await act(async () => root.render(<KnowledgeView workspace="1" permissions={new Set(["collaboration.read", "collaboration.update"])} selected="5" select={vi.fn()} docHref={id => `/kb/${id}`} itemHref={id => `/items/${id}`} />));
  await act(async () => {});
  const toggle = host.querySelector<HTMLButtonElement>("[data-drafts-toggle]")!;
  expect(toggle.textContent).toContain("待确认1");
  await act(async () => toggle.click());
  expect(host.querySelector('[data-drafts] [data-node="5"]')?.textContent).toBe("登录修复");
  expect(host.querySelector('[data-draft] a[href="/items/30"]')).not.toBeNull();
  const publish = [...host.querySelectorAll<HTMLButtonElement>("[data-draft] button")].find(b => b.textContent === "发布")!;
  await act(async () => publish.click());
  await act(async () => {});
  expect(host.querySelector("[data-draft]")).toBeNull();
  expect(toggle.textContent).toBe("待确认");
});

it("sets up semantic search for managers", async () => {
  const saved: unknown[] = [];
  const settings = (enabled: boolean) => ({ enabled, provider_id: enabled ? "7" : "", model: enabled ? "bge-m3" : "", connections: [{ id: "7", name: "本地模型" }], can_manage: true, stats: { ready: 3, failed: 0, unsupported: 1, chunks: 9, last_error: null } });
  const fetch = vi.fn(async (url: string, init?: RequestInit) => {
    if (url.endsWith("/knowledge-settings")) {
      if (init?.method === "PUT") { saved.push(JSON.parse(String(init.body))); return json(settings(true)); }
      return json(settings(false));
    }
    if (url.endsWith("/knowledge-docs?drafts=true")) return json({ items: [] });
    if (url.endsWith("/knowledge-docs")) return json({ items: tree });
    return json({}, 404);
  });
  vi.stubGlobal("fetch", fetch);
  await act(async () => root.render(<KnowledgeView workspace="1" permissions={new Set(["collaboration.read"])} selected="" select={vi.fn()} docHref={id => `/kb/${id}`} itemHref={id => `/items/${id}`} />));
  await act(async () => {});
  await act(async () => host.querySelector<HTMLButtonElement>("[data-settings-toggle]")!.click());
  await act(async () => {});
  expect(host.querySelector("[data-search-enabled]")?.textContent).toBe("语义检索未开启，当前按关键词检索。");
  const select = host.querySelector<HTMLSelectElement>("#kb-provider")!;
  const model = host.querySelector<HTMLInputElement>("#kb-model")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!.call(select, "7");
    select.dispatchEvent(new Event("change", { bubbles: true }));
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(model, " bge-m3 ");
    model.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const save = [...host.querySelectorAll<HTMLButtonElement>("[data-search-settings] button")].find(b => b.textContent === "保存")!;
  await act(async () => save.click());
  expect(saved).toEqual([{ provider_id: "7", model: "bge-m3" }]);
  expect(host.querySelector("[data-search-enabled]")?.textContent).toBe("语义检索已开启。");
  expect(host.querySelector("[data-index-stats]")?.textContent).toContain("已索引3");
});
