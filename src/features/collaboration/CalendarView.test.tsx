import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { CalendarView } from "./CalendarView";
import type { ViewProps, WorkItem } from "./types";

let host: HTMLDivElement, root: Root;
const phone = (matches: boolean) => vi.stubGlobal("matchMedia", (query: string) => ({ matches, media: query, addEventListener() {}, removeEventListener() {} }));
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const item = (id: number, due: string, values: Partial<WorkItem> = {}): WorkItem => ({
  id: String(id), number: id, kind: "task", parent_id: "0", title: `Item ${id}`, description: "", status: "todo", priority: "medium", severity: "",
  assignee_kind: "", assignee_id: "0", assignee: null, start_date: "", due_date: due, estimate_minutes: 0, blocked_reason: "", blocked: null,
  conversation_id: "0", conversation_state: null, rank: "V", iteration_id: "0", milestone_id: "0", progress: null, overdue: false, created_at: 1, created_by: "1", updated_at: 1, closed_at: 0, ...values,
});
const items = [item(1, "2026-12-09"), item(2, "2026-12-01", { overdue: true }), ...[3, 4, 5, 6, 7].map(id => item(id, "2026-12-15"))];
const json = (body: unknown) => new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
async function render() {
  const fetch = vi.fn(async (_url: string) => json({ items, total: items.length }));
  vi.stubGlobal("fetch", fetch);
  const props: ViewProps = {
    workspace: "1", permissions: new Set(["collaboration.read"]),
    filters: { goal: "7", assignee: "", kind: "", priority: "", range: "week", from: "", to: "" },
    range: { from: "2026-12-07", to: "2026-12-13" }, today: "2026-12-09", refreshKey: 0, open: vi.fn(), showList: vi.fn(), changed: vi.fn(),
  };
  await act(async () => root.render(<CalendarView {...props} />));
  await act(async () => {});
  return { fetch, props };
}
const cell = (day: string) => host.querySelector(`[data-day="${day}"]`)!;

it("places items on their due day of the month in the workspace calendar", async () => {
  phone(false);
  const { fetch } = await render();
  const url = String(fetch.mock.calls[0]![0]);
  expect(url).toContain("due_from=2026-12-01");
  expect(url).toContain("due_to=2026-12-31");
  expect(url).toContain("goal=7"); // The whole goal subtree, as the overview counts it.
  expect(cell("2026-12-09").getAttribute("aria-current")).toBe("date");
  expect(cell("2026-12-09").textContent).toContain("Item 1");
  expect(cell("2026-12-01").querySelector(".text-destructive")?.textContent).toContain("Item 2");
  // The grid starts on the Monday before the 1st (2026-11-30) and keeps whole weeks.
  expect(host.querySelectorAll("[data-day]").length % 7).toBe(0);
  expect(host.querySelector("[data-day]")!.getAttribute("data-day")).toBe("2026-11-30");
});

it("shows three per day and a +N for the rest", async () => {
  phone(false);
  const { props } = await render();
  const busy = cell("2026-12-15");
  expect(busy.querySelectorAll("[data-item]")).toHaveLength(3);
  const more = [...busy.querySelectorAll("button")].find(b => b.textContent === "+2")!;
  await act(async () => more.click());
  expect(busy.querySelectorAll("[data-item]")).toHaveLength(5);
  await act(async () => busy.querySelector<HTMLButtonElement>("[data-item]")!.click());
  expect(props.open).toHaveBeenCalledWith(items[2]);
});

it("moves between months", async () => {
  phone(false);
  const { fetch } = await render();
  await act(async () => host.querySelector<HTMLButtonElement>('button[aria-label="下个月"]')!.click());
  await act(async () => {});
  expect(String(fetch.mock.calls.at(-1)![0])).toContain("due_from=2027-01-01");
});

it("groups by day on phones", async () => {
  phone(true);
  await render();
  expect(host.querySelector("[data-day]")).toBeNull();
  const groups = [...host.querySelectorAll("[data-day-group]")].map(g => [g.getAttribute("data-day-group"), g.querySelectorAll("[data-item]").length]);
  expect(groups).toEqual([["2026-12-01", 1], ["2026-12-09", 1], ["2026-12-15", 5]]);
});
