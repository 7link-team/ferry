import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { ResourceTable } from "../../app/resources/ResourceTable";
import { api } from "../../shared/api/api";
import { holesLists } from "./resource-config";

vi.mock("../../app/router", () => ({
  useRoute: () => ({ workspace: "ops", group: "host", item: "holes", mode: "list" }),
  useQueryValue: (_key: string, fallback: unknown) => [fallback, () => {}],
  useScrollSync: () => ({ current: null }),
  href: () => "/detail", navigate: vi.fn(),
}));
const items = vi.hoisted(() => ({ rows: [] as Record<string, unknown>[] }));
const hole = (patch: Record<string, unknown> = {}) => ({ id: "1", name: "Web", host_id: "3", host_name: "build-01", host_online: false, target_port: 5173, url: "/holes/abc/", state: "active",
  expires_at: 1, revoked_at: 0, probe_state: "unreachable", probe_error: "connection refused", probed_at: 0, active_connections: 0, created_by: "1", created_by_name: "Ada",
  source_kind: "manual", source_id: "0", source_ref: "", review_state: "none", ...patch });
vi.mock("../../shared/api/resource", async (original) => ({
  ...(await original<typeof import("../../shared/api/resource")>()),
  listResource: vi.fn(async () => ({ items: items.rows, total: items.rows.length, page: 1, page_size: 20 })),
}));
vi.mock("../../shared/api/api", async (original) => ({
  ...(await original<typeof import("../../shared/api/api")>()),
  api: vi.fn(async () => ({ workflow_id: "44" })),
}));

let root: Root;
let element: HTMLDivElement;
beforeEach(async () => {
  await i18n.changeLanguage("en-US");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  element = document.createElement("div"); document.body.append(element); root = createRoot(element);
  items.rows = [hole()];
});
afterEach(async () => { await act(async () => root.unmount()); element.remove(); localStorage.removeItem("ferry.refresh.holes"); vi.clearAllMocks(); });

const navigate = vi.fn();
const render = async (permissions = ["holes.read", "holes.update", "holes.delete"]) => {
  const config = holesLists({ workspace: "ops", navigate, href: (route) => `/runs/${route.id}` }).holes!;
  await act(async () => root.render(<ResourceTable config={config} workspace="ops" permissions={new Set(permissions)} />));
};
/** Everything a row offers, icons first, then its menu; unavailable actions end in " -". */
const offered = async (index: number) => {
  const row = element.querySelectorAll("tbody tr")[index]!, more = row.querySelector<HTMLButtonElement>("[data-row-actions-more]");
  const names = [...row.querySelectorAll("[data-row-action]")].map(node => `${node.getAttribute("aria-label")}${node.getAttribute("aria-disabled") ? " -" : ""}`);
  if (!more) return names;
  const key = (target: Element, value: string) => act(async () => { target.dispatchEvent(new KeyboardEvent("keydown", { key: value, bubbles: true })); });
  more.focus(); await key(more, "Enter");
  const items = [...document.querySelectorAll('[role="menuitem"]')].map(node => `${node.querySelector("span")!.firstChild!.textContent}${node.getAttribute("aria-disabled") ? " -" : ""}`);
  await key(document.querySelector('[role="menu"]')!, "Escape");
  return [...names, ...items];
};
const rowText = (index: number) => element.querySelectorAll("tbody tr")[index]!.textContent ?? "";

it("reserves a usable viewport for preview rows in constrained host tabs", async () => {
  await render();
  const viewport = element.querySelector("table")!.parentElement!;
  expect(viewport.style.minHeight).toBe("120px");
});

it("shows the source and review of manual and automatic previews and links to their owner", async () => {
  items.rows = [
    hole(),
    hole({ id: "2", source_kind: "pipeline", source_id: "81", source_ref: "build", review_state: "waiting" }),
    hole({ id: "3", source_kind: "workflow", source_id: "92", source_ref: "serve", review_state: "approved" }),
  ];
  await render(["holes.read", "holes.update", "pipelines.run"]);
  expect(rowText(0)).toContain("Manual");
  expect(rowText(0)).toContain("Not required");
  expect(rowText(1)).toContain("Waiting");
  expect(rowText(2)).toContain("Approved");
  const run = [...element.querySelectorAll("a")].find((link) => link.textContent === "Pipeline run · build")!;
  expect(run.getAttribute("href")).toBe("/runs/81");
  await act(async () => run.click());
  expect(navigate).toHaveBeenCalledWith({ workspace: "ops", group: "workflow", item: "runs", id: "81", mode: "view" }, {});
  const execution = [...element.querySelectorAll("button")].find((button) => button.textContent === "Workflow execution · serve")!;
  await act(async () => execution.click());
  expect(api).toHaveBeenCalledWith("/workspaces/ops/workflow-executions/92");
  expect(navigate).toHaveBeenLastCalledWith({ workspace: "ops", group: "workflow", item: "workflows", id: "44", mode: "view" }, { execution: "92" });
  // Same places in every row; only what applies differs.
  expect(await offered(0)).toEqual(["View", "Edit", "Copy link", "Open preview", "Check now", "Revoke", "Approve -", "Reject -"]);
  expect(await offered(1)).toEqual(["View", "Edit -", "Copy link", "Open preview", "Check now", "Revoke", "Approve", "Reject"]);
  expect(await offered(2)).toEqual(["View", "Edit -", "Copy link", "Open preview", "Check now", "Revoke", "Approve -", "Reject -"]);
});

it("does not let users review a source they cannot run", async () => {
  items.rows = [hole({ id: "2", source_kind: "workflow", source_id: "92", source_ref: "serve", review_state: "waiting" })];
  await render(["holes.read", "pipelines.run"]);
  expect(await offered(0)).toContain("Approve -");
});

it("refreshes every 5 seconds by default and renders host status and probe errors", async () => {
  await render();
  expect(element.querySelector('[role="timer"]')?.textContent).toBe("5s");
  expect(element.textContent).toContain("build-01");
  expect(element.textContent).toContain("Offline");
  expect(element.textContent).toContain("connection refused");
  expect(await offered(0)).toEqual(expect.arrayContaining(["Copy link", "Revoke"]));
});

it("keeps a stored refresh preference over the 5-second default", async () => {
  localStorage.setItem("ferry.refresh.holes", "30");
  await render();
  expect(element.querySelector('[role="timer"]')?.textContent).toBe("30s");
  localStorage.setItem("ferry.refresh.holes", "0");
  await act(async () => root.unmount());
  root = createRoot(element);
  await render();
  expect(element.querySelector('[role="timer"]')).toBeNull();
});
