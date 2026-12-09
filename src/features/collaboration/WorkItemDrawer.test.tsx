import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { nav } from "../../app/nav";
import { i18n } from "../../shared/i18n/i18n";
import { canExecute, childKinds, WorkItemDrawer } from "./WorkItemDrawer";
import { switchKind, blankDraft, changes, input } from "./WorkItemForm";
import type { WorkItem } from "./types";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const item = (values: Partial<WorkItem> = {}): WorkItem => ({
  id: "11", number: 7, kind: "task", parent_id: "0", title: "Write docs", description: "", status: "todo", priority: "medium",
  severity: "", assignee_kind: "agent", assignee_id: "5", assignee: { kind: "agent", id: "5", name: "Builder", state: "enabled" },
  start_date: "", due_date: "", estimate_minutes: 0, blocked_reason: "", blocked: null, conversation_id: "0", conversation_state: null,
  rank: "V", iteration_id: "0", milestone_id: "0", progress: null, overdue: false, created_at: 1, created_by: "1", updated_at: 1, closed_at: 0, ...values,
});
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const all = new Set(["collaboration.read", "collaboration.create", "collaboration.update", "collaboration.delete", "conversations.read", "conversations.run", "conversations.create"]);

async function renderDrawer(current: WorkItem, execute?: () => Response) {
  const fetch = vi.fn(async (url: string, init?: RequestInit) => {
    if (url.endsWith("/execute") && execute) return execute();
    if (url.endsWith("/events")) return json({ items: [] });
    if (url.endsWith("/links") || url.includes("/work-items-similar")) return json({ items: [] });
    if (init?.method && init.method !== "GET") return json(current);
    return json(current);
  });
  vi.stubGlobal("fetch", fetch);
  await act(async () => root.render(<WorkItemDrawer workspace="1" id={current.id} permissions={all} parents={[]} assignees={[]} conversationHref={id => `/c/${id}`} onClose={() => {}} onChanged={() => {}} />));
  await act(async () => {});
  return fetch;
}
const buttons = () => [...document.body.querySelectorAll<HTMLButtonElement>("[data-work-item-drawer] button")];
const statusButtons = () => [...document.body.querySelectorAll<HTMLButtonElement>('[role="group"] button')].map(b => b.textContent);

it("puts collaboration between conversations and applications", () => {
  const keys = nav.map(group => group.key);
  expect(keys.slice(keys.indexOf("conversations"), keys.indexOf("conversations") + 3)).toEqual(["conversations", "collaboration", "deploy"]);
  const group = nav.find(g => g.key === "collaboration")!;
  expect(group.label).toBe("协作");
  // Milestones and iterations are tabs of the roadmap.
  for (const key of ["milestones", "iterations"]) expect(group.items.find(i => i.key === key)).toMatchObject({ hidden: true, parent: "roadmap" });
  expect(group.items.map(i => [i.key, i.resource, i.params?.view, i.permission])).toEqual([
    ["overview", "work-items", "overview", "collaboration.read"],
    ["board", "work-items", "board", "collaboration.read"],
    ["calendar", "work-items", "calendar", "collaboration.read"],
    ["roadmap", "work-items", "roadmap", "collaboration.read"],
    ["milestones", "work-items", "milestones", "collaboration.read"],
    ["iterations", "work-items", "iterations", "collaboration.read"],
    ["goals", "work-items", "goals", "collaboration.read"],
    ["requirements", "work-items", "requirements", "collaboration.read"],
    ["tasks", "work-items", "tasks", "collaboration.read"],
    ["defects", "work-items", "defects", "collaboration.read"],
    ["knowledge", "work-items", "knowledge", "collaboration.read"],
    ["files", "work-items", "files", "collaboration.read"],
    ["customize", "work-items", "customize", "collaboration.read"],
  ]);
});

it("clears fields the new type does not use", () => {
  const defect = { ...blankDraft("defect"), severity: "critical", estimate_minutes: 60, assignee_kind: "agent" as const, assignee_id: "5" };
  expect(switchKind(defect, "task").severity).toBe("");
  const goal = switchKind(defect, "goal");
  expect([goal.severity, goal.estimate_minutes, goal.assignee_kind, goal.assignee_id]).toEqual(["", 0, "", "0"]);
  expect(switchKind(blankDraft("task"), "defect").severity).toBe("major");
});

it("offers only the allowed status changes", async () => {
  await renderDrawer(item({ status: "todo" }));
  expect(statusButtons()).toEqual(["进行中", "已关闭"]);
  await act(async () => root.render(<></>));
  await renderDrawer(item({ status: "review", kind: "defect", severity: "minor" }));
  expect(statusButtons()).toEqual(["进行中", "已修复"]);
});

it("hands only Agent-assigned items to the Agent", async () => {
  await renderDrawer(item({ assignee_kind: "user", assignee_id: "1", assignee: { kind: "user", id: "1", name: "Ann" } }));
  expect(buttons().some(b => b.textContent?.includes("交给 Agent 执行"))).toBe(false);
  await act(async () => root.render(<></>));
  await renderDrawer(item());
  expect(buttons().some(b => b.textContent?.includes("交给 Agent 执行"))).toBe(true);
});

it("needs conversation creation for a first run and hides join once in the room", async () => {
  const runOnly = new Set([...all].filter(p => p !== "conversations.create"));
  expect(canExecute(item(), runOnly)).toBe(false);
  expect(canExecute(item({ conversation_id: "99", conversation_state: "active" }), runOnly)).toBe(true);
  await renderDrawer(item({ status: "in_progress", conversation_id: "99", conversation_state: "active", joined: true }));
  expect(buttons().some(b => b.textContent?.includes("加入会话"))).toBe(false);
  await act(async () => root.render(<></>));
  await renderDrawer(item({ status: "in_progress", conversation_id: "99", conversation_state: "active", joined: false }));
  expect(buttons().some(b => b.textContent?.includes("加入会话"))).toBe(true);
});

it("shows the busy Agent message from the server", async () => {
  const fetch = await renderDrawer(item({ status: "in_progress", conversation_id: "99", conversation_state: "active" }), () => json({ error: "Agent 正在处理，可进入会话查看。" }, 409));
  const run = buttons().find(b => b.textContent?.includes("继续执行"))!;
  await act(async () => run.click());
  expect(fetch.mock.calls.some(([url, init]) => String(url).endsWith("/work-items/11/execute") && init?.method === "POST")).toBe(true);
  expect(document.body.querySelector('[data-work-item-drawer] [role="alert"]')?.textContent).toContain("Agent 正在处理，可进入会话查看。");
});

it("sends collaborators only when they change, and as people", () => {
  const before = { ...blankDraft("task"), collaborators: ["agent:9", "user:2"] };
  expect(changes(before, { ...before, title: "x" })).toEqual({ title: "x" });
  expect(changes(before, { ...before, collaborators: ["user:2"] })).toEqual({ collaborators: [{ kind: "user", id: "2" }] });
  expect(input({ ...blankDraft("task"), title: "t", collaborators: ["user:3"] }).collaborators).toEqual([{ kind: "user", id: "3" }]);
  // A goal keeps people only.
  expect(switchKind(before, "goal").collaborators).toEqual(["user:2"]);
});

it("breaks items down by the tree's rules", () => {
  expect(childKinds("goal")).toEqual(["goal", "requirement", "task", "defect"]);
  expect(childKinds("requirement")).toEqual(["requirement", "task", "defect"]);
  expect(childKinds("task")).toEqual(["task", "defect"]);
  expect(childKinds("defect")).toEqual(["task", "defect"]);
});
