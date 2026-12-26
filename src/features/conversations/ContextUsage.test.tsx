import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { ContextUsage, contextUsage } from "./ContextUsage";
import { NodeTimeline } from "./NodeTimeline";
import { stepSummary } from "./run-tree";

const usage = (context_tokens?: number, context_window?: number) => ({ input_tokens: 1, output_tokens: 1, ...(context_tokens ? { context_tokens } : {}), ...(context_window ? { context_window } : {}) });
const turn = (state: string, value: ReturnType<typeof usage> | null, purpose?: string) => ({ state, usage: value, purpose });

it("measures the newest finished reply, not one still running", () => {
  expect(contextUsage([turn("completed", usage(100, 1000)), turn("completed", usage(620, 1000)), turn("running", null)])?.percent).toBe(62);
});

it("shows nothing rather than an older or partial figure", () => {
  expect(contextUsage([])).toBeNull();
  expect(contextUsage([turn("completed", usage(100, 1000)), turn("failed", null)])).toBeNull();
  expect(contextUsage([turn("completed", usage(100))])).toBeNull();
  expect(contextUsage([turn("completed", usage(100, 1000), "introduction")])).toBeNull();
});

it("warns near the limit and may read above it", () => {
  expect(renderToStaticMarkup(<ContextUsage turns={[turn("completed", usage(790, 1000))]} />)).not.toContain("amber");
  const over = renderToStaticMarkup(<ContextUsage turns={[turn("completed", usage(1100, 1000))]} />);
  expect(over).toContain('data-context-usage="110"');
  expect(over).toContain("amber");
});

it("names a compaction and shows the sizes only when they were reported", () => {
  expect(stepSummary("compaction", { before: 379084, after: 26013 })).toBe(`${(379084).toLocaleString()} → ${(26013).toLocaleString()}`);
  expect(stepSummary("compaction", { before: 5, after: null })).toBe("5");
  expect(stepSummary("compaction", undefined)).toBe("");
  const row = renderToStaticMarkup(<NodeTimeline endpoint="/x" nodeId="turn:1" events={[{ sequence: 1, turn_id: "1",
    event: { type: "tool", item_id: "c", name: "compaction", state: "finished", input: { before: 379084, after: 26013 } } }]} />);
  expect(row).toContain("Earlier content was shortened");
  expect(row).not.toContain(">compaction<");
  expect(row).toContain((379084).toLocaleString());
  expect(row).toContain((26013).toLocaleString());
});
