import { describe, expect, it, vi } from "vitest";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { Conversation, conversationTimeline } from "./Conversation";
import * as apiModule from "../../shared/api/api";
import { conversationText } from "./resource-config";
import { WorkspaceTimezoneContext, formatDate } from "../../shared/timezone";
import { commonText, i18n, workflowText } from "../../shared/i18n/i18n";

type Message = Parameters<typeof conversationTimeline>[0][number];
type Turn = Parameters<typeof conversationTimeline>[1][number];

it.each(["private", "group"])("shows server execution for an API Agent in a %s conversation", async kind => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const row = {
    id: "2", title: "API conversation", kind, state: "active", viewer_id: "2", owner_id: "2", agent_id: "1",
    can_manage: true, members: [], agents: kind === "group" ? [{ id: "1", name: "API Agent", runtime: "api", model: "model" }] : [],
    messages: [], turns: [], version: 1, revision_id: "1", members_version: "1",
    config: { name: "API Agent", runtime: "api", model: "model", cwd: "" }, binding: null, host: null,
  };
  const mocked = vi.spyOn(apiModule, "api").mockImplementation(async path => /external-agents/.test(String(path))
    ? { items: [], total: 0 } as never : /\/(events|live)\?|\/runs$/.test(String(path))
    ? { items: [], next: 0, has_more: false } as never : structuredClone(row) as never);
  const host = document.createElement("div"); document.body.append(host); const root = createRoot(host);
  try {
    await act(async () => root.render(<Conversation workspace="1" id="2" permissions={new Set(["conversations.read", "conversations.update", "members.update"])} />));
    expect(host.querySelector("header")?.textContent).toContain(workflowText("execution.server"));
    expect(host.querySelector("header")?.textContent).not.toContain(conversationText("hostPending"));
    const info = host.querySelector<HTMLButtonElement>(`button[aria-label="${conversationText("conversationInfo")}"]`)!;
    const deleteLabel = conversationText("deleteConversation");
    expect([...host.querySelectorAll("header button")].some(button =>
      button.getAttribute("aria-label") === deleteLabel || button.textContent === deleteLabel)).toBe(false);
    await act(async () => info.click());
    const dialog = document.querySelector('[role="dialog"]')!;
    expect(dialog.getAttribute("aria-labelledby")).toBeTruthy();
    expect(dialog.textContent).toContain(conversationText("conversationInfo"));
    expect(dialog.textContent).toContain(row.title);
    expect(dialog.textContent).toContain(conversationText("conversationMembers"));
    const webhook = [...dialog.querySelectorAll("button")].find(button =>
      button.textContent === conversationText("conversationWebhook"));
    expect(Boolean(webhook)).toBe(kind === "group");
    if (webhook) {
      await act(async () => webhook.click());
      const integration = [...document.querySelectorAll('[role="dialog"]')].find(panel =>
        panel !== dialog && panel.textContent?.includes(conversationText("externalConnectHelp")))!;
      expect(integration).toBeTruthy();
      await act(async () => integration.querySelector<HTMLButtonElement>(
        `button[aria-label="${conversationText("close")}"]`)!.click());
      expect(integration.isConnected).toBe(false);
    }
    const remove = [...dialog.querySelectorAll<HTMLButtonElement>("footer button")].find(button => button.textContent === deleteLabel)!;
    await act(async () => remove.click());
    const confirmation = document.querySelector('[role="alertdialog"]')!;
    expect(confirmation.textContent).toContain(conversationText("deleteHelp"));
    const cancel = [...confirmation.querySelectorAll("button")].find(button => button.textContent === conversationText("close"))!;
    await act(async () => cancel.click());
    expect(document.querySelector('[role="alertdialog"]')).toBeNull();
    expect(dialog.isConnected).toBe(true);
    expect(mocked.mock.calls.some(([, options]) => options?.method === "DELETE")).toBe(false);
    expect(dialog.textContent).not.toContain(conversationText("hostPending"));
    if (kind === "private") expect(dialog.textContent).not.toContain(conversationText("directory"));
    const member = [...dialog.querySelectorAll("button")].find(button => button.textContent?.includes("API Agent"))!;
    await act(async () => member.click());
    expect(dialog.textContent).toContain(workflowText("execution.server"));
    expect(dialog.textContent).toContain(conversationText("executionLocation"));
    expect(dialog.textContent).not.toContain(conversationText("executionHost"));
  } finally {
    await act(async () => root.unmount()); host.remove(); mocked.mockRestore(); vi.unstubAllGlobals();
  }
});

it.each(["missing", "arrived", "unavailable"])("checks the original reply receipt before resending (%s)", async outcome => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const messages = [message("11", "user"), message("12", "assistant")];
  const row = {
    id: "2", title: "Reply test", kind: "group", state: "active", viewer_id: "2",
    can_manage: true, members: [], agents: [], messages, turns: [], version: 1,
    config: { name: "Agent", runtime: "codex", model: "", cwd: "/tmp/test" },
    binding: { execution_user: "user", canonical_directory: "/tmp/test" },
  };
  let fail = true;
  let rejectSend!: (reason: Error) => void;
  const sent: Record<string, unknown>[] = [];
  const receiptQueries: string[] = [];
  const mocked = vi.spyOn(apiModule, "api").mockImplementation(async (path, options) => {
    if (/\/(events|live)\?|\/runs$/.test(String(path))) return { items: [], next: 0, has_more: false } as never;
    if (path.includes("/send-receipts/")) {
      const client_id = path.split("/").at(-1);
      receiptQueries.push(String(client_id));
      if (outcome === "unavailable" && !fail) throw new apiModule.ApiError("Receipt unavailable", 404);
      if (outcome === "arrived" && !fail) {
        messages.push(message("13", "user", "11"));
        return { id: "13", client_id } as never;
      }
      return { id: null, client_id } as never;
    }
    if (String(path).endsWith("/messages") && options?.method === "POST") {
      sent.push(JSON.parse(String(options.body)));
      if (fail) await new Promise<void>((_, reject) => { rejectSend = reject; });
      messages.push(message("13", "user", "11"));
      return { id: "13" } as never;
    }
    return structuredClone(row) as never;
  });
  const host = document.createElement("div"); document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(<Conversation workspace="1" id="2" permissions={new Set(["conversations.read", "conversations.run"])} initialDraft={{ prompt: "Reply draft", attachments: [] }} />));
    const reply = host.querySelector(`button[aria-label="${conversationText("reply")}"]`) as HTMLButtonElement;
    await act(async () => reply.click());
    expect(host.querySelectorAll(`button[aria-label="${conversationText("reply")}"]`)).toHaveLength(2);
    expect(host.querySelector("[data-conversation-composer] [data-conversation-reply]")?.textContent).toContain("Agent");
    const form = host.querySelector("[data-conversation-composer]")!.closest("form")!;
    await act(async () => form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    expect(sent[0]?.reply_to).toBe("11");
    expect(host.textContent).toContain(conversationText("messageSending"));
    expect(host.textContent).toContain("Reply draft");
    expect(host.querySelector("[data-conversation-reply]")).toBeNull();
    expect(host.querySelector<HTMLTextAreaElement>("#conversation-message")?.value).toBe("");
    const input = host.querySelector<HTMLTextAreaElement>("#conversation-message")!;
    expect(input.disabled).toBe(false);
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, "Next draft");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => rejectSend(Error("Network disconnected")));
    expect(host.textContent).toContain(conversationText("messageSendFailed"));
    expect(receiptQueries).toEqual([sent[0]?.client_id]);
    fail = false;
    const resend = [...host.querySelectorAll("button")].find(button => button.textContent === conversationText("resendMessage"))!;
    await act(async () => resend.click());
    expect(receiptQueries).toEqual([sent[0]?.client_id, sent[0]?.client_id]);
    expect(sent).toHaveLength(outcome === "missing" ? 2 : 1);
    if (outcome === "missing") expect(sent[1]).toEqual(sent[0]);
    expect(host.querySelector("[data-conversation-reply]")).toBeNull();
    expect(input.value).toBe("Next draft");
    expect(host.textContent?.includes(conversationText("messageSendFailed"))).toBe(outcome === "unavailable");
  } finally {
    await act(async () => root.unmount()); host.remove(); mocked.mockRestore(); vi.unstubAllGlobals();
  }
});
function message(
  id: string,
  role: Message["role"],
  parent: string | null = null,
  turn: string | null = null,
): Message {
  return {
    id,
    role,
    reply_to: parent,
    turn_id: turn,
    agent_id: "1",
    sender_name: "Agent",
    owner_id: "2",
    prompt: "text",
    attachments: [],
    targets: [],
    created_at: 1,
  };
}
function turn(id: string): Turn {
  return {
    id,
    owner_id: "2",
    state: "running",
    prompt: "text",
    attachments: [],
    error: "",
    usage: null,
    decisions: {},
  };
}

it.each([
  { canRun: false, manualAfter: undefined, resume: false },
  { canRun: true, manualAfter: undefined, resume: false },
  { canRun: true, manualAfter: null, resume: false },
  { canRun: true, manualAfter: 8750, resume: false },
  { canRun: true, manualAfter: 8750, resume: true },
])("shows retry progress and availability ($canRun, $manualAfter, $resume)", async ({ canRun, manualAfter, resume }) => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.useFakeTimers({ toFake: ["Date", "setTimeout", "clearTimeout"] });
  const start = Date.now();
  const waiting: Turn = {
    ...turn("12"), state: "retry_wait", error: "Provider rate limit",
    retry: { next_attempt_at: start + 5000, attempt: 2, max_attempts: 10, can_cancel: true, can_retry: false },
  };
  const row = {
    id: "2", title: "API conversation", kind: "private", state: "active", viewer_id: "2", owner_id: "2",
    can_manage: true, members: [], agents: [], messages: [message("11", "user", null, "12")],
    turns: [waiting], version: 1, revision_id: "1", members_version: "1",
    config: { name: "API Agent", runtime: "api", model: "model", cwd: "" }, binding: null, host: null,
  };
  const mocked = vi.spyOn(apiModule, "api").mockImplementation(async (path, request) => {
    if (/\/(events|live)\?|\/runs$/.test(path)) return { items: [], next: 0, has_more: false } as never;
    if (request?.method === "POST" && path.endsWith("/turns/12/cancellations")) {
      row.turns = [{ ...waiting, state: "cancelled", retry: {
        ...waiting.retry!, next_attempt_at: null, can_cancel: false, can_retry: true,
        ...(manualAfter !== undefined && { manual_after: manualAfter === null ? null : start + manualAfter }),
      } }];
    } else if (request?.method === "POST" && path.endsWith("/turns/12/retries")) {
      row.turns = [{ ...waiting, state: "running", retry: { ...waiting.retry!, next_attempt_at: null, can_cancel: false, can_retry: false } }];
    }
    return structuredClone(row) as never;
  });
  const host = document.createElement("div"); document.body.append(host);
  const root = createRoot(host);
  const progress = () => host.querySelector('[data-turn-retry="12"]');
  const button = (label: string) => [...host.querySelectorAll("button")].find(item => item.textContent === conversationText(label));
  const countdown = (seconds: number) => commonText("conversations:retryCountdown", { attempt: 2, max: 10, seconds });
  try {
    const permissions = new Set(canRun ? ["conversations.read", "conversations.run", "conversations.update"] : ["conversations.read"]);
    await act(async () => root.render(<Conversation workspace="1" id="2" permissions={permissions}
      initialDraft={{ prompt: "New message", attachments: [] }} />));
    expect(progress()?.querySelector('[role="status"]')?.textContent).toBe(conversationText("retry_wait"));
    expect(Boolean(button("stopAllRuns"))).toBe(canRun);
    expect(progress()?.querySelector('[aria-live="off"]')?.textContent).toBe(countdown(5));
    await act(async () => vi.advanceTimersByTimeAsync(1000));
    expect(progress()?.textContent).toContain(countdown(4));
    await act(async () => {
      vi.setSystemTime(start + 6500);
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(progress()?.textContent).toContain(countdown(0));
    if (canRun) {
      expect(host.querySelector<HTMLTextAreaElement>("#conversation-message")?.disabled).toBe(false);
      const form = host.querySelector("[data-conversation-composer]")!.closest("form")!;
      await act(async () => form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
      expect(mocked).toHaveBeenCalledWith(expect.stringMatching(/\/turns$/), expect.objectContaining({ method: "POST" }));
      expect(button("retryNow")).toBeUndefined();
      await act(async () => button("cancelRetry")!.click());
      expect(mocked).toHaveBeenCalledWith(expect.stringMatching(/\/turns\/12\/cancellations$/), expect.objectContaining({ method: "POST" }));
      expect(button("cancelRetry")).toBeUndefined();
      expect(button("retryLastTurn")).toBeUndefined();
      const availability = () => progress()?.querySelector('[aria-live="off"]')?.textContent;
      if (manualAfter != null) {
        expect(button("retryNow")?.disabled).toBe(true);
        expect(availability()).toBe(commonText("conversations:retryAvailableIn", { seconds: 3 }));
        await act(async () => button("retryNow")!.click());
        expect(mocked).not.toHaveBeenCalledWith(expect.stringMatching(/\/turns\/12\/retries$/), expect.anything());
        await act(async () => vi.advanceTimersByTimeAsync(250));
        expect(availability()).toBe(commonText("conversations:retryAvailableIn", { seconds: 2 }));
        if (resume) {
          await act(async () => {
            vi.setSystemTime(start + manualAfter);
            document.dispatchEvent(new Event("visibilitychange"));
          });
        } else {
          await act(async () => vi.advanceTimersByTimeAsync(2000));
        }
      }
      expect(availability()).toBeUndefined();
      expect(button("retryNow")?.disabled).toBe(false);
      await act(async () => button("retryNow")!.click());
      expect(mocked).toHaveBeenCalledWith(expect.stringMatching(/\/turns\/12\/retries$/), expect.objectContaining({ method: "POST" }));
      expect(progress()).toBeNull();
    } else {
      expect(button("retryNow")).toBeUndefined();
      expect(button("cancelRetry")).toBeUndefined();
      expect(host.querySelector("[data-read-only-composer]")).not.toBeNull();
    }
  } finally {
    await act(async () => root.unmount()); host.remove(); mocked.mockRestore(); vi.unstubAllGlobals(); vi.useRealTimers();
  }
});

describe("conversation timeline", () => {
  it("keeps interleaved human posts and late Agent replies in arrival order, preserving large IDs", () => {
    const first = message("112897284559077376", "user");
    const later = message("112897284559077377", "user");
    const reply = message(
      "112897284559077378",
      "assistant",
      first.id,
      "112897284559077379",
    );
    expect(
      conversationTimeline([reply, later, first], []).map(
        (row) => row.message?.id,
      ),
    ).toEqual([first.id, later.id, reply.id]);
  });
  it("shows one pending reply and replaces it with the persisted message without repeating a user post", () => {
    const pending = turn("102");
    const post = message("101", "user", null, pending.id);
    const reply = message("103", "assistant", post.id, pending.id);
    expect(
      conversationTimeline([post], [pending]).map((row) => row.id),
    ).toEqual([post.id, pending.id]);
    const entries = conversationTimeline([post, reply], [pending]);
    expect(entries.map((row) => row.id)).toEqual([post.id, reply.id]);
    expect(entries[1]?.turn?.id).toBe(pending.id);
  });
  it("renders persisted conversation text after all execution records have been removed", () => {
    const post = message("101", "user"),
      reply = message("103", "assistant", post.id, "102");
    expect(
      conversationTimeline([post, reply], []).map((row) => row.message?.prompt),
    ).toEqual([post.prompt, reply.prompt]);
  });
});

it("folds settled tool calls into one audit section and keeps pending approvals actionable", async () => {
  Object.assign(globalThis,{IS_REACT_ACT_ENVIRONMENT:true});
  vi.stubGlobal("ResizeObserver",class { observe() {} disconnect() {} });
  let state="completed";
  const current={...turn("10"),usage:{input_tokens:12,output_tokens:4},decisions:{settled:{tool:"ferry_request",input:{method:"POST",path:"/workflows"},decision:true,dispatching:false,sent:true},pending:{tool:"ferry_request",input:{method:"POST",path:"/workflows/1/executions"},decision:null,dispatching:false,sent:false}}};
  const mocked=vi.spyOn(apiModule,"api").mockImplementation(async path => {
    if(/\/(events|live)\?|\/runs$/.test(String(path)))return {items:[],next:0,has_more:false} as never;
    return {id:"2",title:"Audit",kind:"private",state:"active",viewer_id:"2",owner_id:"2",can_manage:true,members:[],agents:[],messages:[message("9","user"),message("11","assistant","9","10")],turns:[{...current,state}],version:1,revision_id:"1",members_version:"1",config:{name:"Agent",runtime:"codex",model:"",cwd:"/tmp"},binding:{execution_user:"user",canonical_directory:"/tmp"}} as never;
  });
  try {
    for(const next of ['completed','running']) {
      state=next;const host=document.createElement('div');document.body.append(host);const root=createRoot(host);
      try {
        await act(()=>root.render(<Conversation workspace="1" id="2" permissions={new Set(['conversations.read','conversations.run'])} />));
        const trigger=host.querySelector('button[data-execution-details]') as HTMLButtonElement;
        expect(trigger).not.toBeNull();expect(document.querySelector('[data-execution-panel]')).toBeNull();
        // Closed details build nothing; opening them renders the audit.
        expect(trigger.textContent).not.toContain(conversationText('decisionAllowed'));
        await act(async()=>trigger.click());
        const audit=document.querySelector('[data-execution-panel]')!;
        expect(audit.textContent).toContain('/workflows');
        expect(audit.textContent).toContain(conversationText('decisionAllowed'));
        const approvals=[...host.querySelectorAll('button')].filter(button=>button.textContent===conversationText('allow'));
        expect(approvals).toHaveLength(next==='running'?1:0);
        expect(host.querySelectorAll('[data-pending-decision]')).toHaveLength(next==='running'?1:0);
        expect([...host.querySelectorAll('[data-pending-decision]')].every(card=>!card.closest('[data-execution-details]'))).toBe(true);
      }finally{await act(()=>root.unmount());host.remove();}
    }
  }finally{mocked.mockRestore();vi.unstubAllGlobals();}
});

it.each(["retry", "answer"])("recovers an interrupted conversation before %s without replacing old attempts", async action => {
  Object.assign(globalThis, {IS_REACT_ACT_ENVIRONMENT:true});
  const original = {
    ...turn("10"), state: "interrupted", prompt: "original request", error: "Native execution failed",
    decisions: action === "answer" ? {
      q: { tool: "ferry_ask_user", input: { title: "Continue the task", question: "How should I proceed?" }, response: { answer: "Proceed independently" } },
    } : {},
  };
  let row = {
    id:"2",title:"Interrupted chat",kind:"private",state:"interrupted",viewer_id:"2",owner_id:"2",
    can_manage:true,members:[],agents:[],messages:[],turns:[original],version:2,revision_id:"1",members_version:"1",
    config:{name:"Agent",runtime:"codex",model:"",cwd:"/tmp/test"},binding:{execution_user:"user",canonical_directory:"/tmp/test"},
  };
  const requests: {path:string;method:string;body:Record<string,unknown>}[] = [];
  const mocked = vi.spyOn(apiModule,"api").mockImplementation(async (path, options) => {
    if (/\/(events|live)\?|\/runs$/.test(String(path))) return {items:[],next:0,has_more:false} as never;
    if (String(path).endsWith("/queue")) return { enabled: false, items: [], limit: 20, paused: false, reason: null, pause_version: 1 } as never;
    if (options?.method) {
      const body=JSON.parse(String(options.body)); requests.push({path:String(path),method:options.method,body});
      if(options.method==="PATCH") row={...row,state:"active",version:3};
      if(row.state!=="active") throw new Error("Conversation is interrupted");
      return {id:"11"} as never;
    }
    return structuredClone(row) as never;
  });
  const host=document.createElement("div");document.body.append(host);const root=createRoot(host);
  try {
    await act(async()=>root.render(<Conversation workspace="1" id="2" permissions={new Set(["conversations.read","conversations.run","conversations.update"])} initialDraft={{prompt:"unsent draft",attachments:[]}} />));
    const composer = () => [...host.querySelectorAll("textarea")].find(input => !input.closest("[data-user-question]"));
    expect(composer()?.disabled).toBe(false);
    const retry=[...host.querySelectorAll("button")].find(b=>b.textContent?.includes(conversationText("retryLastTurn")));
    expect(retry).toBeDefined();
    const failure = retry!.closest("[data-turn-failure]");
    expect(failure?.getAttribute("data-turn-failure")).toBe(original.id);
    expect(failure?.textContent).toContain(original.error);
    expect(host.textContent).not.toContain(conversationText("interruptedHelp"));
    const submit = action === "answer"
      ? host.querySelector<HTMLButtonElement>('[data-user-question] button[type="submit"]')!
      : retry!;
    await act(async()=>submit.click());
    expect(requests.map(r=>r.method)).toEqual(["PATCH","POST"]);
    expect(requests[0]?.body).toMatchObject({state:"active",version:2});
    if (action === "answer") {
      expect(requests[1]?.path).toMatch(/\/turns\/10\/question-answers$/);
      expect(requests[1]?.body).toEqual({request_id:"q",action:"continue",answer:"Proceed independently"});
    } else {
      expect(requests[1]?.body).toMatchObject({prompt:"original request"});
      expect(requests[1]?.body.client_id).toBeTruthy();
    }
    expect(composer()?.value).toBe("unsent draft");
  } finally {
    await act(async()=>root.unmount());host.remove();mocked.mockRestore();
  }
});

it.each([{ reported: false, language: "en-US" }, { reported: true, language: "ms-MY" }])(
  "shows only a reported usage reset in the conversation time zone ($reported, $language)",
  async ({ reported, language }) => {
    Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
    vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
    const resetAt = 1_800_000_000;
    const timezone = "Asia/Kuala_Lumpur";
    const failure = "The account reached its usage limit";
    const failed = { ...turn("10"), state: "failed", prompt: "request", error: failure,
      ...(reported ? { error_reset_at: resetAt } : {}) };
    const row = {
      id: "2", title: "Usage limit", kind: "private", state: "interrupted", viewer_id: "2", owner_id: "2",
      can_manage: true, members: [], agents: [], messages: [], turns: [failed], version: 1,
      config: { name: "Agent", runtime: "codex", model: "", cwd: "/tmp/test" },
      binding: { execution_user: "user", canonical_directory: "/tmp/test" },
    };
    const mocked = vi.spyOn(apiModule, "api").mockImplementation(async path => /\/(events|live)\?|\/runs$/.test(String(path))
      ? { items: [], next: 0, has_more: false } as never : structuredClone(row) as never);
    const host = document.createElement("div"); document.body.append(host); const root = createRoot(host);
    const previousLanguage = i18n.language;
    try {
      await act(async () => {
        await i18n.changeLanguage(language);
        root.render(
          <WorkspaceTimezoneContext.Provider value={timezone}>
            <Conversation workspace="1" id="2" permissions={new Set(["conversations.read", "conversations.run"])} />
          </WorkspaceTimezoneContext.Provider>,
        );
      });
      const error = host.querySelector('[data-turn-failure="10"] p[role="status"]');
      const time = formatDate(resetAt * 1000, timezone, "datetime", i18n.language);
      expect(error?.textContent).toBe(reported ? commonText("conversations:usageLimitReset", { error: failure, time }) : failure);
      if (reported) expect(error?.textContent).toContain(time);
      expect(mocked.mock.calls.every(([, options]) => !options?.method || options.method === "GET")).toBe(true);
    } finally {
      await act(async () => { root.unmount(); await i18n.changeLanguage(previousLanguage); });
      host.remove(); mocked.mockRestore(); vi.unstubAllGlobals();
    }
  },
);

it("shows the bound host, platform notices, and offers another host when a chosen directory's host is down", async () => {
  Object.assign(globalThis, {IS_REACT_ACT_ENVIRONMENT:true});
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const failed = {...turn("10"),state:"failed",prompt:"build it",error:"Execution host alpha cannot run this now: offline or unreachable.",error_key:"conversations.hostUnavailable"};
  const notice = {...message("12","notice"),prompt:"Switched execution from host alpha to beta."};
  let row: Record<string, unknown> = {
    id:"2",title:"Pinned dir",kind:"private",state:"active",viewer_id:"2",owner_id:"2",
    can_manage:true,members:[],agents:[],messages:[notice],turns:[failed],version:2,revision_id:"1",members_version:"1",
    config:{name:"Agent",runtime:"codex",model:"",cwd:"/srv/repo"},binding:{execution_user:"user",canonical_directory:"/srv/repo"},
    host:{id:"31",name:"alpha"},
  };
  const posts: {path:string;body:unknown}[] = [];
  const mocked = vi.spyOn(apiModule,"api").mockImplementation(async (path, options) => {
    if (/\/(events|live)\?|\/runs$/.test(String(path))) return {items:[],next:0,has_more:false} as never;
    if (options?.method === "POST") {
      posts.push({path:String(path),body:JSON.parse(String(options.body))});
      row = {...row,binding:null,host:null};
      return {ok:true} as never;
    }
    return structuredClone(row) as never;
  });
  const host=document.createElement("div");document.body.append(host);const root=createRoot(host);
  try {
    await act(async()=>root.render(<Conversation workspace="1" id="2" permissions={new Set(["conversations.read","conversations.run"])} />));
    expect(host.querySelector("header")?.textContent).toContain(`${conversationText("executionHost")} alpha`);
    const shown = host.querySelector("[data-conversation-notice]");
    expect(shown?.textContent).toBe("Switched execution from host alpha to beta.");
    const another = [...host.querySelectorAll("button")].find(b=>b.textContent===conversationText("useAnotherHost"));
    expect(another).toBeDefined();
    await act(async()=>another!.click());
    expect(posts).toEqual([{path:"/workspaces/1/conversations/2/host-releases",body:{}}]);
    // Released: no host until the next message chooses one.
    expect(host.querySelector("header")?.textContent).toContain(`${conversationText("executionHost")} ${conversationText("hostPending")}`);
  } finally {
    await act(async()=>root.unmount());host.remove();mocked.mockRestore();vi.unstubAllGlobals();
  }
});

it("says when the Agent has no model instead of claiming a default model", async () => {
  Object.assign(globalThis, {IS_REACT_ACT_ENVIRONMENT:true});
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  let row: Record<string, unknown> = {
    id:"2",title:"No model",kind:"private",state:"active",viewer_id:"2",owner_id:"2",agent_has_model:false,
    can_manage:true,members:[],agents:[],messages:[],turns:[],version:2,revision_id:"1",members_version:"1",
    config:{name:"Agent",runtime:"codex",model:"",cwd:""},binding:null,host:{id:"31",name:"alpha"},
  };
  const mocked = vi.spyOn(apiModule,"api").mockImplementation(async (path) => {
    if (/\/(events|live)\?|\/runs$/.test(String(path))) return {items:[],next:0,has_more:false} as never;
    return structuredClone(row) as never;
  });
  const host=document.createElement("div");document.body.append(host);const root=createRoot(host);
  try {
    await act(async()=>root.render(<Conversation workspace="1" id="2" permissions={new Set(["conversations.read"])} />));
    const header = host.querySelector("header")?.textContent ?? "";
    expect(header).toContain(conversationText("noModel"));
    expect(header).not.toContain(conversationText("nativeModel"));
    // With a configured model and no explicit choice, the model's default is used.
    row = {...row,agent_has_model:true,version:3};
    await act(async()=>root.render(<Conversation key="again" workspace="1" id="2" permissions={new Set(["conversations.read"])} />));
    expect(host.querySelector("header")?.textContent).toContain(conversationText("nativeModel"));
    expect(conversationText("nativeModel")).not.toContain("原生");
  } finally {
    await act(async()=>root.unmount());host.remove();mocked.mockRestore();vi.unstubAllGlobals();
  }
});

it("offers another host only for that failure", async () => {
  Object.assign(globalThis, {IS_REACT_ACT_ENVIRONMENT:true});
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const failed = {...turn("10"),state:"failed",prompt:"x",error:"No execution host can run this now",error_key:"models.noHost"};
  const row = {
    id:"2",title:"Auto",kind:"private",state:"active",viewer_id:"2",owner_id:"2",
    can_manage:true,members:[],agents:[],messages:[],turns:[failed],version:2,revision_id:"1",members_version:"1",
    config:{name:"Agent",runtime:"codex",model:"",cwd:""},binding:null,host:null,
  };
  const mocked = vi.spyOn(apiModule,"api").mockImplementation(async (path) => {
    if (/\/(events|live)\?|\/runs$/.test(String(path))) return {items:[],next:0,has_more:false} as never;
    return structuredClone(row) as never;
  });
  const host=document.createElement("div");document.body.append(host);const root=createRoot(host);
  try {
    await act(async()=>root.render(<Conversation workspace="1" id="2" permissions={new Set(["conversations.read","conversations.run"])} />));
    expect(host.textContent).toContain("No execution host can run this now");
    expect([...host.querySelectorAll("button")].some(b=>b.textContent===conversationText("useAnotherHost"))).toBe(false);
  } finally {
    await act(async()=>root.unmount());host.remove();mocked.mockRestore();vi.unstubAllGlobals();
  }
});

it.each(['private', 'group'])("retries a failed model introduction without sending a human message in %s", async kind => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
  const intro = { ...turn('10'), purpose: 'introduction', introduction_id: '10', state: 'failed', prompt: '', error: 'Model unavailable', can_retry_introduction: true, introduction_retry_warning: 'Previous response may have been charged.' };
  const row = { id: '2', title: 'Introduction', kind, state: 'active', viewer_id: '2', owner_id: '2', agent_id: '1', can_manage: true, members: [], agents: kind === 'group' ? [{ id: '1', name: 'Agent', runtime: 'api', state: 'active' }] : [], messages: [], turns: [intro], version: 1, revision_id: '1', members_version: '1', config: { name: 'Agent', runtime: 'api', model: 'model', cwd: '' }, binding: null };
  const posts: { path: string; body: Record<string, unknown> }[] = [];
  let fail = true;
  const mocked = vi.spyOn(apiModule, 'api').mockImplementation(async (path, options) => {
    if (/\/(events|live)\?|\/runs$/.test(String(path))) return { items: [], next: 0, has_more: false } as never;
    if (options?.method === 'POST') {
      posts.push({ path: String(path), body: JSON.parse(String(options.body)) });
      if (fail) throw Error('Temporary failure');
      row.turns[0] = { ...intro, can_retry_introduction: false, state: 'queued' };
      return {} as never;
    }
    return structuredClone(row) as never;
  });
  const host = document.createElement('div'); document.body.append(host); const root = createRoot(host);
  try {
    await act(async () => root.render(<Conversation workspace='1' id='2' permissions={new Set(['conversations.read', 'conversations.run'])} initialDraft={{ prompt: 'My draft', attachments: [] }} />));
    expect(host.textContent).toContain(conversationText('modelIntroduction'));
    expect(host.textContent).toContain(intro.introduction_retry_warning);
    expect(host.textContent).not.toContain(conversationText('retryLastTurn'));
    let retry = [...host.querySelectorAll('button')].find(button => button.textContent?.includes(conversationText('retryIntroduction')))!;
    expect(retry).toBeDefined();
    await act(async () => retry.click());
    expect(host.textContent).toContain('Temporary failure');
    fail = false;
    retry = [...host.querySelectorAll('button')].find(button => button.textContent?.includes(conversationText('retryIntroduction')))!;
    await act(async () => retry.click());
    expect(posts).toHaveLength(2);
    expect(posts[0]?.path).toBe('/workspaces/1/conversations/2/turns/10/introduction-retries');
    expect(posts[0]?.body.client_id).toBe(posts[1]?.body.client_id);
    expect(posts[0]?.body).not.toHaveProperty('prompt');
    expect(host.querySelector<HTMLTextAreaElement>('#conversation-message')?.value).toBe('My draft');
    expect(host.textContent).not.toContain(conversationText('retryIntroduction'));
  } finally { await act(async () => root.unmount()); host.remove(); mocked.mockRestore(); vi.unstubAllGlobals(); }
});

it('starts a fresh explicit introduction retry after a confirmed attempt also fails', async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
  const intro = { ...turn('10'), purpose: 'introduction', introduction_id: '10', state: 'failed', prompt: '', error: 'Model unavailable', can_retry_introduction: true };
  const row = { id: '2', title: 'Introduction', kind: 'private', state: 'active', viewer_id: '2', owner_id: '2', agent_id: '1', can_manage: true, members: [], agents: [], messages: [], turns: [intro], version: 1, revision_id: '1', members_version: '1', config: { name: 'Agent', runtime: 'api', model: 'model', cwd: '' }, binding: null };
  const tokens: string[] = [];
  const mocked = vi.spyOn(apiModule, 'api').mockImplementation(async (path, options) => {
    if (/\/(events|live)\?|\/runs$/.test(String(path))) return { items: [], next: 0, has_more: false } as never;
    if (options?.method === 'POST') { tokens.push(JSON.parse(String(options.body)).client_id); return { id: String(10 + tokens.length) } as never; }
    // The accepted new attempt failed before this refresh; the root is retryable again.
    return structuredClone(row) as never;
  });
  const host = document.createElement('div'); document.body.append(host); const root = createRoot(host);
  try {
    await act(async () => root.render(<Conversation workspace='1' id='2' permissions={new Set(['conversations.read', 'conversations.run'])} />));
    for (let attempt = 0; attempt < 2; attempt++) await act(async () => [...host.querySelectorAll('button')].find(button => button.textContent?.includes(conversationText('retryIntroduction')))!.click());
    expect(tokens).toHaveLength(2);
    expect(tokens[1]).not.toBe(tokens[0]);
  } finally { await act(async () => root.unmount()); host.remove(); mocked.mockRestore(); vi.unstubAllGlobals(); }
});

it("shows a turn waiting for its fixed host as such, not as a failure, and stops it", async () => {
  Object.assign(globalThis, {IS_REACT_ACT_ENVIRONMENT:true});
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const waiting = {...turn("10"),state:"waiting",prompt:"deploy",owner_id:"2",error:"Waiting for host alpha to come online. This message runs automatically once it is back; stop it to cancel.",error_key:"conversations.waitingHost"};
  const row = {
    id:"2",title:"Fixed",kind:"private",state:"active",viewer_id:"2",owner_id:"2",
    can_manage:true,members:[],agents:[],messages:[message("10","user")],turns:[waiting],version:2,revision_id:"1",members_version:"1",
    config:{name:"Agent",runtime:"codex",model:"",cwd:"/srv/repo"},binding:{execution_user:"user",canonical_directory:"/srv/repo"},
    host:{id:"31",name:"alpha"},
  };
  const posts: string[] = [];
  const mocked = vi.spyOn(apiModule,"api").mockImplementation(async (path, options) => {
    if (/\/(events|live)\?|\/runs$/.test(String(path))) return {items:[],next:0,has_more:false} as never;
    if (options?.method === "POST") { posts.push(String(path)); return {ok:true} as never; }
    return structuredClone(row) as never;
  });
  const host=document.createElement("div");document.body.append(host);const root=createRoot(host);
  try {
    await act(async()=>root.render(<Conversation workspace="1" id="2" permissions={new Set(["conversations.read","conversations.run"])} />));
    const status = [...host.querySelectorAll('[role="status"]')].map(node => node.textContent ?? "");
    expect(status.some(text => text.includes("Waiting for host alpha to come online"))).toBe(true);
    expect(host.querySelector("[data-turn-failure]")).toBeNull();
    const stop = [...host.querySelectorAll("button")].find(b => b.getAttribute("aria-label") === conversationText("cancel"));
    expect(stop).toBeDefined();
    await act(async()=>stop!.click());
    expect(posts).toContain("/workspaces/1/conversations/2/turns/10/cancellations");
  } finally {
    await act(async()=>root.unmount());host.remove();mocked.mockRestore();vi.unstubAllGlobals();
  }
});
