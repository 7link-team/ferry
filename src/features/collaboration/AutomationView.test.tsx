import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { AutomationView } from "./AutomationView";
import type { Rule, RuleRun } from "./automation-api";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  history.replaceState({}, "", "/?view=automation");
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

async function render(permissions: string[], logFails = false, runs?: (url: string) => Response | Promise<Response>) {
  const fetch = vi.fn(async (url: string, init?: RequestInit) => {
    if (url.includes("/work-item-rules-draft")) return json({
      name: "缺陷创建时如果是高优先级就交给 QA 处理", trigger: { type: "created" }, conditions: { kind: "defect", priority: "high" },
      actions: [{ type: "hand_to_agent", agent_id: "9", note: "" }],
      terms: [{ field: "trigger", value: "created", label: "", text: "创建时" }, { field: "action", value: "hand_to_agent", label: "QA", text: "交给 QA" }],
      remainder: "每天",
    });
    if (url.includes("/work-item-rule-runs")) return runs ? runs(url) : logFails ? json({ message: "log unavailable" }, 500) : json({ items: [run] });
    if (url.includes("/work-item-rules") && init?.method === "POST") return json({ ...rule, id: "6" }, 201);
    if (url.includes("/work-item-rules")) return json({ items: runs ? [rule, { ...rule, id: "6", name: "Other rule" }] : [rule] });
    return json({ items: [] });
  });
  vi.stubGlobal("fetch", fetch);
  await act(async () => root.render(<AutomationView workspace="1" permissions={new Set(permissions)} assignees={[{ kind: "agent", id: "9", name: "QA" }, { kind: "user", id: "1", name: "Alice" }]} iterations={[]} milestones={[]} itemHref={id => `/item/${id}`} />));
  await act(async () => {});
  return fetch;
}

async function tab(key: "rules" | "logs") {
  const trigger = host.querySelector<HTMLButtonElement>(`[data-automation-tab="${key}"]`)!;
  await act(async () => trigger.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0 })));
}

it("shows rules by default and only shows or requests history on its own tab", async () => {
  const fetch = await render(["collaboration.read"]);
  const card = host.querySelector("[data-rule='5']")!;
  expect(card.textContent).toContain("所有子项完成");
  expect(card.textContent).toContain("需求");
  expect(card.textContent).toContain("设置状态: 待验收");
  expect(card.textContent).toContain("以 Alice 的身份执行");
  // Readers cannot draft or edit.
  expect(host.querySelector("[data-rule-draft]")).toBeNull();
  expect(host.querySelector("[data-rule-log]")).toBeNull();
  expect(fetch.mock.calls.some(([url]) => url.includes("work-item-rule-runs"))).toBe(false);
  await tab("logs");
  expect(new URLSearchParams(location.search).get("automation_tab")).toBe("logs");
  expect(host.querySelector("[data-rule='5']")).toBeNull();
  const logged = host.querySelector("[data-run='failed']")!;
  expect(logged.textContent).toContain("失败");
  expect(logged.textContent).toContain("#12");
  expect(logged.textContent).toContain("连锁第 1 步");
  expect(logged.querySelector("a")!.getAttribute("href")).toBe("/item/77");
});

it("drafts a rule from a sentence, shows what it did not understand, and saves it", async () => {
  const fetch = await render(["collaboration.read", "collaboration.update"]);
  await act(async () => host.querySelector<HTMLButtonElement>("[data-open-rule-draft]")!.click());
  expect(host.querySelector("#rule-sentence"), "the composer does not expand inline").toBeNull();
  const panel = document.querySelector<HTMLElement>('[role="dialog"][data-rule-composer]')!;
  const input = panel.querySelector<HTMLInputElement>("#rule-sentence")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "缺陷创建时如果是高优先级就交给 QA 处理");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => panel.querySelector<HTMLButtonElement>("[data-rule-draft]")!.click());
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

it("opens and links a read-only rule even if its execution log is unavailable", async () => {
  const fetch = await render(["collaboration.read"], true);
  const name = host.querySelector<HTMLAnchorElement>("[data-rule='5'] a")!;
  expect(name.textContent).toBe(rule.name);
  expect(new URL(name.href).searchParams.get("rule")).toBe("5");
  await act(async () => name.click());
  expect(new URLSearchParams(location.search).get("rule")).toBe("5");
  expect(host.querySelector("[data-rule-detail]")!.textContent).toContain("设置状态: 待验收");
  expect(host.querySelector("[role='switch']")).toBeNull();
  await tab("logs");
  expect(fetch.mock.calls.some(([url]) => url.endsWith("work-item-rule-runs?rule_id=5"))).toBe(true);
  expect(host.querySelector("[data-rule-log] [role='alert']")).toBeTruthy();
  await tab("rules");
  expect(host.querySelector("[data-rule-detail]")).toBeTruthy();
  await act(async () => host.querySelector<HTMLAnchorElement>("[data-rule-back]")!.click());
  expect(host.querySelector("[data-rule='5']")).not.toBeNull();
});

it("ignores an older execution log response after opening another rule", async () => {
  let finishOld!: (response: Response) => void;
  const old = new Promise<Response>(resolve => { finishOld = resolve; });
  await render(["collaboration.read"], false, url => {
    if (url.endsWith("rule_id=5")) return old;
    if (url.endsWith("rule_id=6")) return json({ items: [{ ...run, id: "10", rule_id: "6", rule_name: "Current rule run" }] });
    return json({ items: [] });
  });
  await act(async () => host.querySelector<HTMLAnchorElement>("[data-rule='5'] a")!.click());
  await tab("logs");
  await tab("rules");
  await act(async () => host.querySelector<HTMLAnchorElement>("[data-rule-back]")!.click());
  await act(async () => host.querySelector<HTMLAnchorElement>("[data-rule='6'] a")!.click());
  await tab("logs");
  await act(async () => finishOld(json({ items: [{ ...run, rule_name: "Old rule run" }] })));
  expect(host.querySelector("[data-rule-log]")!.textContent).toContain("Current rule run");
  expect(host.querySelector("[data-rule-log]")!.textContent).not.toContain("Old rule run");
});

it("opens a linked history tab and can show all rules without losing the detail destination", async () => {
  history.replaceState({}, "", "/?view=automation&automation_tab=logs&rule=5");
  const fetch = await render(["collaboration.read"]);
  const log = host.querySelector<HTMLElement>("[data-rule-log]")!;
  expect(log).toBeTruthy();
  const picker = log.querySelector<HTMLSelectElement>("select")!;
  expect(picker.value).toBe("5");
  await act(async () => { picker.value = ""; picker.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(fetch.mock.calls.some(([url]) => url.endsWith("work-item-rule-runs"))).toBe(true);
  expect(new URLSearchParams(location.search).get("rule")).toBe("5");
  await tab("rules");
  expect(host.querySelector("[data-rule-detail]")).toBeTruthy();
  expect(host.querySelector('[role="tabpanel"]:not([hidden]) h2')!.textContent).toBe(rule.name);
});
