import { describe, expect, it } from "vitest";
import { usageDetail } from "./TurnActivity";

describe("usageDetail", () => {
  it("shows only the figures the runtime reported", () => {
    expect(usageDetail({ input_tokens: 1, output_tokens: 2 })).toBeNull();
    const text = usageDetail({ input_tokens: 1, output_tokens: 2, cache_read_tokens: 0, context_tokens: 35016 });
    expect(text).toContain("35016");
    expect(text).toContain("0");
    expect(text?.split(" · ")).toHaveLength(2);
  });
});
