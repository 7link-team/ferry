import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { blankDraft, WorkItemForm } from "./WorkItemForm";
import { firstChildKind, workItemListConfig } from "./WorkItemList";
import type { WorkItem } from "./types";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); });

it("marks the title required and counts it and the blocked reason against their limits", async () => {
  const draft = { ...blankDraft("task"), title: "x".repeat(200), blocked_reason: "等待" };
  await act(async () => root.render(<WorkItemForm workspace="1" draft={draft} parents={[]} assignees={[]} readOnly={false} onChange={() => {}} />));
  const title = host.querySelector('[data-form-field="wi-title"]')!;
  expect(title.querySelector("[data-required]")?.textContent).toBe("*");
  const count = title.querySelector("[data-char-count]")!;
  expect(count.textContent).toBe("200/200");
  expect(count.className).toContain("text-destructive");
  expect(host.querySelector<HTMLInputElement>("#wi-title")!.maxLength).toBe(200);
  expect(host.querySelector('[data-form-field="wi-blocked"] [data-char-count]')!.textContent).toBe("2/500");
  expect(host.querySelector('[data-form-field="wi-priority"] [data-required]')).toBeNull();
});

it("offers a sub-item on open rows: requirements under goals, tasks otherwise", async () => {
  const added = vi.fn();
  const config = workItemListConfig({}, () => {}, added);
  const action = config.actions![0]!;
  expect(action.permission).toBe("collaboration.create");
  const row = { id: "9", kind: "goal", status: "todo" } as WorkItem;
  expect(action.when!(row)).toBe(true);
  expect(action.when!({ ...row, status: "done" })).toBe(false);
  await action.action!(row);
  expect(added).toHaveBeenCalledWith(row);
  expect(firstChildKind("goal")).toBe("requirement");
  expect(firstChildKind("requirement")).toBe("task");
  expect(firstChildKind("defect")).toBe("task");
  expect(workItemListConfig({}, () => {}).actions).toBeUndefined();
});
