import { describe, expect, it } from "vitest";
import { noticeRun } from "./Conversation";

const entry = (id: string, role: string) => ({ message: { id, role } });

describe("noticeRun", () => {
  it("finds the whole run of consecutive notices around an entry", () => {
    const entries = [entry("1", "user"), entry("2", "notice"), entry("3", "notice"), entry("4", "notice"), entry("5", "assistant")];
    expect(noticeRun(entries, 3)).toEqual({ first: "2", length: 3 });
    expect(noticeRun(entries, 2)).toEqual({ first: "2", length: 3 });
  });

  it("treats a lone notice as a run of one", () => {
    expect(noticeRun([entry("1", "notice"), entry("2", "user")], 0)).toEqual({ first: "1", length: 1 });
  });
});
