import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { nav } from "../../app/nav";
import { i18n } from "../../shared/i18n/i18n";
import { supportedLocales } from "../../shared/i18n/locale";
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

const noTime = { items: [], logged_minutes: 0, estimate_minutes: 0, remaining_minutes: 0, loggable: true };
const reviewListPath = "/api/workspaces/1/result-reviews?work_item_id=11";
async function renderDrawer(current: WorkItem, execute?: () => Response, extra: {
  worklogs?: unknown; events?: unknown[]; reviews?: () => Response; permissions?: Set<string>;
} = {}) {
  const fetch = vi.fn(async (url: string, init?: RequestInit) => {
    if (url === reviewListPath && extra.reviews) return extra.reviews();
    if (url.endsWith("/execute") && execute) return execute();
    if (url.endsWith("/events")) return json({ items: extra.events ?? [] });
    if (url.includes("/worklogs")) {
      if (init?.method === "DELETE") return new Response(null, { status: 204 });
      if (init?.method && init.method !== "GET") return json({ id: "w9" }, 201);
      return json(extra.worklogs ?? noTime);
    }
    if (url.endsWith("/links") || url.includes("/work-items-similar")) return json({ items: [] });
    if (init?.method && init.method !== "GET") return json(current);
    return json(current);
  });
  vi.stubGlobal("fetch", fetch);
  await act(async () => root.render(<WorkItemDrawer workspace="1" id={current.id} permissions={extra.permissions ?? all} parents={[]} assignees={[]} conversationHref={id => `/c/${id}`} reviewHref={extra.reviews ? id => `/workspaces/1/result-reviews/${id}` : undefined} onClose={() => {}} onChanged={() => {}} />));
  await act(async () => {});
  return fetch;
}
const buttons = () => [...document.body.querySelectorAll<HTMLButtonElement>("[data-work-item-drawer] button")];
const statusOptions = () => Array.from(
  document.body.querySelector<HTMLSelectElement>("#wi-status")!.options,
  option => [option.label, option.disabled],
);

it("lists linked reviews with status and a detail URL for a read-only user", async () => {
  await i18n.changeLanguage("en-US");
  const fetch = await renderDrawer(item(), undefined, {
    permissions: new Set(["collaboration.read"]),
    reviews: () => json({ items: [
      { id: "7", title: "Design notes", state: "open" },
      { id: "8", title: "Implementation notes", state: "accepted" },
    ] }),
  });
  const section = document.querySelector('[aria-label="Result reviews"]')!;
  expect([...section.querySelectorAll("li")].map(row => ({
    href: row.querySelector("a")?.getAttribute("href"), text: row.textContent,
  }))).toEqual([
    { href: "/workspaces/1/result-reviews/7", text: "Design notesIn review" },
    { href: "/workspaces/1/result-reviews/8", text: "Implementation notesAccepted" },
  ]);
  expect(fetch.mock.calls.filter(([url]) => url === reviewListPath)).toHaveLength(1);
});

it.each([200, 404])("omits the work-item review section for empty or unavailable lists (%i)", async status => {
  await i18n.changeLanguage("en-US");
  await renderDrawer(item(), undefined, { reviews: () => json({ items: [] }, status) });
  expect(document.querySelector('[aria-label="Result reviews"]')).toBeNull();
  expect(document.querySelector("[data-work-item-drawer] [role=alert]")).toBeNull();
});

it("skips the list request without collaboration.read", async () => {
  const fetch = await renderDrawer(item(), undefined, {
    permissions: new Set(["collaboration.update"]), reviews: () => json({ items: [] }),
  });
  expect(fetch.mock.calls.some(([url]) => url === reviewListPath)).toBe(false);
});

it("shows a review-list failure in the drawer", async () => {
  await renderDrawer(item(), undefined, { reviews: () => json({ error: "Review list interrupted" }, 500) });
  expect(document.querySelector("[data-work-item-drawer] [role=alert]")?.textContent).toContain("Review list interrupted");
});

it("reads sent, accepted and reopened activity with the recorded counts", async () => {
  await i18n.changeLanguage("en-US");
  const reviewEvents = [
    ["review_sent", { review_id: "7", round: 1, revision: 2, comments: 3 }],
    ["review_accepted", { review_id: "7", revision: 2, rounds: 1, comments: 3 }],
    ["review_reopened", { review_id: "7" }],
  ] as const;
  await renderDrawer(item(), undefined, { events: reviewEvents.map(([action, detail], index) => ({
    id: String(index), action, detail, created_at: 1, created_by: "1", created_by_name: "Alex",
  })) });
  const rows = [...document.querySelectorAll('[aria-label="History"] li')].map(row => row.textContent);
  expect(rows).toEqual([
    expect.stringContaining("sent review commentsRound 1, version 2, comments 3"),
    expect.stringContaining("accepted the reviewVersion 2, rounds 1, comments 3"),
    expect.stringContaining("reopened the review"),
  ]);
  for (const locale of supportedLocales) {
    for (const key of [...reviewEvents.map(([action]) => `event.${action}`), "event.review_sent.detail", "event.review_accepted.detail"]) {
      expect(i18n.getResource(locale, "collaboration", key), `${locale} ${key}`).toBeTruthy();
    }
  }
});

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
    ["reports", "work-items", "reports", "collaboration.read"],
    ["roadmap", "work-items", "roadmap", "collaboration.read"],
    ["milestones", "work-items", "milestones", "collaboration.read"],
    ["iterations", "work-items", "iterations", "collaboration.read"],
    ["goals", "work-items", "goals", "collaboration.read"],
    ["requirements", "work-items", "requirements", "collaboration.read"],
    ["tasks", "work-items", "tasks", "collaboration.read"],
    ["defects", "work-items", "defects", "collaboration.read"],
    ["knowledge", "work-items", "knowledge", "collaboration.read"],
    ["files", "work-items", "files", "collaboration.read"],
    ["testing", "work-items", "testing", "collaboration.read"],
    ["automation", "work-items", "automation", "collaboration.read"],
    ["customize", "work-items", "customize", "collaboration.read"],
    ["okr-objectives", "okr-objectives", undefined, "okr.read"],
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
  expect(statusOptions()).toEqual([["待办", false], ["进行中", false], ["待验收", true], ["已完成", true], ["已关闭", false]]);
  await act(async () => root.render(<></>));
  await renderDrawer(item({ status: "review", kind: "defect", severity: "minor" }));
  expect(statusOptions()).toEqual([["待办", true], ["进行中", false], ["待验收", false], ["已修复", false], ["已关闭", true]]);
});

it("hands only Agent-assigned items to the Agent", async () => {
  await renderDrawer(item({
    assignee_kind: "user", assignee_id: "1", assignee: { kind: "user", id: "1", name: "Ann" },
    conversation_id: "99", conversation_state: "active", progress: 37,
  }));
  const conversation = document.querySelector('[data-work-item-drawer] a[href="/c/99"]');
  expect(conversation?.parentElement?.textContent).toContain("37%");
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

const type = (input: HTMLInputElement, value: string) => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
};
const timeSection = () => document.body.querySelector<HTMLElement>("[data-worklogs]")!;

it("shows logged time against the estimate and marks going over", async () => {
  const worklogs = {
    logged_minutes: 210, estimate_minutes: 120, remaining_minutes: 0, loggable: true,
    items: [
      { id: "w1", author_kind: "agent", author_id: "5", author: { kind: "agent", id: "5", name: "Builder" }, minutes: 24, date: "2026-12-08", note: "", turn_id: "77", created_at: 1, updated_at: 1, editable: false },
      { id: "w2", author_kind: "user", author_id: "1", author: { kind: "user", id: "1", name: "Ann" }, minutes: 186, date: "2026-12-07", note: "API", turn_id: null, created_at: 1, updated_at: 1, editable: true },
    ],
  };
  await renderDrawer(item({ estimate_minutes: 120, logged_minutes: 210 }), undefined, { worklogs });
  const section = timeSection();
  expect(section.querySelector("[data-time-summary]")?.textContent).toContain("已登记 3.5h");
  expect(section.querySelector("[data-time-summary]")?.textContent).toContain("预估 2h");
  expect(section.querySelector("[data-over-estimate]")?.textContent).toBe("超出预估 1.5h");
  expect(section.querySelector('[role="progressbar"]')?.getAttribute("data-over")).toBe("true");
  // The Agent's own entry is marked as logged for its turn and is not the member's to change.
  expect(section.querySelector('[data-worklog="w1"]')?.textContent).toContain("Agent 执行一轮后自动登记");
  expect(section.querySelectorAll('[data-worklog="w1"] button[aria-disabled="true"]')).toHaveLength(2);
  expect(section.querySelectorAll('[data-worklog="w2"] button:not([aria-disabled])')).toHaveLength(2);
});

it("logs time with hours and a note", async () => {
  const fetch = await renderDrawer(item());
  const add = [...timeSection().querySelectorAll("button")].find(b => b.textContent?.includes("登记工时"))!;
  await act(async () => add.click());
  const form = timeSection().querySelector("[data-worklog-form]")!;
  const [hoursInput, , noteInput] = [...form.querySelectorAll("input")];
  await act(async () => { type(hoursInput!, "1.5"); type(noteInput!, "联调"); });
  await act(async () => form.querySelector<HTMLButtonElement>("button")!.click());
  const call = fetch.mock.calls.find(([url, init]) => String(url).endsWith("/work-items/11/worklogs") && init?.method === "POST");
  expect(JSON.parse(String(call?.[1]?.body))).toEqual({ hours: 1.5, note: "联调" });
});

it("says in the history whose time was logged", async () => {
  await renderDrawer(item(), undefined, { events: [
    { id: "e1", action: "worklog", detail: { op: "added", minutes: 24, hours: 0.4, date: "2026-12-08", author_kind: "agent", author_name: "Builder" }, created_at: 1, created_by: "0", created_by_name: null },
  ] });
  const entry = document.body.querySelector("[data-worklog-event]")!;
  expect(entry.textContent).toBe("新增 0.4h · 2026-12-08");
  expect(entry.parentElement?.textContent).toContain("Builder登记工时");
});
