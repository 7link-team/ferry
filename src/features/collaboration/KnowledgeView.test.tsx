import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { KnowledgeView } from "./KnowledgeView";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal("matchMedia", (query: string) => ({ matches: false, media: query, addEventListener() {}, removeEventListener() {} }));
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const tree = [
  { id: "1", parent_id: "0", kind: "folder", title: "测试空间", updated_at: 1, updated_by: "1" },
  { id: "2", parent_id: "1", kind: "doc", title: "验收指南", updated_at: 1, updated_by: "1" },
];
const guide = { ...tree[1], body: "运行 **冒烟** 用例", created_at: 1, created_by: "1", path: [{ id: "1", title: "测试空间" }], children: [], referenced_by: [{ id: "30", number: 12, kind: "task", title: "上线", status: "todo" }] };
const render = (selected: string, permissions: string[], select = vi.fn(), openReview?: (id: string) => void) =>
  act(async () => root.render(<KnowledgeView workspace="1" permissions={new Set(permissions)} selected={selected} select={select} docHref={id => `/kb/${id}`} itemHref={id => `/items/${id}`} openReview={openReview} />));
const type = async (input: HTMLInputElement, value: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
});

const reviewButton = () => [...document.querySelectorAll<HTMLButtonElement>("[data-doc-dialog] button")]
  .find(button => button.textContent === "Review result");
const reviewPath = "/api/workspaces/1/result-reviews";
const listPath = `${reviewPath}?subject_kind=knowledge_doc&subject_id=2`;
const reader = ["collaboration.read"];
const editor = [...reader, "collaboration.update"];
function reviewFetch(list: () => Response, create = () => json({ id: "8" }, 201)) {
  const fetch = vi.fn(async (url: string, init?: RequestInit) => {
    if (url.startsWith(listPath)) return list();
    if (url === reviewPath && init?.method === "POST") return create();
    if (url.endsWith("/knowledge-docs?drafts=true")) return json({ items: [] });
    if (url.endsWith("/knowledge-docs")) return json({ items: tree });
    if (url.endsWith("/knowledge-docs/2")) return json(guide);
    if (url.endsWith("/knowledge-docs/2/versions")) return json({ items: [] });
    return json({}, 404);
  });
  vi.stubGlobal("fetch", fetch);
  return fetch;
}

it("places permitted document actions beside its title and toggles history", async () => {
  const fetch = reviewFetch(() => json({ items: [] }));
  await render("2", reader);
  const title = document.querySelector('[data-doc-dialog] h2')!;
  const titleRow = title.parentElement!;
  expect(title.textContent).toBe(guide.title);
  expect(titleRow.querySelector('[data-row-action="copy-link"]')).not.toBeNull();
  expect(titleRow.querySelector('[data-row-action="edit"]')).toBeNull();

  const history = titleRow.querySelector<HTMLButtonElement>('[data-row-action="history"]')!;
  expect(history.getAttribute("aria-pressed")).toBe("false");
  await act(async () => history.click());
  expect(fetch).toHaveBeenCalledWith("/api/workspaces/1/knowledge-docs/2/versions", expect.anything());
  expect(history.getAttribute("aria-pressed")).toBe("true");
  await act(async () => history.click());
  expect(history.getAttribute("aria-pressed")).toBe("false");

  await render("2", editor);
  expect(titleRow.querySelector('[data-row-action="edit"]')).not.toBeNull();
});

it("opens a live document review for a reader and checks only once across rerenders", async () => {
  await i18n.changeLanguage("en-US");
  const fetch = reviewFetch(() => json({ items: [{ id: "7", state: "open" }] }));
  const openReview = vi.fn();
  await render("2", reader, vi.fn(), openReview);
  await render("2", reader, vi.fn(), openReview);
  await act(async () => reviewButton()!.click());
  expect(openReview).toHaveBeenCalledExactlyOnceWith("7");
  expect(fetch.mock.calls.filter(([url]) => url.startsWith(reviewPath)).map(([url]) => url)).toEqual([listPath]);
});

it("can find a reopened review on a later page", async () => {
  await i18n.changeLanguage("en-US");
  let page = 0;
  const fetch = reviewFetch(() => json({
    items: ++page === 1 ? [{ id: "9", state: "accepted" }] : [{ id: "7", state: "open" }], total: 2, page_size: 1,
  }));
  const openReview = vi.fn();
  await render("2", reader, vi.fn(), openReview);
  await act(async () => reviewButton()!.click());
  expect(openReview).toHaveBeenCalledExactlyOnceWith("7");
  expect(fetch).toHaveBeenCalledWith(`${listPath}&page=2`, expect.anything());
});

it("creates a review for the open document when the editor clicks", async () => {
  await i18n.changeLanguage("en-US");
  const fetch = reviewFetch(() => json({ items: [] }));
  const openReview = vi.fn();
  await render("2", editor, vi.fn(), openReview);
  expect(fetch.mock.calls.some(([url]) => url === reviewPath)).toBe(false);
  await act(async () => reviewButton()!.click());
  expect(openReview).toHaveBeenCalledExactlyOnceWith("8");
  expect(fetch).toHaveBeenCalledWith(reviewPath, expect.objectContaining({
    method: "POST", body: JSON.stringify({ subject_kind: "knowledge_doc", subject_id: "2" }),
  }));
});

it.each([
  { name: "a reader with no live review", permissions: reader, status: 200 },
  { name: "an older server", permissions: editor, status: 404 },
])("hides the review entry for $name", async ({ permissions, status }) => {
  await i18n.changeLanguage("en-US");
  const fetch = reviewFetch(() => json({ items: [{ id: "9", state: "accepted" }] }, status));
  const openReview = vi.fn();
  await render("2", permissions, vi.fn(), openReview);
  expect(reviewButton()).toBeUndefined();
  expect(document.querySelector("[data-doc-dialog] [role=alert]")).toBeNull();
  expect(fetch).toHaveBeenCalledWith(listPath, expect.anything());
  expect(openReview).not.toHaveBeenCalled();
});

it.each([
  { selected: "1", permissions: editor },
  { selected: "2", permissions: ["collaboration.update"] },
])("skips the lookup for a folder or without read permission", async ({ selected, permissions }) => {
  await i18n.changeLanguage("en-US");
  const fetch = reviewFetch(() => json({ items: [] }));
  await render(selected, permissions, vi.fn(), vi.fn());
  expect(reviewButton()).toBeUndefined();
  expect(fetch.mock.calls.some(([url]) => url.startsWith(reviewPath))).toBe(false);
});

it.each(["lookup", "create"] as const)("shows the document review %s failure", async step => {
  await i18n.changeLanguage("en-US");
  const failure = () => json({ error: "Review service interrupted" }, 500);
  reviewFetch(step === "lookup" ? failure : () => json({ items: [] }), failure);
  const openReview = vi.fn();
  await render("2", editor, vi.fn(), openReview);
  if (step === "create") await act(async () => reviewButton()!.click());
  expect(document.querySelector("[data-doc-dialog] [role=alert]")?.textContent).toContain("Review service interrupted");
  expect(openReview).not.toHaveBeenCalled();
  if (step === "create") expect(reviewButton()?.disabled).toBe(false);
});

it("hides the entry if the server answers 404 when creating the review", async () => {
  await i18n.changeLanguage("en-US");
  reviewFetch(() => json({ items: [] }), () => json({}, 404));
  const openReview = vi.fn();
  await render("2", editor, vi.fn(), openReview);
  await act(async () => reviewButton()!.click());
  expect(reviewButton()).toBeUndefined();
  expect(openReview).not.toHaveBeenCalled();
});

it("browses folders like the file library, opens a document over them, and searches", async () => {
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
  await render("2", ["collaboration.read", "collaboration.create", "collaboration.update"]);
  await act(async () => {});
  // The document's folder is listed, with the folder in the path.
  expect(host.querySelector('[data-file-id="2"]')?.textContent).toContain("验收指南");
  expect(host.querySelector('nav[aria-label="当前位置"]')?.textContent).toContain("测试空间");
  expect(host.textContent).toContain("智能体可通过平台工具检索和读取这些文档");
  // The document opens over the folder.
  const dialog = document.querySelector("[data-doc-dialog]")!;
  expect(dialog.querySelector("article strong")?.textContent).toBe("冒烟");
  expect(dialog.querySelector('a[href="/items/30"]')?.textContent).toContain("#12 上线");

  await type(host.querySelector<HTMLInputElement>('input[aria-label="搜索文档和文件"]')!, "冒烟");
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 300)); });
  expect(fetch).toHaveBeenCalledWith(expect.stringContaining("/knowledge-search?limit=20&q=%E5%86%92%E7%83%9F"), expect.anything());
  expect(host.querySelector("[data-search-mode]")?.textContent).toContain("按含义和关键词匹配");
  // Results are listed as they came, documents and files, without filtering by name.
  expect(host.querySelector('[data-file-id="2"]')).not.toBeNull();
  expect(host.querySelector('[data-file-id="file:9"]')?.textContent).toContain("smoke.md");
});

it("lists drafts from accepted work as a root and publishes one", async () => {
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
  await render("5", ["collaboration.read", "collaboration.update"]);
  await act(async () => {});
  const drafts = host.querySelector<HTMLButtonElement>('[data-root-id="drafts"]')!;
  expect(drafts.textContent).toContain("待确认 (1)");
  await act(async () => drafts.click());
  expect(host.querySelector('[data-file-id="5"]')?.textContent).toContain("登录修复");
  const dialog = document.querySelector("[data-doc-dialog]")!;
  expect(dialog.querySelector('[data-draft] a[href="/items/30"]')).not.toBeNull();
  const publish = [...dialog.querySelectorAll<HTMLButtonElement>("[data-draft] button")].find(b => b.textContent === "发布")!;
  await act(async () => publish.click());
  await act(async () => {});
  expect(document.querySelector("[data-draft]")).toBeNull();
  expect(host.querySelector('[data-root-id="drafts"]')?.textContent).not.toContain("(1)");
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
  await render("", ["collaboration.read"]);
  await act(async () => {});
  await act(async () => host.querySelector<HTMLButtonElement>("[data-settings-toggle]")!.click());
  await act(async () => {});
  expect(document.querySelector("[data-search-enabled]")?.textContent).toBe("语义检索未开启，当前按关键词检索。");
  const select = document.querySelector<HTMLSelectElement>("#kb-provider")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!.call(select, "7");
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await type(document.querySelector<HTMLInputElement>("#kb-model")!, " bge-m3 ");
  const save = [...document.querySelectorAll<HTMLButtonElement>("[data-search-settings] button")].find(b => b.textContent === "保存")!;
  await act(async () => save.click());
  expect(saved).toEqual([{ provider_id: "7", model: "bge-m3" }]);
  expect(document.querySelector("[data-search-enabled]")?.textContent).toBe("语义检索已开启。");
  expect(document.querySelector("[data-index-stats]")?.textContent).toContain("已索引3");
});
