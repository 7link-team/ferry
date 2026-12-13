import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { ImportDialog, noteText } from "./ImportDialog";
import type { ImportResult } from "./import-api";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("en-US");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); vi.useRealTimers(); });

const json = (body: unknown) => new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
const result = (dry_run: boolean, extra: Partial<ImportResult> = {}): ImportResult => ({
  source: "jira", mapping: { title: "Summary", kind: "Issue Type", assignee: "Assignee" }, estimate_unit: "hours", create_plans: true, dry_run,
  values: {
    kind: [{ value: "Epic", count: 1, target: "goal", known: true }, { value: "Saga", count: 1, target: "task", known: false }],
    status: [], priority: [], severity: [],
    assignee: [{ value: "Nobody", count: 2, target: "", known: false, name: null }],
  },
  report: {
    created: 2, updated: 0, skipped: 1, links: 0, plans: [],
    rows: [
      { line: 2, key: "P-1", title: "Big", action: "create", reason: null, id: dry_run ? null : "9", number: dry_run ? null : 4, kind: "goal", notes: [{ code: "assignee_unmatched", value: "Nobody" }] },
      { line: 3, key: "P-2", title: "Small", action: "create", reason: null, id: null, number: null, kind: "task", notes: [] },
      { line: 4, key: "P-3", title: "", action: "skip", reason: "title_missing", id: null, number: null, kind: null, notes: [] },
    ],
  },
  ...extra,
});

it("uploads, previews again after a correction, then imports and reports", async () => {
  const calls: { url: string; body: unknown }[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, init?: RequestInit) => {
    calls.push({ url, body: typeof init?.body === "string" ? JSON.parse(init.body) : init?.body });
    if (url.endsWith("/preview")) return json(result(true, { encoding: "gbk", headers: ["Summary", "Issue Type", "Assignee"], rows: [["Big", "Epic", "Nobody"], ["Small", "Saga", "Nobody"], ["", "Task", ""]] }));
    const body = JSON.parse(String(init?.body));
    return json(result(body.dry_run));
  }));
  const imported = vi.fn();
  await act(async () => root.render(<ImportDialog workspace="1" people={[{ kind: "user", id: "1", name: "Owner 1" }]} onClose={() => {}} onImported={imported} />));
  const input = document.body.querySelector<HTMLInputElement>("[data-import-file]")!;
  const file = new File(["x"], "export.csv", { type: "text/csv" });
  Object.defineProperty(input, "files", { value: [file], configurable: true });
  await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
  await act(async () => {});
  expect(calls[0]!.url).toContain("/workspaces/1/work-items-import/preview");
  expect(calls[0]!.body).toBeInstanceOf(FormData);
  expect(document.body.querySelector("[data-import-summary]")!.textContent).toBe("export.csv · 3 rows · gbk");
  expect(document.body.querySelector<HTMLSelectElement>('[data-import-map="title"]')!.value).toBe("Summary");
  expect(document.body.querySelectorAll("[data-import-unknown]")).toHaveLength(2);
  expect(document.body.querySelector('[data-import-report="preview"]')).toBeNull();
  expect(document.body.querySelector<HTMLButtonElement>("[data-import-confirm]")!.disabled).toBe(true);
  const source = document.body.querySelector<HTMLInputElement>("#import-source-instance")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(source, "jira.example.test");
    source.dispatchEvent(new Event("input", { bubbles: true }));
  });
  // Correcting a value previews again with the correction.
  const saga = document.body.querySelector<HTMLSelectElement>('select[aria-label="Type: Saga"]')!;
  await act(async () => { saga.value = "requirement"; saga.dispatchEvent(new Event("change", { bubbles: true })); });
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 300)); });
  const again = calls[1]!.body as { dry_run: boolean; source_instance: string; values: Record<string, Record<string, string>>; rows: string[][] };
  expect(again.source_instance).toBe("jira.example.test");
  expect(again.dry_run).toBe(true);
  expect(again.values.kind).toEqual({ Saga: "requirement" });
  expect(again.rows).toHaveLength(3);
  expect(document.body.querySelector('[data-import-report="preview"]')!.textContent).toContain("Assignee “Nobody” is not a member here");
  const confirm = document.body.querySelector<HTMLButtonElement>("[data-import-confirm]")!;
  expect(confirm.textContent).toBe("Import 2 items");
  await act(async () => confirm.click());
  await act(async () => {});
  expect((calls.at(-1)!.body as { dry_run: boolean }).dry_run).toBe(false);
  expect(imported).toHaveBeenCalledTimes(1);
  const report = document.body.querySelector('[data-import-report="done"]')!;
  expect(report.querySelector('[data-count="created"]')!.textContent).toBe("2 created");
  expect(report.querySelectorAll('[data-import-row="skip"]')).toHaveLength(1);
  expect(report.textContent).toContain("Created #4");
  expect(report.textContent).toContain("No title in this row");
});

it("words every note the server can give", () => {
  for (const code of ["title_missing", "duplicate_key", "no_update_permission", "no_key", "title_truncated", "description_truncated", "assignee_unmatched", "date_invalid", "estimate_invalid", "start_after_due", "estimate_ignored", "iteration_ignored", "milestone_ignored", "plan_missing", "parent_missing", "parent_invalid", "kind_kept", "link_missing", "link_invalid"])
    expect(noteText({ code, value: "X" })).not.toContain("import.note");
});
