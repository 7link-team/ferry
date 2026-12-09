import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { BurndownChart } from "./IterationsView";
import { healthOf, laneOf, milestoneStats, roadmapRange, RoadmapView } from "./RoadmapView";
import { currentIteration, type Iteration, type Roadmap } from "./types";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); });

const iteration = (id: string, start_date: string, due_date: string) => ({ id, start_date, due_date }) as Iteration;

it("picks the running iteration, else the next, else the latest", () => {
  const list = [iteration("b", "2026-12-15", "2026-12-28"), iteration("a", "2026-12-01", "2026-12-14")];
  expect(currentIteration(list, "2026-12-08")?.id).toBe("a");
  expect(currentIteration(list, "2026-11-20")?.id).toBe("a");
  expect(currentIteration(list, "2026-12-14")?.id).toBe("a");
  expect(currentIteration(list, "2027-01-05")?.id).toBe("b");
  expect(currentIteration([], "2026-12-08")).toBeUndefined();
});

it("spans every dated milestone and iteration plus today", () => {
  const map = {
    today: "2026-12-08",
    milestones: [{ start_date: "", due_date: "2027-02-10", iterations: [iteration("a", "2026-12-01", "2026-12-14")], items: [] }],
    loose_iterations: [], unscheduled: [],
  } as unknown as Roadmap;
  expect(roadmapRange(map)).toEqual({ from: "2026-11-01", to: "2027-02-24" });
});

it("puts iterations side by side only when their dates overlap", () => {
  const rows = laneOf([
    iteration("b", "2026-12-15", "2026-12-28"),
    iteration("a", "2026-12-01", "2026-12-14"),
    iteration("web", "2026-12-08", "2026-12-21"),
    iteration("c", "2026-12-29", "2027-01-11"),
  ]);
  expect(rows.map(r => [r.item.id, r.lane])).toEqual([["a", 0], ["web", 1], ["b", 0], ["c", 0]]);
});

it("colours a span by its done work against the time spent", () => {
  const span = ["2026-12-01", "2026-12-10"] as const;
  const at = (done: number, total: number, today: string) => healthOf({ done, total }, ...span, today);
  expect(at(4, 4, "2026-12-03")).toBe("done");
  expect(at(0, 4, "2026-11-30")).toBe("upcoming");
  expect(at(3, 4, "2026-12-11")).toBe("overdue");
  expect(at(0, 0, "2026-12-11")).toBe("on_track");
  // Half the time spent: 30% done is within the 20% margin, 25% is not.
  expect(at(3, 10, "2026-12-05")).toBe("on_track");
  expect(at(1, 4, "2026-12-05")).toBe("behind");
  expect(at(0, 4, "2026-12-01")).toBe("on_track");
});

it("sums a milestone's work over its iterations", () => {
  const stats = (done: number, total: number) => ({ stats: { done, total, progress: 0, estimate_minutes: 0, done_estimate_minutes: 0 } });
  expect(milestoneStats([stats(1, 2), stats(2, 4)])).toEqual({ total: 6, done: 3, progress: 50 });
  expect(milestoneStats([])).toEqual({ total: 0, done: 0, progress: 0 });
});

it("draws remaining work up to today against the ideal line", async () => {
  const data = { total: 4, today: "2026-12-03", days: [
    { day: "2026-12-01", remaining: 4, ideal: 4 }, { day: "2026-12-02", remaining: 3, ideal: 3 },
    { day: "2026-12-03", remaining: 3, ideal: 2 }, { day: "2026-12-04", remaining: null, ideal: 1 }, { day: "2026-12-05", remaining: null, ideal: 0 },
  ] };
  await act(async () => root.render(<BurndownChart data={data} />));
  const lines = host.querySelectorAll("polyline");
  expect(lines).toHaveLength(2);
  expect(lines[1]!.getAttribute("points")!.split(" ")).toHaveLength(3);
  expect(host.querySelector("svg")?.getAttribute("aria-label")).toBe("燃尽图: 剩余 3 / 4");
});

it("zooms the roadmap in and back out to fit everything", async () => {
  const stats = { total: 2, done: 1, progress: 50 };
  const map = {
    today: "2026-12-08",
    milestones: [{ id: "m1", name: "MVP", version: "", status: "planned", start_date: "", due_date: "2027-12-25", iterations: [{ id: "i1", name: "Sprint 1", version: "", milestone_id: "m1", start_date: "2026-12-01", due_date: "2026-12-14", stats }] }],
    loose_iterations: [], unscheduled: [], dependencies: [],
  };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify(map), { headers: { "Content-Type": "application/json" } })));
  await act(async () => root.render(<RoadmapView workspace="1" permissions={new Set()} refreshKey={0} plan={() => {}} openIteration={() => {}} />));
  await act(async () => {});
  const chart = host.querySelector<HTMLElement>("div[data-roadmap]")!;
  const button = (name: string) => host.querySelector<HTMLButtonElement>(`[data-roadmap-zoom] button[aria-label="${name}"]`)!;
  expect(chart.dataset.zoomed).toBe("false");
  expect(button("显示全部").disabled).toBe(true);
  await act(async () => button("放大").click());
  expect(chart.dataset.zoomed).toBe("true");
  expect(Number.parseFloat((chart.firstElementChild as HTMLElement).style.width)).toBeGreaterThan(896);
  await act(async () => button("显示全部").click());
  expect(chart.dataset.zoomed).toBe("false");
  vi.unstubAllGlobals();
});
