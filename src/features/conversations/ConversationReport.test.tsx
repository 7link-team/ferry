import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { useInternalNavigation } from "../../app/router";
import { i18n } from "../../shared/i18n/i18n";
import { AttachmentView } from "./AttachmentView";
import { ConversationMarkdown } from "./ConversationMarkdown";

let host: HTMLDivElement;
let root: Root;
let originalPath: string;
const endpoint = "/workspaces/1/conversations/70";

beforeEach(async () => {
  await i18n.changeLanguage("en-US");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  originalPath = location.pathname;
  history.replaceState({}, "", "/en-US/workspaces/1/conversations/70");
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  history.replaceState({}, "", originalPath);
  vi.unstubAllGlobals();
});

const settle = async () => {
  for (let i = 0; i < 4; i++) await act(async () => { await new Promise(done => setImmediate(done)); });
};
const button = (label: string) => [...document.querySelectorAll<HTMLElement>("button, a")].find(node => node.textContent?.trim() === label);
const click = async (label: string) => {
  await act(async () => { button(label)!.click(); });
  await settle();
};
/** The application shell opens links; without it a click would leave the page. */
function Shell({ children }: { children: ReactNode }) { useInternalNavigation(); return children; }
const open = async (agentDelivery: boolean, name = "Notes.md") => {
  await act(async () => root.render(<Shell><AttachmentView endpoint={endpoint}
    renderReport={agentDelivery ? text => <ConversationMarkdown endpoint={endpoint}>{text}</ConversationMarkdown> : undefined}
    attachment={{ name, file_id: "31", mime: "text/markdown" }} /></Shell>));
  await settle();
};

it.each([404, 200])("keeps the review action hidden without a server eligibility response (%s)", async status => {
  const fetch = vi.fn(async () => Response.json({}, { status }));
  vi.stubGlobal("fetch", fetch);
  await open(true);
  expect(button("Preview")).toBeDefined();
  expect(button("Review result")).toBeUndefined();
  expect(fetch).toHaveBeenCalledTimes(1);
});

it("never probes the review API for a user attachment or a non-Markdown delivery", async () => {
  const fetch = vi.fn();
  vi.stubGlobal("fetch", fetch);
  await open(false);
  expect(button("Review result")).toBeUndefined();
  await open(true, "Notes.txt");
  expect(button("Review result")).toBeUndefined();
  expect(fetch).not.toHaveBeenCalled();
});

it.each([false, true])("offers the existing review and a separate new review (new=%s)", async startNew => {
  const requests: unknown[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit) => {
    expect(url).toMatch(/^\/api\/workspaces\/1\/result-reviews/);
    if (init.method !== "POST") return Response.json({ file: { write: true, review_id: null } });
    const body = JSON.parse(String(init.body));
    requests.push(body);
    if (body.start_new) return Response.json({ id: "52" }, { status: 201 });
    return Response.json({ code: "same_name", id: "51", error: "Already open" }, { status: 409 });
  }));
  await open(true);
  await click("Review result");
  expect(document.querySelector('[role="dialog"]')?.textContent).toContain("A review for a file with this name is already open.");
  await click(startNew ? "Start a new review" : "Open the review in progress");
  expect(requests).toEqual([
    { subject_kind: "chat_file", subject_id: "31" },
    ...(startNew ? [{ subject_kind: "chat_file", subject_id: "31", start_new: true }] : []),
  ]);
  expect(location.pathname).toBe(`/en-US/workspaces/1/result-reviews/${startNew ? "52" : "51"}`);
});

it.each([null, "51"])("leads someone who may only read to the review of the file (%s)", async review => {
  const fetch = vi.fn(async () => Response.json({ file: { write: false, review_id: review } }));
  vi.stubGlobal("fetch", fetch);
  await open(true);
  if (!review) { expect(button("Review result")).toBeUndefined(); return; }
  await click("Review result");
  expect(location.pathname).toBe("/en-US/workspaces/1/result-reviews/51");
  expect(fetch).toHaveBeenCalledTimes(1);
});
