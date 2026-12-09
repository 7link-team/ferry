import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { AutomationView } from "./AutomationView";
import type { Rule, RuleRun } from "./automation-api";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); document.body.innerHTML = ""; vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const rule: Rule = {
  id: "5", name: "子任务完成后待验收", enabled: true, trigger: { type: "children_done" }, conditions: { kind: "requirement" },
  actions: [{ type: "set_status", status: "review" }], source_text: "", runs_as: "1", runs_as_name: "Alice", updated_at: 1,
};
const run: RuleRun = {
  id: "9", rule_id: "5", rule_name: "QA", work_item_id: "77", work_item_number: 12, trigger: "created", depth: 1,
  result: "failed", error: "Agent 正在处理", detail: [], created_at: 1, runs_as_name: "Alice",
};

async function render(permissions: string[]) {
  const fetch = vi.fn(async (url: string, init?: RequestInit) => {
    if (url.includes("/work-item-rules-draft")) return json({
      name: "缺陷创建时如果是高优先级就交给 QA 处理", trigger: { type: "created" }, conditions: { kind: "defect", priority: "high" },
      actions: [{ type: "hand_to_agent", agent_id: "9", note: "" }],
      terms: [{ field: "trigger", value: "created", label: "", text: "创建时" }, { field: "action", value: "hand_to_agent", label: "QA", text: "交给 QA" }],
      remainder: "每天",
    });
    if (url.includes("/work-item-rule-runs")) return json({ items: [run] });
    if (url.includes("/work-item-rules") && init?.method === "POST") return json({ ...rule, id: "6" }, 201);
    if (url.includes("/work-item-rules")) return json({ items: [rule] });
    return json({ items: [] });
  });
  vi.stubGlobal("fetch", fetch);
  await act(async () => root.render(<AutomationView workspace="1" permissions={new Set(permissions)} assignees={[{ kind: "agent", id: "9", name: "QA" }, { kind: "user", id: "1", name: "Alice" }]} iterations={[]} milestones={[]} itemHref={id => `/item/${id}`} />));
  await act(async () => {});
  return fetch;
}

it("lists rules in plain words and their run log", async () => {
  await render(["collaboration.read"]);
  const card = host.querySelector("[data-rule='5']")!;
  expect(card.textContent).toContain("所有子项完成");
  expect(card.textContent).toContain("需求");
  expect(card.textContent).toContain("设置状态: 待验收");
  expect(card.textContent).toContain("以 Alice 的身份执行");
  // Readers cannot draft or edit.
  expect(host.querySelector("[data-rule-draft]")).toBeNull();
  const logged = host.querySelector("[data-run='failed']")!;
  expect(logged.textContent).toContain("失败");
  expect(logged.textContent).toContain("#12");
  expect(logged.textContent).toContain("连锁第 1 步");
  expect(logged.querySelector("a")!.getAttribute("href")).toBe("/item/77");
});

it("drafts a rule from a sentence, shows what it did not understand, and saves it", async () => {
  const fetch = await render(["collaboration.read", "collaboration.update"]);
  const input = host.querySelector<HTMLInputElement>("#rule-sentence")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "缺陷创建时如果是高优先级就交给 QA 处理");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => host.querySelector<HTMLButtonElement>("[data-rule-draft]")!.click());
  await act(async () => {});
  const editor = document.querySelector("[data-rule-editor]")!;
  expect(editor.querySelector("[data-draft-remainder]")!.textContent).toContain("每天");
  expect(editor.querySelector("[data-rule-action='hand_to_agent']")).not.toBeNull();
  expect(editor.querySelector<HTMLSelectElement>("#rule-action-0-agent")!.value).toBe("9");
  await act(async () => document.querySelector<HTMLButtonElement>("[data-rule-save]")!.click());
  await act(async () => {});
  const post = fetch.mock.calls.find(([url, init]) => String(url).endsWith("/work-item-rules") && init?.method === "POST")!;
  expect(JSON.parse(String(post[1]!.body))).toEqual({
    name: "缺陷创建时如果是高优先级就交给 QA 处理", enabled: true, trigger: { type: "created" },
    conditions: { kind: "defect", priority: "high" }, actions: [{ type: "hand_to_agent", agent_id: "9", note: "" }],
    source_text: "缺陷创建时如果是高优先级就交给 QA 处理",
  });
});
