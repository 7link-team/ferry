import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { BoardView } from "./BoardView";
import { builtInWorkflow, fieldsOf, keyFor, SchemesView } from "./SchemesView";
import { blankDraft, changes, input, missingField, switchKind, WorkItemForm } from "./WorkItemForm";
import { WorkItemDrawer } from "./WorkItemDrawer";
import { movesOf, type FieldDef, type Scheme, type ViewProps, type WorkItem } from "./types";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const field = (values: Partial<FieldDef>): FieldDef => ({ key: "f", name: "F", type: "text", required: false, max_length: 0, options: [], ...values });
const item = (values: Partial<WorkItem> = {}): WorkItem => ({
  id: "11", number: 7, kind: "task", parent_id: "0", title: "Write docs", description: "", status: "todo", priority: "medium",
  severity: "", assignee_kind: "", assignee_id: "0", assignee: null, start_date: "", due_date: "", estimate_minutes: 0, blocked_reason: "", blocked: null,
  conversation_id: "0", conversation_state: null, rank: "V", iteration_id: "0", milestone_id: "0", progress: null, overdue: false, created_at: 1, created_by: "1", updated_at: 1, closed_at: 0, ...values,
});
const flow = {
  stage: { key: "dev", name: "Developing", category: "in_progress" as const },
  next: [{ key: "qa", name: "QA", category: "review" as const }, { key: "cancelled", name: "Cancelled", category: "closed" as const }],
};

it("renders custom fields by type, marks required ones and counts text against its limit", async () => {
  const fields = [field({ key: "customer", name: "Customer", required: true, max_length: 50 }), field({ key: "budget", name: "Budget", type: "number" }),
    field({ key: "region", name: "Region", type: "select", options: ["APAC", "EMEA"] }), field({ key: "tags", name: "Tags", type: "multi_select", options: ["ui", "api"] })];
  const draft = { ...blankDraft("task"), custom_fields: { customer: "Acme", tags: ["api"] } };
  const onChange = vi.fn();
  await act(async () => root.render(<WorkItemForm workspace="1" draft={draft} fields={fields} parents={[]} assignees={[]} readOnly={false} onChange={onChange} />));
  const customer = host.querySelector('[data-form-field="wi-cf-customer"]')!;
  expect(customer.querySelector("[data-required]")?.textContent).toBe("*");
  expect(customer.querySelector("[data-char-count]")?.textContent).toBe("4/50");
  expect(host.querySelector<HTMLInputElement>("#wi-cf-customer")!.maxLength).toBe(50);
  expect(host.querySelector<HTMLInputElement>("#wi-cf-budget")!.type).toBe("number");
  expect([...host.querySelectorAll<HTMLOptionElement>("#wi-cf-region option")].map(o => o.value)).toEqual(["", "APAC", "EMEA"]);
  const boxes = [...host.querySelectorAll<HTMLInputElement>('#wi-cf-tags input[type="checkbox"]')];
  expect(boxes.map(b => b.checked)).toEqual([false, true]);
  await act(async () => boxes[0]!.click());
  expect(onChange.mock.calls[0]![0].custom_fields.tags).toEqual(["ui", "api"]);
  expect(missingField(fields, { ...draft, custom_fields: {} })?.key).toBe("customer");
  expect(missingField(fields, draft)).toBeUndefined();
});

it("sends only changed custom values, clears with null and drops them on a type change", () => {
  const before = { ...blankDraft("task"), custom_fields: { a: "x", b: 1 } };
  expect(changes(before, { ...before, custom_fields: { a: "y", b: 1 } })).toEqual({ custom_fields: { a: "y" } });
  expect(changes(before, { ...before, custom_fields: { a: "x" } })).toEqual({ custom_fields: { b: null } });
  expect(changes(before, { ...before, title: "t" })).toEqual({ title: "t" });
  expect(input({ ...blankDraft("task"), custom_fields: { a: "", b: [] } }).custom_fields).toBeUndefined();
  expect(input({ ...blankDraft("task"), custom_fields: { a: "v" } }).custom_fields).toEqual({ a: "v" });
  expect(switchKind(before, "defect").custom_fields).toEqual({});
});

it("offers the workflow's next statuses, by name, and moves by key", async () => {
  expect(movesOf(item(flow)).map(m => m.label)).toEqual(["QA", "Cancelled"]);
  expect(movesOf(item({ status: "todo" })).map(m => m.key)).toEqual(["in_progress", "closed"]);
  const current = item({ status: "in_progress", ...flow });
  const fetch = vi.fn(async (url: string, _init?: RequestInit) => json(url.endsWith("/events") || url.endsWith("/links") || url.includes("/test-cases") || url.includes("/work-items-similar") ? { items: [] } : url.endsWith("/worklogs") ? { items: [], logged_minutes: 0 } : current));
  vi.stubGlobal("fetch", fetch);
  await act(async () => root.render(<WorkItemDrawer workspace="1" id="11" permissions={new Set(["collaboration.read", "collaboration.update"])} parents={[]} assignees={[]} conversationHref={id => id} onClose={() => {}} onChanged={() => {}} />));
  await act(async () => {});
  const status = document.body.querySelector<HTMLSelectElement>("#wi-status")!;
  expect(status.value).toBe("dev");
  expect(Array.from(status.options, option => option.label)).toEqual(["Developing", "QA", "Cancelled"]);
  await act(async () => {
    status.value = "qa";
    status.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(fetch.mock.calls.some(([, init]) => init?.method === "PATCH")).toBe(false);
  const save = [...document.body.querySelectorAll<HTMLButtonElement>("[data-work-item-drawer] button")].find(button => button.textContent === "保存")!;
  await act(async () => save.click());
  const moved = fetch.mock.calls.find(([, init]) => init?.method === "PATCH")!;
  expect(JSON.parse(String(moved[1]!.body))).toEqual({ transition_to: "qa" });
});

it("lets a board card enter only columns holding an allowed status", async () => {
  vi.stubGlobal("matchMedia", (query: string) => ({ matches: false, media: query, addEventListener() {}, removeEventListener() {} }));
  const items = [item({ id: "1", status: "in_progress", ...flow })];
  const fetch = vi.fn(async (_url: string, init?: RequestInit) => json(init?.method === "POST" ? items[0] : { items, total: 1 }));
  vi.stubGlobal("fetch", fetch);
  const props: ViewProps = {
    workspace: "1", permissions: new Set(["collaboration.read", "collaboration.update"]),
    filters: { goal: "", assignee: "", kind: "", priority: "", range: "week", from: "", to: "" },
    range: { from: "2026-12-07", to: "2026-12-13" }, today: "2026-12-09", refreshKey: 0, open: vi.fn(), showList: vi.fn(), changed: vi.fn(),
  };
  await act(async () => root.render(<BoardView {...props} />));
  await act(async () => {});
  const card = host.querySelector('[data-card="1"]')!;
  expect(card.querySelector("[data-stage]")?.textContent).toBe("Developing");
  await act(async () => { card.dispatchEvent(new Event("dragstart", { bubbles: true })); });
  const refused = [...host.querySelectorAll("[data-column]")].filter(c => c.getAttribute("aria-disabled")).map(c => c.getAttribute("data-column"));
  expect(refused).toEqual(["todo", "done"]);
  const done = host.querySelector('[data-column="review"]')!;
  await act(async () => { done.dispatchEvent(new Event("drop", { bubbles: true, cancelable: true })); });
  const moved = fetch.mock.calls.find(([url]) => String(url).endsWith("/transition"))!;
  expect(JSON.parse(String(moved[1]!.body))).toEqual({ to: "qa" });
});

it("drafts from a sentence into the editor and saves only on Save", async () => {
  const scheme = (kind: Scheme["kind"]): Scheme => ({ kind, fields: [], workflow: null, updated_at: 0 });
  const drafted = { source: "rules", fields: [field({ key: "customer", name: "Customer", required: true, max_length: 100 }), field({ key: "region", name: "Region", type: "select", options: ["APAC", "EMEA"] })] };
  const fetch = vi.fn(async (url: string, init?: RequestInit) => {
    if (url.endsWith("/work-item-schemes-draft")) return json(drafted);
    if (init?.method === "PUT") return json({ ...scheme("task"), ...JSON.parse(String(init.body)) });
    return json({ items: (["goal", "requirement", "task", "defect"] as const).map(scheme), can_manage: true });
  });
  vi.stubGlobal("fetch", fetch);
  await act(async () => root.render(<SchemesView workspace="1" />));
  await act(async () => {});
  expect(host.querySelector("#draft-fields")).toBeNull();
  await act(async () => host.querySelector<HTMLButtonElement>('[data-open-draft="draft-fields"]')!.click());
  expect(host.querySelector("#draft-fields")).toBeNull();
  const box = document.body.querySelector<HTMLInputElement>("[role=dialog] #draft-fields")!;
  expect(box).not.toBeNull();
  expect(fetch.mock.calls.some(([url]) => url.endsWith("/work-item-schemes-draft"))).toBe(false);
  await act(async () => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(box, "Customer (text, required, max 100), Region: APAC/EMEA"); box.dispatchEvent(new Event("input", { bubbles: true })); });
  await act(async () => document.body.querySelector<HTMLButtonElement>('[data-draft="draft-fields"]')!.click());
  expect(host.querySelectorAll("[data-field-row]")).toHaveLength(2);
  expect(host.querySelector("[data-drafted]")).not.toBeNull();
  expect(fetch.mock.calls.some(([, init]) => init?.method === "PUT")).toBe(false);
  expect(host.querySelector("[data-unsaved]")).not.toBeNull();
  expect(host.querySelector('[data-kind-tab="task"]')!.getAttribute("aria-selected")).toBe("true");
  await act(async () => host.querySelector<HTMLButtonElement>("[data-save-scheme]")!.click());
  const put = fetch.mock.calls.find(([, init]) => init?.method === "PUT")!;
  expect(String(put[0])).toMatch(/\/work-item-schemes\/task$/);
  expect(JSON.parse(String(put[1]!.body))).toEqual({ fields: drafted.fields, workflow: null });
});

it("starts a custom workflow from the built-in one and keys new rows", () => {
  const workflow = builtInWorkflow("task");
  expect(workflow.statuses.map(s => s.key)).toEqual(["todo", "in_progress", "review", "done", "closed"]);
  expect(workflow.transitions).toContainEqual({ from: "review", to: "done" });
  expect(workflow.transitions).not.toContainEqual({ from: "todo", to: "done" });
  const taken = new Set(["customer"]);
  expect(keyFor("Customer", "field", 1, taken)).toBe("customer_2");
  expect(keyFor("客户", "field", 3, taken)).toBe("field_3");
  expect(fieldsOf([{ ...field({ key: "", name: " Region ", type: "select" }), optionsText: "APAC / EMEA, APAC" }])).toEqual([
    { key: "region", name: "Region", type: "select", required: false, max_length: 0, options: ["APAC", "EMEA"] },
  ]);
});

it("switches a type to custom statuses and edits where each one can move", async () => {
  const scheme = (kind: Scheme["kind"]): Scheme => ({ kind, fields: [], workflow: null, updated_at: 0 });
  const fetch = vi.fn(async (_url: string, init?: RequestInit) => init?.method === "PUT"
    ? json({ ...scheme("task"), ...JSON.parse(String(init.body)) })
    : json({ items: (["goal", "requirement", "task", "defect"] as const).map(scheme), can_manage: true }));
  vi.stubGlobal("fetch", fetch);
  await act(async () => root.render(<SchemesView workspace="1" />));
  await act(async () => {});
  expect(host.querySelector("[data-flow-preview]")).not.toBeNull();
  await act(async () => host.querySelector<HTMLInputElement>('[data-workflow-mode="custom"]')!.click());
  expect(host.querySelector("[data-flow-preview]")).toBeNull();
  expect(host.querySelectorAll("[data-status-row]")).toHaveLength(5);
  // todo -> review is not a default move; allow it.
  const todoToReview = host.querySelector<HTMLButtonElement>('[data-move-cell="0-2"]')!;
  expect(todoToReview.getAttribute("aria-pressed")).toBe("false");
  await act(async () => todoToReview.click());
  expect(todoToReview.getAttribute("aria-pressed")).toBe("true");
  await act(async () => host.querySelector<HTMLButtonElement>("[data-save-scheme]")!.click());
  const put = fetch.mock.calls.find(([, init]) => init?.method === "PUT")!;
  expect(JSON.parse(String(put[1]!.body)).workflow.transitions).toContainEqual({ from: "todo", to: "review" });
});
