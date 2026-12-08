import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { OverviewView } from "./OverviewView";
import type { Overview, ViewProps, WorkItem } from "./types";

let host: HTMLDivElement, root: Root;
const phone = (matches: boolean) => vi.stubGlobal("matchMedia", (query: string) => ({ matches, media: query, addEventListener() {}, removeEventListener() {} }));
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const item = (id: number, values: Partial<WorkItem> = {}): WorkItem => ({
  id: String(id), number: id, kind: "task", parent_id: "1", title: `Item ${id}`, description: "", status: "in_progress", priority: "medium", severity: "",
  assignee_kind: "", assignee_id: "0", assignee: null, start_date: "2026-12-08", due_date: "2026-12-10", estimate_minutes: 0, blocked_reason: "", blocked: null,
  conversation_id: "0", conversation_state: null, rank: "V", iteration_id: "0", milestone_id: "0", progress: null, overdue: false, created_at: 1, created_by: "1", updated_at: 1, closed_at: 0, ...values,
});
const goal = item(1, { kind: "goal", parent_id: "0", title: "Launch", progress: 40, due_date: "2026-12-12", start_date: "" });
const overview = (items: WorkItem[] = [item(2), item(3, { blocked: { kind: "manual", reason: "waiting for keys" }, blocked_reason: "waiting for keys" })]): Overview => ({
  today: "2026-12-09", from: "2026-12-07", to: "2026-12-13",
  stats: { done_percent: 40, total: 6, in_progress: 2, blocked: 1, overdue: 1, due_this_week: 3,
    by_kind: { task: { total: 4, done: 1, in_progress: 2, blocked: 0, overdue: 1, due_this_week: 2 }, defect: { total: 2, done: 1, in_progress: 0, blocked: 1, overdue: 0, due_this_week: 1 } } },
  timeline: [{ goal, items }],
  unscheduled: [item(9, { start_date: "", due_date: "", title: "Someday" })],
  workload: [
    { assignee: { kind: "user", id: "1", name: "Ann" }, days: ["07", "08", "09", "10", "11", "12", "13"].map((d, i) => ({ date: `2026-12-${d}`, minutes: [600, 300, 60, 0, 0, 0, 0][i]! })), unscheduled_count: 1 },
    { assignee: { kind: "agent", id: "5", name: "Builder" }, days: ["07", "08", "09", "10", "11", "12", "13"].map((d, i) => ({ date: `2026-12-${d}`, minutes: [600, 0, 0, 0, 0, 0, 0][i]! })), unscheduled_count: 0 },
  ],
});
const json = (body: unknown) => new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
async function render(data: Overview, props: Partial<ViewProps> = {}) {
  const fetch = vi.fn(async (_url: string) => json(data));
  vi.stubGlobal("fetch", fetch);
  const all: ViewProps = {
    workspace: "1", permissions: new Set(["collaboration.read"]),
    filters: { goal: "", assignee: "user:1", kind: "", priority: "", range: "week", from: "", to: "" },
    range: { from: "2026-12-07", to: "2026-12-13" }, today: "2026-12-09", refreshKey: 0, open: vi.fn(), showList: vi.fn(), changed: vi.fn(), ...props,
  };
  await act(async () => root.render(<OverviewView {...all} />));
  await act(async () => {});
  return { fetch, props: all };
}

it("asks for the range and filters and opens the list behind each key number", async () => {
  phone(false);
  const { fetch, props } = await render(overview());
  expect(String(fetch.mock.calls[0]![0])).toContain("/work-items-overview?from=2026-12-07&to=2026-12-13&assignee_kind=user&assignee_id=1");
  const tile = (key: string) => host.querySelector<HTMLElement>(`[data-stat="${key}"]`)!;
  const part = (key: string, kind: string) => tile(key).querySelector<HTMLButtonElement>(`[data-stat-kind="${kind}"]`)!;
  expect(tile("done").textContent).toBe("完成40%任务 1缺陷 1");
  // Each number splits by type, and each part opens that type's own list.
  expect(part("blocked", "defect").textContent).toBe("缺陷 1");
  await act(async () => part("blocked", "defect").click());
  expect(props.showList).toHaveBeenLastCalledWith({ kind: "defect", focus: "blocked" });
  await act(async () => part("in_progress", "task").click());
  expect(props.showList).toHaveBeenLastCalledWith({ kind: "task", focus: "in_progress" });
  await act(async () => part("total", "task").click());
  expect(props.showList).toHaveBeenLastCalledWith({ kind: "task", focus: "total" });
});

it("draws bars from start to due, the today line, blocked reasons and unscheduled items", async () => {
  phone(false);
  await render(overview());
  expect(host.querySelector("[data-today]")?.getAttribute("data-today")).toBe("2"); // Wednesday is the third day.
  const blocked = host.querySelector<HTMLElement>('[data-bar="3"]')!;
  expect(blocked.title).toContain("waiting for keys");
  expect(blocked.className).toContain("ring-destructive");
  expect(host.querySelector('[data-bar="2"]')!.getAttribute("data-span")).toBe("1-3");
  expect(host.querySelector('[data-group="unscheduled"]')?.textContent).toContain("未排期");
  expect(host.querySelector('[data-bar="9"]')).toBeNull();
  expect(host.textContent).toContain("Someday");
  // Workload: people above 8 h a day are overloaded; Agents never are.
  expect([...host.querySelectorAll('[data-assignee="user:1"] [data-load]')].map(c => c.getAttribute("data-load")).slice(0, 3)).toEqual(["over", "normal", "light"]);
  expect(host.querySelector('[data-assignee="agent:5"] [data-load]')!.getAttribute("data-load")).toBe("normal");
});

it("collapses goals and says so past 200 rows", async () => {
  phone(false);
  await render(overview(Array.from({ length: 205 }, (_, i) => item(100 + i))));
  expect(host.querySelector('[role="status"]')?.textContent).toContain("超过 200 行");
  expect(host.querySelector('[data-bar="100"]')).toBeNull();
  const expand = host.querySelector<HTMLButtonElement>('[data-group="1"] button[aria-expanded]')!;
  expect(expand.getAttribute("aria-expanded")).toBe("false");
  await act(async () => expand.click());
  expect(host.querySelector('[data-bar="100"]')).not.toBeNull();
});

it("shows goal cards and weekly totals on phones", async () => {
  phone(true);
  await render(overview());
  expect(host.querySelector("[data-today]")).toBeNull();
  const card = host.querySelector('[data-goal-card="1"]')!;
  expect(card.textContent).toContain("#1 Launch");
  expect(card.textContent).toContain("1 个卡住");
  expect(card.textContent).toContain("进度 40%");
  await act(async () => card.querySelector("button")!.click());
  expect(card.querySelectorAll("li")).toHaveLength(2);
  expect(host.querySelector('[data-week-total="user:1"]')?.textContent).toContain("16 小时");
  expect(host.querySelector('[data-week-total="user:1"]')?.textContent).toContain("过载");
  expect(host.querySelector('[role="table"]')).toBeNull();
});
