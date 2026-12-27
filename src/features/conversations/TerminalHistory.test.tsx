import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { api } from "../../shared/api/api";
import { TerminalHistory } from "./TerminalHistory";
import type { ChatReceipt, ChatUpdate } from "./terminal-chat";

vi.mock("../../shared/api/api", async importOriginal => ({
  ...await importOriginal<typeof import("../../shared/api/api")>(),
  api: vi.fn(),
}));

it("replaces the optimistic terminal bubble once and keeps its element", async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const chat: ChatUpdate = { connection_id: "page", chat: { reason: null, receipt: null } };
  let blocks: unknown[] = [];
  let sentId = "";
  let answer!: (receipt: ChatReceipt) => void;
  vi.mocked(api).mockImplementation(async (_url, init) => {
    if (init?.method === "POST") {
      sentId = JSON.parse(String(init.body)).request_id;
      return new Promise(resolve => { answer = resolve; });
    }
    return { items: blocks };
  });
  const render = (revision: number, receipt: ChatReceipt | null = null) => root.render(
    <TerminalHistory endpoint="/terminal-conversations/1" active revision={revision}
      waiting={false} agentId={undefined} agentName={undefined} onRevoked={() => {}}
      chat={{ ...chat, chat: { ...chat.chat, receipt } }} generation={1} writable
      goToTerminal={() => {}} />,
  );
  try {
    await act(async () => render(0));
    const input = host.querySelector("textarea")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, "same prompt");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => {
      const submit = host.querySelector<HTMLButtonElement>('button[type="submit"]')!;
      expect(submit.disabled).toBe(false);
      submit.click();
    });
    const bubble = host.querySelector("[data-message-bubble]");
    expect(bubble?.textContent).toContain("same prompt");
    expect(sentId).not.toBe("");
    await act(async () => answer({ send_id: sentId, result: { status: "sent", line_offset: null } }));
    expect(host.querySelector("[data-message-bubble]")).toBe(bubble);
    blocks = [{ line_offset: 40, block_no: 0, role: "user", body: "same prompt" }];
    await act(async () => render(1));
    expect(host.querySelectorAll("[data-message-bubble]")).toHaveLength(2);
    const confirmed: ChatReceipt = { send_id: sentId, result: { status: "sent", line_offset: 40 } };
    await act(async () => render(2, confirmed));
    await act(async () => render(3, confirmed));
    expect(host.querySelectorAll("[data-message-bubble]")).toHaveLength(1);
    expect(host.querySelector("[data-message-bubble]")).toBe(bubble);
    expect(bubble?.textContent).toBe("same prompt");
  } finally {
    await act(async () => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
    vi.resetAllMocks();
  }
});
