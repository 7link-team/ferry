import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { Breakdown, DefectTriage, Standup, triageChange } from "./Assist";
import type { TriageRow } from "./assist-api";
import { ct, type Assignee, type Iteration, type WorkItem } from "./types";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("en-US");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const button = (label: string) => [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.includes(label));
const settle = async () => { await act(async () => {}); await act(async () => {}); };
const item = (values: Partial<WorkItem>): WorkItem => ({
  id: "11", number: 11, kind: "requirement", parent_id: "0", title: "Scan to log in", description: "", status: "todo", priority: "medium",
  severity: "", assignee_kind: "", assignee_id: "0", assignee: null, start_date: "", due_date: "", estimate_minutes: 0, blocked_reason: "", blocked: null,
  conversation_id: "0", conversation_state: null, rank: "V", iteration_id: "0", milestone_id: "0", progress: null, overdue: false,
  created_at: 1, created_by: "1", updated_at: 1, closed_at: 0, ...values,
} as WorkItem);
const agents: Assignee[] = [{ kind: "user", id: "1", name: "Ann" }, { kind: "agent", id: "5", name: "Builder" }];
type Call = { url: string; method: string; body?: unknown };
function stub(handler: (url: string, method: string) => Response | undefined) {
  const calls: Call[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, init?: RequestInit) => {
    const method = init?.method ?? "GET";
    calls.push({ url, method, ...(init?.body ? { body: JSON.parse(String(init.body)) } : {}) });
    return handler(url, method) ?? json({}, 404);
  }));
  return calls;
}

it("proposes children from the description, creates the ticked ones, and offers the Agent", async () => {
  const calls = stub((url, method) => {
    if (url.endsWith("/work-items/11/breakdown") && method === "GET") return json({ kind: "task", items: [
      { title: "Show the QR code", description: "- refresh every minute", exists: false },
      { title: "Poll for the scan", description: "", exists: true },
    ] });
    if (url.endsWith("/work-items/11/breakdown") && method === "POST") return json({ items: [item({ id: "12" }), item({ id: "13" })] }, 201);
    if (url.endsWith("/work-items/11/breakdown/agent")) return json({ item: item({ id: "40", number: 40 }), run: item({ id: "40", conversation_id: "77" }) });
    return undefined;
  });
  const onCreated = vi.fn();
  await act(async () => root.render(<Breakdown workspace="1" item={item({})} assignees={agents} canRun conversationHref={id => `/c/${id}`} onCreated={onCreated} />));
  await act(async () => button(ct("assist.breakdown.open"))!.click());
  await settle();
  const rows = document.querySelectorAll("[data-proposal]");
  expect(rows).toHaveLength(2);
  expect(document.querySelector("[data-exists]"), "an existing child is pointed out").toBeTruthy();
  // The existing one starts unticked; a new row is added and titled.
  expect(button(ct("assist.breakdown.create", { count: 1 }))).toBeTruthy();
  await act(async () => button(ct("assist.breakdown.add"))!.click());
  const input = document.querySelector<HTMLInputElement>("#breakdown-11-2")!;
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  await act(async () => { setter.call(input, "Redirect after login"); input.dispatchEvent(new Event("input", { bubbles: true })); });
  await act(async () => button(ct("assist.breakdown.create", { count: 2 }))!.click());
  await settle();
  const created = calls.find(c => c.method === "POST" && c.url.endsWith("/breakdown"))!;
  expect(created.body).toEqual({ items: [{ title: "Show the QR code", description: "- refresh every minute" }, { title: "Redirect after login", description: "" }] });
  expect(onCreated).toHaveBeenCalled();
  expect(document.querySelector("[data-breakdown-panel]")).toBeNull();

  await act(async () => button(ct("assist.breakdown.open"))!.click());
  await settle();
  expect(document.querySelector("#breakdown-agent-11")).toBeNull();
  const trigger = document.querySelector<HTMLButtonElement>(`[aria-label="${ct("assist.breakdown.agent")}"]`)!;
  await act(async () => trigger.click());
  expect(calls.filter(c => c.url.endsWith("/breakdown/agent"))).toHaveLength(0);
  const picker = document.querySelector<HTMLSelectElement>("#breakdown-agent-11")!;
  await act(async () => { picker.value = "agent:5"; picker.dispatchEvent(new Event("change", { bubbles: true })); });
  await act(async () => button(ct("assist.breakdown.agent"))!.click());
  await settle();
  expect(calls.filter(c => c.url.endsWith("/breakdown/agent"))).toHaveLength(1);
  expect(calls.find(c => c.url.endsWith("/breakdown/agent"))?.body).toEqual({ agent_id: "5", note: "" });
  expect(document.querySelector("a[href='/c/77']")).toBeTruthy();
});

const triageRows: TriageRow[] = [
  { item: item({ id: "21", number: 21, kind: "defect", title: "App crashes at checkout", severity: "minor" }), suggestion: { severity: "critical", priority: "high", assignee: { kind: "user", id: "1", name: "Ann" }, assignee_reason: "parent", duplicate: { id: "22", number: 22, kind: "defect", title: "App crashes", status: "todo", score: 80 } } },
  { item: item({ id: "23", number: 23, kind: "defect", title: "Typo", severity: "minor", priority: "low" }), suggestion: { severity: "minor", priority: "low", assignee: null, assignee_reason: null, duplicate: null } },
  { item: item({ id: "24", number: 24, kind: "defect", title: "Save fails", severity: "minor" }), suggestion: { severity: "major", priority: "medium", assignee: null, assignee_reason: null, duplicate: null } },
];

it("accepts only what a suggestion changes", () => {
  expect(triageChange(triageRows[0]!)).toEqual({ severity: "critical", priority: "high", assignee_kind: "user", assignee_id: "1" });
  expect(triageChange(triageRows[1]!)).toEqual({});
  expect(triageChange(triageRows[2]!)).toEqual({ severity: "major" });
});

it("lists defects to triage and accepts one, all, or a duplicate", async () => {
  const calls = stub((url, method) => {
    if (url.endsWith("/defect-triage")) return json({ items: triageRows });
    if (url.endsWith("/work-items-assignees")) return json({ items: agents });
    if (method === "PATCH") return json(triageRows[0]!.item);
    if (url.endsWith("/links")) return json({ id: "1" }, 201);
    return undefined;
  });
  const permissions = new Set(["collaboration.read", "collaboration.update", "collaboration.create", "conversations.run"]);
  const changed = vi.fn();
  await act(async () => root.render(<DefectTriage workspace="1" permissions={permissions} refreshKey={0} open={() => {}} changed={changed} />));
  await settle();
  expect(document.querySelectorAll("[data-triage-row]")).toHaveLength(3);
  const accept = (id: string) => document.querySelector<HTMLButtonElement>(`[data-triage-row="${id}"] [data-triage-accept]`)!;
  expect(accept("23").disabled, "nothing to change").toBe(true);
  await act(async () => accept("21").click());
  await settle();
  expect(calls.filter(c => c.method === "PATCH").map(c => [c.url, c.body])).toEqual([["/api/workspaces/1/work-items/21", { severity: "critical", priority: "high", assignee_kind: "user", assignee_id: "1" }]]);
  expect(changed).toHaveBeenCalled();

  await act(async () => document.querySelector<HTMLButtonElement>("[data-triage-accept-all]")!.click());
  await settle();
  expect(calls.filter(c => c.method === "PATCH").map(c => c.url.split("/").pop())).toEqual(["21", "21", "24"]);

  await act(async () => button(ct("assist.triage.link"))!.click());
  await settle();
  expect(calls.find(c => c.url.endsWith("/work-items/21/links"))?.body).toEqual({ kind: "duplicates", target_id: "22" });
  expect(document.querySelector("[data-hand-to-agent='triage-agent']"), "the queue can go to an Agent").toBeTruthy();
});

it("stays hidden when nothing waits for triage", async () => {
  stub(url => url.endsWith("/defect-triage") ? json({ items: [] }) : undefined);
  await act(async () => root.render(<DefectTriage workspace="1" permissions={new Set(["collaboration.update"])} refreshKey={0} open={() => {}} changed={() => {}} />));
  await settle();
  expect(document.querySelector("[data-defect-triage]")).toBeNull();
});

it("drafts the standup for the current iteration, copies it and posts it into a group conversation", async () => {
  const calls = stub(url => {
    if (url.includes("/work-items-standup")) return json({ markdown: "# Standup · S1\n\n## Done\n\n- #3 Login", counts: { done: 1, in_progress: 0, stale: 0, blocked: 0, overdue: 0 } });
    if (url.includes("/conversations?")) return json({ items: [{ id: "70", title: "Team room", kind: "group", state: "active" }, { id: "71", title: "Private", kind: "private", state: "active" }] });
    if (url.endsWith("/conversations/70/messages")) return json({ id: "1" }, 202);
    return undefined;
  });
  const writeText = vi.fn(async () => {});
  Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
  const iterations = [{ id: "8", name: "S1", start_date: "2026-12-01", due_date: "2026-12-14", status: "active", milestone_id: "0" }] as Iteration[];
  const permissions = new Set(["collaboration.read", "conversations.read", "conversations.run"]);
  await act(async () => root.render(<Standup workspace="1" permissions={permissions} iterations={iterations} today="2026-12-09" assignees={agents} conversationHref={id => `/c/${id}`} openItem={() => {}} />));
  expect(document.querySelector("[data-hand-to-agent]"), "no Agent without the right to hand work over").toBeNull();
  await act(async () => document.querySelector<HTMLButtonElement>("[data-standup-draft]")!.click());
  await settle();
  expect(calls[0]!.url).toBe("/api/workspaces/1/work-items-standup?iteration_id=8&days=1&stale_days=3");
  expect(document.querySelector<HTMLTextAreaElement>("[data-standup-text]")!.value).toContain("#3 Login");
  await act(async () => button(ct("assist.standup.copy"))!.click());
  expect(writeText).toHaveBeenCalledWith(expect.stringContaining("#3 Login"));
  const room = document.querySelector<HTMLSelectElement>(`select[aria-label="${ct("assist.standup.room")}"]`)!;
  expect([...room.options].map(o => o.value)).toEqual(["", "70"]);
  await act(async () => { room.value = "70"; room.dispatchEvent(new Event("change", { bubbles: true })); });
  await act(async () => document.querySelector<HTMLButtonElement>("[data-standup-post]")!.click());
  await settle();
  const posted = calls.find(c => c.url.endsWith("/conversations/70/messages"))!;
  expect(posted.method).toBe("POST");
  expect((posted.body as { prompt: string }).prompt).toContain("#3 Login");
});
