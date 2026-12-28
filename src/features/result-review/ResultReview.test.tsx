import { readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import messages from "../../shared/i18n/locales/result-review.json";
import type { DiffSnapshot, Review } from "./api";
import { ResultReview } from "./ResultReview";
import { anchor, comment, DOCUMENT, MockReviews, review, round, type Call } from "./mock-review";

let host: HTMLDivElement, root: Root, server: MockReviews, width: number;
const media = new Set<() => void>();
const matches = (query: string) => {
  const min = /min-width: (\d+)px/.exec(query)?.[1], max = /max-width: (\d+)px/.exec(query)?.[1];
  return min || max ? (!min || width >= Number(min)) && (!max || width <= Number(max)) : false;
};
beforeEach(async () => {
  await i18n.changeLanguage("en-US");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  width = 1440;
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("matchMedia", (query: string) => ({ get matches() { return matches(query); }, addEventListener: (_: string, notify: () => void) => media.add(notify), removeEventListener: (_: string, notify: () => void) => media.delete(notify) }));
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); media.clear(); vi.useRealTimers(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });

const settle = async () => { for (let i = 0; i < 6; i++) await act(async () => { await Promise.resolve(); await new Promise(done => setImmediate(done)); }); };
const open = async (state: Review, texts?: Record<number, string>, setup?: (server: MockReviews) => void) => {
  server = new MockReviews(state);
  if (texts) Object.assign(server.texts, texts);
  setup?.(server);
  vi.stubGlobal("fetch", vi.fn(server.fetch));
  await act(async () => root.render(<ResultReview workspace="1" id="5" me="1" docHref={id => `/doc/${id}`} conversationHref={id => `/chat/${id}`} reviewHref={id => `/review/${id}`} />));
  await settle();
};
const resize = async (next: number) => { width = next; await act(async () => media.forEach(notify => notify())); };
const block = (start: number) => document.querySelector<HTMLElement>(`[data-source-start="${start}"]`)!;
const button = (name: string, within: ParentNode = document) => [...within.querySelectorAll("button")].find(item => item.textContent?.trim() === name || item.getAttribute("aria-label") === name)!;
const click = async (target: Element, init: MouseEventInit = {}) => { await act(async () => { target.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, ...init })); }); await settle(); };
const press = async (target: Element, key: string, init: KeyboardEventInit = {}) => { await act(async () => { target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init })); }); await settle(); };
const type = async (value: string, within: ParentNode = document) => {
  const box = within.querySelector("textarea")!;
  await act(async () => { Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box, value); box.dispatchEvent(new Event("input", { bubbles: true })); });
};
const pick = async (label: string, value: string) => {
  const select = [...document.querySelectorAll("label")].find(item => item.textContent?.startsWith(label))!.querySelector("select")!;
  await act(async () => { select.value = value; select.dispatchEvent(new Event("change", { bubbles: true })); });
  await settle();
};
const card = (id: string) => document.querySelector<HTMLElement>(`[data-review-comment="${id}"]`)!;
const resume = async () => { await act(async () => { window.dispatchEvent(new Event("focus")); }); await settle(); };
const wait = async (ms: number) => { await act(async () => { await new Promise(done => setTimeout(done, ms)); }); await settle(); };

it("maps paragraphs, headings, list items, code and tables to source lines, and leaves raw HTML inert", async () => {
  await open(review());
  const lines = [...document.querySelectorAll("[data-source-start]")].map(item => `${item.tagName}:${item.getAttribute("data-source-start")}-${item.getAttribute("data-source-end")}`);
  expect(lines).toEqual(["H1:1-1", "P:3-3", "H2:5-5", "LI:7-7", "LI:8-9", "LI:9-9", "PRE:11-13", "TABLE:17-19", "P:21-21"]);
  expect(document.querySelector("[onclick]")).toBeNull();
  expect(document.querySelector("[data-review-content]")!.textContent).toContain("<div onclick=");
});

it("adds a comment on several blocks with the keyboard and sends only line numbers", async () => {
  await open(review());
  expect(document.querySelectorAll('[data-source-start][tabindex="0"]')).toHaveLength(1);
  block(1).focus();
  await press(block(1), "ArrowDown");
  expect(document.activeElement).toBe(block(3));
  await press(block(3), "ArrowDown", { shiftKey: true });
  await press(block(5), "Enter");
  await type("  Please shorten this.  ");
  await click(button("Save comment"));
  expect(server.of("POST", "/comments")[0]!.body).toEqual({ client_key: expect.any(String), revision_id: "r1", anchor: { path: "", side: "new", start: 3, end: 5 }, body: "Please shorten this." });
  expect(card("c1").textContent).toContain("Not sent");
  expect(button("Send 1 to agent").disabled).toBe(false);
});

it("extends a mouse selection with Shift and refuses more than 200 lines", async () => {
  const long = Array.from({ length: 120 }, (_, i) => `Paragraph ${i}`).join("\n\n");
  await open(review());
  await click(block(3)); await click(block(21), { shiftKey: true });
  expect(document.body.textContent).toContain("Lines 3–21 selected");
  await press(block(21), "Escape");
  expect(document.body.textContent).not.toContain("Lines 3–21 selected");
  server.next = long;
  await click(button("Check for a new version"));
  await click(block(1)); await click(block(239), { shiftKey: true });
  await click(button("Add comment"));
  expect(document.body.textContent).toContain("Select at most 200 lines");
  expect(document.querySelector("textarea")).toBeNull();
});

it("keeps a comment being written through refreshes and layout changes", async () => {
  await open(review());
  await press(block(3), "Enter");
  await type("Half written");
  server.state = { ...server.state, version: 2, comments: [comment(1, anchor(21, 21), { created_by: "2" })] };
  await resume();
  expect(card("c1")).toBeTruthy();
  expect(document.querySelector("textarea")!.value).toBe("Half written");
  await resize(900);
  await click(button("Continue your comment"));
  expect(document.querySelector("textarea")!.value).toBe("Half written");
  await resize(390);
  await click(button("Continue your comment"));
  expect(document.querySelector("textarea")!.value).toBe("Half written");
  const leaving = new Event("beforeunload", { cancelable: true });
  window.dispatchEvent(leaving);
  expect(leaving.defaultPrevented).toBe(true);
});

it("keeps the text but asks for a new place when a newer version is loaded under it", async () => {
  await open(review());
  await press(block(3), "Enter");
  await type("Still true");
  server.next = `${DOCUMENT}\nAdded\n`;
  server.state = { ...server.state, version: 2, source_changed: true };
  await resume();
  await click(button("New version available. Load"));
  expect(document.querySelector("textarea")!.value).toBe("Still true");
  expect(button("Save comment").disabled).toBe(true);
  await press(block(5), "Enter");
  await click(button("Save comment"));
  expect(server.of("POST", "/comments")[0]!.body).toMatchObject({ revision_id: "r2", anchor: { start: 5, end: 5 }, body: "Still true" });
});

it("ignores a slow read that finishes after a newer change", async () => {
  await open(review({ comments: [comment(1, anchor(3, 3))] }));
  const old = server.state;
  let finish!: (value: { body: unknown }) => void;
  server.overrides.set("GET /result-reviews/5", () => { server.overrides.clear(); return new Promise(done => { finish = done; }); });
  await resume();
  await click(button("Resolve"));
  expect(document.body.textContent).toContain("Resolved (1)");
  await act(async () => finish({ body: { ...old, version: 99 } }));
  await settle();
  expect(document.body.textContent).toContain("Resolved (1)");
  expect(document.body.textContent).not.toContain("Unresolved (1)");
});

it("shows the text of the version chosen last when texts arrive in the wrong order", async () => {
  const base = review();
  await open({ ...base, revisions: [base.revisions[0]!, { ...base.revisions[0]!, id: "r2", number: 2 }] });
  server.texts = { 1: "Old text", 2: "New text" };
  let slow!: (value: { body: unknown }) => void;
  server.overrides.set("GET /revisions/1", () => new Promise(done => { slow = done; }));
  const versions = document.querySelector<HTMLSelectElement>('select[aria-label="Version"]')!;
  const show = async (value: string) => { await act(async () => { versions.value = value; versions.dispatchEvent(new Event("change", { bubbles: true })); }); await settle(); };
  await show("1"); await show("2");
  await act(async () => slow({ body: { text: "Old text" } }));
  await settle();
  expect(document.querySelector("[data-review-content]")!.textContent).toContain("New text");
});

it("keeps the input on a conflict, reloads, and retries with a fresh key only when asked", async () => {
  await open(review());
  await press(block(3), "Enter");
  await type("Mine");
  let tries = 0;
  server.overrides.set("POST /comments", () => tries++ ? undefined : { status: 409, body: { error: "A newer version exists." } });
  const reads = server.of("GET", "/result-reviews/5").length;
  await click(button("Save comment"));
  expect(document.body.textContent).toContain("A newer version exists. The page now shows the latest state.");
  expect(document.querySelector("textarea")!.value).toBe("Mine");
  expect(server.of("GET", "/result-reviews/5")).toHaveLength(reads + 1);
  expect(server.of("POST", "/comments")).toHaveLength(1);
  await click(button("Save comment"));
  const [first, second] = server.of("POST", "/comments");
  expect(second!.body.client_key).not.toBe(first!.body.client_key);
  expect(document.querySelector("textarea")).toBeNull();
});

it("repeats a comment whose answer was lost with the same key", async () => {
  await open(review());
  await press(block(3), "Enter");
  await type("Mine");
  let tries = 0;
  server.overrides.set("POST /comments", () => { if (!tries++) throw new TypeError("offline"); return undefined; });
  await click(button("Save comment"));
  await click(button("Save comment"));
  const [first, second] = server.of("POST", "/comments");
  expect(second!.body).toEqual(first!.body);
});

it("edits only an open comment and shows what someone else changed meanwhile", async () => {
  await open(review({ comments: [comment(1, anchor(3, 3)), comment(2, anchor(5, 5), { state: "sent" }), comment(3, anchor(21, 21), { created_by: "2" })], rounds: [round(1, [{ comment_id: "c2", body: "Comment 2", outcome: "", reply: "", replied_at: 0 }])] }));
  expect(button("Edit", card("c2"))).toBeUndefined();
  expect(button("Edit", card("c3"))).toBeUndefined();
  expect(card("c2").textContent).toContain("No reply to this comment");
  await click(button("Edit", card("c1")));
  await type("My wording", card("c1"));
  server.state = { ...server.state, version: 2, comments: server.state.comments.map(item => item.id === "c1" ? { ...item, version: 2, body: "Their wording" } : item) };
  await resume();
  expect(card("c1").querySelector("textarea")!.value).toBe("My wording");
  expect(card("c1").textContent).toContain("Their wording");
  await click(button("Save", card("c1")));
  expect(server.of("PATCH", "/comments/c1")[0]!.body).toEqual({ version: 2, body: "My wording" });
});

it("needs a new explanation to reopen an answered comment, but not an unanswered one", async () => {
  await open(review({
    comments: [comment(1, anchor(3, 3), { state: "replied" }), comment(2, anchor(5, 5), { state: "sent" })],
    rounds: [round(1, [{ comment_id: "c1", body: "Comment 1", outcome: "fixed", reply: "<img src=x onerror=alert(1)>", replied_at: 1 }, { comment_id: "c2", body: "Comment 2", outcome: "", reply: "", replied_at: 0 }])],
  }));
  expect(card("c1").textContent).toContain("Agent says fixed");
  expect(document.querySelector("img")).toBeNull();
  expect(card("c1").textContent).toContain("<img src=x onerror=alert(1)>");
  await click(button("Reopen", card("c1")));
  expect(button("Reopen", card("c1")).disabled).toBe(true);
  await type("Not quite", card("c1"));
  await click(button("Reopen", card("c1")));
  await click(button("Reopen", card("c2")));
  await click(button("Reopen", card("c2")));
  expect(server.of("PATCH", "/comments/c1")[0]!.body).toEqual({ version: 1, state: "open", body: "Not quite" });
  expect(server.of("PATCH", "/comments/c2")[0]!.body).toEqual({ version: 1, state: "open" });
});

it("lists lost comments first and gives one a new place", async () => {
  await open(review({ comments: [comment(1, anchor(3, 3)), comment(2, anchor(5, 5), { position_state: "lost", position: { reason: "repeated" } })] }));
  expect([...document.querySelectorAll("[data-review-comment]")].map(item => item.getAttribute("data-review-comment"))).toEqual(["c2", "c1"]);
  expect(card("c2").textContent).toContain("The same text appears more than once.");
  await click(button("Choose position again", card("c2")));
  await click(block(21));
  await click(button("Use this position"));
  expect(server.of("PATCH", "/comments/c2")[0]!.body).toEqual({ version: 1, revision_id: "r1", anchor: { path: "", side: "new", start: 21, end: 21 } });
  expect(card("c2").textContent).toContain("Position chosen by hand");
});

it("shows the exact message and who will see it before sending, once", async () => {
  await open(review({ comments: [comment(1, anchor(3, 3)), comment(2, anchor(5, 5))] }));
  await click(button("Send 2 to agent"));
  const dialog = document.querySelector<HTMLElement>("[data-review-send-dialog]")!;
  expect(dialog.textContent).toContain("Conversation members will see the quoted text");
  await pick("Conversation", "70");
  await pick("Agent", "502");
  await wait(250);
  expect(dialog.querySelector("[data-review-message]")!.textContent).toContain("Comment 2");
  expect(dialog.textContent).toContain("Some members may not have access to the document");
  let tries = 0;
  server.overrides.set("POST /rounds", () => { if (!tries++) throw new TypeError("offline"); return undefined; });
  await click(dialog.querySelector("[data-review-send]")!);
  expect(document.querySelector("[data-review-send-dialog]")).toBeTruthy();
  await click(button("Retry", dialog));
  const [first, second] = server.of("POST", "/rounds");
  expect(first!.body).toEqual({ version: 1, comment_ids: ["c1", "c2"], conversation_id: "70", chat_agent_id: "502", request_id: expect.any(String) });
  expect(second!.body).toEqual(first!.body);
  expect(document.querySelector("[data-review-send-dialog]")).toBeNull();
  expect(button("Resolve", card("c1"))).toBeUndefined();
});

it("does not send while something blocks it, and clears the agent with the conversation", async () => {
  await open(review({ comments: [comment(1, anchor(3, 3))] }));
  server.blocked = [{ code: "no_role", message: "x" }, { code: "busy", message: "The conversation is busy." }];
  await click(button("Send 1 to agent"));
  await pick("Conversation", "70"); await pick("Agent", "501"); await wait(250);
  expect(document.querySelector("[data-review-blocked]")!.textContent).toContain("This agent has no platform role");
  expect(document.querySelector("[data-review-blocked]")!.textContent).toContain("The conversation is busy.");
  expect(document.querySelector<HTMLButtonElement>("[data-review-send]")!.disabled).toBe(true);
  await pick("Conversation", "71"); await pick("Conversation", "70");
  expect([...document.querySelectorAll("select")].at(-1)!.value).toBe("");
});

it("ignores a preview of an earlier choice", async () => {
  await open(review({ comments: [comment(1, anchor(3, 3)), comment(2, anchor(5, 5))], rounds: [round(1, [])] }));
  const held: ((value: { body: unknown }) => void)[] = [];
  server.overrides.set("POST /rounds/preview", () => new Promise(done => held.push(done)));
  await click(button("Send 2 to agent")); await wait(250);
  await click(document.querySelector('[aria-label="Comment 2"][role="checkbox"]')!); await wait(250);
  expect(held).toHaveLength(2);
  const reply = (message: string) => ({ body: { message, bytes: 1, notices: [], blocked: [] } });
  await act(async () => held[1]!(reply("one"))); await settle();
  await act(async () => held[0]!(reply("both"))); await settle();
  expect(document.querySelector("[data-review-message]")!.textContent).toBe("one");
});

it("polls with the known version while a round runs, stops when hidden, and takes the result once", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
  const items = [{ comment_id: "c1", body: "Comment 1", outcome: "", reply: "", replied_at: 0 }];
  await open(review({ turn_state: "running", comments: [comment(1, anchor(3, 3), { state: "sent" })], rounds: [round(1, items)] }));
  const polls = () => server.calls.filter((call: Call) => call.path.endsWith("?known_version=1")).length;
  const tick = async (seconds: number) => { for (let i = 0; i < seconds; i++) await act(async () => { await vi.advanceTimersByTimeAsync(1000); }); await settle(); };
  await tick(3);
  expect(polls()).toBe(1);
  const visibility = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  await tick(9);
  expect(polls()).toBe(1);
  visibility.mockReturnValue(false);
  await act(async () => { document.dispatchEvent(new Event("visibilitychange")); }); await settle();
  expect(polls()).toBeGreaterThan(1);
  server.next = `${DOCUMENT}\nFixed.\n`;
  server.state = { ...server.state, version: 2, turn_state: "completed", comments: [comment(1, anchor(3, 3), { state: "replied" })], rounds: [round(1, [{ ...items[0]!, outcome: "fixed", reply: "Done" }])] };
  await tick(4);
  expect(server.of("POST", "/revisions")).toHaveLength(1);
  expect(document.querySelector("[data-review-content]")!.textContent).toContain("Fixed.");
  await tick(9);
  expect(server.of("POST", "/revisions")).toHaveLength(1);
});

it("drops everything shown when a poll reports a withdrawn version, then reads it again", async () => {
  await open(review({ comments: [comment(1, anchor(3, 3))] }));
  expect(document.body.textContent).toContain("Intro paragraph");
  let release!: () => void;
  server.state = { ...server.state, hidden_revisions: [1], comments: [comment(1, anchor(3, 3), { anchor: null, position: null })] };
  let reads = 0;
  server.overrides.set("GET /result-reviews/5", () => ++reads === 2 ? new Promise(done => { release = () => done({ body: server.state }); }) : undefined);
  await resume();
  expect(document.body.textContent).not.toContain("Intro paragraph");
  await act(async () => release()); await settle();
  expect(document.body.textContent).toContain("This version was withdrawn");
  expect(card("c1").textContent).toContain("The quoted version was withdrawn");
  expect(document.body.textContent).not.toContain("Intro paragraph");
  expect(document.querySelector("[data-review-open-send],[data-review-open-accept]")).toBeNull();
});

it.each([403, 404])("does not restore a review from a delayed response after a newer %s", async status => {
  const snapshot = review();
  await open(snapshot);
  let releaseOldRead!: () => void;
  server.overrides.set("GET /result-reviews/5", () => new Promise(resolve => {
    releaseOldRead = () => resolve({ body: snapshot });
  }));
  await resume();
  server.overrides.set("GET /result-reviews/5", () => ({ status, body: { error: "Review unavailable" } }));
  await resume();
  expect(document.querySelector("[data-review-unavailable]")).toBeTruthy();

  await act(async () => releaseOldRead());
  await settle();
  expect(document.querySelector("[data-review-unavailable]")).toBeTruthy();
  expect(document.body.textContent).not.toContain("Intro paragraph");

  server.overrides.clear();
  await resume();
  expect(document.body.textContent).toContain("Intro paragraph");
});

it("saves feedback for an entire result as a comment without accepting the revision", async () => {
  await open(review());
  server.overrides.set("POST /comments", () => ({
    status: 201,
    body: comment(1, anchor(3, 3), {
      anchor_kind: "review", anchor: null, position: null, position_state: "none",
      body: "Explain the main tradeoffs.",
    }),
  }));
  await click(document.querySelector("[data-review-open-accept]")!);
  await click(button("Write review feedback"));
  await type("Explain the main tradeoffs.");
  await click(button("Save comment"));
  expect(server.of("POST", "/comments")[0]!.body).toMatchObject({
    anchor: null, body: "Explain the main tradeoffs.", revision_id: "r1",
  });
  expect(server.of("POST", "/decisions")).toHaveLength(0);
});

it("accepts only when nothing is left, without completing the work item unless asked", async () => {
  const work_item = { id: "8", number: 12, kind: "task" as const, title: "Write notes", status: "review" };
  await open(review({ work_item, comments: [comment(1, anchor(3, 3))] }));
  await click(document.querySelector("[data-review-open-accept]")!);
  expect(document.querySelector("[data-review-accept-dialog]")!.textContent).toContain("Unresolved (1)");
  expect(document.querySelector<HTMLButtonElement>("[data-review-accept-confirm]")!.disabled).toBe(true);
  await click(button("Cancel", document.querySelector("[data-review-accept-dialog]")!));
  await click(button("Resolve", card("c1")));
  await click(document.querySelector("[data-review-open-accept]")!);
  expect(document.querySelector("[data-review-accept-dialog] [role=checkbox]")!.getAttribute("aria-checked")).toBe("false");
  await click(document.querySelector("[data-review-accept-confirm]")!);
  expect(server.of("POST", "/decisions")[0]!.body).toEqual({ version: 2, decision: "accept", revision_id: "r1", complete_item: false });
  expect(document.body.textContent).toContain("Version 1 was accepted");
  expect(document.querySelector('[data-source-start][tabindex="0"]')).toBeNull();
  server.overrides.set("POST /decisions", () => ({ status: 409, body: { error: "Another review is in progress." } }));
  server.overrides.set("GET /result-reviews", () => ({ body: { items: [{ id: "77", state: "open" }] } }));
  await click(button("Reopen review"));
  expect(document.querySelector('a[href="/review/77"]')).toBeTruthy();
});

it("shows an old version read-only with the comments made on it", async () => {
  const base = review();
  await open({ ...base, revisions: [base.revisions[0]!, { ...base.revisions[0]!, id: "r2", number: 2 }],
    comments: [comment(1, anchor(3, 3), { position_revision_id: "r2" }), comment(2, anchor(5, 5), { anchor_revision_id: "r2", position_revision_id: "r2" })] });
  server.texts[2] = DOCUMENT;
  const versions = document.querySelector<HTMLSelectElement>('select[aria-label="Version"]')!;
  await act(async () => { versions.value = "1"; versions.dispatchEvent(new Event("change", { bubbles: true })); }); await settle();
  expect(card("c1")).toBeTruthy(); expect(card("c2")).toBeNull();
  expect(button("Resolve")).toBeUndefined();
  expect(document.querySelector('[data-source-start][tabindex]')).toBeNull();
});

it("offers the choice when several files could be the new version", async () => {
  await open(review({ subject_kind: "chat_file", conversation_id: "70" }));
  server.overrides.set("POST /revisions", call => call.body.source_id ? undefined : { body: { unchanged: true, candidates: [{ id: "31", name: "notes.md", created_at: 1 }, { id: "32", name: "notes.md", created_at: 2 }] } });
  await click(button("Check for a new version"));
  // The name and the time do not tell which one is right: the text does.
  const answer = vi.mocked(fetch).getMockImplementation()!;
  vi.mocked(fetch).mockImplementation(async (input, init) => String(input).endsWith("/conversations/70/files/32") ? new Response("# The right one") : answer(input, init));
  const look = document.querySelector('[data-review-look="32"]')!;
  await click(look); await settle();
  expect(look.getAttribute("aria-expanded")).toBe("true");
  expect(document.querySelector("[data-review-candidate-content]")?.textContent).toContain("# The right one");
  expect(server.of("POST", "/revisions").at(-1)!.body.source_id).toBeUndefined();
  await click(document.querySelector('[data-review-choose="32"]')!);
  expect(server.of("POST", "/revisions").at(-1)!.body.source_id).toBe("32");
});

it("clears a withdrawn second chat-file version while idle and leaves the first readable", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
  const original = review();
  await open(review({
    subject_kind: "chat_file", conversation_id: "70",
    revisions: [original.revisions[0]!, { ...original.revisions[0]!, id: "r2", number: 2 }],
  }), { 2: "# Withdrawable second version" });
  expect(document.querySelector("[data-review-content]")?.textContent).toContain("Withdrawable second version");
  server.state = { ...server.state, hidden_revisions: [2] };
  await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
  await settle();
  expect(document.body.textContent).toContain("This version was withdrawn");
  expect(document.querySelector("[data-review-content]")).toBeNull();
  expect(document.querySelector("[data-review-open-accept]")).toBeNull();
  const version = document.querySelector<HTMLSelectElement>('select[aria-label="Version"]')!;
  await act(async () => { version.value = "1"; version.dispatchEvent(new Event("change", { bubbles: true })); });
  await settle();
  expect(document.querySelector("[data-review-content]")?.textContent).toContain("Intro paragraph");
});

it("covers loading, errors, missing access, read-only and unknown states", async () => {
  server = new MockReviews(review());
  server.overrides.set("GET /result-reviews/5", () => ({ status: 500, body: { error: "Broken" } }));
  vi.stubGlobal("fetch", vi.fn(server.fetch));
  const view = <ResultReview workspace="1" id="5" me="1" docHref={String} conversationHref={String} reviewHref={String} />;
  act(() => root.render(view));
  expect(document.querySelector('[aria-busy="true"]')).toBeTruthy();
  await settle();
  expect(document.querySelector('[role="alert"]')!.textContent).toContain("Broken");
  server.overrides.clear();
  server.state = review({ capabilities: { write: false, send: false, complete_item: false }, comments: [comment(1, anchor(3, 3), { state: "escalated", anchor_kind: "region" })] });
  await click(button("Retry"));
  expect(document.body.textContent).toContain("You can read this review but not change it.");
  expect(card("c1").textContent).toContain("Unknown state");
  expect(card("c1").textContent).toContain("needs a newer client");
  expect(card("c1").querySelector("footer")).toBeNull();
  server.overrides.set("GET /result-reviews/5", () => ({ status: 404, body: { error: "Not found" } }));
  await resume();
  expect(document.querySelector("[data-review-unavailable]")).toBeTruthy();
  expect(document.body.textContent).not.toContain("Intro paragraph");
});

it("uses taps for a range and separate tabs on a phone", async () => {
  width = 390;
  await open(review({ comments: [comment(1, anchor(21, 21))] }));
  await click(block(3)); await click(block(7));
  expect(document.querySelector("[data-review-bar]")!.textContent).toContain("Lines 3–7 selected");
  await click(document.querySelector("[data-review-bar] [data-review-add]")!);
  await type("From a phone");
  await click(button("Save comment"));
  expect(server.of("POST", "/comments")[0]!.body.anchor).toMatchObject({ start: 3, end: 7 });
  expect(card("c1")).toBeNull();
  await click(document.querySelector('[data-review-mark="c1"]')!);
  expect(document.activeElement).toBe(card("c1"));
});

it("asks before the page's back button drops a comment being written", async () => {
  await open(review());
  const leaves = () => window.dispatchEvent(new Event("ferry:confirm-leave", { cancelable: true }));
  const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
  expect(leaves()).toBe(true);
  expect(confirm).not.toHaveBeenCalled();
  await press(block(3), "Enter");
  await type("Half a thought");
  expect(leaves()).toBe(false);
  // The desktop app asks this before it switches servers.
  expect(window.dispatchEvent(new Event("client-shell:before-leave", { cancelable: true }))).toBe(false);
  confirm.mockReturnValue(true);
  expect(leaves()).toBe(true);
  confirm.mockRestore();
});

it("closes an outdated delete confirmation and deletes after a new one", async () => {
  await open(review({ comments: [comment(1, anchor(3, 3))] }));
  const mock = server;
  await click(button("Delete", card("c1"))!);
  // Someone loaded a new version meanwhile, which raises the version of every comment.
  mock.state = { ...mock.state, version: 9, comments: [{ ...mock.state.comments[0]!, version: 4 }] };
  const confirmDelete = () => document.querySelector<HTMLElement>('[role="dialog"] .dialog-footer button:last-child')!;
  await click(confirmDelete());
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  expect(document.body.textContent).toContain("Changed by someone else.");
  await click(button("Delete", card("c1"))!);
  await click(confirmDelete());
  expect(mock.state.comments).toEqual([]);
});

it("offers every conversation that can take comments, also past the first page", async () => {
  await open(review({ comments: [comment(1, anchor(3, 3))] }));
  const mock = server;
  const rooms = [...Array(100)].map((_, index) => ({ id: String(index + 1), title: `Room ${index + 1}`, kind: "private", state: index === 5 ? "archived" : "active" }));
  mock.overrides.set("GET /conversations", ({ path }) => ({ body: { total: 102, items: new URL(path, "http://mock.invalid").searchParams.get("page") === "1" ? rooms
    : [{ id: "201", title: "Oldest", kind: "private", state: "interrupted" }, { id: "202", title: "Broken group", kind: "group", state: "interrupted" }] } }));
  await click(document.querySelector("[data-review-open-send]")!);
  const names = [...document.querySelectorAll("[data-review-send-dialog] option")].map(option => option.textContent);
  expect(names).toContain("Oldest");
  expect(names).toContain("Room 100");
  expect(names).not.toContain("Room 6");
  expect(names).not.toContain("Broken group");
});

it("lets the starter reopen someone's unsent comment only as it is", async () => {
  await open(review({ comments: [comment(1, anchor(3, 3), { created_by: "2", state: "resolved" })] }));
  await click([...document.querySelectorAll("button")].find(item => item.textContent?.includes("Resolved (1)"))!);
  await click(button("Reopen", card("c1"))!);
  expect(document.querySelector("textarea")).toBeNull();
  expect(server.of("PATCH", "/comments/c1").map(call => call.body)).toEqual([{ version: 1, state: "open" }]);
});

it("names the person who replaced the text of a comment", async () => {
  await open(review({ comments: [comment(1, anchor(3, 3), { body_by: "2", body_by_name: "Mei" }), comment(2, anchor(5, 5), { body_by: "1", body_by_name: "Lin" })] }));
  expect(card("c1").querySelector("[data-review-text-by]")?.textContent).toBe("Text by Mei");
  expect(card("c2").querySelector("[data-review-text-by]")).toBeNull();
});

it("has every text in six languages with the same parameters", () => {
  const folder = resolve("src/features/result-review");
  const source = readdirSync(folder).filter(name => !/test|mock/.test(name)).map(name => readFileSync(resolve(folder, name), "utf8")).join("\n");
  for (const [, key] of source.matchAll(/\brt\("([\w.]+)"/g)) expect(messages, key).toHaveProperty([key!]);
  for (const [key, values] of Object.entries(messages)) {
    expect(values, key).toHaveLength(6);
    const parameters = (text: string) => text.match(/\{\{\w+\}\}/g)?.sort() ?? [];
    for (const text of values) { expect(text.trim(), key).not.toBe(""); expect(parameters(text), key).toEqual(parameters(values[0]!)); }
  }
});

const diffPath = "src/order.ts";
const snapshot: DiffSnapshot = {
  base_oid: "a".repeat(40), result_oid: "b".repeat(40), truncated: true,
  files: [
    { path: diffPath, status: "modified", binary: false, patch:
      "--- a/src/order.ts\n+++ b/src/order.ts\n@@ -1,3 +1,3 @@\n previous\n-<img src=x onerror=alert(1)>\n+更新\n context\n@@ -9 +9 @@\n-other\n+different\n" },
    { path: "logo.png", status: "added", binary: true, omitted: "binary" },
  ],
};
const openDiff = (over: Partial<Review> = {}, setup?: (mock: MockReviews) => void) => open(
  review({ subject_kind: "worktree", subject_id: "42", conversation_id: "70", source_changed: null, ...over }),
  undefined,
  mock => { mock.overrides.set("GET /revisions/1", () => ({ body: snapshot })); setup?.(mock); },
);
const changedFile = (path: string) => [...document.querySelectorAll<HTMLElement>("[data-review-diff-file]")].find(el => el.dataset.reviewDiffFile === path)!;
const gutter = (side: string, n: number) => document.querySelector<HTMLElement>(`[data-review-diff-side="${side}"][data-review-diff-line="${n}"]`)!;

it("renders only the opened diff as inert text and keeps failed loads on the old snapshot", async () => {
  await openDiff();
  expect(document.querySelector("[data-review-diff]")).toBeNull();
  expect(document.querySelector("[data-review-truncated]")?.textContent).toContain("Only part of the diff");
  expect(changedFile(diffPath).textContent).toContain("Changed lines: 4");
  await click(changedFile("logo.png"));
  expect(document.querySelector("[data-review-diff]")?.textContent).toContain("Binary file");
  await click(changedFile(diffPath));
  const content = document.querySelector("[data-review-diff]")!;
  expect(content.textContent).toContain("<img src=x onerror=");
  expect(content.querySelector("img")).toBeNull();
  expect(content.textContent).toContain("更新");

  for (const message of ["Host offline", "Worktree busy", "Changed while reading", "Worktree recycled"]) {
    server.overrides.set("POST /revisions", () => ({ status: 409, body: { error: message } }));
    await click(button("Load current state"));
    expect(document.querySelector("[role=alert]")?.textContent).toContain(message);
    expect(document.querySelector("[data-review-diff]")?.textContent).toContain("更新");
  }
  expect(server.of("POST", "/revisions").map(call => call.body)).toEqual(Array.from({ length: 4 }, () => ({ version: 1 })));
});

it("opens a lost comment's original diff and saves a replacement position from the new side", async () => {
  const old = { ...anchor(2, 2), path: diffPath, side: "old" as const, quote: "Original text" };
  await openDiff({ comments: [comment(1, old, { position_state: "lost", position: { reason: "removed" } })] });
  expect(document.querySelector("[data-review-lost]")?.textContent).toContain("Original text");
  expect(changedFile(diffPath).textContent).toContain("Comments: 1");
  expect(card("c1").textContent).toContain(diffPath + " · Old side · Line 2");
  await click(button("View original version", card("c1")));
  expect(document.activeElement).toBe(gutter("old", 2));
  await click(button("Choose position again", card("c1")));
  await click(gutter("old", 2));
  await click(gutter("new", 2), { shiftKey: true });
  expect(document.querySelector("[role=alert]")?.textContent).toContain("one side");
  await click(gutter("new", 2));
  await click(gutter("new", 9), { shiftKey: true });
  expect(document.querySelector("[role=alert]")?.textContent).toContain("one hunk");
  await press(gutter("new", 2), "ArrowDown", { shiftKey: true });
  await press(gutter("new", 3), "Enter");
  expect(server.of("PATCH", "/comments/c1")[0]!.body).toEqual({
    version: 1, revision_id: "r1", anchor: { path: diffPath, side: "new", start: 2, end: 3 },
  });
});

it("automatically loads once when the worktree round ends and accepts the new snapshot by revision", async () => {
  const next = { ...snapshot, truncated: false, files: [] };
  await openDiff({ turn_state: "running" }, mock => {
    mock.overrides.set("GET /revisions/2", () => ({ body: next }));
    mock.overrides.set("POST /revisions", () => {
      const revision = { ...mock.state.revisions[0]!, id: "r2", number: 2 };
      mock.state = { ...mock.state, version: 2, revisions: [...mock.state.revisions, revision] };
      return { status: 201, body: { revision, comments: [] } };
    });
  });
  server.state = { ...server.state, turn_state: "completed" };
  await resume();
  await resume();
  expect(server.of("POST", "/revisions")).toHaveLength(1);
  expect(document.querySelector<HTMLSelectElement>('select[aria-label="Version"]')?.value).toBe("2");
  await click(document.querySelector("[data-review-open-accept]")!);
  expect(document.querySelector("[data-review-accept-dialog]")?.textContent).toContain("Code is not committed or merged");
  await click(document.querySelector("[data-review-accept-confirm]")!);
  expect(server.of("POST", "/decisions")[0]!.body).toMatchObject({ version: 2, decision: "accept", revision_id: "r2" });
});

it("keeps a worktree draft across layouts and protects it during updates", async () => {
  width = 900;
  await openDiff();
  const picker = button("Changed files");
  picker.focus();
  await click(picker);
  await click(changedFile(diffPath));
  await wait(10);
  expect(document.activeElement).toBe(picker);

  await press(gutter("new", 2), "Enter");
  await type("Keep this draft");
  await resize(1440);
  expect(document.querySelector("textarea")?.value).toBe("Keep this draft");
  expect(window.dispatchEvent(new Event("client-shell:before-leave", { cancelable: true }))).toBe(false);

  server.overrides.set("POST /revisions", () => ({ body: { unchanged: true } }));
  await click(button("Load current state"));
  expect(document.querySelector("[data-review-new-version]")).toBeNull();
  expect(document.querySelector("textarea")?.value).toBe("Keep this draft");
});

it.each(["0", "502"])("uses the tree's exact agent %s for the send preview", async chatAgent => {
  await openDiff({ comments: [comment(1, { ...anchor(2, 2), path: diffPath, side: "old" })] }, mock => {
    mock.overrides.set("GET /conversations/70/worktrees", ({ path }) => ({
      body: { items: path.includes("page=2") ? [{ id: "42", chat_agent_id: chatAgent }] : [{ id: "41", chat_agent_id: "501" }], total: 101, page_size: 100 },
    }));
  });
  await click(document.querySelector("[data-review-open-send]")!);
  await wait(250);
  expect(server.of("POST", "/rounds/preview")[0]!.body).toEqual({
    version: 1, comment_ids: ["c1"], conversation_id: "70", chat_agent_id: chatAgent,
  });
});
