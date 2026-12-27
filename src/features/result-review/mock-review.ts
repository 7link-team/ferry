import type { Anchor, Review, ReviewComment, ReviewRound, RoundTarget } from "./api";

/** A stand-in for the review endpoints, for tests and visual checks only. */
export const DOCUMENT = `# Release notes

Intro paragraph with **bold** text.

## Setup

- First item
- Second item
  - Nested item

\`\`\`sh
npm run build
\`\`\`

<div onclick="alert(1)">raw html</div>

| Key | Value |
| --- | --- |
| a | 1 |

Last paragraph.
`;
export const anchor = (start: number, end: number, text = DOCUMENT): Anchor => ({ v: 1, path: "", side: "new", start, end, quote: text.split("\n").slice(start - 1, end).join("\n") });
export const comment = (number: number, at: Anchor, over: Partial<ReviewComment> = {}): ReviewComment => ({
  id: `c${number}`, number, version: 1, state: "open", body: `Comment ${number}`, anchor_kind: "lines",
  anchor_revision_id: "r1", anchor: at, position_revision_id: "r1", position_state: "exact", position: at,
  created_at: 1_766_700_000_000, created_by: "1", created_by_name: "Lin", ...over,
});
export const round = (number: number, items: ReviewRound["items"], over: Partial<ReviewRound> = {}): ReviewRound => ({
  id: `round${number}`, number, revision_id: "r1", conversation_id: "70", chat_agent_id: "501", agent_id: "9", agent_name: "Writer",
  message_id: "m1", turn_id: "t1", turn_state: "completed", created_at: 1_766_700_500_000, created_by: "1", created_by_name: "Lin", items, ...over,
});
export const review = (over: Partial<Review> = {}): Review => ({
  id: "5", subject_kind: "knowledge_doc", subject_id: "42", title: "Release notes", conversation_id: "0", work_item: null,
  state: "open", accepted_revision_id: "0", version: 1, created_at: 1_766_700_000_000, created_by: "1",
  revisions: [{ id: "r1", number: 1, source_id: "0", content_hash: "h1", truncated: false, created_at: 1_766_700_000_000, created_by: "1" }],
  comments: [], rounds: [], capabilities: { write: true, send: true, complete_item: true },
  turn_state: "", source_changed: false, hidden_revisions: [], ...over,
});

export interface Call { method: string; path: string; body: any }
type Reply = { status?: number; body?: unknown };
/** Answers requests from `state`; an entry in `overrides` ("METHOD /path-suffix") answers first. */
export class MockReviews {
  calls: Call[] = [];
  texts: Record<number, string> = { 1: DOCUMENT };
  /** Text the next load of a new version finds, if any. */
  next: string | undefined;
  overrides = new Map<string, (call: Call) => Reply | Promise<Reply> | undefined>();
  conversations = [{ id: "70", title: "Docs team", kind: "group" }, { id: "71", title: "Private chat", kind: "private", agent_name: "Writer" }];
  agents = [{ id: "9", name: "Writer", room_agent_id: "501" }, { id: "10", name: "Checker", room_agent_id: "502" }];
  notices: string[] = ["restricted"];
  blocked: { code: string; message: string }[] = [];
  constructor(public state: Review) {}

  of = (method: string, end: string) => this.calls.filter(call => call.method === method && call.path.split("?")[0]!.endsWith(end));
  private bump(change: Partial<Review>) { this.state = { ...this.state, ...change, version: this.state.version + 1 }; }

  fetch = async (input: RequestInfo | URL, init: RequestInit = {}): Promise<Response> => {
    const call: Call = { method: init.method ?? "GET", path: String(input).replace(/^.*?\/api/, ""), body: init.body ? JSON.parse(String(init.body)) : undefined };
    this.calls.push(call);
    let reply: Reply | undefined;
    for (const [key, answer] of this.overrides) {
      const [method, end] = key.split(" ");
      if (method === call.method && call.path.split("?")[0]!.endsWith(end!)) reply = await answer(call);
    }
    reply ??= this.answer(call);
    return new Response(reply.status === 204 ? null : JSON.stringify(reply.body ?? {}), { status: reply.status ?? 200, headers: { "content-type": "application/json" } });
  };

  private answer({ method, path, body }: Call): Reply {
    const url = new URL(path, "http://mock.invalid");
    if (url.pathname.endsWith("/conversations")) return { body: { items: this.conversations } };
    const room = /\/conversations\/(\d+)$/.exec(url.pathname);
    if (room) return { body: { ...this.conversations.find(item => item.id === room[1]), agents: room[1] === "70" ? this.agents : [] } };
    const rest = /\/result-reviews\/[^/]+(.*)$/.exec(url.pathname)?.[1];
    if (rest === undefined) return { body: { items: [] } };
    const { state } = this;
    if (method === "GET" && !rest) {
      const { version, turn_state, source_changed, hidden_revisions } = state;
      return { body: url.searchParams.get("known_version") === String(version) ? { version, turn_state, source_changed, hidden_revisions, unchanged: true } : state };
    }
    const shown = /^\/revisions\/(\d+)$/.exec(rest);
    if (shown) return { body: { text: this.texts[Number(shown[1])] } };
    const newest = state.revisions.at(-1)!;
    if (rest === "/revisions") {
      if (this.next === undefined) return { body: { unchanged: true } };
      const number = newest.number + 1, id = `r${number}`;
      this.texts[number] = this.next;
      this.next = undefined;
      this.bump({ source_changed: false, revisions: [...state.revisions, { ...newest, id, number }], comments: state.comments.map(item => ({ ...item, version: item.version + 1, position_revision_id: id })) });
      return { status: 201 };
    }
    if (rest === "/comments") {
      const added = comment(state.comments.length + 1, anchor(body.anchor.start, body.anchor.end, this.texts[newest.number]), { body: body.body, anchor_revision_id: newest.id, position_revision_id: newest.id });
      this.bump({ comments: [...state.comments, added] });
      return { status: 201, body: added };
    }
    const one = /^\/comments\/(.+)$/.exec(rest)?.[1];
    if (one) {
      const item = state.comments.find(value => value.id === one)!;
      if (body.version !== item.version) return { status: 409, body: { error: "Changed by someone else." } };
      if (method === "DELETE") { this.bump({ comments: state.comments.filter(value => value !== item) }); return { status: 204 }; }
      const at = body.anchor && anchor(body.anchor.start, body.anchor.end, this.texts[newest.number]);
      const next = { ...item, version: item.version + 1, ...(body.body ? { body: body.body } : {}), ...(body.state ? { state: body.state } : {}), ...(at ? { position: at, position_state: "manual", position_revision_id: newest.id } : {}) };
      this.bump({ comments: state.comments.map(value => value === item ? next : value) });
      return { body: next };
    }
    if (rest === "/rounds/preview") {
      const chosen = state.comments.filter(item => (body as RoundTarget).comment_ids.includes(item.id));
      const message = [`Please revise “${state.title}” (version ${newest.number}).`, ...chosen.map(item => `### Comment ${item.number}\n> ${item.anchor?.quote.replace(/\n/g, "\n> ")}\n${item.body}`)].join("\n\n");
      return { body: { message, bytes: message.length, notices: this.notices, blocked: this.blocked } };
    }
    if (rest === "/rounds") {
      const ids: string[] = body.comment_ids;
      this.bump({ turn_state: "running", comments: state.comments.map(item => ids.includes(item.id) ? { ...item, state: "sent" } : item),
        rounds: [...state.rounds, round(state.rounds.length + 1, state.comments.filter(item => ids.includes(item.id)).map(item => ({ comment_id: item.id, body: item.body, outcome: "", reply: "", replied_at: 0 })), { turn_state: "running", revision_id: newest.id })] });
      return { status: 201 };
    }
    this.bump(body.decision === "accept" ? { state: "accepted", accepted_revision_id: body.revision_id } : { state: "open" });
    return {};
  }
}
