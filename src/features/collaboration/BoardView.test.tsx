import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { BOARD_KINDS, BoardView, boardKind } from "./BoardView";
import type { ViewProps, WorkItem } from "./types";

let host: HTMLDivElement, root: Root;
const phone = (matches: boolean) => vi.stubGlobal("matchMedia", (query: string) => ({ matches, media: query, addEventListener() {}, removeEventListener() {} }));
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const item = (id: string, status: WorkItem["status"], rank: string): WorkItem => ({
  id, number: Number(id), kind: "task", parent_id: "0", title: `Card ${id}`, description: "", status, priority: "medium", severity: "",
  assignee_kind: "", assignee_id: "0", assignee: null, start_date: "", due_date: "", estimate_minutes: 0, blocked_reason: "", blocked: null,
  conversation_id: "0", conversation_state: null, rank, iteration_id: "0", milestone_id: "0", progress: null, overdue: false, created_at: 1, created_by: "1", updated_at: 1, closed_at: 0,
});
const items = [item("1", "todo", "a"), item("2", "todo", "b"), item("3", "in_progress", "a"), item("4", "done", "a")];
const json = (body: unknown) => new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
const props = (): ViewProps => ({
  workspace: "1", permissions: new Set(["collaboration.read", "collaboration.update"]),
  filters: { goal: "", assignee: "", kind: "", priority: "", range: "week", from: "", to: "" },
  range: { from: "2026-12-07", to: "2026-12-13" }, today: "2026-12-09", refreshKey: 0, open: vi.fn(), showList: vi.fn(), changed: vi.fn(),
});
async function render() {
  const fetch = vi.fn(async (_url: string, init?: RequestInit) => json(init?.method === "POST" ? items[0] : { items, total: items.length }));
  vi.stubGlobal("fetch", fetch);
  await act(async () => root.render(<BoardView {...props()} />));
  await act(async () => {});
  return fetch;
}
const posts = (fetch: ReturnType<typeof vi.fn>) => fetch.mock.calls.filter(([, init]) => init?.method === "POST").map(([url, init]) => [String(url).replace(/^.*work-items\//, ""), JSON.parse(String(init!.body))]);
const fire = async (target: Element, type: string) => act(async () => { target.dispatchEvent(new Event(type, { bubbles: true, cancelable: true })); });
const column = (status: string) => host.querySelector(`[data-column="${status}"]`)!;
const card = (id: string) => host.querySelector(`[data-card="${id}"]`)!;

it("shows five status columns", async () => {
  phone(false);
  await render();
  expect([...host.querySelectorAll("[data-column]")].map(c => c.getAttribute("aria-label"))).toEqual(["待办", "进行中", "待验收", "已完成", "已关闭"]);
  expect(column("todo").querySelectorAll("[data-card]")).toHaveLength(2);
});

it("greys out columns a card cannot move to and refuses the drop", async () => {
  phone(false);
  const fetch = await render();
  await fire(card("1"), "dragstart");
  expect(column("done").getAttribute("aria-disabled")).toBe("true");
  expect(column("done").className).toContain("opacity-40");
  expect(column("in_progress").getAttribute("aria-disabled")).toBeNull();
  await fire(column("done"), "drop");
  expect(posts(fetch)).toEqual([]);
});

it("moves a card with a transition and places it before the card it is dropped on", async () => {
  phone(false);
  const fetch = await render();
  await fire(card("1"), "dragstart");
  await fire(card("3"), "drop");
  expect(posts(fetch)).toEqual([["1/transition", { to: "in_progress" }], ["1/rank", { after_id: "3" }]]);
  // Reordering inside a column ranks only.
  fetch.mockClear();
  await fire(card("2"), "dragstart");
  await fire(card("1"), "drop");
  expect(posts(fetch)).toEqual([["2/rank", { after_id: "1" }]]);
});

it("uses status tabs and a move menu on phones", async () => {
  phone(true);
  const fetch = await render();
  const tabs = [...host.querySelectorAll('[role="tab"]')].map(t => t.textContent);
  expect(tabs).toEqual(["待办 2", "进行中 1", "待验收 0", "已完成 1", "已关闭 0"]);
  expect(host.querySelectorAll("[data-column]")).toHaveLength(1);
  const select = card("1").querySelector<HTMLSelectElement>('select[aria-label="移动到…"]')!;
  expect([...select.options].map(o => o.textContent)).toEqual(["移动到…", "进行中", "已关闭"]);
  await act(async () => { select.value = "closed"; select.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(posts(fetch)).toEqual([["1/transition", { to: "closed" }]]);
  expect(card("1").getAttribute("draggable")).toBe("false");
});

it("never puts goals on the board, whatever the type filter says", () => {
  expect(boardKind("goal")).toBe(BOARD_KINDS);
  expect(boardKind("")).toBe(BOARD_KINDS);
  expect(boardKind("defect")).toBe("defect");
  expect(boardKind("goal,task")).toBe("task");
});
