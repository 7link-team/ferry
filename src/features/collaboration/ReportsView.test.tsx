import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { ReportsView } from "./ReportsView";
import { interpretBrief, type IterationReport, type Report, type TimeStats } from "./reports-api";
import type { Assignee, Iteration } from "./types";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  history.replaceState(null, "", "/");
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const stats = (median: number | null): TimeStats => ({ count: median === null ? 0 : 2, median_hours: median, p85_hours: median, average_hours: median, buckets: [0, 0, 1, 0, 1, 0, 0] });
const report: Report = {
  today: "2026-12-09", from: "2026-11-10", to: "2026-12-09", kind: "",
  velocity: [
    { id: "7", name: "S1", start_date: "2026-11-01", due_date: "2026-11-14", committed: 4, added: 1, removed: 0, completed: 3, carried_over: 2, defects_found: 1, logged_minutes: 0 },
    { id: "8", name: "S2", start_date: "2026-11-15", due_date: "2026-11-28", committed: 3, added: 0, removed: 1, completed: 2, carried_over: 0, defects_found: 0, logged_minutes: 60 },
  ],
  flow: [
    { day: "2026-12-08", todo: 3, in_progress: 1, review: 0, done: 2, closed: 0 },
    { day: "2026-12-09", todo: 2, in_progress: 1, review: 1, done: 3, closed: 1 },
  ],
  cycle_time: { bucket_days: [1, 2, 4, 7, 14, 30], all: { count: 2, lead: stats(120), cycle: stats(72) }, task: { count: 1, lead: stats(168), cycle: stats(72) }, defect: { count: 1, lead: stats(72), cycle: stats(null) } },
  totals: { finished: 5, finished_tasks: 4, finished_defects: 1, created: 6, defects_found: 2, open_before: 3, open_after: 4, wip: 2, logged_minutes: 90, previous: { from: "2026-10-11", to: "2026-11-09", finished: 2, defects_found: 1 } },
  summary: "2026-11-10 – 2026-12-09：完成 5 项\n当前 2 项进行中或评审中。",
};
const sprint: IterationReport = {
  iteration: { id: "8", name: "S2", status: "done", start_date: "2026-11-15", due_date: "2026-11-28" }, today: "2026-12-09", through: "2026-11-28",
  counts: { committed: 3, added: 0, removed: 1, completed: 2, carried_over: 0, defects_found: 0, planned: 2 }, completion_percent: 100,
  items: { committed: [{ id: "31", number: 31, kind: "task", title: "Ship it", status: "done" }], added: [], removed: [], completed: [], carried_over: [], defects_found: [] },
  logged_minutes: 0, burndown: { total: 2, today: "2026-12-09", days: [{ day: "2026-11-15", remaining: 2, ideal: 2 }, { day: "2026-11-28", remaining: 0, ideal: 0 }] },
  summary: "S2（2026-11-15 – 2026-11-28）：2 项中完成 2 项",
};
const iterations = [{ id: "8", name: "S2", start_date: "2026-11-15", due_date: "2026-11-28", status: "done", milestone_id: "0" }] as Iteration[];
const agents: Assignee[] = [{ kind: "user", id: "1", name: "Ann" }, { kind: "agent", id: "5", name: "Builder" }];
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

async function render(permissions: string[]) {
  const fetch = vi.fn(async (url: string, init?: RequestInit) => {
    const path = String(url);
    if (path.includes("/work-items-reports")) return json(report);
    if (path.includes("/iterations/8/report")) return json(sprint);
    if (path.endsWith("/work-items") && init?.method === "POST") return json({ id: "40", number: 40, conversation_id: "0" });
    if (path.endsWith("/work-items/40/execute")) return json({ id: "40", number: 40, conversation_id: "77" });
    return json({}, 404);
  });
  vi.stubGlobal("fetch", fetch);
  const openItem = vi.fn();
  await act(async () => root.render(<ReportsView workspace="1" permissions={new Set(permissions)} today="2026-12-09" iterations={iterations} assignees={agents} conversationHref={id => `/c/${id}`} openItem={openItem} />));
  await act(async () => {});
  await act(async () => {});
  return { fetch, openItem };
}

it("shows the reading, velocity, flow, cycle time and the iteration report", async () => {
  const { fetch, openItem } = await render(["collaboration.read"]);
  expect(fetch.mock.calls.map(([url]) => String(url))).toContain("/api/workspaces/1/work-items-reports?from=2026-11-10&to=2026-12-09");
  expect(host.querySelector("[data-summary-text]")!.textContent).toBe(report.summary);
  expect(host.querySelectorAll("[data-velocity-row]")).toHaveLength(2);
  expect(host.querySelector("[data-velocity] svg")!.getAttribute("aria-label")).toContain("S1 3/5");
  expect(host.querySelectorAll("[data-flow] polygon")).toHaveLength(5);
  expect(host.querySelector("[data-cycle]")!.textContent).toContain("3.0");
  expect(host.querySelector("[data-iteration-summary]")!.textContent).toBe(sprint.summary);
  expect(host.querySelector("[data-burndown]")).not.toBeNull();
  // Without the rights to start an Agent, there is no hand-off.
  expect(host.querySelector("[data-interpret]")).toBeNull();
  const committed = host.querySelector<HTMLElement>('[data-part="committed"] button')!;
  await act(async () => committed.click());
  expect(openItem).toHaveBeenCalledWith("31");
  expect(host.querySelector("form")).toBeNull();
});

it("hands the numbers to the picked Agent as a task and links its conversation", async () => {
  const { fetch } = await render(["collaboration.read", "collaboration.create", "collaboration.update", "conversations.run"]);
  const summary = host.querySelector("[data-summary]")!;
  expect(summary.querySelector("[data-key-metrics]")!.compareDocumentPosition(host.querySelector("[data-summary-text]")!)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
  expect(host.querySelector("[data-cycle]")!.compareDocumentPosition(host.querySelector("[data-iteration-summary]")!)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
  expect(host.querySelector("[data-iteration-summary]")!.compareDocumentPosition(host.querySelector("[data-standup]")!)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
  expect(document.getElementById("report-agent")).toBeNull();
  await act(async () => summary.querySelector<HTMLButtonElement>('[aria-label="让智能体解读"]')!.click());
  const picker = document.querySelector<HTMLSelectElement>("#report-agent")!;
  expect([...picker.options].map(o => o.value)).toEqual(["", "agent:5"]);
  await act(async () => { picker.value = "agent:5"; picker.dispatchEvent(new Event("change", { bubbles: true })); });
  const go = [...document.querySelectorAll<HTMLButtonElement>("[data-interpret] button")].find(b => b.textContent?.includes("开始解读"))!;
  await act(async () => go.click());
  await act(async () => {});
  const create = fetch.mock.calls.find(([url, init]) => String(url).endsWith("/work-items") && init?.method === "POST")!;
  const body = JSON.parse(String(create[1]!.body)) as Record<string, string>;
  expect(body).toMatchObject({ kind: "task", title: "解读报表 2026-11-10 – 2026-12-09", assignee_kind: "agent", assignee_id: "5" });
  expect(body.description).toContain(report.summary);
  expect(body.description).toContain("\"finished\": 5");
  expect(fetch.mock.calls.some(([url]) => String(url).endsWith("/work-items/40/execute"))).toBe(true);
  expect(document.querySelector<HTMLAnchorElement>('[data-interpret] a[href="/c/77"]')).not.toBeNull();
});

it("keeps the brief short and leaves ids out", () => {
  const brief = interpretBrief("Read this.", { ...report, flow: Array.from({ length: 30 }, (_, i) => ({ ...report.flow[0]!, day: `d${i}` })) }, null);
  const data = JSON.parse(brief.slice(brief.indexOf("```json") + 7, brief.lastIndexOf("```"))) as { flow: unknown[]; velocity: Record<string, unknown>[] };
  expect(data.flow).toHaveLength(6);
  expect(data.velocity[0]).not.toHaveProperty("id");
  expect(brief.startsWith("Read this.")).toBe(true);
});

it("preserves a custom date range and item type from a shared report URL", async () => {
  history.replaceState(null, "", "/?period=custom&from=2026-12-01&to=2026-12-07&kind=defect");
  const { fetch } = await render(["collaboration.read"]);
  expect(fetch.mock.calls.map(([url]) => url)).toContain("/api/workspaces/1/work-items-reports?from=2026-12-01&to=2026-12-07&kind=defect");
  expect(host.querySelector("[data-range-invalid]")).toBeNull();
});
