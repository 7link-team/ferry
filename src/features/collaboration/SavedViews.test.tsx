import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { SavedViews } from "./SavedViews";
import { chipLabel, extraConditions, readViewFilters, resolveAssignee, sectionFor, viewQuery, writeViewFilters, type ChipNames, type SavedView, type ViewFilters } from "./saved-views";
import type { Iteration } from "./types";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  history.replaceState(null, "", "/w/1/collaboration/tasks?view=tasks");
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const names: ChipNames = {
  assignees: [{ kind: "user", id: "7", name: "Alice" }],
  iterations: [{ id: "31", name: "Sprint 3" } as Iteration],
  milestones: [],
  goals: [],
};
const view = (values: Partial<SavedView>): SavedView => ({
  id: "1", name: "My bugs", shared: false, filters: {}, owner_id: "1", mine: true, editable: true, default: false, updated_at: 1, ...values,
});

it("keeps view filters in the URL and builds list conditions from them", () => {
  writeViewFilters({ status: "todo,in_progress,review", assignee: "me", due: "this_week", q: "login" }, "9");
  const params = new URLSearchParams(location.search);
  expect([params.get("f.status"), params.get("assignee"), params.get("f.due"), params.get("f.q"), params.get("saved"), params.get("view")])
    .toEqual(["todo,in_progress,review", "me", "this_week", "login", "9", "tasks"]);
  expect(readViewFilters()).toEqual({ status: "todo,in_progress,review", assignee: "me", due: "this_week", q: "login" });
  expect(extraConditions(readViewFilters())).toEqual({ status: "todo,in_progress,review", due: "this_week", q: "login" });
  expect(resolveAssignee("me", "5")).toBe("user:5");
  expect(viewQuery({ kind: "defect", goal: "3" }, "")).toEqual({ "f.kind": "defect", goal: "3" });
  expect(sectionFor({ kind: "defect,task" }, "task")).toBe("defect");
  expect(sectionFor({}, "task")).toBe("task");
});

it("labels each filter in the reader's language", () => {
  expect(chipLabel("status", "todo,in_progress,review", names)).toBe("状态: 未完成");
  expect(chipLabel("assignee", "me", names)).toBe("负责人: 我");
  expect(chipLabel("assignee", "user:7", names)).toBe("负责人: Alice");
  expect(chipLabel("iteration_id", "31", names)).toBe("迭代: Sprint 3");
  expect(chipLabel("due", "overdue", names)).toBe("到期: 已逾期");
  expect(chipLabel("kind", "defect", names)).toBe("类型: 缺陷");
});

async function render(filters: ViewFilters, saved = "", applyDefault = false) {
  const apply = vi.fn();
  const fetch = vi.fn(async (url: string) => {
    if (url.includes("/work-item-views")) return json({ items: [view({ id: "1", filters: { kind: "defect" } }), view({ id: "2", name: "Team", shared: true, mine: false, editable: false, default: true, filters: { priority: "urgent" } })], default_id: "2" });
    if (url.includes("/work-items-filter")) return json({
      filters: { kind: "defect", status: "todo,in_progress,review", assignee: "me", due: "this_week" },
      terms: [{ field: "kind", value: "defect", label: "", text: "缺陷" }, { field: "due", value: "this_week", label: "", text: "本周" }],
      remainder: "",
    });
    return json({});
  });
  vi.stubGlobal("fetch", fetch);
  await act(async () => root.render(<SavedViews workspace="1" permissions={new Set(["collaboration.read"])} filters={filters} saved={saved} names={names} apply={apply} applyDefault={applyDefault} />));
  await act(async () => {});
  return { apply, fetch };
}

it("applies a saved view, the member's default on first load, and removes one filter at a time", async () => {
  const { apply } = await render({ kind: "defect", q: "login" });
  const tabs = [...host.querySelectorAll<HTMLButtonElement>("[data-view]")];
  expect(tabs.map(t => t.textContent)).toEqual(["全部", "My bugs", "Team"]);
  await act(async () => tabs[2]!.click());
  expect(apply).toHaveBeenLastCalledWith({ priority: "urgent" }, "2");
  const chips = [...host.querySelectorAll<HTMLButtonElement>("[data-filter-chip]")];
  expect(chips.map(c => c.textContent)).toEqual(["类型: 缺陷", "关键词: “login”"]);
  await act(async () => chips[1]!.click());
  expect(apply).toHaveBeenLastCalledWith({ kind: "defect", q: undefined }, "");

  await act(async () => root.unmount());
  root = createRoot(host);
  const first = await render({}, "", true);
  expect(first.apply).toHaveBeenCalledWith({ priority: "urgent" }, "2");
});

it("turns a sentence into filters and says what it understood", async () => {
  const { apply, fetch } = await render({});
  const input = host.querySelector<HTMLInputElement>("[role=search] input")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "我负责的未完成缺陷 本周到期");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => host.querySelector<HTMLButtonElement>("[data-ask]")!.click());
  await act(async () => {});
  expect(fetch.mock.calls.some(([url]) => String(url).includes("/work-items-filter?text=%E6%88%91"))).toBe(true);
  expect(apply).toHaveBeenLastCalledWith({ kind: "defect", status: "todo,in_progress,review", assignee: "me", due: "this_week" }, "");
  expect(host.querySelector("[data-understood]")?.textContent).toContain("“本周” → 到期: 本周到期");
});
