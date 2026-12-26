import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../shared/api/api";
import { i18n } from "../shared/i18n/i18n";
import { PlatformScheduler, saveSchedule, taskList, type SchedulerTask } from "./PlatformScheduler";

vi.mock("./router", () => ({
  useRoute: () => ({ workspace: "_platform", item: "monitor", id: "scheduler", mode: "view" }),
  useQueryValue: (_key: string, fallback: unknown) => [fallback, () => {}],
  useScrollSync: () => ({ current: null }),
  href: (route: { workspace?: string; item?: string; id?: string }) => `/${route.workspace}/${route.item}/${route.id ?? ""}`, navigate: vi.fn(),
}));
vi.mock("../shared/routing/url-state", async original => ({
  ...await original<typeof import("../shared/routing/url-state")>(),
  useQueryValue: (key: string, fallback: unknown) => [key === "tab" ? "tasks" : fallback, () => {}],
}));
vi.mock("../shared/api/api", async original => ({
  ...await original<typeof import("../shared/api/api")>(),
  api: vi.fn(),
}));

const builtin: SchedulerTask = {
  kind: "builtin", key: "alerts.evaluate", name: "alerts.evaluate", task_kind: "resident", workspace_id: "0", workspace_name: "",
  schedule_kind: "interval", schedule: "0", timezone: "", routing: "shard_broadcast", routings: ["shard_broadcast"],
  enabled: true, last: null, next_at: 0, version: 1,
};
const periodic: SchedulerTask = { ...builtin, key: "retention.prune", name: "retention.prune", task_kind: "periodic", schedule: "60000", routing: "failover", routings: ["failover", "first"] };
const workspace: SchedulerTask = {
  kind: "workspace", id: "77", name: "Weekly report", workspace_id: "5", workspace_name: "R&D", scope: "build",
  schedule_kind: "cron", schedule: "0 9 * * 1", timezone: "UTC", routing: "claim", enabled: true, run_as_name: "Ada",
  last: null, next_at: 0, version: 3,
};

let root: Root;
let element: HTMLDivElement;
function serve(items: SchedulerTask[], fail?: Error) {
  vi.mocked(api).mockImplementation(async (path: string) => {
    if (path.startsWith("/platform/monitor/scheduler/tasks?") || path === "/platform/monitor/scheduler/tasks") return { items, total: items.length, page: 1, page_size: 20 };
    if (path.endsWith("/runs") && fail) throw fail;
    return {};
  });
}
const row = (name: string) => [...element.querySelectorAll("tr")].find(tr => tr.textContent?.includes(name))!;
beforeEach(() => {
  void i18n.changeLanguage("zh-CN");
  localStorage.setItem("ui.locale", "zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  element = document.createElement("div"); document.body.append(element); root = createRoot(element);
});
afterEach(async () => { await act(async () => root.unmount()); element.remove(); vi.clearAllMocks(); });

it("lists builtin and workspace tasks with their routing", async () => {
  serve([builtin, workspace]);
  await act(async () => root.render(<PlatformScheduler />));
  expect(element.textContent).toContain("告警评估");
  expect(row("告警评估").textContent).toContain("分片广播");
  expect(row("Weekly report").textContent).toContain("空闲节点领取");
  expect(row("Weekly report").textContent).toContain("工作区：R&D");
  // Both rows show the same places; the rest is in the menu.
  const icons = (name: string) => [...row(name).querySelectorAll("[data-row-action], [data-row-actions-more]")].length;
  expect([icons("告警评估"), icons("Weekly report")]).toEqual([4, 4]);
  const more = row("Weekly report").querySelector<HTMLButtonElement>("[data-row-actions-more]")!;
  await act(async () => { more.focus(); more.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
  const open = [...document.querySelectorAll<HTMLAnchorElement>('a[role="menuitem"]')].find(item => item.textContent === "在工作区中打开");
  expect(open?.getAttribute("href")).toBe("/5/cron-jobs/77");
});

it("a resident task cannot be run once", async () => {
  serve([builtin, periodic]);
  await act(async () => root.render(<PlatformScheduler />));
  expect(row("告警评估").querySelector('[aria-label="执行一次"]')?.getAttribute("aria-disabled")).toBe("true");
  expect(row("数据清理").querySelector('[aria-label="执行一次"]')?.hasAttribute("aria-disabled")).toBe(false);
});

it("workspace edit sends only enabled, schedule and timezone", async () => {
  serve([]);
  const edit = taskList.actions!.find(action => action.labelKey === "resource-domain:monitor.scheduler.edit")!;
  expect(edit.parameters!(workspace).map(field => field.key)).toEqual(["enabled", "schedule", "timezone"]);
  await saveSchedule(workspace, { ...edit.initialValues!(workspace), enabled: false, schedule: " 0 8 * * 1 ", timezone: "Asia/Shanghai", routing: "first", command: "rm -rf /" });
  const [path, options] = vi.mocked(api).mock.calls.at(-1)!;
  expect(path).toBe("/platform/monitor/scheduler/tasks/workspace/77");
  expect(options?.method).toBe("PATCH");
  expect(JSON.parse(String(options?.body))).toEqual({ version: 3, enabled: false, schedule: "0 8 * * 1", timezone: "Asia/Shanghai" });
});

it("run once failure shows the server reason", async () => {
  serve([workspace], new Error("该任务的运行身份用户已无权在此工作区执行它。"));
  await act(async () => root.render(<PlatformScheduler />));
  await act(async () => row("Weekly report").querySelector<HTMLButtonElement>('button[aria-label="执行一次"]')!.click());
  expect(vi.mocked(api).mock.calls.some(([path]) => path === "/platform/monitor/scheduler/tasks/workspace/77/runs")).toBe(true);
  expect(element.textContent).toContain("该任务的运行身份用户已无权在此工作区执行它。");
});
