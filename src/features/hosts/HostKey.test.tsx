import { act } from "react";
import { createRoot,type Root } from "react-dom/client";
import { afterEach,beforeEach,expect,it,vi } from "vitest";
import { commonText,i18n } from "../../shared/i18n/i18n";
import { HostKey } from "./HostKey";

const OLD = `SHA256:${"a".repeat(43)}`, NEW = `SHA256:${"b".repeat(43)}`;
const t = (key: string) => commonText(`resource-domain:hostKey.${key}`);
let root: Root, host: HTMLDivElement;
let calls: { path: string; method: string; body: unknown }[];
let presented: string;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  calls = []; presented = NEW;
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const path = String(input).replace("/api/workspaces/ops/nodes/7/", "");
    calls.push({ path, method: init?.method ?? "GET", body: JSON.parse(String(init?.body ?? "{}")) });
    const body = path === "host-key-checks" ? { recorded: OLD, presented, changed: presented !== OLD } : { ok: true, stderr: "" };
    return new Response(JSON.stringify(body), { headers: { "Content-Type": "application/json" } });
  }));
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });
const render = (props: { offline: boolean; canTrust: boolean }) =>
  act(async () => root.render(<HostKey workspace="ops" hostId="7" recorded={OLD} {...props} />));
const button = (label: string) => [...host.querySelectorAll("button")].find(node => node.textContent === label);

it("shows both fingerprints of an offline host and replaces it only after a click", async () => {
  await render({ offline: true, canTrust: true });
  expect(calls.map(call => call.path)).toEqual(["host-key-checks"]);
  const alert = host.querySelector('[role="alert"]')!;
  expect(alert.textContent).toContain(OLD);
  expect(alert.textContent).toContain(NEW);
  await act(async () => button(t("trust"))!.click());
  expect(calls[1]).toEqual({ path: "host-key", method: "PUT", body: { recorded: OLD, fingerprint: NEW } });
  expect(calls[2]!.path).toBe("connection-tests");
  expect(host.querySelector('[role="alert"]')).toBeNull();
  expect(host.querySelector('[role="status"]')!.textContent).toBe(t("connected"));
  expect(host.textContent).toContain(NEW);
  expect(host.textContent).not.toContain(OLD);
});

it("explains the missing permission instead of offering to trust", async () => {
  await render({ offline: true, canTrust: false });
  expect(host.textContent).toContain(t("needPermission"));
  expect(button(t("trust"))).toBeUndefined();
});

it("does not contact an online host until asked and confirms an unchanged key", async () => {
  presented = OLD;
  await render({ offline: false, canTrust: true });
  expect(calls).toEqual([]);
  await act(async () => button(t("check"))!.click());
  expect(host.querySelector('[role="status"]')!.textContent).toBe(t("same"));
  expect(button(t("trust"))).toBeUndefined();
});
