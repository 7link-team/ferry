import { act } from "react";
import { createRoot,type Root } from "react-dom/client";
import { afterEach,beforeEach,expect,it,vi } from "vitest";
import { DEFAULT_ACTIONS } from "../../features/pipelines/actions-workflow";
import { i18n } from "../../shared/i18n/i18n";
import { formConfigs } from "../resources";
import { ResourceActionDialog, ResourceForm } from "./ResourceForm";
import { notificationForms } from "../../features/notifications/resource-config";
import { activityList } from "../../features/activity/resource-config";
import { renderToStaticMarkup } from "react-dom/server";
vi.mock("../../features/pipelines/YamlEditor", () => ({
  YamlEditor: ({ value, readOnly, onChange }: { value: string; readOnly: boolean; onChange: (value: string) => void }) =>
    <textarea aria-label="GitHub Actions YAML" value={value} readOnly={readOnly} onChange={event => onChange(event.target.value)} />,
}));
let root: Root, host: HTMLDivElement, requests: { url: string; method: string | undefined; body: string | undefined }[];
let stored: Record<string, unknown>;
it("keeps resource groups and individual actions in read-only permission summaries", async () => {
  history.replaceState({}, "", "/zh-CN/workspaces/ops/variables/10");
  stored = { id: "10", permissions: ["hosts.read", "hosts.update", "pipelines.read", "legacy.action"], version: 1 };
  const config = { resource: "variables", heading: () => "Role", blank: {}, sections: [{ fields: [{ key: "permissions", label: "Permissions", type: "multiselect" as const, options: [
    { value: "hosts.read", label: "Read", group: "Hosts" }, { value: "hosts.update", label: "Update", group: "Hosts" },
    { value: "pipelines.read", label: "Read", group: "Pipelines" }, { value: "pipelines.delete", label: "Delete", group: "Pipelines" },
  ] }] }] };
  await act(async () => root.render(<ResourceForm config={config} workspace="ops" permissions={perms} />));
  const summary = host.querySelector('[data-multiselect-summary]')!;
  expect(summary.querySelector('section[aria-label="Hosts"]')?.querySelectorAll('li')).toHaveLength(2);
  expect(summary.querySelector('section[aria-label="Pipelines"]')?.textContent).toContain("Read");
  expect(summary.textContent).not.toContain("Delete");
  expect(summary.textContent).toContain("legacy.action");
  expect(summary.querySelectorAll('[role="checkbox"]')).toHaveLength(0);
});
const perms = new Set(["variables.read", "variables.update", "variables.reveal"]);

it("puts read-only clone and edit links in the heading when it owns the title", async () => {
  history.replaceState({}, "", "/zh-CN/workspaces/ops/variables/10");
  stored = { id: "10", name: "Named variable", version: 1 };
  const config = { resource: "variables", heading: (row: { name: string }) => row.name,
    blank: { name: "" }, sections: [{ fields: [{ key: "name", label: "Name", type: "text" as const }] }] };
  const permissions = new Set(["variables.read", "variables.create", "variables.update"]);
  const clone = 'a[href*="copy=10"]';
  const edit = 'a[href*="/10/edit"]';
  await act(async () => root.render(<ResourceForm config={config} workspace="ops" permissions={permissions} />));
  const actions = host.querySelector("[data-resource-heading-actions]")!;
  expect(actions.closest("header")?.querySelector("h2")?.textContent).toBe("Named variable");
  expect(actions.querySelector(clone)).not.toBeNull();
  expect(actions.querySelector(edit)).not.toBeNull();
  expect(host.querySelectorAll(clone)).toHaveLength(1);
  expect(host.querySelectorAll(edit)).toHaveLength(1);

  await act(async () => root.render(<ResourceForm config={config} workspace="ops" permissions={permissions} showHeading={false} />));
  expect(host.querySelector("[data-resource-heading-actions]")).toBeNull();
  expect(host.querySelector(clone)).not.toBeNull();
  expect(host.querySelector(edit)).not.toBeNull();
});

it.each([
  ["email", "notification-channels", "SMTP", ["SMTP"]],
  ["sms", "notification-sms", "Aliyun SMS", ["Aliyun SMS", "Tencent SMS"]],
  ["platforms", "notification-platforms", "WeCom", ["WeCom", "DingTalk", "Feishu", "Lark", "Slack", "Telegram", "Discord", "Google Chat", "Webhook"]],
] as const)("keeps %s notification creation in its channel category", async (scope, key, provider, providers) => {
  history.replaceState({}, "", `/zh-CN/workspaces/ops/notification-channels/new?scope=${scope}`);
  const config = notificationForms({ workspace: "ops", navigate: () => {} })[key]!;
  const fields = config.sections.flatMap(section => section.fields);
  expect(fields.find(field => field.key === "provider")!.options).toEqual(providers.map(value => ({ value, label: value })));
  await act(async () => root.render(<ResourceForm config={config} workspace="ops" permissions={new Set(["notifications.create", "notifications.read"])} />));
  const frame = [...host.querySelectorAll('[data-auto-field]')].find(el => el.querySelector('[role="combobox"]')?.textContent === provider)!;
  expect(frame).toBeTruthy();
  expect((frame.querySelector('[role="combobox"]') as HTMLButtonElement).disabled).toBe(scope === "email");
  expect(!!host.querySelector('button[name="language"]')).toBe(scope !== "sms");
});

it("shows and preserves the saved notification language on edit", async () => {
  history.replaceState({}, "", "/zh-CN/workspaces/ops/notification-channels/10/edit?scope=email");
  stored = { id: "10", name: "Mail", provider: "SMTP", language: "ms-MY", enabled: true, version: 3, role_ids: [], host: "smtp.example.invalid", port: 587, security: "starttls", from: "sender@example.invalid", recipients: [] };
  const config = notificationForms({ workspace: "ops", navigate: () => {} })["notification-channels"]!;
  await act(async () => root.render(<ResourceForm config={config} workspace="ops" permissions={new Set(["notifications.read", "notifications.update"])} />));
  expect(host.querySelector('button[name="language"]')?.textContent).toContain("Bahasa Melayu");
  await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  const saved = requests.find(request => request.method === "PATCH")!;
  expect(JSON.parse(saved.body!)).toMatchObject({ provider: "SMTP", language: "ms-MY", version: 3 });
});

it("identifies audit targets by their recorded name and resource ID without inventing missing names", () => {
  const render = activityList().columns.find(column => column.key === "resource_id")!.render!;
  const row = { id: "1", actor_name: "Owner", action: "delete", resource: "hosts", resource_id: "987654321", details: { name: "<old host>" }, created_at: 1 };
  expect(renderToStaticMarkup(<>{render(row)}</>)).toContain("&lt;old host&gt;");
  expect(renderToStaticMarkup(<>{render(row)}</>)).toContain("987654321");
  expect(renderToStaticMarkup(<>{render({ ...row, details: null })}</>)).toContain("987654321");
  expect(renderToStaticMarkup(<>{render({ ...row, resource_id: "0", details: {} })}</>)).toContain("—");
});

it("explains conversation appearance changes and distinguishes current names from snapshots", async () => {
  await i18n.changeLanguage("zh-CN");
  try {
    const columns = activityList().columns;
    const row = { id: "1", actor_name: "Owner", action: "update", resource: "conversations", resource_id: "113508939366141952", resource_name: "验收会话", details: { appearance: { color: "#d8e9df", image: null, pattern: "diagonal" } }, created_at: 1 };
    const cell = (key: string, value = row) => renderToStaticMarkup(<>{columns.find(c => c.key === key)!.render!(value)}</>);
    expect(cell("action")).toBe("修改");
    expect(cell("resource")).not.toContain("conversations");
    expect(cell("resource_id")).toContain("验收会话");
    expect(cell("resource_id")).toContain("当前名称");
    const text = cell("details");
    expect(text).toContain("修改会话背景");
    expect(text).toContain("自然手绘");
    expect(text).toContain("#d8e9df");
    expect(text).toContain("未设置");
    expect(text).toContain("查看详情");
    expect(text).not.toContain("<pre");
    const snapshot = { ...row, details: { name: "历史名称", appearance: row.details.appearance } };
    expect(cell("resource_id", snapshot)).toContain("历史名称");
    expect(cell("resource_id", snapshot)).not.toContain("验收会话");
    expect(cell("resource_id", snapshot)).not.toContain("当前名称");
  } finally { await i18n.changeLanguage("en-US"); }
});

it("localizes audit actions, explains saved states and never offers empty JSON as details", async () => {
  await i18n.changeLanguage("zh-CN");
  try {
    const columns = activityList().columns;
    const render = (action: string, details: unknown, key = "details") => renderToStaticMarkup(<>{columns.find(c => c.key === key)!.render!({ id:"1",resource:"conversations",resource_id:"2",action,details })}</>);
    for (const action of ["members", "run", "decision", "retract-message", "enroll-token", "notification.test", "runner-update"]) {
      expect(render(action, {}, "action")).not.toBe(action);
    }
    expect(render("members", {})).toContain("未记录变更详情");
    expect(render("members", {})).not.toContain("<details");
    expect(render("update", null)).not.toContain("<details");
    expect(render("update", {state:"archived"})).toContain("已归档");
    expect(render("run", {turn_id:"123"})).toContain("执行回合 ID");
    const membership = {members:{added:[{id:"1",name:"Alice <Admin>"}],removed:[{id:"2"}]},agents:{added:[],removed:[{id:"3",name:"Agent"}]}};
    const text = render("members", {membership});
    expect(text).toContain("新增成员");expect(text).toContain("Alice &lt;Admin&gt; (1)");
    expect(text).toContain("移除成员");expect(text).toContain("移除智能体");
    expect(render("members", {membership:{members:{added:[],removed:[]},agents:{added:[],removed:[]}}})).toContain("名单未变化");
  } finally { await i18n.changeLanguage("en-US"); }
});

it.each([false, true])("matches conditional secret required markers and save validation; enabled=%s", async enabled => {
  history.replaceState({}, "", "/zh-CN/workspaces/ops/variables/10/edit");
  stored = { id: "10", enabled, version: 1 };
  const config = {resource:"variables",heading:()=>"Conditional secret",blank:{},sections:[{fields:[
    {key:"token",label:"Token",type:"secret" as const,replaceOnEdit:true,required:(draft:Partial<{enabled:boolean}>)=>!!draft.enabled},
  ]}]};
  await act(async()=>root.render(<ResourceForm config={config} workspace="ops" permissions={perms} />));
  expect(host.querySelector('textarea')!.required).toBe(enabled);
  expect(!!host.querySelector('[data-auto-label] .text-destructive')).toBe(enabled);
  expect(host.querySelector<HTMLButtonElement>('button[type="submit"]')!.disabled).toBe(enabled);
});

it.each([
  { events: [], interval: 1, blocked: true },
  { events: ["push"], interval: 0, blocked: true },
  { events: ["push"], interval: 61, blocked: true },
  { events: ["push"], interval: 2, blocked: false },
])("preserves required collection and numeric limits on the CRUD page: %j", async ({events, interval, blocked}) => {
  history.replaceState({}, "", "/zh-CN/workspaces/ops/variables/10/edit");
  stored = { id: "10", events, interval, version: 3 };
  const config = { resource: "variables", heading: () => "Monitor", blank: {}, sections: [{ fields: [
    {key:"events",label:"Events",type:"multiselect" as const,required:true,options:[{value:"push",label:"Push"}]},
    {key:"interval",label:"Interval",type:"number" as const,required:true,min:1,max:60},
  ] }] };
  await act(async()=>root.render(<ResourceForm config={config} workspace="ops" permissions={perms} />));
  expect(host.querySelector<HTMLButtonElement>('button[type="submit"]')!.disabled).toBe(blocked);
  await act(async()=>host.querySelector('form')!.dispatchEvent(new Event('submit',{bubbles:true,cancelable:true})));
  expect(requests.some(request=>request.method==='PATCH')).toBe(!blocked);
});
const mount = async (permissions = perms) => {
  await act(async () => root.render(<ResourceForm config={formConfigs("ops").variables!} workspace="ops" permissions={permissions} />));
};
const click = async (text: string) => {
  const button = [...host.querySelectorAll("button")].find(button => button.textContent === text);
  expect(button).toBeDefined();
  await act(async () => button!.click());
};
const wizardClick = async (text: string) => {
  const button = [...document.querySelectorAll<HTMLButtonElement>("[data-workflow-creation-dialog] button")].find(button => button.textContent?.trim() === text || button.getAttribute("aria-label") === text);
  expect(button).toBeDefined();
  await act(async () => button!.click());
};
const startBlankWorkflow = async () => {
  await wizardClick("空白创建");
  await wizardClick("下一步");
  const name = document.querySelector<HTMLInputElement>('[data-workflow-name-step] input')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(name, "New draft");
    name.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await wizardClick("进入画布");
};
beforeEach(() => {
  void i18n.changeLanguage("zh-CN");
  localStorage.setItem("ui.locale", "zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  history.replaceState({}, "", "/ops/deploy/variables/10");
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  requests = [];
  stored = { id: "10", name: "db-url", kind: "secret", scope: "global", scope_ref: "0", has_value: true, version: 1 };
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit = {}) => {
    requests.push({ url, method: init.method, body: init.body as string });
    return { ok: true, status: 200, json: async () => url.endsWith("/disclosures") ? { value: "secret-value\n$literal" } : stored };
  }));
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });
it("resets dependent arrays as arrays and scalar fields as strings before creating a resource", async () => {
  history.replaceState({}, "", "/zh-CN/workspaces/ops/variables/new");
  const config = {
    resource: "variables", heading: () => "Report",
    blank: { source: "", author_keys: ["old"], applications: [], branch: "main" },
    sections: [{ fields: [{ key: "source", label: "Source", type: "text" as const, resetOnChange: ["author_keys", "applications", "branch"] }] }],
  };
  await act(async () => root.render(<ResourceForm config={config} workspace="ops" permissions={new Set(["variables.create"])} />));
  const input = host.querySelector<HTMLInputElement>('input[name="source"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "new-source");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  const saved = requests.find((request) => request.method === "POST");
  expect(saved).toBeDefined();
  expect(JSON.parse(saved!.body!)).toMatchObject({ source: "new-source", author_keys: [], applications: [], branch: "" });
});
it("merges custom action field patches without nesting them or dropping sibling values", async () => {
  const action = vi.fn();
  await act(async () => root.render(<ResourceActionDialog workspace="ops" permissions={perms} row={{}} onClose={() => {}} onDone={() => {}} action={{
    label: "保存渠道", action, initialValues: () => ({ enabled: true, channels: ["Operations"] }),
    parameters: () => [{ key: "channels", label: "渠道", type: "custom", render: ({ draft, onPatch }) => <button type="button" onClick={() => onPatch({ channels: [...(draft.channels as string[]), "Development"] })}>{(draft.channels as string[]).join(",")}</button> }],
  }} />));
  await act(async () => document.querySelector<HTMLButtonElement>('[role="dialog"] form button[type="button"]')!.click());
  expect(document.querySelector('[role="dialog"]')!.textContent).toContain("Operations,Development");
  await act(async () => document.querySelector<HTMLFormElement>('[role="dialog"] form')!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(action).toHaveBeenCalledWith({}, { enabled: true, channels: ["Operations", "Development"] });
});
it("saves derived dependent fields atomically after clearing stale selections", async () => {
  history.replaceState({}, "", "/zh-CN/workspaces/ops/variables/new");
  const config = {
    resource: "variables", heading: () => "Schedule",
    blank: { action: "pipeline", target_kind: "pipeline", target_ref: "OLD", inputs: { old: true }, scope: "build" },
    sections: [{ fields: [{ key: "action", label: "Action", type: "text" as const,
      resetOnChange: ["target_kind", "target_ref", "inputs"],
      patchOnChange: (value: unknown) => ({ target_kind: String(value), inputs: {} }),
    }] }],
  };
  await act(async () => root.render(<ResourceForm config={config} workspace="ops" permissions={new Set(["variables.create"])} />));
  const input = host.querySelector<HTMLInputElement>('input[name="action"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "workflow");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(JSON.parse(requests.find(request => request.method === "POST")!.body!)).toMatchObject({ action: "workflow", target_kind: "workflow", target_ref: "", inputs: {}, scope: "build" });
});
it("copies an immutable public field and disables copying an empty value", async () => {
  const writeText = vi.fn(async () => {});
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  const config = { resource: "variables", heading: () => "配置", blank: {}, sections: [{ fields: [{ key: "name", label: "回调地址", type: "text" as const, immutable: true, copyable: true }] }] };
  history.replaceState({}, "", "/ops/deploy/variables/10/edit");
  await act(async () => root.render(<ResourceForm config={config} workspace="ops" permissions={perms} />));
  const copy = host.querySelector<HTMLButtonElement>('button[aria-label="复制 回调地址"]')!;
  expect(copy.disabled).toBe(false);
  await act(async () => copy.click());
  expect(writeText).toHaveBeenCalledWith("db-url");
  await act(async () => root.render(<div />));
  stored.name = "";
  await act(async () => root.render(<ResourceForm config={config} workspace="ops" permissions={perms} />));
  expect(host.querySelector<HTMLButtonElement>('button[aria-label="复制 回调地址"]')!.disabled).toBe(true);
});
it("offers dictionary suggestions on a text field while preserving arbitrary custom names", async () => {
  const action = vi.fn(async () => {});
  await act(async () => root.render(<ResourceActionDialog workspace="ops" permissions={new Set()} row={{}} onClose={() => {}} onDone={() => {}} action={{
    label: "Create environment", action, parameters: () => [{ key: "name", label: "Environment name", type: "text", required: true, options: [{ value: "dev", label: "Development" }] }],
  }} />));
  const input = document.querySelector<HTMLInputElement>('input[aria-label="Environment name"]')!;
  expect(input.list?.options[0]!.value).toBe("dev");
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "custom-production-region");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => document.querySelector<HTMLFormElement>('[role="dialog"] form')!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(action).toHaveBeenCalledWith({}, { name: "custom-production-region" });
});
it("keeps manual environment names editable when optional dictionary suggestions cannot load", async () => {
  const action = vi.fn(async () => {});
  await act(async () => root.render(<ResourceActionDialog workspace="ops" permissions={new Set()} row={{}} onClose={() => {}} onDone={() => {}} action={{
    label: "Create environment", initialValues: () => ({ name: "custom-name" }), action,
    parameters: () => [{ key: "name", label: "Environment name", type: "text", required: true, options: async () => { throw new Error("suggestions unavailable"); } }],
  }} />));
  expect(document.querySelector<HTMLInputElement>('input[aria-label="Environment name"]')!.disabled).toBe(false);
  expect(document.querySelector('[role="alert"]')?.textContent).toContain("suggestions unavailable");
  await act(async () => document.querySelector<HTMLFormElement>('[role="dialog"] form')!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(action).toHaveBeenCalledWith({}, { name: "custom-name" });
});
it("secret detail only fetches metadata; reveal is explicit, audited endpoint and can hide", async () => {
  await mount();
  expect(host.textContent).toContain("已设置");
  expect(requests).toHaveLength(1);
  expect(host.textContent).not.toContain("secret-value");
  await click("查看明文（记录审计）");
  expect(requests.at(-1)).toMatchObject({ url: "/api/workspaces/ops/variables/10/disclosures", method: "POST" });
  expect(host.querySelector('[aria-label="变量明文"]')?.textContent).toBe("secret-value\n$literal");
  await click("隐藏明文");
  expect(host.textContent).not.toContain("secret-value");
});
it("renders a header view action once, not again in untitled read-only sections", async () => {
  history.replaceState({}, "", "/ops/deploy/alert-events/7");
  stored = { id: "7", rule_name: "CPU high", state: "firing", message: "cpu > 90", trigger_delivery: "已投递", recovery_delivery: "" };
  await act(async () => root.render(<ResourceForm config={formConfigs("ops", new Set(["alerts.read"]))["alert-events"]!} workspace="ops" permissions={new Set(["alerts.read"])} />));
  expect(host.textContent).toContain("CPU high");
  expect(host.querySelectorAll('a[aria-label="返回规则"]')).toHaveLength(1);
});
it("lists deployment modes from native through Docker, Compose and Swarm", () => {
  const field = formConfigs("ops").deployments!.sections.flatMap(section => section.fields).find(field => field.key === "mode")!;
  expect((field.options as { value: string }[]).map(option => option.value)).toEqual(["native", "docker", "compose", "stack"]);
});
it("shows semantic empty labels for zero host references and resolves real group and jump names", async () => {
  history.replaceState({}, "", "/ops/deploy/hosts/17");
  stored = { id: "17", name: "SSH target", connection: "ssh", group_id: "0", jump_host_id: 0, credential_id: "8", address: "target.example.invalid", port: 22, username: "root", tag_ids: [] };
  vi.stubGlobal("fetch", vi.fn(async (url: string) => ({ ok: true, status: 200, json: async () => url.includes("/nodes/17") ? stored : { items: url.includes("node-groups") ? [{ id: "2", name: "Production group" }] : url.includes("credentials") ? [{ id: "8", name: "SSH login", kind: "password" }] : url.includes("/nodes?") ? [{ id: "3", name: "Jump server", jump_host_id: "0" }] : [], total: 1, page: 1, page_size: 200 } })));
  const config = formConfigs("ops").hosts!;
  const render = () => root.render(<ResourceForm config={config} workspace="ops" permissions={new Set(["hosts.read"])} />);
  await act(async () => render());
  expect(host.textContent).toContain("未分组");
  expect(host.textContent).toContain("不使用跳板主机");
  expect(host.textContent).toContain("SSH login");
  expect(host.textContent).not.toContain("选项不可用（0）");
  expect(stored.group_id).toBe("0"); expect(stored.jump_host_id).toBe(0);
  await act(async () => root.unmount());
  root = createRoot(host);
  stored = { ...stored, group_id: "2", jump_host_id: "3" };
  await act(async () => render());
  expect(host.textContent).toContain("Production group");
  expect(host.textContent).toContain("Jump server");
});
it("shows a repository event's commits, links and times, and labels the committer when polling has no operator", async () => {
  history.replaceState({}, "", "/ops/build/repository-events/8");
  stored = {
    id: "8", connection_id: "3", event: "push", repository: "team/app", reference: "main", actor: "", action: "轮询检测：分支提交发生变化",
    created_at: Date.UTC(2026, 10, 1, 2, 0), delivery: "已投递企业微信", source: "polling", before: "b0", after: "a1", total_commits: 2,
    compare_url: "https://code.example/compare", note: "最近的提交中未找到推送前的版本，可能是强制推送",
    commits: [
      { id: "a1b2c3d4e5", short_id: "a1b2c3d4", message: "feat: login\n\nadds SSO", author: "Ann", author_username: "ann", time: "2026-11-01T02:00:00Z", url: "https://code.example/c/a1" },
      { id: "f0", short_id: "f0", message: "fix: typo", author: "Bo", url: "javascript:alert(1)" },
    ],
  };
  const permissions = new Set(["repositories.read"]);
  await act(async () => root.render(<ResourceForm config={formConfigs("ops", permissions)["repository-events"]!} workspace="ops" permissions={permissions} />));
  expect(requests[0]!.url).toBe("/api/workspaces/ops/repository-events/8");
  expect(formConfigs("ops", permissions)["repository-events"]!.heading(stored)).toBe("代码推送 · team/app");
  expect(host.textContent).toContain("操作人");
  expect(host.textContent).toContain("Ann（提交者）");
  expect(host.textContent).not.toContain("未知");
  expect(host.textContent).toContain(new Date(Number(stored.created_at)).toLocaleString("zh-CN"));
  const list = host.querySelector('ol[aria-label="提交列表"]')!;
  expect(list.querySelectorAll("li")).toHaveLength(2);
  expect(list.textContent).toContain("a1b2c3d4");
  expect(list.textContent).toContain("Ann（ann）");
  expect(list.textContent).toContain("feat: login\n\nadds SSO");
  const links = [...list.querySelectorAll("a")].map(a => a.getAttribute("href"));
  expect(links).toEqual(["https://code.example/c/a1"]);
  expect(host.querySelector('a[href="https://code.example/compare"]')).not.toBeNull();
  expect(host.textContent).toContain("可能是强制推送");
  expect(host.querySelector('section[aria-label="合并请求"]')).toBeNull();
  expect(host.querySelector('a[aria-label="返回仓库连接"]')).toBeNull();
  const back = host.querySelector('a[aria-label="返回列表"]');
  expect(back?.getAttribute("href")).toContain("repository-events");

  history.replaceState({}, "", "/ops/build/repository-events/8?from_connection=3&page=2");
  await act(async () => root.render(<ResourceForm config={formConfigs("ops", permissions)["repository-events"]!} workspace="ops" permissions={permissions} />));
  const connectionBack = host.querySelector('a[aria-label="返回仓库连接"]')?.getAttribute("href");
  expect(connectionBack).toContain("tab=events");
  expect(connectionBack).toContain("page=2");
  expect(connectionBack).not.toContain("from_connection");
});
it("read permission never offers reveal", async () => {
  await mount(new Set(["variables.read"]));
  expect(host.textContent).not.toContain("查看明文");
  expect(requests).toHaveLength(1);
});
it("keeps the selected host when creating an alert rule from its detail page", async () => {
  history.replaceState({}, "", "/ops/deploy/alerts/new?target_kind=host&target_ref=42");
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit = {}) => {
    requests.push({ url, method: init.method, body: init.body as string });
    return { ok: true, status: 200, json: async () => url.includes("/nodes")
      ? { items: [{ id: "42", name: "Node 42" }], total: 1, page: 1, page_size: 200 }
      : { id: "99" } };
  }));
  const permissions = new Set(["alerts.create", "hosts.read"]);
  await act(async () => root.render(<ResourceForm config={formConfigs("ops", permissions)["alert-rules"]!} workspace="ops" permissions={permissions} />));
  expect(host.textContent).toContain("Node 42");
  await act(async () => {
    const name = host.querySelector<HTMLInputElement>('input[name="name"]')!;
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(name, "Node 42 offline");
    name.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  const request = requests.find(row => row.method === "POST" && row.url.endsWith("/alert-rules"));
  expect(JSON.parse(request!.body!)).toMatchObject({ target_kind: "host", target_ref: "42" });
});
it("editing a secret omits its value unless replacement is explicitly enabled", async () => {
  history.replaceState({}, "", "/ops/deploy/variables/10/edit");
  await mount();
  expect(host.querySelectorAll("textarea")).toHaveLength(1); // description only
  await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  const unchanged = requests.find(r => r.method === "PATCH");
  expect(JSON.parse(unchanged!.body!)).not.toHaveProperty("value");
});
it("shows an unset secret input immediately without sending a replacement until edited", async () => {
  stored.has_value = false;
  history.replaceState({}, "", "/ops/deploy/variables/10/edit");
  await mount();
  const input = host.querySelector<HTMLTextAreaElement>('textarea[autocomplete="off"]');
  expect(input).not.toBeNull();
  expect(input!.value).toBe("");
  await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(JSON.parse(requests.find(r => r.method === "PATCH")!.body!)).not.toHaveProperty("value");
});
it("an explicitly selected empty replacement sends an empty string", async () => {
  history.replaceState({}, "", "/ops/deploy/variables/10/edit");
  await mount();
  await act(async () => (host.querySelector('[role="checkbox"]') as HTMLElement).click());
  expect(host.querySelectorAll("textarea")).toHaveLength(2);
  await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(JSON.parse(requests.find(r => r.method === "PATCH")!.body!)).toHaveProperty("value", "");
});
it("unmounting a revealed detail does not carry plaintext into another detail", async () => {
  await mount(); await click("查看明文（记录审计）");
  await act(async () => root.render(<div />));
  await mount();
  expect(host.textContent).not.toContain("secret-value");
  expect(requests.filter(r => r.url.endsWith("/disclosures"))).toHaveLength(1);
});
it("pipeline creation uses a wide form and keeps repository/host settings out of basic fields", async () => {
  history.replaceState({}, "", "/ops/build/pipelines/new");
  vi.stubGlobal("fetch", vi.fn(async () => ({ok:true,status:200,json:async()=>({items:[],total:0,page:1,page_size:200})})));
  const permissions = new Set(["pipelines.create","hosts.read","tags.read","tags.create","pipeline-environments.read","pipeline-environments.create"]);
  await act(async () => root.render(<ResourceForm config={formConfigs("ops", permissions).pipelines!} workspace="ops" permissions={permissions}/>));
  await startBlankWorkflow();
  expect(host.querySelector("form")?.className).not.toContain("max-w-3xl");
  expect(host.textContent).not.toContain("构建代码来源");
  expect(host.textContent).not.toContain("目标类型");
  expect(host.textContent).toContain("新建标签");
  expect(host.textContent).not.toContain("执行环境");
});
it("preserves the deployment template chooser independently of the workflow creation steps", async () => {
  vi.stubGlobal("fetch", vi.fn(async () => ({ok:true,status:200,json:async()=>({items:[],total:0,page:1,page_size:12})})));
  const permissions = new Set(["deployments.create", "app-templates.read"]);
  history.replaceState({}, "", "/ops/deploy/deployments/new");
  await act(async () => root.render(<ResourceForm config={formConfigs("ops", permissions).deployments!} workspace="ops" permissions={permissions} />));
  expect(document.querySelector('[role="dialog"]')?.textContent).toContain("选择创建方式");
  expect(document.querySelector('[role="dialog"] [type="radio"]')).not.toBeNull();
  expect(document.querySelector('[role="dialog"] nav[aria-label="分页"]')).not.toBeNull();
  expect(host.querySelector('section[aria-label="从模板生成"]')).toBeNull();
  await act(async () => document.querySelector<HTMLButtonElement>('[role="dialog"] button[type="submit"]')!.click());
  expect(document.querySelector('[role="dialog"]')).toBeNull();
});
it("exports the current Actions workflow and executor bindings as a pipeline template", async () => {
  history.replaceState({}, "", "/ops/build/pipelines/new");
  const permissions = new Set(["pipelines.create", "pipeline-templates.create"]);
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit = {}) => {
    requests.push({ url, method: init.method, body: init.body as string });
    return { ok: true, status: init.method === "POST" ? 201 : 200, json: async () => init.method === "POST" ? { id: "template-1" } : { items: [], total: 0, page: 1, page_size: 200 } };
  }));
  await act(async () => root.render(<ResourceForm config={formConfigs("ops", permissions).pipelines!} workspace="ops" permissions={permissions} pipelineWorkspace />));
  await startBlankWorkflow();
  await click("保存为模板");
  const name = document.querySelector<HTMLInputElement>('[role="dialog"] input')!;
  await act(async () => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(name, "Build template"); name.dispatchEvent(new Event("input", { bubbles: true })); });
  await act(async () => [...document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')].find(button => button.textContent === "保存模板")!.click());
  const payload = JSON.parse(requests.find(row => row.url.endsWith("/pipeline-templates") && row.method === "POST")!.body!);
  expect(JSON.parse(payload.content)).toMatchObject({ engine: "github-actions", workflow: "on: workflow_dispatch\njobs: {}\n", executor_bindings: [] });
});
it("imports an Actions template into the visual editor with task bindings", async () => {
  const permissions = new Set(["pipeline-templates.read"]);
  const config = formConfigs("ops", permissions).pipelines!;
  const generator = config.generator!;
  vi.stubGlobal("fetch", vi.fn(async (url: string) => ({ ok: true, status: 200, json: async () => url.endsWith("/renderings")
    ? { definition: JSON.stringify({ engine: "github-actions", workflow: DEFAULT_ACTIONS, executor_bindings: [{ job_id: "build", target_kind: "host", target_ref: "1", image: "host" }], checkout_bindings: [], graph_layout: {} }) }
    : { name: "Build template", version: 1, parameters: "[]" } })));
  const imported = await generator.generate("template-1", 1, {});
  expect(imported).toMatchObject({ definition_format: "github-actions", definition: DEFAULT_ACTIONS, executor_bindings: [{ job_id: "build", target_ref: "1" }] });
});
it("saves and runs a pipeline from the full-page action bar", async () => {
  history.replaceState({}, "", "/ops/build/pipelines/new");
  const permissions = new Set(["pipelines.create", "pipelines.run"]);
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit = {}) => {
    requests.push({ url, method: init.method, body: init.body as string });
    const result = url.endsWith("/pipelines") && init.method === "POST" ? { id: "pipeline-1" }
      : url.endsWith("/pipelines/pipeline-1") ? { id: "pipeline-1", name: "Build", environments: [], version: 1 }
      : url.endsWith("/pipelines/pipeline-1/runs") ? { id: "run-1" }
      : { items: [], total: 0, page: 1, page_size: 200 };
    return { ok: true, status: init.method === "POST" ? 201 : 200, json: async () => result };
  }));
  const config = formConfigs("ops", permissions).pipelines!;
  config.blank = { ...config.blank, definition: DEFAULT_ACTIONS, executor_bindings: [{ job_id: "build", target_kind: "host", target_ref: "1", image: "host" }] };
  await act(async () => root.render(<ResourceForm config={config} workspace="ops" permissions={permissions} pipelineWorkspace />));
  await startBlankWorkflow();
  const name = host.querySelector('input[aria-label="流水线名称"]')! as HTMLInputElement;
  await act(async () => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(name, "Build"); name.dispatchEvent(new Event("input", { bubbles: true })); });
  await act(async () => host.querySelector<HTMLButtonElement>('button[value="save-run"]')!.click());
  expect(requests.filter(row => row.method === "POST").map(row => row.url)).toEqual([
    "/api/workspaces/ops/pipelines",
    "/api/workspaces/ops/pipelines/pipeline-1/runs",
  ]);
  expect(location.pathname).toBe("/zh-CN/workspaces/ops/pipeline-runs/run-1");
});
it("asks for a bound environment after saving before starting a pipeline", async () => {
  history.replaceState({}, "", "/ops/build/pipelines/new");
  const permissions = new Set(["pipelines.create", "pipelines.run"]);
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit = {}) => {
    requests.push({ url, method: init.method, body: init.body as string });
    const result = url.endsWith("/pipelines") && init.method === "POST" ? { id: "pipeline-1" }
      : url.endsWith("/pipelines/pipeline-1") ? { id: "pipeline-1", name: "Build", environments: [{ id: "env-1", name: "Production" }], version: 1 }
      : { items: [], total: 0, page: 1, page_size: 200 };
    return { ok: true, status: init.method === "POST" ? 201 : 200, json: async () => result };
  }));
  const config = formConfigs("ops", permissions).pipelines!;
  config.blank = { ...config.blank, definition: DEFAULT_ACTIONS, executor_bindings: [{ job_id: "build", target_kind: "host", target_ref: "1", image: "host" }] };
  await act(async () => root.render(<ResourceForm config={config} workspace="ops" permissions={permissions} pipelineWorkspace />));
  await startBlankWorkflow();
  const name = host.querySelector('input[aria-label="流水线名称"]')! as HTMLInputElement;
  await act(async () => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(name, "Build"); name.dispatchEvent(new Event("input", { bubbles: true })); });
  await act(async () => host.querySelector<HTMLButtonElement>('button[value="save-run"]')!.click());
  expect(document.querySelector('[role="dialog"]')?.textContent).toContain("执行环境");
  expect(requests.some(row => row.url.endsWith("/runs"))).toBe(false);
  await act(async () => (Array.from(document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')).find(button => button.textContent === "取消")!).click());
  expect(location.pathname).toBe("/zh-CN/workspaces/ops/pipelines/pipeline-1/edit");
});
it("shows an install command immediately in the runner host mode", async () => {
  history.replaceState({}, "", "/ops/host/nodes/new");
  const permissions = new Set(["hosts.create", "hosts.enroll", "credentials.create", "credentials.read"]);
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit = {}) => {
    requests.push({ url, method: init.method, body: init.body as string });
    const result = url.endsWith("/runner-tokens") && init.method === "POST" ? { id: "token-1", token: "fixture-token", server: "https://ops.example", expires_at: Date.now() + 900000 }
      : url.endsWith("/runner-tokens/token-1") ? { id: "token-1", state: "pending", host_state: "", host_id: "", used_at: 0 }
      : { items: [], total: 0, page: 1, page_size: 200 };
    return { ok: true, status: init.method === "POST" ? 201 : 200, json: async () => result };
  }));
  await act(async () => root.render(<ResourceForm config={formConfigs("ops", permissions).hosts!} workspace="ops" permissions={permissions} />));
  expect(JSON.parse(requests.find(row => row.url.endsWith("/runner-tokens") && row.method === "POST")!.body!)).toMatchObject({ host_id: "", ttl_minutes: 15 });
  expect(requests.some(row => row.url.endsWith("/nodes") && row.method === "POST")).toBe(false);
  expect(host.querySelector<HTMLTextAreaElement>('textarea[aria-label="安装命令"]')?.value).toContain("fixture-token");
  await act(async () => host.querySelector<HTMLButtonElement>('button[role="tab"][aria-selected="false"]')!.click());
  expect(host.textContent).toContain("添加主机");
  expect(host.querySelector('[role="tablist"][aria-label="接入方式"]')).not.toBeNull();
  expect(host.querySelector('[role="tablist"][aria-label="接入方式"]')?.className).toContain("sticky");
  expect(host.querySelector<HTMLButtonElement>('button[role="tab"][aria-selected="true"]')?.textContent).toBe("SSH");
  expect(host.textContent).toContain("主机地址");
  expect(host.textContent).toContain("跳板主机");
  expect(host.textContent).toContain("多个目标主机可共用它");
  expect(host.textContent).toContain("添加登录凭据");
  expect(host.textContent).not.toContain("接入方式*");
  await act(async () => host.querySelector<HTMLButtonElement>('button[role="tab"][aria-selected="false"]')!.click());
  expect(host.querySelector<HTMLButtonElement>('button[role="tab"][aria-selected="true"]')?.textContent).toBe("主机代理");
  expect(host.querySelector<HTMLTextAreaElement>('textarea[aria-label="安装命令"]')?.value).toContain("fixture-token");
});
it("shows empty host tags as read-only data without creation instructions", async () => {
  history.replaceState({}, "", "/ops/host/nodes/10");
  vi.stubGlobal("fetch", vi.fn(async (url: string) => ({ ok: true, status: 200, json: async () => url.endsWith("/nodes/10")
    ? { id: "10", name: "web-01", connection: "runner", group_id: "0", tag_ids: [], description: "", version: 1 }
    : { items: [], total: 0, page: 1, page_size: 200 } })));
  await act(async () => root.render(<ResourceForm config={formConfigs("ops").hosts!} workspace="ops" permissions={new Set(["hosts.read"])} />));
  expect(host.textContent).toContain("标签");
  expect(host.textContent).not.toContain("暂无可选标签");
  expect(host.textContent).not.toContain("取消全部选择会清空关联");
});
it("creates a classification tag in place and selects it without losing the pipeline draft", async () => {
 history.replaceState({}, "", "/ops/build/pipelines/new");
 const tags:{id:string;name:string}[]=[];
 vi.stubGlobal("fetch",vi.fn(async(url:string,init:RequestInit={})=>{
   requests.push({url,method:init.method,body:init.body as string});
   if(url.endsWith('/tags')&&init.method==='POST'){const body=JSON.parse(String(init.body));tags.push({id:'tag-created',name:body.name});return {ok:true,status:201,json:async()=>({id:'tag-created'})};}
   return {ok:true,status:200,json:async()=>({items:url.includes('/tags?')?tags:[],total:url.includes('/tags?')?tags.length:0,page:1,page_size:200})};
 }));
 const permissions=new Set(['pipelines.create','tags.read','tags.create']);
 await act(async()=>root.render(<ResourceForm config={formConfigs('ops',permissions).pipelines!} workspace="ops" permissions={permissions}/>));
  await startBlankWorkflow();
 const name=host.querySelector('input')!;
 await act(async()=>{Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value')!.set!.call(name,'Draft kept');name.dispatchEvent(new Event('input',{bubbles:true}));});
 await click('新建标签');
 const dialog=document.querySelector('[role="dialog"]')!;
 const input=dialog.querySelector('input')!;
 await act(async()=>{Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value')!.set!.call(input,'Release');input.dispatchEvent(new Event('input',{bubbles:true}));});
 await act(async()=>dialog.querySelector('form')!.dispatchEvent(new Event('submit',{bubbles:true,cancelable:true})));
 expect(requests.filter(row=>row.method==='POST')).toHaveLength(1);
 expect(host.textContent).toContain('Release');
 expect(host.querySelector('[role="checkbox"][data-state="checked"]')).not.toBeNull();
 expect(name.value).toBe('Draft kept');
});

it("uses the shared full-width footer with cancel before the primary action", async () => {
  history.replaceState({}, "", "/ops/deploy/variables/10/edit");
  await mount();
  const footer=host.querySelector('[data-form-actions]')!;
  expect(footer.getAttribute('data-form-actions-placement')).toBe('footer');
  const actions=[...footer.querySelectorAll<HTMLElement>('button,a')];
  expect(actions.at(-1)?.getAttribute('type')).toBe('submit');
  expect(actions.at(-2)?.textContent).toBe('取消');
});

it("renders sections sharing a tab together under one trigger and preserves tab navigation", async () => {
  history.replaceState({}, "", "/ops/deploy/variables/10/edit?form_tab=registration");
  const config={resource:"variables",heading:()=>"Settings",blank:{},sections:[
    {group:"Account",tab:"registration",fields:[{key:"registration",label:"Allow registration",type:"switch" as const}]},
    {group:"Account",tab:"registration",fields:[{key:"minutes",label:"Code validity",type:"number" as const}]},
    {group:"Account",tab:"templates",fields:[{key:"template",label:"Email template",type:"text" as const}]},
  ]};
  await act(async()=>root.render(<ResourceForm config={config} workspace="ops" permissions={perms} />));
  expect(host.querySelectorAll('[role="tab"]')).toHaveLength(2);
  expect(host.querySelectorAll('[role="tabpanel"][data-state="active"]')).toHaveLength(1);
  expect(host.querySelector('[role="tabpanel"][data-state="active"]')?.textContent).toContain("Allow registration");
  expect(host.querySelector('[role="tabpanel"][data-state="active"]')?.textContent).toContain("Code validity");
  await act(async()=>host.querySelector<HTMLButtonElement>('[role="tab"][data-state="inactive"]')!.dispatchEvent(new MouseEvent("mousedown", { bubbles:true, button:0 })));
  expect(host.querySelector('[role="tabpanel"][data-state="active"]')?.textContent).toContain("Email template");
  expect(new URLSearchParams(location.search).get("form_tab")).toBe("templates");
});

it("places grouped form actions with their fields instead of below a taller category sidebar", async () => {
  history.replaceState({}, "", "/ops/deploy/variables/10/edit");
  const base=formConfigs('ops').variables!;
  const config={...base,sections:[{...base.sections[0]!,group:'Settings'}]};
  await act(async()=>root.render(<ResourceForm config={config} workspace="ops" permissions={new Set(["variables.update"])} />));
  expect(host.querySelector('[data-form-content] [data-form-actions]')).not.toBeNull();
  expect(host.querySelectorAll('[data-form-actions]')).toHaveLength(1);
});

it("keeps the parent and returns to the originating directory after shared group creation", async () => {
  const origin="/zh-CN/workspaces/ops/nodes?group_id=20&at=120";
  history.replaceState({}, "", "/zh-CN/workspaces/ops/node-groups/new?parent_id=20&return_to="+encodeURIComponent(origin));
  const config={resource:"host-groups",heading:()=>"Group",blank:{name:"Child",parent_id:""},sections:[{fields:[{key:"name",label:"Name",type:"text" as const},{key:"parent_id",label:"Parent",type:"text" as const}]}]};
  await act(async()=>root.render(<ResourceForm config={config} workspace="ops" permissions={new Set(["host-groups.create"])} />));
  expect((host.querySelector('input[name="parent_id"]') as HTMLInputElement).value).toBe("20");
  expect(host.querySelector('a')?.getAttribute('href')).toBe(origin);
  await act(async()=>host.querySelector('form')!.dispatchEvent(new Event('submit',{bubbles:true,cancelable:true})));
  expect(JSON.parse(requests.find(row=>row.method==="POST")!.body!)).toMatchObject({name:"Child",parent_id:"20"});
  expect(location.pathname+location.search).toBe(origin);
});

it.each(["https://example.invalid/", "//example.invalid/", "/zh-CN/workspaces/foreign/nodes", "/zh-CN/workspaces/ops/node-groups/new"])("rejects an unsafe or unrelated resource return target: %s", async target=>{
  history.replaceState({},"","/zh-CN/workspaces/ops/node-groups/new?return_to="+encodeURIComponent(target));
  const config={resource:"host-groups",heading:()=>"Group",blank:{name:"Child"},sections:[{fields:[{key:"name",label:"Name",type:"text" as const}]}]};
  await act(async()=>root.render(<ResourceForm config={config} workspace="ops" permissions={new Set(["host-groups.create"])} />));
  expect(host.querySelector('a')?.getAttribute('href')).toBe("/zh-CN/workspaces/ops/node-groups");
});

it.each(["record", "scroll"])("offers clone and edit in the %s heading behind their permissions", async layout => {
  history.replaceState({}, "", "/zh-CN/workspaces/ops/variables/10");
  stored = { id: "10", name: "DB_URL", kind: "variable", value: "x", scope: "global", scope_ref: "0", version: 1 };
  const variables = formConfigs("ops").variables!;
  const config = layout === "scroll" ? {
    ...variables,
    sectionNavigation: "scroll" as const,
    sections: variables.sections.map(section => ({ ...section, group: "General" })),
  } : variables;
  const links = () => [...host.querySelectorAll("[data-resource-heading-actions] a")].filter(link => ["克隆", "编辑"].includes(link.textContent!)).map(link => [link.textContent, link.getAttribute("href")]);
  await act(async () => root.render(<ResourceForm config={config} workspace="ops" permissions={new Set(["variables.read", "variables.create", "variables.update"])} />));
  expect(links()).toEqual([["克隆", "/zh-CN/workspaces/ops/variables/new?copy=10&scope=deploy"], ["编辑", "/zh-CN/workspaces/ops/variables/10/edit?scope=deploy"]]);
  await act(async () => root.render(<ResourceForm config={config} workspace="ops" permissions={new Set(["variables.read"])} />));
  expect(links()).toEqual([]);
});

it("clones into an unsaved draft without the secret and creates a new record on save", async () => {
  history.replaceState({}, "", "/zh-CN/workspaces/ops/variables/new?copy=10");
  await act(async () => root.render(<ResourceForm config={formConfigs("ops").variables!} workspace="ops" permissions={new Set(["variables.read", "variables.create"])} />));
  expect(host.querySelector<HTMLInputElement>('input[name="name"]')!.value).toBe("db-url_COPY");
  expect(host.textContent).toContain(i18n.t("common-domain:form.cloneSecrets"));
  expect(requests.map(request => request.method ?? "GET")).not.toContain("POST");
  expect([...host.querySelectorAll("a,button")].some(node => node.textContent === "取消")).toBe(true);
});


it("requires a name and disables the import step for blank creation", async () => {
  history.replaceState({}, "", "/zh-CN/workspaces/ops/pipelines/new");
  const permissions = new Set(["pipelines.create", "pipelines.read"]);
  await act(async () => root.render(<ResourceForm config={formConfigs("ops", permissions).pipelines!} workspace="ops" permissions={permissions} pipelineWorkspace />));
  const dialog = document.querySelector('[data-workflow-creation-dialog]')!;
  await wizardClick("空白创建");
  expect(dialog.querySelector('[aria-label="导入配置"][disabled]')).not.toBeNull();
  expect(dialog.querySelector('[data-workflow-source-step]')?.textContent).toContain("使用现有默认配置开始编辑");
  expect(host.querySelector('.react-flow')).toBeNull();
  await wizardClick("下一步");
  expect(dialog.querySelector('[data-workflow-name-step] input')).not.toBeNull();
  expect([...dialog.querySelectorAll("button")].find(button => button.textContent === "进入画布")?.disabled).toBe(true);
  await wizardClick("上一步");
  expect(dialog.querySelector('[data-workflow-source-step] [aria-pressed="true"]')?.textContent).toBe("空白创建");
});

it("locks the pipeline type before choosing its source and mounting the canvas", async () => {
  history.replaceState({}, "", "/zh-CN/workspaces/ops/pipelines/new");
  stored = { items: [], total: 0 };
  const permissions = new Set(["pipelines.read", "pipelines.create", "workflows.create", "pipeline-templates.read"]);
  await act(async () => root.render(<ResourceForm config={formConfigs("ops", permissions).pipelines!} workspace="ops" permissions={permissions} pipelineWorkspace />));
  const wizard = document.querySelector('[role="dialog"][data-workflow-creation-dialog]')!;
  expect(wizard).not.toBeNull();
  expect(wizard.querySelector('[data-workflow-kind-step]')).toBeNull();
  expect(wizard.querySelector('[aria-current="step"]')?.getAttribute('aria-label')).toBe("选择创建方式");
  expect(host.querySelector('.react-flow')).toBeNull();
  await wizardClick("编排类型");
  expect(wizard.querySelector('[data-workflow-kind-step] [aria-pressed="true"]')?.textContent).toContain("流水线");
  await wizardClick("下一步");
  const source = wizard.querySelector('[data-workflow-source-step]')!;
  const imports = source.querySelector("[data-workflow-import-options]")!;
  expect(imports).not.toBeNull();
  expect([...imports.querySelectorAll("button")].map(button => button.textContent)).toEqual(["从模板导入", "从其他平台导入"]);
  expect(host.querySelector('.react-flow')).toBeNull();
  await startBlankWorkflow();
  expect(document.querySelector("[data-workflow-creation-dialog]")).toBeNull();
  expect(host.querySelector('.react-flow')).not.toBeNull();
  expect(host.querySelector('[data-workflow-kind-step], [data-actions-toolbar]')).toBeNull();
  expect(host.textContent).not.toContain("导出到其他平台");
  await click("流水线设置");
  expect(host.querySelector('[data-pipeline-global-settings]')).not.toBeNull();
});

it("keeps create permissions enforced when a new URL defaults to its entry type", async () => {
  history.replaceState({}, "", "/zh-CN/workspaces/ops/pipelines/new?template=12");
  const permissions = new Set(["pipelines.read", "workflows.create"]);
  await act(async () => root.render(<ResourceForm config={formConfigs("ops", permissions).pipelines!} workspace="ops" permissions={permissions} pipelineWorkspace />));
  const wizard = document.querySelector("[data-workflow-creation-dialog]")!;
  expect(wizard.querySelector('[data-workflow-kind-step] [aria-label="流水线"][disabled]')).not.toBeNull();
  expect(wizard.querySelector('[aria-label="选择创建方式"][disabled]')).not.toBeNull();
  expect(wizard.querySelector("[data-workflow-source-step]")).toBeNull();
  expect(host.querySelector(".react-flow")).toBeNull();
  expect(requests.some(request => request.url.endsWith("/pipeline-templates/12"))).toBe(false);
});

it("opens a linked pipeline template before the canvas and keeps cancellation in source selection", async () => {
  history.replaceState({}, "", "/zh-CN/workspaces/ops/pipelines/new?template=12");
  stored = { id: "12", name: "Pinned template", version: 1, parameters: "[]" };
  const permissions = new Set(["pipelines.create", "pipeline-templates.read"]);
  await act(async () => root.render(<ResourceForm config={formConfigs("ops", permissions).pipelines!} workspace="ops" permissions={permissions} pipelineWorkspace />));
  const dialog = document.querySelector('[role="dialog"][data-workflow-creation-dialog]')!;
  expect(dialog).not.toBeNull();
  expect(dialog.textContent).toContain("Pinned template");
  expect(dialog.querySelector('nav [aria-current="step"]')?.getAttribute('aria-label')).toBe("导入配置");
  expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(1);
  expect(dialog.closest('[aria-hidden="true"]')).toBeNull();
  expect(host.querySelector('.react-flow')).toBeNull();
  await act(async () => [...dialog.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "上一步")!.click());
  expect(document.querySelector('[data-workflow-creation-dialog]')).toBe(dialog);
  expect(dialog.querySelector('[data-workflow-import-options]')).not.toBeNull();
  expect(host.querySelector('.react-flow')).toBeNull();
});
