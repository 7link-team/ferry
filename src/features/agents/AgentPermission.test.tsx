import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ResourceForm } from "../../app/resources/ResourceForm";
import { i18n } from "../../shared/i18n/i18n";
import { agentsForms } from "./resource-config";

let root: Root, host: HTMLDivElement;
let bodies: Record<string, unknown>[];
let agent: Record<string, unknown>;
const models = [
  { id: "5", name: "Claude", kind: "cli", models: [], default_model: "", state: "enabled" },
  { id: "6", name: "API", kind: "api", models: ["m"], default_model: "m", state: "enabled" },
];

beforeEach(() => {
  void i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  Element.prototype.scrollIntoView ??= () => {};
  Element.prototype.hasPointerCapture ??= () => false;
  Element.prototype.releasePointerCapture ??= () => {};
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  bodies = [];
  agent = {
    id: "7", name: "Builder", role: "", platform_role_id: "0", description: "", owner_id: "1", owner_name: "Owner",
    runtime: "claude", model_profile_id: "5", model_profile_name: "Claude", model: "", host_id: "0",
    cwd: "", system_prompt: "", permission: "read_only", visibility: "workspace", state: "enabled", version: 2, revision_id: "9",
  };
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit = {}) => {
    if (init.method === "PATCH" || init.method === "PUT") {
      bodies.push(JSON.parse(String(init.body)));
      return { ok: true, status: 200, json: async () => agent };
    }
    if (url.includes("/ai-models?")) return { ok: true, status: 200, json: async () => ({ items: models, total: 2, page: 1, page_size: 200 }) };
    if (url.endsWith("/ai-agents/7")) return { ok: true, status: 200, json: async () => agent };
    return { ok: true, status: 200, json: async () => ({ items: [], total: 0, page: 1, page_size: 200 }) };
  }));
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

const render = async () => {
  const grants = new Set(["ai-agents.read", "ai-agents.update", "hosts.update", "ai-models.read"]);
  const config = agentsForms({ workspace: "ops", permissions: grants } as never)["ai-agents"]!;
  history.replaceState({}, "", "/zh-CN/workspaces/ops/ai-agents/7/edit");
  await act(async () => root.render(<ResourceForm config={config} workspace="ops" permissions={grants} />));
};
const permission = () => host.querySelector<HTMLButtonElement>('[role="combobox"][aria-label="工具许可"]');

it("lets an unpinned CLI Agent run native tools and saves the choice", async () => {
  await render();
  const trigger = permission()!;
  expect(trigger.textContent).toContain("只读");
  expect(host.textContent).toContain("可在执行会话的主机上运行命令（如 git、ffmpeg）");
  await act(async () => trigger.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
  const option = [...document.querySelectorAll<HTMLElement>('[role="option"]')].find((o) => o.textContent === "按原生请求授权")!;
  expect(option).toBeTruthy();
  await act(async () => {
    option.dispatchEvent(new PointerEvent("pointerup", { bubbles: true, button: 0, pointerType: "mouse" }));
    option.click();
  });
  expect(permission()!.textContent).toContain("按原生请求授权");
  await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(bodies).toHaveLength(1);
  expect(bodies[0]).toMatchObject({ permission: "on_request" });
});

it("has no tool permission for an API model", async () => {
  agent = { ...agent, runtime: "api", model_profile_id: "6", model_profile_name: "API" };
  await render();
  expect(host.textContent).toContain("Builder");
  expect(permission()).toBeNull();
});
