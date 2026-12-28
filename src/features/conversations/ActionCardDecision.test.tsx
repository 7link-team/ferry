import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { ActionCardDecision } from "./ActionCardDecision";

const endpoint = "/workspaces/1/conversations/70/action-cards/12";
let host: HTMLDivElement;
let root: Root;

beforeEach(async () => {
  await i18n.changeLanguage("en-US");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

it("keeps the written feedback after a failure and submits separately from a decision", async () => {
  const fetch = vi.fn()
    .mockResolvedValueOnce(Response.json({}, { status: 409 }))
    .mockResolvedValueOnce(Response.json({ id: "99" }));
  vi.stubGlobal("fetch", fetch);
  const onDecision = vi.fn();
  await act(async () => root.render(
    <ActionCardDecision endpoint={endpoint} busy={false} canCreate canFeedback onDecision={onDecision} />,
  ));
  const input = host.querySelector("textarea")!;
  const send = host.querySelector<HTMLButtonElement>('button[type="submit"]')!;
  expect(send.disabled).toBe(true);

  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, " Try a smaller group ");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => send.click());
  expect(host.querySelector('[role="alert"]')).not.toBeNull();
  expect(input.value).toBe(" Try a smaller group ");

  await act(async () => send.click());
  expect(host.querySelector('[role="status"]')?.textContent).toBe("Feedback submitted.");
  expect(input.value).toBe("");
  expect(fetch).toHaveBeenCalledTimes(2);
  for (const [url, init] of fetch.mock.calls) {
    expect(url).toContain(endpoint + "/feedback");
    expect(JSON.parse(init.body)).toEqual({ text: "Try a smaller group" });
  }
  expect(onDecision).not.toHaveBeenCalled();
});

it("hides feedback when unavailable and independently permits decline", async () => {
  const onDecision = vi.fn();
  await act(async () => root.render(
    <ActionCardDecision endpoint={endpoint} busy={false} canCreate={false} canFeedback={false} onDecision={onDecision} />,
  ));
  expect(host.querySelector("textarea")).toBeNull();
  const buttons = host.querySelectorAll("button");
  expect(buttons[0]!.disabled).toBe(true);
  await act(async () => buttons[1]!.click());
  expect(onDecision).toHaveBeenCalledWith(false);
});
