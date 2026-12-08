import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { AttentionCard, waitsForPerson } from "./AttentionCard";
import { ConversationWork, workItemHref } from "./ConversationWork";
import type { WorkItem } from "./types";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const item = (values: Partial<WorkItem> = {}): WorkItem => ({
  id: "11", number: 7, kind: "task", parent_id: "0", title: "修复登录", description: "", status: "in_progress", priority: "medium",
  severity: "", assignee_kind: "agent", assignee_id: "5", assignee: { kind: "agent", id: "5", name: "Builder", state: "enabled" },
  start_date: "", due_date: "", estimate_minutes: 0, blocked_reason: "", blocked: null, conversation_id: "40", conversation_state: "active",
  origin_conversation_id: "40", attention: "human", attention_note: "需要确认数据库迁移", attention_at: 5, attention_agent: { kind: "agent", id: "5", name: "Builder" },
  rank: "V", iteration_id: "0", milestone_id: "0", progress: null, overdue: false, created_at: 1, created_by: "1", updated_at: 1, closed_at: 0, ...values,
});
const all = new Set(["collaboration.read", "collaboration.update", "conversations.run"]);
const click = async (label: string) => {
  const button = [...host.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === label);
  expect(button, label).toBeTruthy();
  await act(async () => button!.click());
};
const type = async (element: HTMLInputElement | HTMLSelectElement, value: string) => {
  const proto = element instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  await act(async () => {
    Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(element, value);
    element.dispatchEvent(new Event(element instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
};

it("waits only while asked and unfinished", () => {
  expect(waitsForPerson(item())).toBe(true);
  expect(waitsForPerson(item({ attention: "" }))).toBe(false);
  expect(waitsForPerson(item({ status: "done" }))).toBe(false);
  expect(workItemHref("1", item())).toMatch(/\/workspaces\/1\/work-items\?view=tasks&item=11$/);
});

it("claims, assigns, goes to the conversation and sends back to the Agent", async () => {
  const bodies: [string, unknown][] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, init?: RequestInit) => {
    if (url.endsWith("/work-items-assignees")) return json({ items: [{ kind: "user", id: "2", name: "李四" }, { kind: "agent", id: "5", name: "Builder" }] });
    bodies.push([url.replace(/^.*\/work-items\//, ""), JSON.parse(String(init?.body ?? "null"))]);
    return json(item({ attention: "" }));
  }));
  const changed = vi.fn();
  await act(async () => root.render(<AttentionCard workspace="1" item={item()} me="1" permissions={all} conversationHref={id => `/c/${id}`} onChanged={changed} />));
  expect(host.textContent).toContain("Builder 需要人介入");
  expect(host.querySelector("[data-attention-note]")?.textContent).toBe("需要确认数据库迁移");
  expect(host.querySelector('a[href="/c/40"]')?.textContent).toBe("去处理");

  await click("认领");
  expect(bodies.at(-1)).toEqual(["11", { assignee_kind: "user", assignee_id: "1" }]);
  expect(changed).toHaveBeenCalledTimes(1);

  await click("指派");
  await act(async () => {});
  const select = host.querySelector<HTMLSelectElement>("#attention-assign-11")!;
  expect([...select.options].map(o => o.textContent)).toEqual(["选择成员", "李四"]);
  await type(select, "user:2");
  await click("确认");
  expect(bodies.at(-1)).toEqual(["11", { assignee_kind: "user", assignee_id: "2" }]);

  await click("交回 Agent");
  await type(host.querySelector<HTMLInputElement>('input[aria-label="告诉 Agent 接下来怎么做"]')!, "用方案 B");
  await click("发送");
  expect(bodies.at(-1)).toEqual(["11/execute", { note: "用方案 B" }]);

  await click("已处理");
  expect(bodies.at(-1)).toEqual(["11", { attention: "" }]);
});

it("rejects a review and hides actions from readers", async () => {
  await act(async () => root.render(<AttentionCard workspace="1" item={item({ status: "review" })} me="1" permissions={all} onChanged={() => {}} />));
  expect([...host.querySelectorAll("button")].map(b => b.textContent)).toEqual(["认领", "指派", "驳回", "已处理"]);
  await act(async () => root.render(<AttentionCard workspace="1" item={item()} me="1" permissions={new Set(["collaboration.read"])} onChanged={() => {}} />));
  expect(host.querySelectorAll("button").length).toBe(0);
  await act(async () => root.render(<AttentionCard workspace="1" item={item({ attention: "" })} me="1" permissions={all} onChanged={() => {}} />));
  expect(host.querySelector("[data-attention]")).toBeNull();
});

it("shows the conversation's work items and its requests above the composer", async () => {
  const fetch = vi.fn(async (url: string) => {
    if (url.includes("origin_conversation_id=40")) return json({ items: [item(), item({ id: "12", number: 8, title: "写文档", attention: "", status: "review" })], total: 2 });
    return json({}, 404);
  });
  vi.stubGlobal("fetch", fetch);
  await act(async () => root.render(<ConversationWork workspace="1" conversation="40" me="1" permissions={all} refreshKey="1" />));
  await act(async () => {});
  expect(host.querySelectorAll("[data-attention]").length).toBe(1);
  // In the conversation, "go to it" opens the work item rather than this conversation.
  expect(host.querySelector('[data-attention] a[href^="/c/"]')).toBeNull();
  expect([...host.querySelectorAll("[data-attention] button")].some(b => b.textContent === "去处理")).toBe(true);
  const toggle = host.querySelector<HTMLButtonElement>("[data-conversation-work-toggle]")!;
  expect(toggle.textContent).toContain("#7 修复登录");
  await act(async () => toggle.click());
  expect(host.querySelector('[data-conversation-item="12"]')?.getAttribute("href")).toMatch(/work-items\?view=tasks&item=12$/);
  expect(host.querySelector('[data-conversation-item="11"] [data-attention-badge]')).not.toBeNull();

  await act(async () => root.render(<ConversationWork workspace="1" conversation="40" me="1" permissions={new Set()} refreshKey="2" />));
  expect(fetch).toHaveBeenCalledTimes(1);
});
