import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../shared/i18n/i18n";
import { setLocale } from "../shared/i18n/locale";
import { App } from "./App";
import { navigate } from "./router";

let host: HTMLDivElement;
let root: Root;
let superadmin: boolean;
let userId: string;
let workspaces: string[];

const open = async (path: string) => {
  await act(async () => root.unmount());
  root = createRoot(host);
  history.replaceState({}, "", path);
  await act(async () => root.render(<App />));
};
const url = () => location.pathname + location.search;

beforeEach(() => {
  localStorage.clear();
  void i18n.changeLanguage("zh-CN");
  localStorage.setItem("ui.locale", "zh-CN");
  setLocale("zh-CN", false);
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  superadmin = true;
  userId = "1";
  workspaces = ["2", "3"];
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("fetch", vi.fn(async (path: string) => ({ ok: true, status: 200, json: async () => {
    if (path === "/api/setup") return { required: false, has_users: true, registration_enabled: false };
    if (path.endsWith("/preferences")) return { default_page_size: 20, dictionaries: {} };
    if (path === "/api/me") return { user: { id: userId, name: "Admin", email: "admin@example.invalid", is_superadmin: superadmin }, workspaces: workspaces.map(id => ({ id, name: id, slug: `space-${id}`, role_name: "Owner", permissions: ["hosts.read"] })) };
    return { items: [], total: 0, page: 1, page_size: 20 };
  } })));
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

it("reopens the last page with its filters from the site root", async () => {
  await open("/zh-CN/workspaces/3/nodes?q=web");
  await open("/");
  expect(url()).toBe("/zh-CN/workspaces/3/nodes?q=web");
});
it("follows in-app navigation and reopens platform pages for administrators", async () => {
  await open("/zh-CN/workspaces/3/nodes");
  await act(async () => navigate({ workspace: "_platform", group: "platform", item: "users", mode: "list" }, {}));
  await open("/zh-CN");
  expect(url()).toBe("/zh-CN/platform/users");
});
it("opens the first workspace when nothing was opened before", async () => {
  await open("/");
  expect(url()).toBe("/zh-CN/workspaces/2/nodes");
});
it("opens the platform for an administrator without workspaces", async () => {
  workspaces = [];
  await open("/");
  expect(url()).toBe("/zh-CN/platform/workspaces");
});
it("ignores a workspace the account can no longer open", async () => {
  await open("/zh-CN/workspaces/3/nodes");
  workspaces = ["2"];
  await open("/");
  expect(url()).toBe("/zh-CN/workspaces/2/nodes");
});
it("ignores a platform page after administrator rights are removed", async () => {
  await open("/zh-CN/platform/users");
  superadmin = false;
  await open("/");
  expect(url()).toBe("/zh-CN/workspaces/2/nodes");
});
it("keeps accounts on the same browser apart", async () => {
  await open("/zh-CN/workspaces/3/nodes");
  userId = "9";
  await open("/");
  expect(url()).toBe("/zh-CN/workspaces/2/nodes");
});
it("does not remember authorization callbacks", async () => {
  await open("/zh-CN/workspaces/3/nodes");
  await open("/zh-CN/workspaces/2/nodes?authorization=connected&connection_id=5");
  await open("/");
  expect(url()).toBe("/zh-CN/workspaces/3/nodes");
});
it("reopens the last page after signing in", async () => {
  await open("/zh-CN/workspaces/3/nodes");
  await open("/zh-CN/login?redirect=%2F");
  expect(url()).toBe("/zh-CN/workspaces/3/nodes");
  await open("/zh-CN/login");
  expect(url()).toBe("/zh-CN/workspaces/3/nodes");
});
