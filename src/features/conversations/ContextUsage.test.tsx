import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { ContextUsage, contextUsage } from "./ContextUsage";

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
