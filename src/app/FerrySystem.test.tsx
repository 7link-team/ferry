import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import * as api from "../shared/api/api";
import { setLocale } from "../shared/i18n/locale";
import { FerrySystem } from "./FerrySystem";
import type { OverviewData } from "./ferry-system-data";
import { joinCommand } from "./FerrySystemMachines";

let root: Root;
let host: HTMLDivElement;
const route = { workspace: "_platform", group: "platform", mode: "list" } as const;

beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  setLocale("en-US", false);
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.restoreAllMocks();
});

it("shows the server verdict and unmet conditions, with links and terms under Details", async () => {
  const overview: OverviewData = {
    verdict: { level: "red", conditions: ["files"] },
    stopped_apps: [{ id: "1", workspace_id: "3", name: "App 1", machine: "Machine A" }],
    machines: [],
    files_without_copies: 2,
    details: { links: ["connection"], term: 8 },
  };
  vi.spyOn(api, "api").mockImplementation(async path => {
    if (path.endsWith("/protection")) return { switch_targets: [] };
    if (path.endsWith("/domain-certificate")) return { phase: "failed", error: "validation", entries: 0, confirmed: 0 };
    return overview;
  });
  await act(async () => root.render(<FerrySystem route={{ ...route, item: "ferry-system" }} />));
  expect(host.querySelector('[data-verdict]')?.getAttribute("data-verdict")).toBe("red");
  expect(host.textContent).toContain("Files missing copies: 2");
  expect(host.querySelector("[data-domain-certificate]")?.textContent).toContain("The issuer could not verify the domain.");
  expect(host.textContent).not.toContain("successful backup from the last");
  expect(host.querySelector("section details")?.hasAttribute("open")).toBe(false);
  expect(host.querySelector("details pre")?.textContent).toContain('"term": 8');
  expect(host.querySelector('a[href*="/workspaces/3/"]')?.textContent).toContain("App 1");
});

it("shows a failed upgrade and closes protection actions during maintenance", async () => {
  const overview: OverviewData = {
    verdict: { level: "grey", conditions: [] },
    stopped_apps: [], machines: [], details: {},
    upgrade: { version: "2.0.0", phase: "backup", failed: true, next_command: "ferry cluster upgrade --continue" },
  };
  vi.spyOn(api, "api").mockImplementation(async path => {
    if (path.endsWith("/protection")) return { maintenance: true, can_protect: true, switch_targets: ["20"] };
    if (path.endsWith("/domain-certificate")) return { phase: "unconfigured", entries: 0, confirmed: 0 };
    return overview;
  });
  await act(async () => root.render(<FerrySystem route={{ ...route, item: "ferry-system" }} />));
  const upgrade = host.querySelector("[data-system-upgrade]")!;
  expect(upgrade.textContent).toContain("2.0.0");
  expect(upgrade.textContent).toContain("Create backup");
  expect(upgrade.querySelector("[role=alert]")).not.toBeNull();
  expect(upgrade.querySelector("code")?.textContent).toBe("ferry cluster upgrade --continue");
  const protection = host.querySelector("[data-database-protection]")!;
  expect(protection.textContent).toContain("The database is under maintenance.");
  expect(protection.querySelector("button, form")).toBeNull();
});

it("shows exact file loss and reauthentication before removal", async () => {
  vi.spyOn(api, "api").mockImplementation(async path => {
    if (path.endsWith("/remove")) return { files_lost: 3, database: false };
    if (path.endsWith("/overview")) return { machines: [] };
    return { id: "20", role: "standby", state: "online", name: "Machine B" };
  });
  await act(async () => root.render(<FerrySystem route={{ ...route, item: "ferry-system-machines", id: "20", mode: "view" }} />));
  const remove = [...host.querySelectorAll("button")].find(button => button.textContent === "Remove machine")!;
  await act(async () => remove.click());
  const dialog = document.querySelector('[role="dialog"]')!;
  expect(dialog.textContent).toContain("Files permanently lost: 3");
  expect(dialog.querySelector('input[name="lost"]')).not.toBeNull();
  expect(dialog.querySelector('input[name="name"]')).not.toBeNull();
  expect(dialog.querySelector('input[name="password"]')).not.toBeNull();
  expect(dialog.querySelector("code")?.textContent).toContain("--confirm-lost 3");
});

it("keeps saved S3 keys out of the edit form and asks for two recovery passphrases", async () => {
  vi.spyOn(api, "api").mockResolvedValue({ target: "s3://bucket", available: true, configured_s3: true, secret_key: "must-not-render" });
  await act(async () => root.render(<FerrySystem route={{ ...route, item: "ferry-system-backups", id: "target", mode: "edit" }} />));
  expect(host.querySelector<HTMLInputElement>('input[name="secret_key"]')?.value).toBe("");
  expect(host.innerHTML).not.toContain("must-not-render");
  await act(async () => root.render(<FerrySystem route={{ ...route, item: "ferry-system-backups" }} />));
  const recovery = [...host.querySelectorAll("button")].find(button => button.textContent === "Download recovery file")!;
  await act(async () => recovery.click());
  const dialog = document.querySelector('[role="dialog"]')!;
  expect(dialog.querySelector('input[name="passphrase"]')).not.toBeNull();
  expect(dialog.querySelector('input[name="repeat"]')).not.toBeNull();
  expect(dialog.querySelector('input[name="password"]')).not.toBeNull();
});

it("shows who gains control before sharing and asks for reauthentication", async () => {
  const request = vi.spyOn(api, "api").mockImplementation(async path => {
    if (path.includes("/machine-controllers")) return { items: [{ id: "7", name: "Operator" }] };
    if (path.includes("workspaces?")) return { items: [{ id: "3", name: "Team" }] };
    if (path.endsWith("/overview")) return { machines: [] };
    return { id: "20", role: "server", state: "online", name: "Machine B" };
  });
  await act(async () => root.render(<FerrySystem route={{ ...route, item: "ferry-system-machines", id: "20", mode: "edit" }} />));
  const workspace = host.querySelector<HTMLSelectElement>("select")!;
  await act(async () => {
    workspace.value = "3";
    workspace.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(host.textContent).toContain("Operator");
  expect(host.querySelector('input[name="password"]')).not.toBeNull();
  expect(request.mock.calls.some(([, options]) => options?.method === "POST")).toBe(false);
});

it("blocks ending a share while it has a dependency", async () => {
  vi.spyOn(api, "api").mockImplementation(async path => {
    if (path.endsWith("/unshare")) return { dependencies: [{ id: "2", name: "Running application" }] };
    if (path.endsWith("/overview")) return { machines: [] };
    return { id: "20", role: "server", state: "online", name: "Machine B", share: { workspace_id: "3", workspace_name: "Team" } };
  });
  await act(async () => root.render(<FerrySystem route={{ ...route, item: "ferry-system-machines", id: "20", mode: "view" }} />));
  const endShare = host.querySelectorAll<HTMLButtonElement>("section button")[0]!;
  await act(async () => endShare.click());
  const dialog = document.querySelector('[role="dialog"]')!;
  expect(dialog.textContent).toContain("Running application");
  expect(dialog.querySelector('button[type="submit"], input[name="password"]')).toBeNull();
});

it("puts the join credential on stdin for every installation method", () => {
  const credential = { credential_id: "123", secret: "abc.def", addresses: ["10.0.0.1:7443"] };
  for (const way of ["service", "docker", "compose", "stack"] as const) {
    const command = joinCommand(credential, way, "test/node:1", "first", "second");
    const [before, after] = command.split(credential.secret);
    expect(before).toContain("printf");
    expect(after?.split("\n")[0]).toContain("|");
    expect(command.split(credential.secret)).toHaveLength(2);
    expect(command).toContain("10.0.0.1:7443");
    expect(command).not.toContain("--token abc.def");
    const replacement = joinCommand(credential, way, "test/node:1", "first", "second", "20");
    expect(replacement).toContain(way === "compose" ? '["cluster","replace","20","--join"'
      : way === "stack" ? "--replace '20'" : "cluster replace '20' --join");
  }
});
