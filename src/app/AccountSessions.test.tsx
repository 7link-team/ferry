import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AccountSessions, deviceSummary } from "./AccountSessions";
import { commonText as t, i18n } from "../shared/i18n/i18n";

let root: Root, host: HTMLDivElement;
const request = vi.fn();
beforeEach(async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  await i18n.changeLanguage("en-US");
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  request.mockReset(); vi.stubGlobal("fetch", request);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });
function reply(value: unknown, status = 200) { return { ok: status < 400, status, json: async () => value }; }
const button = (text: string) => [...document.querySelectorAll("button")].find(value => value.textContent === text);
const sessions = { items: [
  { id: "11", ip: "203.0.113.5", user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36", created_at: 1, seen_at: 2, current: true },
  { id: "12", ip: "198.51.100.9", user_agent: "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1", created_at: 1, seen_at: 1, current: false },
] };

it("summarises common user agents and falls back for unknown ones", () => {
  expect(deviceSummary(sessions.items[0]!.user_agent)).toBe("Chrome · Windows");
  expect(deviceSummary(sessions.items[1]!.user_agent)).toBe("Safari · iOS");
  expect(deviceSummary("")).toBe(t("security:unknownDevice"));
});

it("marks the current session and offers sign-out only for other devices", async () => {
  request.mockResolvedValue(reply(sessions));
  await act(async () => root.render(<AccountSessions />));
  const rows = [...host.querySelectorAll("li")];
  expect(rows).toHaveLength(2);
  expect(rows[0]!.textContent).toContain(t("security:currentSession"));
  expect(rows[0]!.querySelector("button")).toBeNull();
  expect(rows[1]!.textContent).toContain("198.51.100.9");
  expect(rows[1]!.querySelector("button")?.textContent).toBe(t("security:revokeSession"));
});

it("signs out all other devices only after confirmation", async () => {
  request.mockResolvedValueOnce(reply(sessions)).mockResolvedValueOnce(reply({ revoked: 1 })).mockResolvedValueOnce(reply({ items: [sessions.items[0]] }));
  await act(async () => root.render(<AccountSessions />));
  await act(async () => button(t("security:revokeOthers"))!.click());
  expect(request).toHaveBeenCalledTimes(1);
  expect(document.querySelector('[role="dialog"]')?.textContent).toContain(t("security:revokeOthersHelp"));
  await act(async () => button(t("security:confirm"))!.click());
  expect(request.mock.calls[1]![0]).toBe("/api/profile/sessions");
  expect(request.mock.calls[1]![1].method).toBe("DELETE");
  expect(host.querySelectorAll("li")).toHaveLength(1);
});

it("revokes a single other device after confirmation", async () => {
  request.mockResolvedValueOnce(reply(sessions)).mockResolvedValueOnce({ ok: true, status: 204, json: async () => ({}) }).mockResolvedValueOnce(reply({ items: [sessions.items[0]] }));
  await act(async () => root.render(<AccountSessions />));
  await act(async () => host.querySelectorAll("li")[1]!.querySelector("button")!.click());
  await act(async () => button(t("security:confirm"))!.click());
  expect(request.mock.calls[1]![0]).toBe("/api/profile/sessions/12");
  expect(request.mock.calls[1]![1].method).toBe("DELETE");
});

it("shows a retry when the list cannot load", async () => {
  request.mockResolvedValueOnce(reply({ error: "Unavailable" }, 500)).mockResolvedValueOnce(reply(sessions));
  await act(async () => root.render(<AccountSessions />));
  expect(host.querySelector('[role="alert"]')?.textContent).toContain("Unavailable");
  await act(async () => button(t("security:retry"))!.click());
  expect(host.querySelectorAll("li")).toHaveLength(2);
});
