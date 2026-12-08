import { beforeEach, expect, it } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { byUrgency, dueText } from "./MyWork";
import type { WorkItem } from "./types";

beforeEach(async () => { await i18n.changeLanguage("zh-CN"); });

it("orders by due date with undated items last and labels urgency", () => {
  const item = (number: number, due_date: string) => ({ number, due_date }) as WorkItem;
  const sorted = [item(1, ""), item(2, "2026-12-10"), item(3, "2026-12-01"), item(4, "2026-12-10")].sort(byUrgency);
  expect(sorted.map(i => i.number)).toEqual([3, 2, 4, 1]);
  expect(dueText("2026-12-05", "2026-12-08")).toEqual({ text: "逾期 3 天", tone: "late" });
  expect(dueText("2026-12-08", "2026-12-08")).toEqual({ text: "今天到期", tone: "soon" });
  expect(dueText("2026-12-10", "2026-12-08").tone).toBe("soon");
  expect(dueText("2026-12-20", "2026-12-08")).toEqual({ text: "12 天后到期", tone: "muted" });
  expect(dueText("", "2026-12-08").text).toBe("无截止日期");
});
