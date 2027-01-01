import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { PlanDialog } from "./PlanDialog";
import { ct } from "./types";

let host: HTMLDivElement, root: Root;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const json = (body: unknown) => new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
const button = (label: string) => [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.includes(label));

it("drafts release notes from finished work, asks before replacing, and saves them with the milestone", async () => {
  const calls: { url: string; method: string; body?: string }[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, init?: RequestInit) => {
    calls.push({ url, method: init?.method ?? "GET", ...(init?.body ? { body: String(init.body) } : {}) });
    if (url.endsWith("/release-draft")) return json({ markdown: "# MVP 1.0.0\n\n## 新功能\n\n- 扫码登录 (#3)\n" });
    if (url.endsWith("/work-items-assignees")) return json({ items: [{ kind: "agent", id: "9", name: "Writer", state: "enabled" }] });
    return json({ id: "5" });
  }));
  const permissions = new Set(["collaboration.read", "collaboration.update", "collaboration.create", "conversations.run"]);
  await act(async () => root.render(<PlanDialog workspace="1" kind="milestones" value={{ id: "5", name: "MVP", release_notes: "旧的说明" }} milestones={[]} permissions={permissions} onClose={() => {}} onSaved={() => {}} />));
  await act(async () => {});
  expect(document.querySelector("[data-release-notes]")).toBeTruthy();
  const trigger = document.querySelector<HTMLButtonElement>(`[aria-label="${ct("plan.releaseAgent")}"]`);
  expect(document.getElementById("plan-release-agent"), "the picker is not inline").toBeNull();
  expect(trigger).toBeTruthy();
  await act(async () => trigger!.click());
  const picker = document.querySelector<HTMLSelectElement>("#plan-release-agent")!;
  expect(picker).toBeTruthy();
  await act(async () => { picker.value = "agent:9"; picker.dispatchEvent(new Event("change", { bubbles: true })); });
  await act(async () => picker.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
  expect(document.getElementById("plan-release-agent")).toBeNull();
  // The old draft still requires a replacement confirmation below.
  expect(calls.some(c => c.method !== "GET")).toBe(false);

  // Written notes are not replaced on the first click.
  await act(async () => button(ct("plan.releaseDraft"))!.click());
  expect(calls.some(c => c.url.endsWith("/release-draft"))).toBe(false);
  await act(async () => button(ct("plan.releaseReplace"))!.click());
  await act(async () => {});
  expect(calls.filter(c => c.url.endsWith("/release-draft"))).toHaveLength(1);

  await act(async () => button("保存")!.click());
  await act(async () => {});
  const saved = calls.find(c => c.url.endsWith("/milestones/5/release-notes"));
  expect(saved?.method).toBe("PUT");
  expect(JSON.parse(saved!.body!).release_notes).toContain("扫码登录");
});

it("leaves release notes out of iterations and new milestones", async () => {
  vi.stubGlobal("fetch", vi.fn(async () => json({ items: [] })));
  const permissions = new Set(["collaboration.read", "collaboration.update", "collaboration.create"]);
  await act(async () => root.render(<PlanDialog workspace="1" kind="milestones" value={{}} milestones={[]} permissions={permissions} onClose={() => {}} onSaved={() => {}} />));
  expect(document.querySelector("[data-release-notes]")).toBeNull();
  await act(async () => root.render(<PlanDialog workspace="1" kind="iterations" value={{ id: "7", name: "S1" }} milestones={[]} permissions={permissions} onClose={() => {}} onSaved={() => {}} />));
  expect(document.querySelector("[data-release-notes]")).toBeNull();
});
