import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { commonText as t, i18n } from "../shared/i18n/i18n";
import { setLocale } from "../shared/i18n/locale";
import { LocationAttribution, locationText } from "../shared/ip-location";
import { LoginHistory } from "./LoginHistory";
import { checking, type GeoStatus, PlatformGeoip } from "./PlatformGeoip";

let root: Root, host: HTMLDivElement;
const request = vi.fn();
beforeEach(async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  setLocale("en-US", false, false);
  await i18n.changeLanguage("en-US");
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  request.mockReset(); vi.stubGlobal("fetch", request);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });
const reply = (value: unknown, status = 200) => ({ ok: status < 400, status, json: async () => value });
const button = (text: string) => [...host.querySelectorAll("button")].find(value => value.textContent === text)!;

it("names places once, in the reader's language, and credits known sources", async () => {
  expect(locationText({ country: "MY", region: "Penang", city: "George Town" })).toBe("Malaysia · Penang · George Town");
  expect(locationText({ country: "SG", region: "Singapore", city: "Singapore" })).toBe("Singapore");
  expect(locationText({ country: "??", region: "", city: "" })).toBe("??");
  expect(locationText(null)).toBe("");
  setLocale("zh-CN", false);
  expect(locationText({ country: "SG", region: "Singapore", city: "Singapore" })).toBe("新加坡");
  setLocale("en-US", false);
  await act(async () => root.render(<LocationAttribution names={["dbip", "other"]} />));
  expect([...host.querySelectorAll("a")].map(link => link.href)).toEqual(["https://db-ip.com/"]);
  await act(async () => root.render(<LocationAttribution names={[]} />));
  expect(host.textContent).toBe("");
});

const record = { id: "1", user_id: "2", result: "failed", method: "password", reason: "password", ip: "198.51.100.9", user_agent: "", location: { country: "MY", region: "Penang", city: "" }, created_at: 1000 };
it("shows sign-ins page by page, and recovers from an error", async () => {
  request.mockResolvedValueOnce(reply({ error: "down" }, 500))
    .mockResolvedValueOnce(reply({ items: [record], total: 11, page: 1, page_size: 10, location_sources: ["ip2region"] }))
    .mockResolvedValueOnce(reply({ items: [{ ...record, id: "3", result: "success", method: "otp", reason: "", location: null }], total: 11, page: 2, page_size: 10 }));
  await act(async () => root.render(<LoginHistory endpoint="/platform/monitor/logins?user_id=2" />));
  expect(host.querySelector('[role="alert"]')).not.toBeNull();
  await act(async () => button(t("common.retry")).click());
  for (const text of [t("security:loginFailed"), t("security:loginReason.password"), "198.51.100.9", "Malaysia · Penang", "ip2region", "1 / 2"]) expect(host.textContent).toContain(text);
  await act(async () => button(t("security:nextPage")).click());
  expect(request.mock.calls[2]![0]).toBe("/api/platform/monitor/logins?user_id=2&page=2&page_size=10");
  expect(host.textContent).toContain(t("security:loginMethod.otp"));
  expect(button(t("security:nextPage")).disabled).toBe(true);
});

it("says when there is no history", async () => {
  request.mockResolvedValue(reply({ items: [], total: 0, page: 1, page_size: 10 }));
  await act(async () => root.render(<LoginHistory endpoint="/profile/logins" />));
  expect(host.textContent).toBe(t("security:noLogins"));
});

const DAY = 86_400_000, NOW = 1_798_000_000_000;
const database = { name: "dbip", loaded: true, built_at: NOW - DAY, updated_at: NOW, checked_at: NOW, next_at: NOW + DAY, size: 1 << 20, error: "", outdated: false };
const node = { worker_id: 1, hostname: "node-a", instance_id: "a", version: "1.0", online: true, current: true, reported_at: NOW, updating: false, databases: [database] };
const status: GeoStatus = { enabled: true, update_hours: 8, requested_at: 0, nodes: [node] };

it("waits for the nodes that can still answer a request, and not forever", () => {
  expect(checking(status)).toBe(false);
  expect(checking({ ...status, nodes: [{ ...node, updating: true }] })).toBe(true);
  const other = { ...node, worker_id: 2, reported_at: NOW - 20_000 };
  const asked = { ...status, requested_at: NOW - 5_000 };
  expect(checking({ ...asked, nodes: [node, other] })).toBe(true);
  expect(checking({ ...asked, nodes: [node, { ...other, online: false }, { ...other, databases: null }] })).toBe(false);
  expect(checking({ ...asked, requested_at: NOW - 11 * 60_000, nodes: [node, { ...other, reported_at: NOW - 12 * 60_000 }] })).toBe(false);
});

it("tells the nodes and their versions apart and asks for a check", async () => {
  const nodes = [node,
    { ...node, worker_id: 2, hostname: "node-b", version: "0.9", current: false, databases: [{ ...database, built_at: NOW - 40 * DAY, outdated: true }, { ...database, name: "geolite2", loaded: false, error: "download.maxmind.com: HTTP 401" }] },
    { ...node, worker_id: 3, hostname: "node-c", version: "0.8", current: false, databases: null }];
  const update = { id: "1", worker_id: 1, hostname: "node-a", name: "dbip", origin: "manual", result: "updated", built_before: NOW - 40 * DAY, built_at: NOW - DAY, source: "cdn.example", detail: "", duration_ms: 1500, created_at: NOW };
  const updates = { items: [update, { ...update, id: "2", result: "failed", source: "", detail: "all.example: HTTP 503" }], total: 11 };
  request.mockImplementation(async (url: string, init: RequestInit = {}) => init.method === "POST" ? { ok: true, status: 202, json: async () => ({}) }
    : reply(url.includes("/geoip/updates") ? updates : { ...status, nodes }));
  await act(async () => root.render(<PlatformGeoip />));
  expect(host.textContent).toContain(t("security:geoip.mixedServers", { versions: "1.0 / 0.9 / 0.8" }));
  expect(host.textContent).toContain(t("security:geoip.mixedData"));
  const parts = [...host.querySelectorAll("section")].map(part => part.textContent);
  expect(parts[0]).toContain(t("security:geoip.current"));
  expect(parts[1]).toContain(t("security:geoip.outdated"));
  expect(parts[1]).toContain("HTTP 401");
  expect(parts[2]).toContain(t("security:geoip.notReported"));
  for (const text of ["result.updated", "result.failed", "origin.manual"]) expect(parts[3]).toContain(t(`security:geoip.${text}`));
  expect(parts[3]).toContain("cdn.example");
  expect(parts[3]).toContain("all.example: HTTP 503");
  expect(parts[3]).toContain("1 / 2");
  await act(async () => button(t("security:geoip.checkNow")).click());
  expect(request.mock.calls.some(([url, init]) => url === "/api/platform/monitor/geoip/updates" && init.method === "POST")).toBe(true);
});

it("explains that nothing was downloaded, and that the feature is off", async () => {
  const unused = { ...database, loaded: false, built_at: 0, updated_at: 0, checked_at: 0, next_at: 0, size: null };
  const answer = (value: unknown) => request.mockImplementation(async (url: string) => reply(url.includes("/geoip/updates") ? { items: [], total: 0 } : value));
  answer({ ...status, nodes: [{ ...node, databases: [unused] }] });
  await act(async () => root.render(<PlatformGeoip />));
  expect(host.textContent).toContain(t("security:geoip.empty"));
  expect(host.textContent).toContain(t("security:geoip.historyEmpty"));
  await act(async () => root.unmount()); root = createRoot(host);
  answer({ ...status, enabled: false, nodes: [{ ...node, databases: [] }] });
  await act(async () => root.render(<PlatformGeoip />));
  expect(host.textContent).toContain(t("security:geoip.disabled"));
  expect(button(t("security:geoip.checkNow")).disabled).toBe(true);
});
