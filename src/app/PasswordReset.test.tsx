import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { PasswordReset } from "./PasswordReset";
import { Entry } from "./Entry";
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
async function input(name: string, value: string) {
  const element = document.querySelector<HTMLInputElement>(`input[name="${name}"]`)!;
  await act(async () => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(element, value); element.dispatchEvent(new Event("input", { bubbles: true })); });
}
async function submit(id: string) { await act(async () => document.getElementById(id)!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }))); }

it("sends a code, then resets with code and new password", async () => {
  const done = vi.fn();
  request.mockResolvedValueOnce(reply({ retry_after: 60, expires_in: 1800 })).mockResolvedValueOnce({ ok: true, status: 204, json: async () => ({}) });
  await act(async () => root.render(<PasswordReset onDone={done} onCancel={vi.fn()} />));
  expect(document.querySelector('input[name="code"]')).toBeNull();
  await input("email", "user@example.com"); await submit("password-reset-email");
  expect(request.mock.calls[0]![0]).toBe("/api/password-reset/code");
  expect(JSON.parse(request.mock.calls[0]![1].body)).toEqual({ email: "user@example.com" });
  expect(host.textContent).toContain(t("security:codeSent"));
  await input("code", "123456"); await input("new_password", "brand-new-pass"); await input("confirm_password", "brand-new-pass");
  await submit("password-reset");
  expect(request.mock.calls[1]![0]).toBe("/api/password-reset");
  expect(JSON.parse(request.mock.calls[1]![1].body)).toEqual({ email: "user@example.com", code: "123456", new_password: "brand-new-pass" });
  expect(done).toHaveBeenCalledOnce();
});

it("shows a reused password under the password field and other errors above the form", async () => {
  request.mockResolvedValueOnce(reply({ retry_after: 60, expires_in: 1800 }))
    .mockResolvedValueOnce(reply({ error: "Choose a password you have not used recently." }, 422))
    .mockResolvedValueOnce(reply({ error: "The reset code is invalid." }, 400));
  await act(async () => root.render(<PasswordReset onDone={vi.fn()} onCancel={vi.fn()} />));
  await input("email", "user@example.com"); await submit("password-reset-email");
  await input("code", "123456"); await input("new_password", "old-password"); await input("confirm_password", "old-password");
  await submit("password-reset");
  const field = document.querySelector('input[name="new_password"]')!.closest("[data-auto-field]")!;
  expect(field.textContent).toContain("Choose a password you have not used recently.");
  await input("new_password", "another-pass"); await input("confirm_password", "another-pass");
  await submit("password-reset");
  expect(document.querySelector('[role="alert"]')?.textContent).toContain("The reset code is invalid.");
  expect(field.textContent).not.toContain("Choose a password");
});

it("rejects mismatched confirmation locally", async () => {
  request.mockResolvedValueOnce(reply({ retry_after: 60, expires_in: 1800 }));
  await act(async () => root.render(<PasswordReset onDone={vi.fn()} onCancel={vi.fn()} />));
  await input("email", "user@example.com"); await submit("password-reset-email");
  await input("code", "123456"); await input("new_password", "brand-new-pass"); await input("confirm_password", "different-pass");
  await submit("password-reset");
  expect(request).toHaveBeenCalledTimes(1);
  expect(host.textContent).toContain(t("security:passwordMismatch"));
});

it("offers the forgot-password entry on sign-in only when platform mail can send codes", async () => {
  history.replaceState({}, "", "/en-US/login");
  const forgot = () => [...host.querySelectorAll("button")].find(value => value.textContent === t("security:forgotPassword"));
  request.mockResolvedValue(reply({ required: false, has_users: true, registration_enabled: false, password_reset: false }));
  await act(async () => root.render(<Entry error="" onReady={vi.fn()} />));
  expect(forgot()).toBeUndefined();
  await act(async () => root.render(null));
  request.mockResolvedValue(reply({ required: false, has_users: true, registration_enabled: false, password_reset: true }));
  await act(async () => root.render(<Entry error="" onReady={vi.fn()} />));
  await act(async () => forgot()!.click());
  expect(document.getElementById("password-reset-email")).not.toBeNull();
  expect(host.querySelector('input[name="password"]')).toBeNull();
});
