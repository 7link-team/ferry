// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { DashboardStatistics, formatDuration, type Statistics } from "./DashboardStatistics";
import { niceDuration, niceMax } from "./charts";

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
let node: HTMLDivElement, root: Root;
beforeEach(() => { node = document.createElement("div"); document.body.append(node); root = createRoot(node); history.replaceState(null, "", "/"); });
afterEach(async () => { await act(async () => root.unmount()); node.remove(); vi.unstubAllGlobals(); });

const statistics = (extra: Partial<Statistics> = {}): Statistics => ({
  timezone: "Asia/Shanghai", dates: ["2026-12-24", "2026-12-25"], alerts: null, work_items: null, failing_pipelines: null,
  heatmap: Array.from({ length: 7 }, () => Array<number>(24).fill(0)),
  series: { "pipeline-runs": { succeeded: [2, 1], failed: [0, 1], other: [1, 0], duration_ms: [60_000, null], duration_total: { count: 3, ms: 180_000 }, previous: { succeeded: 1, failed: 1, other: 0 } } },
  ...extra,
});
const show = async (body: Statistics) => {
  const request = vi.fn(async (_url: string) => ({ ok: true, status: 200, json: async () => body }));
  vi.stubGlobal("fetch", request);
  await act(async () => root.render(<DashboardStatistics workspace="2" attempt={0} />));
  return request;
};

it("totals leave unfinished runs out of the success rate", async () => {
  await show(statistics());
  expect(node.textContent).toContain("75.0%");
  expect(node.textContent).toContain("50.0%");
  expect(node.textContent).toContain("1 m");
  expect(node.querySelectorAll("[data-line=pipeline-runs]").length).toBeGreaterThan(0);
});

it("parts the role cannot read are not drawn", async () => {
  await show(statistics({ series: {} }));
  expect(node.querySelectorAll("svg")).toHaveLength(0);
  expect(node.textContent).not.toContain("NaN");
});

it("changing the range asks for that range and keeps it in the address", async () => {
  const request = await show(statistics());
  const button = [...node.querySelectorAll<HTMLButtonElement>("[role=group] button")].at(2)!;
  await act(async () => button.click());
  expect(String(request.mock.calls.at(-1)![0])).toContain("days=90");
  expect(location.search).toContain("days=90");
});

it("axis bounds are never below the data", () => {
  for (const value of [0, 3, 5, 41, 99, 1001]) expect(niceMax(value)).toBeGreaterThanOrEqual(value);
  for (const value of [0, 61_000, 5 * 60_000, 90 * 3_600_000]) expect(niceDuration(value)).toBeGreaterThanOrEqual(value);
  expect([formatDuration(0), formatDuration(250), formatDuration(90_000), formatDuration(7_200_000)]).toEqual(["0 s", "250 ms", "1 m 30 s", "2 h"]);
});
