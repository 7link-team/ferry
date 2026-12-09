import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { RequirementTests } from "./RequirementTests";
import { defectDraft, progressOf, type TestCase, type TestPlan } from "./testing-api";
import { TestingView } from "./TestingView";
import type { WorkItem } from "./types";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  history.replaceState(null, "", "/");
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); document.body.innerHTML = ""; vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const testCase = (values: Partial<TestCase> = {}): TestCase => ({
  id: "c1", title: "错误密码提示", module: "登录", preconditions: "已有账号", steps: [{ step: "输入错误密码", expected: "提示密码错误" }],
  priority: "high", requirement_id: "7", requirement: { id: "7", number: 3, title: "账号登录", status: "todo" }, tags: ["smoke"], latest: null,
  created_at: 1, updated_at: 1, ...values,
});
const plan: TestPlan = {
  id: "p1", name: "回归测试", iteration_id: "11", milestone_id: "0", created_at: 1, updated_at: 1,
  progress: { total: 2, passed: 1, failed: 0, blocked: 0, skipped: 0, untested: 1, executed: 1, percent: 50, pass_rate: 100 },
};
const all = new Set(["collaboration.read", "collaboration.create", "collaboration.update", "collaboration.delete", "conversations.run"]);
const click = async (element: Element | null) => { await act(async () => { (element as HTMLElement).click(); }); await act(async () => {}); };
const type = async (element: Element | null, value: string) => {
  const input = element as HTMLInputElement | HTMLTextAreaElement;
  const setter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")!.set!;
  await act(async () => { setter.call(input, value); input.dispatchEvent(new Event("input", { bubbles: true })); });
};

it("counts progress and drafts a defect from a failed case", () => {
  expect(progressOf([testCase(), testCase({ latest: { result: "failed" } as TestCase["latest"] }), testCase({ latest: { result: "passed" } as TestCase["latest"] })]))
    .toMatchObject({ total: 3, failed: 1, passed: 1, untested: 1, executed: 2, percent: 66, pass_rate: 50 });
  const defect = defectDraft(testCase(), plan, "没有任何提示", key => key);
  expect(defect).toMatchObject({ kind: "defect", title: "错误密码提示", priority: "high", parent_id: "7", iteration_id: "11" });
  expect(defect.description).toContain("1. 输入错误密码 → 提示密码错误");
  expect(defect.description).toContain("没有任何提示");
  expect(defect.description).toContain("#3 账号登录");
  expect(defectDraft(testCase({ requirement_id: "0", requirement: null }), { name: "x", iteration_id: "0" }, "", key => key)).not.toHaveProperty("parent_id");
});

it("lists the library and saves a new case with its steps", async () => {
  const fetch = vi.fn(async (url: string, init?: RequestInit) => {
    if (url.includes("/test-cases") && init?.method === "POST") return json(testCase({ id: "c2" }), 201);
    if (url.includes("/test-cases")) return json({ items: [testCase()], total: 1, modules: [{ name: "登录", count: 1 }] });
    if (url.includes("/test-plans")) return json({ items: [plan] });
    return json({ items: [{ id: "7", number: 3, title: "账号登录", kind: "requirement" }], total: 1 });
  });
  vi.stubGlobal("fetch", fetch);
  await act(async () => root.render(<TestingView workspace="1" permissions={all} iterations={[]} milestones={[]} openItem={() => {}} />));
  await act(async () => {});
  const row = host.querySelector("[data-case-row='c1']")!;
  expect(row.textContent).toContain("错误密码提示");
  expect(row.textContent).toContain("未执行");
  expect(row.textContent).toContain("#3 账号登录");

  await click(host.querySelector("[data-new-case]"));
  const editor = document.body.querySelector("[data-case-editor]")!;
  // The title is required, with a counter against the server's limit.
  expect(editor.querySelector("[data-form-field='case-title'] [data-required]")).not.toBeNull();
  expect(editor.querySelector<HTMLButtonElement>("[data-case-save]")!.disabled).toBe(true);
  await type(editor.querySelector("#case-title"), "锁定账号");
  await type(editor.querySelector("#case-step-0"), "连续输错 5 次");
  await type(editor.querySelector("#case-expected-0"), "账号被锁定");
  expect(editor.querySelector("[data-form-field='case-title'] [data-char-count]")!.textContent).toBe("4/200");
  await click(editor.querySelector("[data-case-save]"));
  const sent = fetch.mock.calls.find(([url, init]) => String(url).endsWith("/test-cases") && init?.method === "POST")!;
  expect(JSON.parse(String(sent[1]!.body))).toMatchObject({ title: "锁定账号", steps: [{ step: "连续输错 5 次", expected: "账号被锁定" }], priority: "medium" });
});

it("records a failure and raises a linked defect", async () => {
  history.replaceState(null, "", "/?tab=plans&plan=p1");
  const fetch = vi.fn(async (url: string, init?: RequestInit) => {
    if (url.endsWith("/test-plans/p1/results") && init?.method === "POST") return json({ id: "r1", result: "failed" }, 201);
    if (url.includes("/results/r1")) return json({ id: "r1", defect_id: "90" });
    if (url.endsWith("/work-items") && init?.method === "POST") return json({ id: "90", number: 12, kind: "defect" }, 201);
    if (url.endsWith("/test-plans/p1")) return json({ ...plan, cases: [testCase()] });
    if (url.includes("/test-cases")) return json({ items: [testCase()], total: 1, modules: [] });
    if (url.includes("/test-plans")) return json({ items: [plan] });
    return json({ items: [], total: 0 });
  });
  vi.stubGlobal("fetch", fetch);
  await act(async () => root.render(<TestingView workspace="1" permissions={all} iterations={[{ id: "11", name: "S1" } as never]} milestones={[]} openItem={() => {}} />));
  await act(async () => {});
  expect(host.querySelector("[data-test-plan='p1']")!.textContent).toContain("回归测试");
  await click(host.querySelector("[data-plan-case='c1'] [data-run='failed']"));
  const dialog = document.body.querySelector("[data-result-dialog]")!;
  expect(dialog.querySelector("[data-raise-defect] input[type='checkbox']")).toHaveProperty("checked", true);
  await type(dialog.querySelector("#result-note"), "没有任何提示");
  await click(dialog.querySelector("[data-result-save]"));
  const recorded = fetch.mock.calls.find(([url, init]) => String(url).endsWith("/results") && init?.method === "POST")!;
  expect(JSON.parse(String(recorded[1]!.body))).toEqual({ case_id: "c1", result: "failed", note: "没有任何提示" });
  const created = fetch.mock.calls.find(([url, init]) => String(url).endsWith("/work-items") && init?.method === "POST")!;
  expect(JSON.parse(String(created[1]!.body))).toMatchObject({ kind: "defect", parent_id: "7", iteration_id: "11", title: "错误密码提示" });
  const linked = fetch.mock.calls.find(([url]) => String(url).includes("/results/r1"))!;
  expect(JSON.parse(String(linked[1]!.body))).toEqual({ defect_id: "90" });
});

it("shows a requirement's coverage and drafts cases from it", async () => {
  const fetch = vi.fn(async (url: string, init?: RequestInit) => {
    if (url.includes("/test-case-draft")) return json({ items: [
      { title: "导出 CSV", module: "导出", preconditions: "", steps: [{ step: "按场景操作", expected: "导出 CSV" }], priority: "medium", requirement_id: "7", tags: [] },
      { title: "导出 PDF", module: "导出", preconditions: "", steps: [{ step: "按场景操作", expected: "导出 PDF" }], priority: "medium", requirement_id: "7", tags: [] },
    ] });
    if (url.includes("/test-cases") && init?.method === "POST") return json(testCase(), 201);
    if (url.includes("/test-cases")) return json({ items: [testCase({ latest: { result: "failed", plan_name: "回归测试", defect_id: "90" } as TestCase["latest"] })], total: 1, modules: [] });
    return json({ items: [] });
  });
  vi.stubGlobal("fetch", fetch);
  const item = { id: "7", kind: "requirement", title: "导出" } as WorkItem;
  await act(async () => root.render(<RequirementTests workspace="1" item={item} permissions={all} openItem={() => {}} />));
  await act(async () => {});
  const section = host.querySelector("[data-requirement-tests]")!;
  expect(section.textContent).toContain("失败");
  expect(section.textContent).toContain("回归测试");
  expect(String(fetch.mock.calls[0]![0])).toContain("requirement_id=7");
  await click(section.querySelector("[data-draft-cases]"));
  const boxes = section.querySelectorAll<HTMLInputElement>("[data-case-drafts] input[type='checkbox']");
  expect(boxes).toHaveLength(2);
  await click(boxes[1]!);
  await click(section.querySelector("[data-save-drafts]"));
  const saved = fetch.mock.calls.filter(([url, init]) => String(url).endsWith("/test-cases") && init?.method === "POST");
  expect(saved).toHaveLength(1);
  expect(JSON.parse(String(saved[0]![1]!.body)).title).toBe("导出 CSV");
});
