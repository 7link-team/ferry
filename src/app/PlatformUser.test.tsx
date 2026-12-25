import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { commonText as t, i18n } from "../shared/i18n/i18n";
import { platformUserForm } from "./PlatformUser";
import { ResourceForm } from "./resources/ResourceForm";

let root: Root, host: HTMLDivElement, sent: { url: string; method: string; body: Record<string, unknown> }[];
const user = { id: "2", name: "Ada", email: "ada@example.invalid", email_verified: true, avatar: null, active: true, is_superadmin: false, created_at: 1, last_login_at: 2, last_login_ip: "192.0.2.4", version: 3, new_password: "", admin_password: "" };
const security = {
  otp_enabled: true,
  sessions: [{ id: "21", ip: "198.51.100.9", user_agent: "", created_at: 1, seen_at: 1, current: false }],
  tokens: [{ id: "31", workspace_id: "7", workspace_name: "Team space", name: "Deploy script", prefix: "fat_abc", expires_at: 0, last_used_at: 0, created_at: 1 }],
};
const button = (text: string, within: ParentNode = document) => [...within.querySelectorAll("button")].find(node => node.textContent === text);
const type = async (name: string, value: string) => act(async () => {
  const input = document.querySelector<HTMLInputElement>(`input[name="${name}"]`)!;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
});
const show = async (editing: boolean) => {
  history.replaceState({}, "", `/zh-CN/workspaces/platform/users/2${editing ? "/edit" : ""}`);
  await act(async () => root.render(<ResourceForm config={platformUserForm(editing)} workspace="platform" permissions={new Set(["users.read", "users.update"])} />));
};
beforeEach(async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  await i18n.changeLanguage("zh-CN");
  host = document.createElement("div"); document.body.append(host); root = createRoot(host); sent = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit = {}) => {
    if (init.method && init.method !== "GET") sent.push({ url, method: init.method, body: JSON.parse(init.body as string) });
    return { ok: true, status: 200, json: async () => url.endsWith("/security") ? security : user };
  }));
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

it("shows everything the user's own profile holds, without password inputs", async () => {
  await show(false);
  for (const text of ["Ada", "ada@example.invalid", t("account.emailVerified"), "192.0.2.4", t("security:otpOn"), "198.51.100.9", "Deploy script", "Team space"])
    expect(host.innerHTML, text).toContain(text);
  expect(host.querySelector('input[type="password"]')).toBeNull();
});

it("resets the password together with the administrator's own", async () => {
  await show(true);
  expect(host.textContent).toContain(t("account.emailVerified"));
  await type("new_password", "Replacement-passphrase-2");
  await type("admin_password", "Administrator-passphrase-1");
  await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(sent).toHaveLength(1);
  expect(sent[0]!.url).toBe("/api/platform/users/2");
  expect(sent[0]!.body).toMatchObject({ name: "Ada", email: "ada@example.invalid", active: true, is_superadmin: false, version: 3, new_password: "Replacement-passphrase-2", admin_password: "Administrator-passphrase-1" });
});

it("turns the second factor off only after the administrator's password", async () => {
  await show(false);
  await act(async () => button(t("security:disableOtp"))!.click());
  const dialog = document.querySelector('[role="dialog"]')!;
  expect(button(t("security:confirm"), dialog)!.disabled).toBe(true);
  await type("admin_password", "Administrator-passphrase-1");
  await act(async () => button(t("security:confirm"), dialog)!.click());
  expect(sent).toEqual([{ url: "/api/platform/users/2/security", method: "PATCH", body: { action: "disable_otp", admin_password: "Administrator-passphrase-1" } }]);
});

it("names the device or token that is about to be withdrawn", async () => {
  await show(false);
  await act(async () => button(t("security:revokeToken"))!.click());
  expect(document.querySelector('[role="dialog"]')!.textContent).toContain("Deploy script");
  await act(async () => button(t("security:confirm"))!.click());
  expect(sent[0]!.body).toEqual({ action: "revoke_token", token_id: "31" });
});
