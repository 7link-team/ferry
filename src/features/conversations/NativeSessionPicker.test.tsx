import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { NativeSessionPicker } from "./NativeSessionPicker";

let root: Root, host: HTMLDivElement, urls: string[];
let answer: () => Response;
beforeEach(async () => {
  await i18n.changeLanguage("zh-CN");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  urls = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    urls.push(url);
    return answer();
  }));
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});
const ok = (body: unknown) => () => ({ ok: true, status: 200, json: async () => body }) as Response;
const button = (text: string) => [...host.querySelectorAll("button")].find((b) => b.textContent?.includes(text));

it("lists the fixed host's CLI sessions only when asked and picks one to continue", async () => {
  answer = ok({
    host: { id: "31", name: "alpha" },
    items: [
      { id: "ses-new", title: "Fix login", cwd: "D:\\Projects\\app", updated_at: 1_700_000_000_000, conversation_id: null },
      { id: "ses-mine", title: "", cwd: "/srv/old", updated_at: 1_600_000_000_000, conversation_id: "77" },
    ],
  });
  const picked: string[] = [];
  const render = (value: string) =>
    act(async () => root.render(<NativeSessionPicker workspace="ops" agentId="5" value={value} onChange={(id) => picked.push(id)} />));
  await render("");
  expect(urls).toEqual([]);
  await act(async () => button("查看主机上的 CLI 会话")!.click());
  expect(urls).toEqual(["/api/workspaces/ops/native-sessions?agent_id=5"]);
  expect(host.textContent).toContain("接着 alpha 上已有的 Claude Code / Codex 会话继续聊");
  const radios = [...host.querySelectorAll<HTMLButtonElement>('[role="radio"]')];
  expect(radios.map((r) => r.textContent?.split("\n")[0])).toHaveLength(3);
  expect(radios[0]!.getAttribute("aria-checked")).toBe("true");
  expect(radios[1]!.textContent).toContain("Fix login");
  expect(radios[1]!.textContent).toContain("D:\\Projects\\app");
  // A session already continued here cannot be imported twice; an untitled one says so.
  expect(radios[2]!.disabled).toBe(true);
  expect(radios[2]!.textContent).toContain("未命名会话");
  expect(radios[2]!.textContent).toContain("已在会话中继续");
  await act(async () => radios[1]!.click());
  expect(picked).toEqual(["ses-new"]);
  await render("ses-new");
  expect(host.querySelectorAll('[role="radio"]')[1]!.getAttribute("aria-checked")).toBe("true");
});

it("shows why an Agent cannot import, such as a dynamic-host model", async () => {
  answer = () => ({ ok: false, status: 409, json: async () => ({ error: "只有使用固定主机模式的 Claude Code 或 Codex 模型的 Agent 才能导入 CLI 会话。" }) }) as Response;
  await act(async () => root.render(<NativeSessionPicker workspace="ops" agentId="5" value="" onChange={() => {}} />));
  await act(async () => button("查看主机上的 CLI 会话")!.click());
  expect(host.querySelector('[role="alert"]')!.textContent).toContain("只有使用固定主机模式");
  expect(host.querySelector('[role="radiogroup"]')).toBeNull();
});

it("says when the host has no sessions", async () => {
  answer = ok({ host: { id: "31", name: "alpha" }, items: [] });
  await act(async () => root.render(<NativeSessionPicker workspace="ops" agentId="5" value="" onChange={() => {}} />));
  await act(async () => button("查看主机上的 CLI 会话")!.click());
  expect(host.textContent).toContain("这台主机上没有 Claude Code / Codex 会话。");
});
