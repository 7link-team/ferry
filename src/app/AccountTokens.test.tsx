import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AccountTokens } from "./AccountTokens";
import { commonText as t, i18n } from "../shared/i18n/i18n";

let root: Root, host: HTMLDivElement;
const request = vi.fn();
const writeText = vi.fn();
beforeEach(async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  await i18n.changeLanguage("en-US");
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  request.mockReset(); vi.stubGlobal("fetch", request);
  writeText.mockReset().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });
function reply(value: unknown, status = 200) { return { ok: status < 400, status, json: async () => value }; }
const button = (text: string) => [...document.querySelectorAll("button")].find(value => value.textContent === text);
async function input(selector: string, value: string) {
  const element = document.querySelector<HTMLInputElement | HTMLSelectElement>(selector)!;
  const prototype = element instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  await act(async () => { Object.getOwnPropertyDescriptor(prototype, "value")!.set!.call(element, value); element.dispatchEvent(new Event(element instanceof HTMLSelectElement ? "change" : "input", { bubbles: true })); });
}
const workspaces = [{ id: "1", name: "Ops" }, { id: "2", name: "Lab" }];
const secret = "fy_pat_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const listed = { id: "9", name: "ci", workspace_id: "2", prefix: secret.slice(0, 12), expires_at: 0, last_used_at: 0, created_at: 1 };

it("shows the new token once with copy, then lists only its prefix", async () => {
  request.mockResolvedValueOnce(reply({ items: [] }))
    .mockResolvedValueOnce(reply({ ...listed, token: secret }))
    .mockResolvedValueOnce(reply({ items: [listed] }));
  await act(async () => root.render(<AccountTokens workspaces={workspaces} />));
  expect(host.textContent).toContain(t("security:tokensEmpty"));
  await act(async () => button(t("security:createToken"))!.click());
  await input('input[name="token_name"]', "ci");
  await input('select[name="token_workspace"]', "2");
  await input('select[name="token_expiry"]', "30");
  await act(async () => document.getElementById("token-create")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(JSON.parse(request.mock.calls[1]![1].body)).toEqual({ name: "ci", workspace_id: "2", expires_in_days: 30 });
  const shown = document.querySelector<HTMLInputElement>('input[name="new_token"]')!;
  expect(shown.value).toBe(secret);
  await act(async () => button(t("security:copy"))!.click());
  expect(writeText).toHaveBeenCalledWith(secret);
  await act(async () => button(t("security:close"))!.click());
  expect(document.body.textContent).not.toContain(secret);
  expect(host.textContent).toContain(secret.slice(0, 12));
  expect(host.textContent).toContain("Lab");
});

it("omits expiry for tokens that never expire and blocks creation without a workspace", async () => {
  request.mockResolvedValueOnce(reply({ items: [] })).mockResolvedValueOnce(reply({ ...listed, token: secret })).mockResolvedValueOnce(reply({ items: [listed] }));
  await act(async () => root.render(<AccountTokens workspaces={workspaces} />));
  await act(async () => button(t("security:createToken"))!.click());
  await input('input[name="token_name"]', "deploy");
  await act(async () => document.getElementById("token-create")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(JSON.parse(request.mock.calls[1]![1].body)).toEqual({ name: "deploy", workspace_id: "1" });
  await act(async () => root.render(null));
  request.mockResolvedValueOnce(reply({ items: [] }));
  await act(async () => root.render(<AccountTokens workspaces={[]} />));
  expect(button(t("security:createToken"))!.disabled).toBe(true);
  expect(host.textContent).toContain(t("security:noWorkspaces"));
});

it("revokes a token after confirmation", async () => {
  request.mockResolvedValueOnce(reply({ items: [listed] })).mockResolvedValueOnce({ ok: true, status: 204, json: async () => ({}) }).mockResolvedValueOnce(reply({ items: [] }));
  await act(async () => root.render(<AccountTokens workspaces={workspaces} />));
  await act(async () => button(t("security:revokeToken"))!.click());
  expect(document.querySelector('[role="dialog"]')?.textContent).toContain(t("security:revokeTokenHelp"));
  await act(async () => button(t("security:confirm"))!.click());
  expect(request.mock.calls[1]![0]).toBe("/api/profile/tokens/9");
  expect(request.mock.calls[1]![1].method).toBe("DELETE");
  expect(host.textContent).toContain(t("security:tokensEmpty"));
});
