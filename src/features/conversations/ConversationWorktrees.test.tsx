import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { useInternalNavigation } from "../../app/router";
import { i18n } from "../../shared/i18n/i18n";
import { ConversationWorktrees } from "./ConversationWorktrees";
import type { Tree } from "./worktrees";

const endpoint = "/workspaces/1/conversations/70";
const treesPath = `/api${endpoint}/worktrees`;
const reviewsPath = "/api/workspaces/1/result-reviews";
const diffPath = `${treesPath}/81/diff?view=result`;
const tree: Tree = { id: "81", chat_agent_id: "0", host_id: "3", branch: "work", state: "ready", current: true, version: 1 };
const changed = { base_oid: "base", result_oid: "result", files: [{ path: "test.ts", status: "added", binary: false }], truncated: false };
const setTrees = () => {};
const setTreesReady = () => {};
let host: HTMLDivElement;
let root: Root;
let originalPath: string;

beforeEach(async () => {
  await i18n.changeLanguage("en-US");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  originalPath = location.pathname;
  history.replaceState({}, "", `/en-US${endpoint}`);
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

function Shell({ children }: { children: ReactNode }) { useInternalNavigation(); return children; }

function stub({ trees = [tree], reviews = Response.json({ items: [], total: 0, page_size: 20, file: null }),
  diff = Response.json(changed), changes = Response.json({}), creation = Response.json({ id: "51" }, { status: 201 }),
  pathPreview = Response.json({ path_token: "b".repeat(64) }),
  indexUpdate = Response.json({ operation_id: "92", state: "pending" }, { status: 202 }),
} = {}) {
  const fetch = vi.fn(async (input: string, init: RequestInit) => {
    const url = new URL(input, location.origin);
    if (url.pathname === treesPath) return Response.json({ items: trees, total: trees.length, page_size: 100 });
    if (url.pathname === reviewsPath) {
      if (init.method === "POST") return creation.clone();
      expect(url.searchParams.get("subject_kind")).toBe("worktree");
      expect(url.searchParams.get("subject_id")).toBe("81");
      return reviews.clone();
    }
    if (input === diffPath) return diff.clone();
    if (input === `${treesPath}/81/diff?status_fallback=true`) return changes.clone();
    if (url.pathname === treesPath + "/81/index-preview") return pathPreview.clone();
    if (url.pathname === treesPath + "/81/index") return indexUpdate.clone();
    throw new Error(`Unexpected request ${input}`);
  });
  vi.stubGlobal("fetch", fetch);
  return fetch;
}

const settle = async () => {
  for (let i = 0; i < 4; i++) await act(async () => { await new Promise(done => setImmediate(done)); });
};
const action = () => document.querySelector<HTMLElement>("[data-worktree-review]");

async function open({ row = tree, canRun = true, viewer = "2", connected = true } = {}) {
  const permissions = new Set(["conversations.read", "hosts.update", "hosts.files", ...(canRun ? ["conversations.run"] : [])]);
  await act(async () => root.render(<Shell><ConversationWorktrees workspace="1" endpoint={endpoint} permissions={permissions}
    data={{ version: 1, owner_id: "2", viewer_id: viewer, kind: "private", agents: [] }} connected={connected} detaching=""
    trees={[row]} setTrees={setTrees} setTreesReady={setTreesReady} reload={0} /></Shell>));
  await settle();
  await act(async () => host.querySelector<HTMLElement>("[data-worktrees]")!.click());
  await settle();
}

it.each([
  { staged: { state: "complete", paths: [] }, stagedText: "Staged · 0" },
  { staged: { state: "unknown" }, stagedText: "Staged · Unknown" },
])("shows fallback file status without exposing commit controls ($stagedText)", async ({ staged, stagedText }) => {
  const row = { ...tree, head_oid: "a".repeat(40) };
  stub({ trees: [row], changes: Response.json({ head_oid: row.head_oid, worktree_status: {
    conflicts: { state: "complete", paths: ["conflict.txt"] },
    staged,
    untracked: { state: "truncated", paths: ["new.txt"] },
  } }) });
  await open({ row });
  await act(async () => document.querySelector<HTMLElement>("[data-worktree-diff]")!.click());
  await settle();
  expect(document.querySelector("[data-worktree-status]")?.textContent).toContain("Diff unavailable");
  expect(document.querySelector('[data-worktree-status-kind="conflicts"]')?.textContent).toContain("conflict.txt");
  expect(document.querySelector('[data-worktree-status-kind="staged"]')?.textContent).toBe(stagedText);
  expect(document.querySelector('[data-worktree-status-kind="untracked"]')?.textContent).toContain("Incomplete list");
  expect(document.querySelector("[data-worktree-commit], [data-worktree-message]")).toBeNull();
});

it.each([true, false])("uses the selected path proof only when the Runner supports index writes (%s)", async supportsIndex => {
  const row = { ...tree, head_oid: "a".repeat(40) };
  const fetch = stub({ trees: [row], changes: Response.json({
    head_oid: row.head_oid, index_token: "current", supports_index: supportsIndex, truncated: false,
    files: [
      { path: "edited.txt", kind: "unstaged", binary: false },
      { path: "staged.txt", kind: "staged", binary: false },
      { path: "committed.txt", kind: "cumulative", binary: false },
    ],
  }) });
  await open({ row });
  await act(async () => document.querySelector<HTMLElement>("[data-worktree-diff]")!.click());
  await settle();
  const stage = document.querySelector<HTMLElement>('[data-worktree-index="stage"]');
  expect(document.querySelectorAll("[data-worktree-index]")).toHaveLength(supportsIndex ? 2 : 0);
  if (!stage) return;
  await act(async () => stage.click());
  await settle();
  const calls = fetch.mock.calls.filter(([url]) => url.startsWith(treesPath + "/81/index"));
  expect(calls.map(([url]) => url)).toEqual([treesPath + "/81/index-preview", treesPath + "/81/index"]);
  const selection = { version: 1, head_oid: row.head_oid, index_token: "current", kind: "stage", path: "edited.txt" };
  expect(JSON.parse(String(calls[0]![1].body))).toEqual(selection);
  expect(JSON.parse(String(calls[1]![1].body))).toEqual({
    ...selection, path_token: "b".repeat(64), request_id: expect.any(String),
  });
});

it("opens a review of the result diff through the application shell", async () => {
  const fetch = stub();
  await open();
  expect(action()?.textContent).toBe("Review result");
  await act(async () => action()!.click());
  await settle();
  expect(fetch.mock.calls.find(([, init]) => init.method === "POST")?.[1].body)
    .toBe(JSON.stringify({ subject_kind: "worktree", subject_id: "81" }));
  expect(location.pathname).toBe("/en-US/workspaces/1/result-reviews/51");
});

it.each(["open", "accepted"])("opens a saved %s review with no Runner connection or write access", async state => {
  const fetch = stub({ reviews: Response.json({ items: [{ id: "52", state }], total: 1, page_size: 20, file: null }) });
  await open({ canRun: false, connected: false });
  expect(action()?.tagName).toBe("A");
  expect(fetch.mock.calls.some(([url]) => url === diffPath)).toBe(false);
  await act(async () => action()!.click());
  await settle();
  expect(location.pathname).toBe("/en-US/workspaces/1/result-reviews/52");
  expect(fetch.mock.calls.some(([, init]) => init.method === "POST")).toBe(false);
});

it.each([404, 403])("hides the entry when the review check returns %s", async status => {
  const fetch = stub({ reviews: Response.json({ error: "Review is unavailable" }, { status }) });
  await open();
  expect(action()).toBeNull();
  expect(document.querySelector('[role="alert"]')).toBeNull();
  expect(fetch.mock.calls.some(([url]) => url === diffPath)).toBe(false);
});

it("hides the entry if the review list is available but the result diff route returns 404", async () => {
  const fetch = stub({ diff: Response.json({}, { status: 404 }) });
  await open();
  expect(fetch.mock.calls.some(([url]) => url === diffPath)).toBe(true);
  expect(action()).toBeNull();
  expect(document.querySelector('[role="alert"]')).toBeNull();
});

it.each([
  { base_oid: "base", result_oid: "result", files: [], truncated: false },
  { head_oid: "head", index_token: "index", files: changed.files, truncated: false },
])("hides the entry without a result difference", async diff => {
  const fetch = stub({ diff: Response.json(diff) });
  await open();
  expect(fetch.mock.calls.some(([url]) => url === diffPath)).toBe(true);
  expect(action()).toBeNull();
});

it("shows the legacy Runner message from the server", async () => {
  const message = "Upgrade this Runner to read the worktree result.";
  stub({ diff: Response.json({ error: message }, { status: 409 }) });
  await open();
  expect(action()).toBeNull();
  expect(document.querySelector('[role="alert"]')?.textContent).toBe(message);
});

it("keeps a creation error visible if the Runner changes after the difference check", async () => {
  const message = "Upgrade this Runner to read the worktree result.";
  stub({ creation: Response.json({ error: message }, { status: 409 }) });
  await open();
  await act(async () => action()!.click());
  await settle();
  expect(document.querySelector('[role="alert"]')?.textContent).toBe(message);
  expect(action()).not.toBeNull();
  expect(location.pathname).toBe(`/en-US${endpoint}`);
});

it("removes the action if the server refuses creation after the difference check", async () => {
  stub({ creation: Response.json({ error: "Review is unavailable" }, { status: 404 }) });
  await open();
  expect(action()).not.toBeNull();
  await act(async () => action()!.click());
  await settle();
  expect(action()).toBeNull();
  expect(document.querySelector('[role="alert"]')).toBeNull();
  expect(location.pathname).toBe(`/en-US${endpoint}`);
});

it.each([{ viewer: "4", row: tree }, { viewer: "2", row: { ...tree, state: "recycled" } }])(
  "skips review checks for someone else's worktree or one that is not ready", async ({ viewer, row }) => {
    const fetch = stub({ trees: [row] });
    await open({ viewer, row });
    expect(action()).toBeNull();
    expect(fetch.mock.calls.every(([url]) => url.startsWith(`${treesPath}?`))).toBe(true);
  },
);
