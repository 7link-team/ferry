import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { BurndownChart } from "./IterationsView";
import { laneOf, roadmapRange } from "./RoadmapView";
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
