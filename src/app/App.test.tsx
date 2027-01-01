import { act } from "react";
import { createRoot,type Root } from "react-dom/client";
import { afterEach,beforeEach,expect,it,vi } from "vitest";
import { parseActions } from "../features/pipelines/actions-workflow";
import integrationCatalog from "../shared/workflow-contracts/workflow-integration-nodes.json";
import { DOCUMENT, review } from "../features/result-review/mock-review";
import { i18n, executionText, commonText } from "../shared/i18n/i18n";
import { setLocale } from "../shared/i18n/locale";
import { App } from "./App";
import { defaultSiteSettings, SiteSettingsContext } from "../shared/site/settings";
import { Entry } from "./Entry";
import { RepositoryMonitor,repositoryEventList } from "./pages/RepositoryMonitor";
import { navigate, parse } from "./router";
import { nav } from "./nav";

vi.mock("../features/pipelines/YamlEditor", () => ({
  YamlEditor: ({ value }: { value: string }) => <textarea aria-label="GitHub Actions YAML" value={value} readOnly />,
}));

let host: HTMLDivElement;
let root: Root;
let required: boolean;
let permissions: string[];
beforeEach(() => {
  void i18n.changeLanguage("zh-CN");
  localStorage.setItem("ui.locale", "zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  history.replaceState({}, "", "/zh-CN/workspaces/2/nodes");
  setLocale("zh-CN", false);
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  required = true;
  permissions = ["hosts.read"];
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("fetch", vi.fn(async (url: string) => ({ ok: true, status: 200, json: async () => {
    if (url === "/api/setup") return { required, has_users: true, registration_enabled: !required };
    if (url === "/api/workspaces/2/preferences") return {default_page_size:20,dictionaries:{}};
    if (url === "/api/me") return { user: { id: "1", name: "Existing owner", email: "owner@example.invalid", is_superadmin: false }, workspaces: [{ id: "2", name: "Existing workspace", slug: "ops", role_name: "拥有者", permissions }] };
    return { items: [], total: 0, page: 1, page_size: 20 };
  } })));
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const reviewPage = "/zh-CN/workspaces/2/result-reviews/5";
const reviewEndpoint = "/api/workspaces/2/result-reviews/5";
const openReviewPage = async () => {
  await act(async () => root.render(<App />));
  await act(async () => { await vi.dynamicImportSettled(); });
};

it("renders the review detail and returns to its originating URL", async () => {
  required = false;
  permissions = ["collaboration.read", "hosts.read"];
  const origin = "/zh-CN/workspaces/2/nodes?page=2";
  history.replaceState({}, "", origin);
  const fallback = fetch;
  const fetchReview = vi.fn(async (url: string, options?: RequestInit) => {
    if (url === reviewEndpoint) return Response.json(review());
    if (url === `${reviewEndpoint}/revisions/1`) return Response.json({ text: DOCUMENT });
    return fallback(url, options);
  });
  vi.stubGlobal("fetch", fetchReview);
  await act(async () => root.render(<App />));
  // Ordinary links from work items use the app's delegated link handling.
  const link = document.createElement("a");
  link.href = reviewPage;
  host.append(link);
  await act(async () => link.click());
  link.remove();
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(location.pathname).toBe(reviewPage);
  expect(host.querySelector("[data-result-review]")?.textContent).toContain("Release notes");
  const docLink = [...host.querySelectorAll<HTMLAnchorElement>("[data-result-review] a")]
    .find(anchor => anchor.textContent === commonText("resultReview:openDocument"))!;
  expect(parse(docLink.pathname, docLink.search)).toMatchObject({ workspace: "2", group: "collaboration", item: "knowledge" });
  expect(new URLSearchParams(docLink.search).get("doc")).toBe("42");
  expect(fetchReview).toHaveBeenCalledWith(reviewEndpoint, expect.anything());
  const back = [...host.querySelectorAll<HTMLButtonElement>("main header button")]
    .find(button => button.textContent === commonText("resultReview:back"))!;
  await act(async () => {
    const popped = new Promise<void>(resolve => window.addEventListener("popstate", () => resolve(), { once: true }));
    back.click();
    await popped;
  });
  expect(location.pathname + location.search).toBe(origin);
});

it("does not request a review without collaboration.read", async () => {
  required = false;
  history.replaceState({}, "", reviewPage);
  await openReviewPage();
  expect(host.querySelector("main [role=alert]")?.textContent).toBe(commonText("shell.forbidden"));
  expect(vi.mocked(fetch).mock.calls.some(([url]) => url === reviewEndpoint)).toBe(false);
});

it("shows the missing-review message and backs out of a direct link", async () => {
  required = false;
  permissions = ["collaboration.read"];
  history.replaceState({}, "", reviewPage);
  const fallback = fetch;
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => url === reviewEndpoint ?
    Response.json({ error: "Missing review" }, { status: 404 }) : fallback(url, options)));
  await openReviewPage();
  expect(host.querySelector("[data-review-unavailable]")?.textContent).toBe(commonText("resultReview:unavailable"));
  const back = [...host.querySelectorAll<HTMLButtonElement>("main header button")]
    .find(button => button.textContent === commonText("resultReview:back"))!;
  await act(async () => back.click());
  expect(parse()).toMatchObject({ group: "collaboration", item: "knowledge", mode: "list" });
});

it("keeps the page heading independent of the workspace timezone notice", async () => {
  required = false;
  permissions = ["hosts.read", "settings.update"];
  await act(async () => root.render(<App />));
  const heading = host.querySelector("h1")!;
  expect(heading).not.toBeNull();
  expect(heading.querySelector("a")).toBeNull();
  const timezoneLink = host.querySelector('a[href$="/workspace-settings/1/edit"]');
  expect(timezoneLink).not.toBeNull();
  expect(timezoneLink!.parentElement).toBe(heading.parentElement);
});

it("refreshes identity after saving a profile without replacing the mounted form", async () => {
  required = false;
  const original = fetch;
  let releaseIdentity!: (response: unknown) => void;
  let refresh = false;
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    if (url === "/api/profile/1") return { ok: true, status: 200, json: async () => ({ id: "1", name: "Owner", email: "owner@example.invalid", version: 1, current_password: "", new_password: "" }) };
    if (url === "/api/me" && refresh) return new Promise(resolve => { releaseIdentity = resolve; });
    return original(url, options);
  }));
  history.replaceState({}, "", "/zh-CN/account");
  await act(async () => root.render(<App />));
  const field = host.querySelector<HTMLInputElement>('input[name="name"]')!;
  expect(field).toBeTruthy();
  refresh = true;
  await act(async () => field.form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(releaseIdentity).toBeTypeOf("function");
  expect(host.querySelector('input[name="name"]')).toBe(field);
  await act(async () => releaseIdentity(await original("/api/me")));
  expect(host.querySelector('input[name="name"]')).toBe(field);
});
it("revalidates workspaces on every menu open while keeping the old list and page visible", async () => {
  required = false;
  const original = fetch;
  let releaseIdentity!: (response: unknown) => void;
  let reads = 0;
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    if (url === "/api/me" && ++reads > 1) return new Promise(resolve => { releaseIdentity = resolve; });
    return original(url, options);
  }));
  await act(async () => root.render(<App />));
  const table = host.querySelector("table");
  const trigger = host.querySelector<HTMLButtonElement>('button[aria-label="切换空间"]')!;
  expect(trigger).toBeTruthy();
  await act(async () => trigger.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })));
  expect(releaseIdentity).toBeTypeOf("function");
  expect(document.querySelector('[role="menu"]')?.textContent).toContain("Existing workspace");
  expect(vi.mocked(fetch).mock.calls.filter(([url])=>url==="/api/me").at(-1)?.[1]?.cache).toBe("no-store");
  expect(host.querySelector("table")).toBe(table);
  const response = await original("/api/me");
  const value = await response.json();
  value.workspaces.push({ ...value.workspaces[0], id: "3", name: "New workspace" });
  await act(async () => releaseIdentity({ ok: true, status: 200, json: async () => value }));
  expect(document.querySelector('[role="menu"]')?.textContent).toContain("New workspace");
  await act(async () => document.querySelector('[role="menu"]')!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
  const previousReads = reads;
  await act(async () => trigger.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })));
  expect(reads).toBeGreaterThan(previousReads);
  expect(document.querySelector('[role="menu"]')?.textContent).toContain("New workspace");
  await act(async () => releaseIdentity({ ok: false, status: 503, json: async () => ({ error: "temporarily offline" }) }));
  expect(host.querySelector("table")).toBe(table);
  expect(document.querySelector('[role="menu"]')?.textContent).toContain("New workspace");
});
it.each(["new", "42/edit"])("preserves a workspace form draft after renewal: %s", async mode => {
  required = false;
  permissions = ["variables.read", "variables.create", "variables.update"];
  const previous = fetch;
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    if (url === "/api/workspaces/2/variables/42") return { ok: true, status: 200, json: async () => ({id:"42",name:"existing",kind:"secret",scope:"global",scope_ref:"0",value:"",description:"saved",version:1}) };
    const response = await previous(url, options);
    if (url === "/api/me") return { ok: true, status: 200, json: async () => structuredClone(await response.json()) };
    return response;
  }));
  history.replaceState({}, "", `/zh-CN/workspaces/2/variables/${mode}`);
  await act(async () => root.render(<App />));
  const field = host.querySelector<HTMLTextAreaElement>('textarea[name="description"]')!;
  expect(field).toBeTruthy();
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, "unsaved draft");
    field.dispatchEvent(new Event("input", {bubbles:true}));
  });
  await act(async () => window.dispatchEvent(new Event("session:renewed")));
  expect(host.querySelector<HTMLTextAreaElement>('textarea[name="description"]')!.value).toBe("unsaved draft");
});
it("keeps shared branding and space selection before account actions in platform chrome", async () => {
  required = false;
  const previous = fetch;
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => url === "/api/me"
    ? { ok: true, status: 200, json: async () => ({ user: {id:"1",name:"Admin",email:"admin@example.invalid",is_superadmin:true},workspaces:[{id:"2",name:"Project",permissions:[]}] }) }
    : previous(url, options)));
  history.replaceState({}, "", "/zh-CN/platform/workspaces");
  await act(async () => root.render(<SiteSettingsContext.Provider value={{...defaultSiteSettings,site_name:"Example Console"}}><App /></SiteSettingsContext.Provider>));
  const header = host.querySelector("[data-app-header]")!;
  expect(header.textContent).toContain("Example Console");
  const buttons = [...header.querySelectorAll("button")];
  const switcher = buttons.findIndex(button => button.getAttribute("aria-label") === "切换空间");
  expect(switcher).toBeGreaterThanOrEqual(0);
  expect(switcher).toBeLessThan(buttons.findIndex(button => button.textContent?.includes("Admin")));
});
it("uses one account title and preserves profile fields with shared chrome", async () => {
  required = false;
  const previous = fetch;
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => url === "/api/profile/1"
    ? { ok:true,status:200,json:async()=>({id:"1",name:"Existing owner",email:"owner@example.invalid"}) }
    : previous(url, options)));
  history.replaceState({}, "", "/zh-CN/account");
  await act(async () => root.render(<App />));
  expect(host.querySelector("[data-app-header]")).not.toBeNull();
  expect(host.querySelectorAll("h1")).toHaveLength(1);
  expect(host.querySelector("[data-resource-heading]")).toBeNull();
  expect(host.querySelector<HTMLInputElement>('input[name="name"]')?.value).toBe("Existing owner");
  const header = host.querySelector("[data-app-header]")!;
  expect(header.querySelector('button[aria-label="切换空间"]')).not.toBeNull();
  expect([...header.querySelectorAll("button")].some(button => button.textContent?.includes("Existing owner"))).toBe(true);
  expect(header.textContent).not.toContain("owner@example.invalid");
  expect(host.querySelector('input[name="email"]')).toBeNull();
  expect(host.querySelector('main button[aria-label="主题"]')?.getAttribute("type")).toBe("button");
  const name = host.querySelector<HTMLInputElement>('input[name="name"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(name, "Unsaved name");
    name.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const security = [...host.querySelectorAll<HTMLButtonElement>('main nav button')].find(button => button.textContent === "账号安全")!;
  expect(security).toBeTruthy();
  await act(async () => security.click());
  expect(new URLSearchParams(location.search).get("section")).toBe("security");
  expect(host.querySelector<HTMLInputElement>('input[name="email"]')?.value).toBe("owner@example.invalid");
  expect(host.querySelector('input[name="new_password"]')).not.toBeNull();
  expect(host.querySelector('input[name="current_password"]')).not.toBeNull();
  expect(host.querySelector("[data-avatar-editor]")).toBeNull();
  await act(async () => [...host.querySelectorAll<HTMLButtonElement>('main nav button')].find(button => button.textContent === "基础资料")!.click());
  expect(host.querySelector<HTMLInputElement>('input[name="name"]')?.value).toBe("Unsaved name");
  expect(host.textContent).toContain("主题和语言立即生效并自动保存");
  const back = [...header.querySelectorAll("button")].find(button => button.textContent === commonText("account.back"))!;
  expect(back).toBeTruthy();
  expect(back.parentElement).toBe(header);
  expect(header.firstElementChild?.nextElementSibling).toBe(back);
  await act(async () => back.click());
  expect(location.pathname).toBe("/zh-CN/workspaces/2/dashboard");
});
it("keeps notification templates and deliveries in tabs under one grouped maintenance menu", async () => {
  required = false;
  permissions = ["notifications.read", "members.read", "roles.read", "ai-agents.read", "ai-models.read", "settings.read"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/notification-templates");
  await act(async () => root.render(<App />));
  const sidebar = host.querySelector('nav[aria-label="维护"]')!;
  expect([...sidebar.querySelectorAll("a")].map(a => a.textContent)).toEqual(["邮件", "短信", "第三方平台", "移动推送记录", "智能体", "成员", "角色", "模型", "配置项"]);
  expect(sidebar.querySelector('[aria-current="page"]')?.textContent).toBe("邮件");
  expect(sidebar.querySelector('[role="group"][aria-label="身份与权限"]')?.textContent).toContain("智能体成员角色");
  const related = host.querySelector('nav[aria-label="通知页面"]')!;
  expect([...related.querySelectorAll("a")].map(a => a.textContent)).toEqual(["邮件", "通知模板", "发送记录"]);
  expect(related.querySelector('[aria-current="page"]')?.textContent).toBe("通知模板");
  await act(async () => related.querySelectorAll<HTMLAnchorElement>("a")[2]!.click());
  expect(location.pathname).toBe("/zh-CN/workspaces/2/notification-deliveries");
  expect(host.querySelector('nav[aria-label="通知页面"] [aria-current="page"]')?.textContent).toBe("发送记录");
});
it("keeps templates and send records under the SMS or platform menu they were opened from", async () => {
  required = false;
  permissions = ["notifications.read"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/notification-channels?scope=sms");
  await act(async () => root.render(<App />));
  const sidebar = () => host.querySelector('nav[aria-label="维护"]')!;
  const tabs = () => host.querySelector('nav[aria-label="通知页面"]')!;
  expect(sidebar().querySelector('[aria-current="page"]')?.textContent).toBe("短信");
  expect([...tabs().querySelectorAll("a")].map(a => a.textContent)).toEqual(["短信", "通知模板", "发送记录"]);
  await act(async () => tabs().querySelectorAll<HTMLAnchorElement>("a")[1]!.click());
  expect(location.pathname).toBe("/zh-CN/workspaces/2/notification-templates");
  expect(new URLSearchParams(location.search).get("scope")).toBe("sms");
  expect(sidebar().querySelector('[aria-current="page"]')?.textContent).toBe("短信");
  expect([...tabs().querySelectorAll("a")].map(a => a.textContent)).toEqual(["短信", "通知模板", "发送记录"]);
  await act(async () => tabs().querySelectorAll<HTMLAnchorElement>("a")[2]!.click());
  expect(location.pathname).toBe("/zh-CN/workspaces/2/notification-deliveries");
  expect(sidebar().querySelector('[aria-current="page"]')?.textContent).toBe("短信");
  // A reload of a send-records page opened from the platform menu keeps that menu.
  await act(async () => root.unmount());
  root = createRoot(host);
  history.replaceState({}, "", "/zh-CN/workspaces/2/notification-deliveries?scope=platforms");
  await act(async () => root.render(<App />));
  expect(sidebar().querySelector('[aria-current="page"]')?.textContent).toBe("第三方平台");
  expect(tabs().querySelectorAll("a")[0]!.textContent).toBe("第三方平台");
  await act(async () => tabs().querySelectorAll<HTMLAnchorElement>("a")[0]!.click());
  expect(new URLSearchParams(location.search).get("scope")).toBe("platforms");
});
it("collapses maintenance groups and opens the notification group when entering SMS", async () => {
  required = false; permissions = ["notifications.read", "roles.read"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/roles");
  await act(async () => root.render(<App />));
  const group = host.querySelector('[role="group"][aria-label="通知"]')!;
  const button = group.querySelector("button")!;
  await act(async () => button.click());
  expect(button.getAttribute("aria-expanded")).toBe("false");
  expect(group.querySelector("[hidden]")).not.toBeNull();
  await act(async () => navigate({group:"ops",item:"notification-sms",mode:"list"}, {}));
  expect(new URLSearchParams(location.search).get("scope")).toBe("sms");
  expect(button.getAttribute("aria-expanded")).toBe("true");
  expect(group.querySelector('[aria-current="page"]')?.textContent).toBe("短信");
  const calls = vi.mocked(fetch).mock.calls.map(([url]) => String(url));
  expect(calls.some(url => url.includes("notification-channels?") && new URL(url, location.origin).searchParams.get("provider") === "Aliyun SMS,Tencent SMS")).toBe(true);
});
it("does not expose unauthorized maintenance sections or notification tabs", async () => {
  required = false;
  permissions = ["roles.read"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/roles");
  await act(async () => root.render(<App />));
  const sidebar = host.querySelector('nav[aria-label="维护"]')!;
  expect([...sidebar.querySelectorAll("a")].map(a => a.textContent)).toEqual(["角色"]);
  expect([...sidebar.querySelectorAll('[role="group"]')].map(e => e.getAttribute("aria-label"))).toEqual(["身份与权限"]);
});
it("uses the configured site name in the workspace header", async () => {
  required = false;
  await act(async () => root.render(<SiteSettingsContext.Provider value={{...defaultSiteSettings,site_name:"Example Console"}}><App /></SiteSettingsContext.Provider>));
  expect(host.querySelector("header a")?.textContent?.trim()).toBe("Example Console");
});
it("restores login redirect before mounting the user's default workspace", async () => {
  required = false;
  const target="/zh-CN/workspaces/2/nodes?tab=events#latest";
  history.replaceState({},"","/zh-CN/login?redirect="+encodeURIComponent(target));
  await act(async()=>root.render(<App/>));
  expect(location.pathname+location.search+location.hash).toBe(target);
});
it("reuses workspace preferences during ordinary navigation and refreshes after maintenance without unloading the page", async () => {
  required = false; permissions = ["hosts.read", "pipelines.read", "settings.read"];
  const original = vi.mocked(fetch).getMockImplementation()!;
  let preferenceReads = 0, failRefresh = false;
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    if (url === "/api/workspaces/2/preferences") { preferenceReads++; if (failRefresh) throw new TypeError("offline"); }
    return original(url);
  }));
  await act(async () => root.render(<App />));
  expect(preferenceReads).toBe(1);
  await act(async () => navigate({ group: "build", item: "pipelines", mode: "list" }, {}));
  expect(preferenceReads).toBe(1);
  expect(host.textContent).not.toContain("正在加载工作空间偏好");
  await act(async () => navigate({ group: "maintenance", item: "settings", mode: "list" }, {}));
  expect(preferenceReads).toBe(2);
  failRefresh = true;
  await act(async () => navigate({ group: "host", item: "hosts", mode: "list" }, {}));
  expect(preferenceReads).toBe(3);
  expect(host.querySelector("table")).not.toBeNull();
  expect(host.textContent).not.toContain("正在加载工作空间偏好");
});
it("waits for the new workspace's preferences without displaying the previous workspace's list", async () => {
  required = false;
  const original = vi.mocked(fetch).getMockImplementation()!;
  let resolvePreferences!: (response: unknown) => void;
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    if (url === "/api/me") return {ok:true,status:200,json:async()=>({user:{id:"1",name:"Owner",email:"owner@example.invalid",is_superadmin:false},workspaces:["2","3"].map(id=>({id,name:id,slug:id,role_name:"Owner",permissions:["hosts.read"]}))})};
    if (url === "/api/workspaces/3/preferences") return new Promise(resolve => { resolvePreferences = resolve; });
    return original(url);
  }));
  await act(async () => root.render(<App />));
  expect(host.querySelector("table")).not.toBeNull();
  await act(async () => navigate({workspace:"3",group:"host",item:"hosts",mode:"list"},{}));
  expect(host.textContent).toContain("正在加载工作空间偏好");
  expect(host.querySelector("table")).toBeNull();
  await act(async () => resolvePreferences({ok:true,status:200,json:async()=>({default_page_size:20,dictionaries:{}})}));
  expect(host.querySelector("table")).not.toBeNull();
});
it("shows initialization to an already authenticated legacy owner, who can defer without losing their route", async () => {
  await act(async () => root.render(<App />));
  expect(host.textContent).toContain("初始化平台超级管理员");
  expect(host.querySelector<HTMLInputElement>('input[name="password"]')?.minLength).toBe(8);
  expect(host.querySelector<HTMLInputElement>('input[name="confirm_password"]')?.minLength).toBe(8);
  const defer = [...host.querySelectorAll("button")].find(b => b.textContent === "稍后初始化，继续工作空间")!;
  expect(defer).toBeTruthy();
  await act(async () => defer.click());
  expect(host.textContent).not.toContain("初始化平台超级管理员");
  expect(location.pathname).toBe("/zh-CN/workspaces/2/nodes");
});
it("does not ask existing users to initialize an already initialized platform", async () => {
  required = false;
  await act(async () => root.render(<App />));
  expect(host.textContent).not.toContain("初始化平台超级管理员");
  expect(host.textContent).not.toContain("稍后初始化，继续工作空间");
});
it("offers the eight-character minimum on the registration form", async () => {
  required = false;
  const original = vi.mocked(fetch).getMockImplementation()!;
  vi.stubGlobal("fetch", vi.fn(async (url: string) => url === "/api/me"
    ? { ok: false, status: 401, json: async () => ({ error: "unauthorized" }) }
    : original(url)));
  await act(async () => root.render(<App />));
  await act(async () => [...host.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "还没有账号？注册")!.click());
  const password = host.querySelector<HTMLInputElement>('input[name="password"]')!;
  expect(password.minLength).toBe(8);
  expect(password.placeholder).toContain("至少 8");
});
it("moves an expired session to login with an explicit deep-link destination", async () => {
  required = false;
  await act(async () => root.render(<App />));
  history.replaceState({}, "", "/zh-CN/workspaces/2/code-connections/42?tab=events#latest");
  await act(async () => window.dispatchEvent(new Event("ferry:unauthorized")));
  expect(location.pathname).toBe("/zh-CN/login");
  expect(new URLSearchParams(location.search).get("redirect")).toBe("/zh-CN/workspaces/2/code-connections/42?tab=events#latest");
  expect(host.querySelector('input[name="password"]')).not.toBeNull();
});
it("shows sign-in immediately while setup is pending, preserves typed values on failure, and can retry first-time setup", async () => {
  let rejectSetup!: (error: Error) => void;
  vi.stubGlobal("fetch", vi.fn(() => new Promise((_resolve, reject) => { rejectSetup = reject; })));
  await act(async () => root.render(<Entry error="" onReady={() => {}} />));
  const email = host.querySelector<HTMLInputElement>('input[name="email"]')!;
  expect(email).not.toBeNull();
  expect(host.querySelector('input[name="password"]')).not.toBeNull();
  expect(host.textContent).not.toContain("正在检查平台初始化状态");
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(email, "typed@example.invalid");
    email.dispatchEvent(new Event("input", {bubbles:true}));
  });
  await act(async () => rejectSetup(new Error("network unavailable")));
  expect(host.querySelector<HTMLInputElement>('input[name="email"]')?.value).toBe("typed@example.invalid");
  vi.stubGlobal("fetch", vi.fn(async () => ({ok:true,status:200,json:async()=>({required:true,has_users:false,registration_enabled:false})})));
  const retry = [...host.querySelectorAll('button')].find(button => button.textContent === i18n.t("auth.recheck", {ns:"common-domain"}))!;
  expect(retry).toBeTruthy();
  await act(async () => retry.click());
  expect(host.textContent).toContain("初始化平台超级管理员");
  expect(host.textContent).not.toContain("正在检查平台初始化状态");
});
it("shows alert rules and events for the current host", async () => {
  required = false;
  permissions = ["hosts.read", "alerts.read", "alerts.create"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/nodes/42?tab=alerts");
  await act(async () => root.render(<App />));
  expect(host.querySelector('[role="tablist"][aria-label="主机报警记录"]')).not.toBeNull();
  expect(vi.mocked(fetch).mock.calls.some(([url]) => String(url).includes("/alert-rules?") && String(url).includes("target_ref=42"))).toBe(true);
  await act(async () => host.querySelector<HTMLButtonElement>('[role="tablist"][aria-label="主机报警记录"] button:last-child')!.click());
  expect(vi.mocked(fetch).mock.calls.some(([url]) => String(url).includes("/alert-events?") && String(url).includes("target_ref=42"))).toBe(true);
});

it("shows the host's preview tunnels in a host tab and creates them with the host locked", async () => {
  required = false;
  permissions = ["hosts.read", "holes.read", "holes.create"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/nodes/42?tab=holes");
  await act(async () => root.render(<App />));
  const tab = [...host.querySelectorAll<HTMLButtonElement>('[role="tab"]')].find(button => button.textContent === "预览穿透")!;
  expect(tab.getAttribute("aria-selected")).toBe("true");
  expect(vi.mocked(fetch).mock.calls.some(([url]) => String(url).includes("/holes?") && String(url).includes("host_id=42"))).toBe(true);
  const create = [...host.querySelectorAll("a")].find(link => link.textContent === "新建预览穿透")!;
  const target = new URL(create.getAttribute("href")!, location.origin);
  expect(target.pathname).toBe("/zh-CN/workspaces/2/holes/new");
  expect(target.searchParams.get("host_id")).toBe("42");
  expect(target.searchParams.get("return_to")).toBe("/zh-CN/workspaces/2/nodes/42?tab=holes");
  await act(async () => root.unmount());
  root = createRoot(host);
  history.replaceState({}, "", target.pathname + target.search);
  await act(async () => root.render(<App />));
  const hostField = [...host.querySelectorAll("label")].find(label => label.textContent?.startsWith("主机"))!.closest("div")!.parentElement!;
  expect(hostField.querySelector("button[role=combobox]:disabled, select:disabled, [data-disabled]")).not.toBeNull();
  await act(async () => root.unmount());
  root = createRoot(host);
  history.replaceState({}, "", "/zh-CN/workspaces/2/holes/new");
  await act(async () => root.render(<App />));
  const openField = [...host.querySelectorAll("label")].find(label => label.textContent?.startsWith("主机"))!.closest("div")!.parentElement!;
  expect(openField.querySelector("button[role=combobox]:disabled, select:disabled, [data-disabled]")).toBeNull();
});
it("keeps preview tunnels out of the host menu and hides the tab without holes.read", async () => {
  required = false;
  permissions = ["hosts.read", "holes.read"];
  await act(async () => root.render(<App />));
  expect(host.textContent).not.toContain("预览穿透");
  await act(async () => root.unmount());
  root = createRoot(host);
  permissions = ["hosts.read"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/nodes/42?tab=holes");
  await act(async () => root.render(<App />));
  expect([...host.querySelectorAll('[role="tab"]')].map(tab => tab.textContent)).not.toContain("预览穿透");
  expect(vi.mocked(fetch).mock.calls.some(([url]) => String(url).includes("/holes?"))).toBe(false);
});
it("opens a preview tunnel detail by direct link under hosts", async () => {
  required = false;
  permissions = ["hosts.read", "holes.read"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/holes/9");
  await act(async () => root.render(<App />));
  expect(host.querySelector('nav[aria-label="主机页面"]')).toBeNull();
  expect(host.querySelector("h1")?.textContent).toBe("预览穿透");
  // Hosts live under maintenance: the module and the hosts entry are both current.
  const current = [...host.querySelectorAll('[aria-current="page"]')].map(item => item.textContent);
  expect(current[0]).toBe("维护");
  expect(current).toContain("节点");
  expect(vi.mocked(fetch).mock.calls.some(([url]) => String(url) === "/api/workspaces/2/holes/9")).toBe(true);
});

it("keeps connection details in basic information and paged repository tabs", async () => {
  required = false;
  permissions = ["repositories.read", "repositories.update"];
  const original = vi.mocked(fetch).getMockImplementation()!;
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    if (url === "/api/workspaces/2/code-connections/42") return { ok: true, status: 200, json: async () => ({ id: "42", name: "Team Codeup", provider: "codeup", credential_id: "11", organization: "org", version: 1 }) };
    if (url.startsWith("/api/workspaces/2/code-connections/42/repositories")) {
      const second = new URL(url, location.origin).searchParams.get("page") === "2";
      return { ok: true, status: 200, json: async () => ({ items: [{ name: second ? "second" : "first", full_name: second ? "org/second" : "org/first", url: `https://git.example.invalid/${second ? "second" : "first"}.git`, default_branch: "main" }], has_more: !second }) };
    }
    return original(url, options);
  }));
  history.replaceState({}, "", "/zh-CN/workspaces/2/code-connections/42");
  await act(async () => root.render(<App />));
  const tabs = host.querySelector('[role="tablist"][aria-label="仓库连接详情"]')!;
  expect(tabs.textContent).toBe("基本信息仓库列表监控通知事件记录代码洞察");
  expect(host.textContent).toContain("Team Codeup");
  expect(vi.mocked(fetch).mock.calls.some(([url]) => String(url).includes("/42/repositories"))).toBe(false);
  await act(async () => tabs.querySelectorAll<HTMLButtonElement>('[role="tab"]')[1]!.focus());
  expect(location.search).toContain("tab=repositories");
  expect(host.querySelector('[role="tabpanel"]:not([hidden])')?.textContent).toContain("org/first");
  expect(host.textContent).not.toContain("共 0 条");
  await act(async () => [...host.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "分组")!.click());
  const namespace = [...host.querySelectorAll<HTMLButtonElement>('button')].find(button => button.textContent === "org")!;
  expect(namespace.textContent).toContain("org");
  await act(async () => namespace.click());
  expect([...host.querySelectorAll('tbody tr')].map(row => row.textContent).join(' ')).toContain("first");
  expect([...host.querySelectorAll('tbody tr')].map(row => row.textContent).join(' ')).toContain("second");
  expect(location.search).toContain("folder=org");
  await act(async () => [...host.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "列表")!.click());
  await act(async () => host.querySelector<HTMLButtonElement>('button[aria-label="下一页"]')!.click());
  expect(host.textContent).toContain("org/second");
  expect(host.querySelector<HTMLButtonElement>('button[aria-label="下一页"]')!.disabled).toBe(true);
  await act(async () => tabs.querySelectorAll<HTMLButtonElement>('[role="tab"]')[0]!.focus());
  expect(location.pathname).toBe("/zh-CN/workspaces/2/code-connections/42");
  expect(host.textContent).toContain("Team Codeup");
});

it("opens monitoring settings in a dedicated edit route and returns after saving", async () => {
  required = false;
  permissions = ["repositories.read", "repositories.update"];
  const original = vi.mocked(fetch).getMockImplementation()!;
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    if (url === "/api/workspaces/2/code-connections/42") return { ok: true, status: 200, json: async () => ({ id: "42", name: "Team Codeup", provider: "codeup", version: 1 }) };
    if (url === "/api/workspaces/2/code-connection-monitors/42") return { ok: true, status: 200, json: async () => ({ id: "42", provider: "codeup", enabled: true, all_repositories: false, repositories: "org/repo", events: ["push"], version: 3, has_secret: true, callback_path: "/api/repository-events/42" }) };
    return original(url, options);
  }));
  history.replaceState({}, "", "/zh-CN/workspaces/2/code-connections/42?tab=monitoring");
  await act(async () => root.render(<App />));
  expect(host.querySelector('[aria-label="仓库事件记录"]')).toBeNull();
  expect(host.textContent).toContain("已设置");
  const edit = [...host.querySelectorAll<HTMLAnchorElement>("a")].find(link => link.pathname.endsWith("/42/edit"))!;
  expect(edit).toBeDefined();
  await act(async () => { history.pushState({}, "", edit.href); window.dispatchEvent(new PopStateEvent("popstate")); });
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  const dialog = host.querySelector("form")!;
  expect(dialog.querySelector<HTMLTextAreaElement>("textarea")?.value).toBe("org/repo");
  expect(dialog.textContent).not.toContain("新增仓库");
  expect(dialog.textContent).not.toContain("删除仓库");
  await act(async () => dialog.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  const request = vi.mocked(fetch).mock.calls.find(([url, init]) => url === "/api/workspaces/2/code-connection-monitors/42" && init?.method === "PATCH");
  expect(JSON.parse(request?.[1]?.body as string)).toMatchObject({ enabled: true, all_repositories: false, repositories: "org/repo", events: ["push"], version: 3 });
  expect(location.pathname).toBe("/zh-CN/workspaces/2/code-connections/42");
  expect(location.search).toContain("tab=monitoring");
});

it("edits Git monitoring through a named Runner selector and polling-only events", async () => {
  required = false;
  permissions = ["repositories.read", "repositories.update", "hosts.read", "hosts.terminal"];
  const original = vi.mocked(fetch).getMockImplementation()!;
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    if (url === "/api/workspaces/2/code-connection-monitors/42") return { ok: true, status: 200, json: async () => ({ id: "42", provider: "git", mode: "poll", enabled: true, runner_id: "7", runner_name: "Build Runner", all_repositories: false, repositories: "https://git.example.invalid/org/repo.git", events: ["push", "tag.updated", "merge"], poll_status: "等待检查", version: 4 }) };
    if (url.startsWith("/api/workspaces/2/nodes?")) {
      const page = new URL(url, location.origin).searchParams.get("page");
      return { ok: true, status: 200, json: async () => ({ items: page === "1" ? [{ id: "8", name: "SSH host", connection: "ssh" }] : [{ id: "7", name: "Build Runner", connection: "runner" }], total: 101 }) };
    }
    return original(url, options);
  }));
  history.replaceState({}, "", "/zh-CN/workspaces/2/code-connections/42?tab=monitoring");
  await act(async () => root.render(<RepositoryMonitor workspace="2" connectionId="42" provider="git" permissions={new Set(permissions)} />));
  expect(host.textContent).toContain("Build Runner");
  expect(host.textContent).toContain("等待检查");
  expect(host.textContent).not.toContain("SHA256");
  await act(async () => navigate({ mode: "edit" }, { tab: "monitoring", return_to: location.pathname + location.search }));
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  const dialog = host.querySelector("form")!;
  expect(dialog.querySelector<HTMLTextAreaElement>("textarea")?.value).toBe("https://git.example.invalid/org/repo.git");
  expect(dialog.querySelector('[role="combobox"]')?.textContent).toContain("Build Runner");
  expect(dialog.textContent).not.toContain("SSH host");
  expect(dialog.textContent).not.toContain("全部仓库");
  expect(dialog.textContent).not.toContain("监控类型");
  expect(dialog.textContent).not.toContain("Webhook 验证密钥");
  expect(dialog.textContent).not.toContain("合并完成");
  expect(dialog.textContent).not.toContain("新增仓库");
  expect(dialog.textContent).toContain("更新标签");
  expect(dialog.querySelectorAll('[role="checkbox"]')).toHaveLength(6);
  expect(dialog.querySelectorAll('[role="switch"]')).toHaveLength(1);
  expect(vi.mocked(fetch).mock.calls.filter(([url]) => String(url).includes("/nodes?")).map(([url]) => new URL(String(url), location.origin).searchParams.get("page"))).toEqual(["1", "2"]);
  await act(async () => dialog.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  const request = vi.mocked(fetch).mock.calls.find(([url, init]) => url === "/api/workspaces/2/code-connection-monitors/42" && init?.method === "PATCH");
  expect(JSON.parse(request?.[1]?.body as string)).toMatchObject({ runner_id: "7", mode: "poll", all_repositories: false, poll_interval_minutes: 1, events: ["push", "tag.updated"], version: 4 });
});

it.each([["hosts.read"], ["hosts.terminal"]])("keeps Git monitoring read-only without both Runner permissions: %s", async permission => {
  history.replaceState({}, "", "/zh-CN/workspaces/2/code-connections/42?tab=monitoring");
  const original = vi.mocked(fetch).getMockImplementation()!;
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => url === "/api/workspaces/2/code-connection-monitors/42"
    ? { ok: true, status: 200, json: async () => ({ id: "42", provider: "git", mode: "poll", runner_id: "7", runner_name: "Build Runner", events: ["push"] }) }
    : original(url, options)));
  await act(async () => root.render(<RepositoryMonitor workspace="2" connectionId="42" provider="git" permissions={new Set(["repositories.read", "repositories.update", permission])} />));
  expect(host.textContent).toContain("Build Runner");
  expect(host.textContent).toContain("需要主机读取及终端执行权限");
  expect(host.querySelector('a[href*="/42/edit"]')).toBeNull();
  expect(vi.mocked(fetch).mock.calls.some(([url]) => String(url).includes("/nodes?"))).toBe(false);
});

it("uses the Git event set only for Git connection filters", () => {
  const options = (provider: string) => repositoryEventList("2", "42", provider).filters?.find(filter => filter.key === "event")?.options;
  expect(options("git")).toEqual(expect.arrayContaining([{ value: "tag.updated", label: "更新标签" }]));
  expect(options("git")).toHaveLength(6);
  expect(options("codeup")).not.toEqual(expect.arrayContaining([expect.objectContaining({ value: "tag.updated" })]));
  expect(options("codeup")).toEqual(expect.arrayContaining([expect.objectContaining({ value: "pull_request" }), expect.objectContaining({ value: "merge" })]));
});

it.each([false, true])("blocks Git monitoring without a selected Runner when option loading fails: %s", async failed => {
  history.replaceState({}, "", "/zh-CN/workspaces/2/code-connections/42?tab=monitoring");
  const original = vi.mocked(fetch).getMockImplementation()!;
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    if (url === "/api/workspaces/2/code-connection-monitors/42") return { ok: true, status: 200, json: async () => ({ id: "42", provider: "git", mode: "poll", runner_id: "", repositories: "https://git.example.invalid/org/repo.git", events: ["push"] }) };
    if (url.startsWith("/api/workspaces/2/nodes?")) return { ok: !failed, status: failed ? 403 : 200, json: async () => failed ? { error: "Runner access denied" } : { items: [], total: 0 } };
    return original(url, options);
  }));
  await act(async () => root.render(<RepositoryMonitor workspace="2" connectionId="42" provider="git" permissions={new Set(["repositories.read", "repositories.update", "hosts.read", "hosts.terminal"])} />));
  await act(async () => navigate({ mode: "edit" }, { tab: "monitoring", return_to: location.pathname + location.search }));
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  const dialog = host.querySelector("form")!;
  expect(dialog.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(true);
  if (failed) expect(dialog.querySelector('[role="alert"]')?.textContent).toContain("Runner access denied");
  await act(async () => dialog.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(vi.mocked(fetch).mock.calls.some(([, init]) => init?.method === "PATCH")).toBe(false);
});

it("scopes credential menus, lists and create payloads to the current module", async () => {
  required = false;
  permissions = ["credentials.read", "credentials.create"];
  for (const scope of ["host", "build", "deploy"] as const) {
    history.replaceState({}, "", `/zh-CN/workspaces/2/credentials?scope=${scope}`);
    await act(async () => { window.dispatchEvent(new PopStateEvent("popstate")); root.render(<App />); });
    const moduleName = { host: "维护", build: "仓库", deploy: "应用" }[scope];
    const credentialLink = host.querySelector(`nav[aria-label="${moduleName}"] a[aria-current="page"]`);
    expect(credentialLink?.textContent).toBe("凭据");
    expect(vi.mocked(fetch).mock.calls.some(([url]) => String(url).includes("/credentials?") && new URL(String(url), location.origin).searchParams.get("scope") === scope)).toBe(true);
    const create = [...host.querySelectorAll<HTMLButtonElement>('button')].find(button => button.textContent?.trim() === "创建")!;
    await act(async () => create.click());
    expect(location.search).toContain(`scope=${scope}`);
    const form = host.querySelector("main form") ?? host.querySelector("form")!;
    const input = form.querySelector<HTMLInputElement>('input[type="text"]')!;
    await act(async () => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, `${scope} login`); input.dispatchEvent(new Event("input", { bubbles: true })); });
    await act(async () => form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    const posted = [...vi.mocked(fetch).mock.calls].reverse().find(([url, options]) => String(url) === "/api/workspaces/2/credentials" && options?.method === "POST");
    expect(JSON.parse(String(posted?.[1]?.body)).scope).toBe(scope);
  }
});

it("blocks an editor with an unavailable node catalog and retries without creating a draft", async () => {
  required = false;
  permissions = ["workflows.read", "workflows.create"];
  const original = vi.mocked(fetch).getMockImplementation()!;
  let unavailable = true;
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    if (url.endsWith("/workflow-node-catalog")) return {ok:!unavailable,status:unavailable ? 503 : 200,json:async()=>unavailable ? {error:"Catalog unavailable"} : {nodes:integrationCatalog.nodes,packages:[]}};
    return original(url, options);
  }));
  history.replaceState({}, "", "/zh-CN/workspaces/2/workflows/new");
  await act(async () => root.render(<App />));
  expect(host.querySelector('[role="alert"]')?.textContent, host.textContent ?? "").toBe("Catalog unavailable");
  expect(host.querySelector(".react-flow")).toBeNull();
  unavailable = false;
  const retry = [...host.querySelectorAll("button")].find(button => button.textContent?.trim() === "重试")!;
  expect(retry).toBeDefined();
  await act(async () => retry.click());
  expect(host.textContent).not.toContain("Catalog unavailable");
  expect(host.querySelector(".react-flow")).toBeNull();
  expect(document.querySelector('[data-workflow-kind-step]')).toBeNull();
  const sourceStep = document.querySelector('[role="dialog"][data-workflow-creation-dialog] [data-workflow-source-step]')!;
  expect(sourceStep).not.toBeNull();
  const wizard = sourceStep.closest('[role="dialog"]')!;
  const next = (label: string) => act(async () => [...wizard.querySelectorAll<HTMLButtonElement>("footer button")].find(button => button.textContent === label)!.click());
  await next("下一步");
  const name = wizard.querySelector<HTMLInputElement>("[data-workflow-name-step] input")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(name, "Sample draft");
    name.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await next("进入画布");
  expect(host.querySelector(".react-flow")).not.toBeNull();
  // Pageview telemetry is allowed; opening/retrying the editor must not mutate business data.
  expect(vi.mocked(fetch).mock.calls.filter(([, options]) => options?.method === "POST").map(([url]) => String(url))).toEqual(["/api/monitor/pageview"]);
});

it("has one repository entry and no separate authorization tabs", async () => {
  required = false;
  permissions = ["repositories.read", "repositories.create", "credentials.read", "credentials.create"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/code-connections");
  await act(async () => root.render(<App />));
  const sidebar = host.querySelector('nav[aria-label="仓库"]')!;
  expect([...sidebar.querySelectorAll("a")].map(a => a.textContent)).toEqual(["仓库连接", "仓库事件", "凭据"]);
  expect(sidebar.querySelector('[aria-current="page"]')?.textContent).toBe("仓库连接");
  expect(host.querySelector('nav[aria-label="仓库页面"]')).toBeNull();
  expect(host.textContent).not.toContain("平台授权");
});
it("groups deployment history and configuration files under application deployment", async () => {
  required = false;
  permissions = ["deployments.read", "config-templates.read"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/config-templates");
  await act(async () => root.render(<App />));
  expect(host.querySelector('nav[aria-label="应用"]')?.textContent).toBe("应用部署");
  const pages = host.querySelector('nav[aria-label="应用部署页面"]')!;
  expect(pages.textContent).toBe("应用部署部署历史应用配置文件");
  expect(host.textContent).toContain("nginx.conf");
  expect(pages.querySelector('[aria-current="page"]')?.textContent).toBe("应用配置文件");
});
it("opens legacy repository authorization bookmarks as the unified repository list", async () => {
  required = false;
  permissions = ["repositories.read"];
  history.replaceState({}, "", "/zh-CN/ops/build/repository-auth/github");
  await act(async () => root.render(<App />));
  expect(host.querySelector("h1")?.textContent).toBe("仓库连接");
  expect(host.textContent).not.toContain("平台授权");
});
it("does not expose repository creation to a credentials-only role", async () => {
  required = false;
  permissions = ["credentials.read"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/credentials");
  await act(async () => root.render(<App />));
  expect([...host.querySelectorAll('nav[aria-label="工作流"] a')].map(a => a.textContent)).toEqual(["凭据"]);
  expect(host.querySelector('nav[aria-label="仓库"]')).toBeNull();
  expect([...host.querySelectorAll("button")].some(button => button.textContent === "新建")).toBe(false);
});
it("gives pipeline creation a full-page editor with its own action bar", async () => {
  required = false;
  permissions = ["pipelines.read", "pipelines.create", "pipelines.run"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/pipelines/new");
  await act(async () => root.render(<App />));
  expect(host.querySelector('nav[aria-label="模块"]')).toBeNull();
  expect(host.querySelector('nav[aria-label="构建"]')).toBeNull();
  expect(host.querySelector('[aria-label="流水线画布"]')).toBeNull();
  expect(document.querySelector('[data-workflow-kind-step]')).toBeNull();
  const sourceStep = document.querySelector('[role="dialog"][data-workflow-creation-dialog] [data-workflow-source-step]')!;
  expect(sourceStep).not.toBeNull();
  const wizard = sourceStep.closest('[role="dialog"]')!;
  const next = (label: string) => act(async () => [...wizard.querySelectorAll<HTMLButtonElement>("footer button")].find(button => button.textContent === label)!.click());
  await next("下一步");
  const name = wizard.querySelector<HTMLInputElement>("[data-workflow-name-step] input")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(name, "Sample draft");
    name.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await next("进入画布");
  expect(host.querySelector('input[aria-label="流水线名称"]')).not.toBeNull();
  expect(host.querySelector('button[value="save-run"]')?.textContent).toContain("保存并执行");
  expect(host.querySelector('[aria-label="流水线画布"]')).not.toBeNull();
  await act(async () => [...host.querySelectorAll<HTMLButtonElement>('button')].find(button => button.textContent === "高级 YAML")!.click());
  expect(host.querySelector('[aria-label="GitHub Actions YAML"]')).not.toBeNull();
  await act(async () => [...host.querySelectorAll<HTMLButtonElement>('[role="tab"]')].find(button => button.textContent === "可视化")!.click());
  expect(host.querySelector('[aria-label="流水线画布"]')).not.toBeNull();
  const settings = [...host.querySelectorAll("button")].find(button => button.textContent === "流水线设置")!;
  expect(settings.parentElement?.querySelector('[role="tablist"]')).not.toBeNull();
  expect(host.querySelectorAll('.react-flow__node')).toHaveLength(0);
  expect((host.querySelector('input[aria-label="流水线名称"]') as HTMLInputElement).value).toBe("Sample draft");
  await act(async () => [...host.querySelectorAll<HTMLButtonElement>('button')].find(button => button.textContent === "添加第一个任务")!.click());
  await act(async () => host.querySelector<HTMLButtonElement>('button[title="在此任务后添加串行任务"]')!.click());
  await act(async () => host.querySelector<HTMLButtonElement>('button[title="添加并行任务"]')!.click());
  await act(async () => [...host.querySelectorAll<HTMLButtonElement>('[data-id="job_1"] button')].find(button => button.textContent?.trim() === "添加步骤")!.dispatchEvent(new MouseEvent('pointerdown',{bubbles:true,button:0})));
  await act(async () => [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(item => item.textContent === executionText('shared.resource.cron.commandAction'))!.click());
  await act(async () => host.querySelector<HTMLButtonElement>('[data-id="job_3"] button[title="删除任务"]')!.click());
  expect(document.body.textContent).toContain('确认删除任务“新任务”？');
  await act(async () => [...document.body.querySelectorAll<HTMLButtonElement>('button')].find(button => button.textContent === '确认删除任务')!.click());
  await act(async () => host.querySelector<HTMLButtonElement>('button[role="tab"][aria-selected="false"]')!.click());
  const jobs = parseActions(host.querySelector<HTMLTextAreaElement>('textarea[aria-label="GitHub Actions YAML"]')!.value).jobs;
  expect(jobs.find(job => job.id === "job_2")?.needs).toEqual(["job_1"]);
  expect(jobs.find(job => job.id === "job_3")).toBeUndefined();
  expect(jobs.find(job => job.id === "job_1")?.steps).toHaveLength(2);
});
it("moves pipeline group filtering into a left directory", async () => {
  required = false;
  permissions = ["pipelines.read", "pipeline-groups.read", "pipeline-groups.create", "pipeline-environments.read"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/pipelines?page=3&at=120");
  await act(async () => root.render(<App />));
  const directory = host.querySelector('aside[aria-label="流水线分组"]')!;
  expect(directory.textContent).toContain("全部");
  expect(directory.textContent).toContain("未分组");
  expect(directory.textContent).not.toContain("执行环境");
  expect(host.querySelector('nav[aria-label="流水线页面"]')).toBeNull();
  await act(async () => (Array.from(directory.querySelectorAll("button")).find(button => button.textContent === "未分组")!).click());
  expect(location.search).toContain("group_id=0");
  expect(location.search).not.toContain("page=");
  expect(location.search).not.toContain("at=");
  expect(host.querySelector('aside[aria-label="流水线分组"] [aria-current="page"]')?.textContent).toBe("未分组");
  await act(async () => (directory.querySelector<HTMLButtonElement>('button[aria-label="新建分组"]')!).click());
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  expect(location.pathname).toBe("/zh-CN/workspaces/2/pipeline-groups/new");
  expect(host.querySelector("form")).not.toBeNull();
});
it("reorders pipeline groups from the directory", async () => {
  required = false;
  permissions = ["pipelines.read", "pipeline-groups.read", "pipeline-groups.update"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/pipelines");
  const original = vi.mocked(fetch);
  vi.stubGlobal("fetch", vi.fn(async (url: string, init?: RequestInit) => {
    if (url.includes("/pipeline-groups") && init?.method !== "PATCH") return { ok: true, status: 200, json: async () => ({ items: [
      { id: "1", name: "Alpha", position: 0, version: 1 },
      { id: "2", name: "Beta", position: 1, version: 1 },
    ], total: 2, page: 1, page_size: 200 }) };
    if (url.includes("/ordering")) return { ok: true, status: 200, json: async () => ({ ok: true }) };
    return original(url, init);
  }));
  await act(async () => root.render(<App />));
  expect(host.querySelector('button[aria-label="上移分组 Beta"]')).toBeNull();
  await act(async () => host.querySelector<HTMLButtonElement>('button[aria-label="操作 · Beta"]')!.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
  await act(async () => [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(item => item.textContent === "上移")!.click());
  const request = vi.mocked(fetch).mock.calls.find(([url, init]) => String(url).includes("pipeline-groups/ordering") && init?.method === "PATCH");
  expect(JSON.parse(request?.[1]?.body as string)).toEqual({ ids: ["2", "1"] });
});
it("shows host groups inside the host list without a separate menu page", async () => {
  required = false;
  permissions = ["hosts.read", "host-groups.read", "host-groups.create"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/nodes");
  await act(async () => root.render(<App />));
  expect(host.querySelector('nav[aria-label="主机页面"]')).toBeNull();
  const directory = host.querySelector('aside[aria-label="主机分组"]')!;
  expect(directory.textContent).toContain("全部");
  expect(directory.textContent).toContain("未分组");
  await act(async () => (directory.querySelector<HTMLButtonElement>('button[aria-label="新建分组"]')!).click());
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  expect(location.pathname).toBe("/zh-CN/workspaces/2/node-groups/new");
  expect(host.querySelector("form")).not.toBeNull();
});
it("redirects old group pages to the corresponding directory", async () => {
  required = false;
  permissions = ["hosts.read", "host-groups.read"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/node-groups/42");
  await act(async () => root.render(<App />));
  expect(location.pathname).toBe("/zh-CN/workspaces/2/nodes");
  expect(location.search).toContain("group_id=42");
});

it("keeps workspace settings usable after save and gives Cancel a read-only singleton destination", async () => {
  required = false;
  permissions = ["settings.read", "settings.update"];
  history.replaceState({}, "", "/zh-CN/workspaces/2/workspace-settings/1/edit");
  let timezone: string | null = null;
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit = {}) => ({ ok: true, status: 200, json: async () => {
    if (url === "/api/setup") return { required: false, has_users: true };
    if (url === "/api/me") return { user: { id: "1", name: "Owner", email: "owner@example.invalid", is_superadmin: false }, workspaces: [{ id: "2", name: "Workspace", slug: "ops", role_name: "Owner", permissions, timezone }] };
    if (url.endsWith("/preferences")) return { default_page_size: 20, dictionaries: {} };
    if (url.endsWith("/workspace-settings/1")) {
      if (init.method === "PATCH") timezone = JSON.parse(String(init.body)).timezone;
      return { id: "1", name: "Workspace", timezone, version: 7 };
    }
    return { items: [], total: 0, page: 1, page_size: 20 };
  } })));
  await act(async () => root.render(<App />));
  const information = nav.flatMap(group => group.items).find(item => item.key === "workspace-settings")!;
  expect(information.hidden).not.toBe(true);
  expect(information.parent).toBeUndefined();
  expect(host.querySelector('[data-avatar-editor]')).not.toBeNull();
  expect([...host.querySelectorAll('input')].some(input => input.value === 'Workspace')).toBe(true);
  const picker = host.querySelector<HTMLInputElement>('[role="combobox"]')!;
  const cancel = [...host.querySelectorAll("a")].find(link => link.textContent === commonText("common.cancel"))!;
  expect(parse(new URL(cancel.href).pathname)).toMatchObject({ item: "workspace-settings", id: "1", mode: "view" });
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(picker, "Asia/Kuala_Lumpur");
    picker.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(parse()).toMatchObject({ item: "workspace-settings", id: "1", mode: "view" });
  expect(host.textContent).toContain("Asia/Kuala_Lumpur");
  expect(host.textContent).not.toContain(commonText("shell.unavailable"));
  expect(host.querySelector('[role="combobox"]')).toBeNull();
  expect([...host.querySelectorAll("a")].some(link => link.textContent === commonText("common.edit") && link.getAttribute("href")?.endsWith("/workspace-settings/1/edit"))).toBe(true);
});
