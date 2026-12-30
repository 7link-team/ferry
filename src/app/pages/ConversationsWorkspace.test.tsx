import { afterEach, expect, it, vi } from "vitest";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { conversationText } from "../../features/conversations/resource-config";
import { forgetPlaces, readPlace } from "../../features/conversations/reading-place";
import { listResource } from "../../shared/api/resource";
import type { ConversationsSession } from "./ConversationsWorkspace";
import type { useConversationDraft } from "../../features/conversations/use-draft";
import { api, ApiError } from "../../shared/api/api";
import { observeSession, clearSession } from "../../shared/api/session";
import { navigate } from "../router";

const route = vi.hoisted(() => ({ mode: "view", id: "1" as string | undefined }));
afterEach(() => { route.mode = "view"; route.id = "1"; clearSession(); sessionStorage.clear(); vi.mocked(api).mockImplementation(async () => ({ items: [] }) as never); });

vi.mock("../router", async (importOriginal) => ({
  ...await importOriginal<typeof import("../router")>(),
  href: () => "#",
  navigate: vi.fn(),
  useRoute: () => route,
}));
vi.mock("../../shared/api/api", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../shared/api/api")>(),
  api: vi.fn(async () => ({ items: [] })),
}));
const activeConversation = vi.hoisted(() => ({ id: "", draftSync: undefined as ReturnType<typeof useConversationDraft> | undefined, draftNotice: undefined as React.ReactNode, onPendingChange: undefined as undefined | ((id: string, count: number) => void) }));
const realConversation = vi.hoisted(() => ({ enabled: false }));
vi.mock("../../features/conversations/Conversation", async (importOriginal) => {
  const { Conversation } = await importOriginal<typeof import("../../features/conversations/Conversation")>();
  return { Conversation: (props: React.ComponentProps<typeof Conversation>) => {
    if (realConversation.enabled) return <Conversation {...props} />;
    activeConversation.id = props.id;
    activeConversation.draftSync = props.draftSync;
    activeConversation.onPendingChange = props.onPendingChange;
    return <div data-conversation-content>Existing conversation{props.draftNotice}</div>;
  } };
});
vi.mock("../../shared/api/resource", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../shared/api/resource")>(),
  listResource: vi.fn(async () => ({
    items: [
      { id: "1", title: "Private chat", agent_name: "Agent", state: "active", kind: "private", pending: 2 },
      { id: "2", title: "Team room", agent_name: "", state: "active", kind: "group", pending: 1, unread: 3, work_status: "running" },
      { id: "3", title: "Quiet", agent_name: "Agent", state: "active", kind: "private", pending: 0 },
    ],
    total: 3,
    page: 1,
    page_size: 50,
  })),
}));

it("keeps multiple conversation tabs and closes one without clearing its draft", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const { ConversationsWorkspace } = await import("./ConversationsWorkspace");
  const session: ConversationsSession = {
    drafts: new Map([["1", { prompt: "Keep this draft", attachments: [] }]]),
    tabs: [{ id: "terminal", title: "Private terminal", terminal: true }],
  };
  const props = { workspace: "1", permissions: new Set(["conversations.read"]), form: undefined, session };
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(<ConversationsWorkspace {...props} />));
    route.id = "2";
    await act(async () => root.render(<ConversationsWorkspace {...props} />));
    const tabs = host.querySelector(`nav[aria-label="${conversationText("conversationTabs")}"]`)!;
    expect(tabs.querySelector('[aria-current="page"]')?.textContent).toBe("Team room");
    expect(tabs.textContent).toContain("Private chat");
    expect(tabs.textContent).not.toContain("Private terminal");
    expect(host.querySelector('[data-conversation-work-status="running"]')?.textContent).toBe(conversationText("running"));
    const close = [...tabs.querySelectorAll("button")].find(button =>
      button.getAttribute("aria-label")?.endsWith("Private chat"))!;
    await act(async () => close.click());
    expect(tabs.textContent).not.toContain("Private chat");
    expect(session.drafts.get("1")?.prompt).toBe("Keep this draft");
    expect(activeConversation.id).toBe("2");
    const closeActive = [...tabs.querySelectorAll("button")].find(button =>
      button.getAttribute("aria-label")?.endsWith("Team room"))!;
    vi.mocked(navigate).mockClear();
    await act(async () => closeActive.click());
    expect(vi.mocked(navigate).mock.lastCall?.[0].mode).toBe("list");
    expect(vi.mocked(navigate).mock.lastCall?.[0].id).toBeUndefined();
    expect(session.hideAutoSelection).toBe(true);
    expect(host.querySelector(`nav[aria-label="${conversationText("conversationTabs")}"]`)).toBeNull();
  } finally {
    await act(async () => root.unmount());
    vi.unstubAllGlobals();
    host.remove();
  }
});

it("restores the visible message and paused follow when switching between conversations", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const { ConversationsWorkspace } = await import("./ConversationsWorkspace");
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const permissions = new Set(["conversations.read"]);
  const messages = Array.from({ length: 10 }, (_, index) => ({
    id: String(101 + index), role: "user", reply_to: null, turn_id: null, agent_id: "1",
    sender_name: "Reader", owner_id: "1", prompt: `Message ${index + 1}`,
    attachments: [], targets: [], created_at: index + 1,
  }));
  const feedSelector = ".conversation-feed";
  // jsdom does not lay out the scroll panel. Give each message a stable height.
  const viewport = vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(function (this: HTMLElement) {
    return this.matches(feedSelector) ? 250 : 0;
  });
  const extent = vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockImplementation(function (this: HTMLElement) {
    return this.matches(feedSelector) ? 1000 : 0;
  });
  const geometry = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this.matches(feedSelector)) return new DOMRect(0, 0, 600, 250);
    const feed = this.closest<HTMLElement>(feedSelector);
    return this.dataset.messageId && feed
      ? new DOMRect(0, (Number(this.dataset.messageId) - 101) * 100 - feed.scrollTop, 600, 100)
      : new DOMRect();
  });
  const panel = () => host.querySelector<HTMLDivElement>(feedSelector)!;
  const latest = () => [...host.querySelectorAll("button")].find(button =>
    button.textContent === conversationText("latestMessages"));
  const tabs = () => host.querySelector(`nav[aria-label="${conversationText("conversationTabs")}"]`)!;
  let account = "1", workspace = "1";
  let session: ConversationsSession = { drafts: new Map() };
  const render = () => root.render(<ConversationsWorkspace key={`${account}/${workspace}`} account={account}
    workspace={workspace} permissions={permissions} form={undefined} session={session} />);
  vi.mocked(navigate).mockImplementation(next => { route.id = next.id; render(); });
  vi.mocked(api).mockImplementation(async path => {
    const id = /\/conversations\/(\d+)$/.exec(path)?.[1];
    if (!id) return { items: [], next: 0, has_more: false } as never;
    return { id, title: id === "1" ? "Private chat" : "Team room", kind: "private", state: "active",
      viewer_id: account, owner_id: account, can_manage: true, members: [], agents: [], messages,
      turns: [], version: 1, revision_id: "1", members_version: "1",
      config: { name: "Agent", runtime: "api", model: "model", cwd: "" }, binding: null, host: null } as never;
  });
  async function scrollTo(top: number) {
    await act(async () => {
      panel().scrollTop = top;
      panel().dispatchEvent(new Event("scroll"));
    });
    expect(latest()).toBeDefined();
  }
  async function select(title: string) {
    const tab = [...tabs().querySelectorAll("button")].find(button => button.textContent === title)!;
    await act(async () => tab.click());
    expect(tabs().querySelector('[aria-current="page"]')?.textContent).toBe(title);
  }
  realConversation.enabled = true;
  forgetPlaces(() => true);
  try {
    await act(async () => render());
    expect(panel().scrollTop).toBe(750);
    await scrollTo(320);
    // Open B from the conversation list, then switch between the now-open tabs.
    route.id = "2";
    await act(async () => render());
    expect(panel().scrollTop).toBe(750);
    expect(latest()).toBeUndefined();
    await scrollTo(570);
    await select("Private chat");
    expect(panel().scrollTop).toBe(320);
    expect(latest()).toBeDefined();
    expect(readPlace(["1", "1", "1"])).toEqual({ messageId: "104", offset: -20, following: false });
    await select("Team room");
    expect(panel().scrollTop).toBe(570);
    expect(latest()).toBeDefined();
    expect(readPlace(["1", "1", "2"])).toEqual({ messageId: "106", offset: -70, following: false });

    for (const [viewer, space] of [["2", "1"], ["1", "2"]] as const) {
      account = viewer;
      workspace = space;
      session = { drafts: new Map() };
      route.id = "1";
      await act(async () => render());
      expect(panel().scrollTop).toBe(750);
      expect(latest()).toBeUndefined();
    }
  } finally {
    await act(async () => root.unmount());
    realConversation.enabled = false;
    vi.mocked(navigate).mockReset();
    forgetPlaces(() => true);
    viewport.mockRestore(); extent.mockRestore(); geometry.mockRestore();
    vi.unstubAllGlobals();
    host.remove();
  }
});

it("shows loading rather than a new-chat empty state before the first list response", async () => {
  route.mode = "list"; route.id = undefined;
  vi.mocked(listResource).mockImplementationOnce(() => new Promise(() => {}));
  const { ConversationsWorkspace } = await import("./ConversationsWorkspace");
  const host = document.createElement("div"); document.body.append(host); const root = createRoot(host);
  try {
    await act(async () => root.render(<ConversationsWorkspace workspace="1" permissions={new Set(["conversations.read"])} form={undefined} />));
    expect(host.querySelector('main [data-slot="loading-skeleton"]')).not.toBeNull();
    expect(host.textContent).not.toContain(conversationText("startConversation"));
  } finally { await act(async () => root.unmount()); host.remove(); }
});

it.each(["2", "older-unlisted-room"])("restores last conversation %s immediately while revalidating and retains it offline", async selected => {
  route.mode = "list"; route.id = undefined;
  const session: ConversationsSession = { drafts: new Map(), selected, list:{rows:[{id:"2",title:"Saved room",agent_name:"Agent",state:"active"}],total:1,query:"",pages:1} };
  vi.mocked(listResource).mockRejectedValueOnce(new Error("Offline"));
  const { ConversationsWorkspace } = await import("./ConversationsWorkspace");
  const host = document.createElement("div"); document.body.append(host); const root = createRoot(host);
  try {
    await act(async () => root.render(<ConversationsWorkspace workspace="1" permissions={new Set(["conversations.read"])} form={undefined} session={session} />));
    expect(host.querySelector('main [data-slot="loading-skeleton"]')).toBeNull();
    expect(host.querySelector('[data-conversation-content]')).not.toBeNull();
    expect(activeConversation.id).toBe(selected);
    expect(host.textContent).toContain("Saved room"); expect(host.textContent).toContain("Offline");
    expect(host.textContent).not.toContain(conversationText("startConversation"));
  } finally { await act(async () => root.unmount()); host.remove(); }
});

it("removes cached room content and drafts when list access is revoked", async () => {
  route.mode = "list"; route.id = undefined;
  const session: ConversationsSession = { drafts:new Map([["2",{prompt:"private draft",attachments:[],targets:[],mentions:[],reply_to:""}]]), selected:"2", list:{rows:[{id:"2",title:"Private room",agent_name:"Agent",state:"active"}],total:1,query:"",pages:1} };
  session.tabs = [{ id: "2", title: "Private room", terminal: false }];
  vi.mocked(listResource).mockRejectedValueOnce(new ApiError("Access denied",403));
  const { ConversationsWorkspace } = await import("./ConversationsWorkspace");
  const host=document.createElement("div");document.body.append(host);const root=createRoot(host);
  try {
    await act(async()=>root.render(<ConversationsWorkspace workspace="1" permissions={new Set(["conversations.read"])} form={undefined} session={session} />));
    expect(host.querySelector('[data-conversation-content]')).toBeNull();
    expect(host.textContent).not.toContain("Private room");
    expect(session.list).toBeUndefined();expect(session.snapshot).toBeUndefined();expect(session.drafts.size).toBe(0);
    expect(session.tabs).toEqual([]);
  } finally { await act(async()=>root.unmount());host.remove(); }
});

it("preserves the selected room and draft through renewable 401 and recovers after renewal", async () => {
  Object.assign(globalThis,{IS_REACT_ACT_ENVIRONMENT:true});
  const now = Date.now();
  observeSession({server_time_ms:now,access_expires_at_ms:now-1,refresh_expires_at_ms:now+60000,auto_renew:true,refreshable:true});
  const session: ConversationsSession = {drafts:new Map([['1',{prompt:'Keep draft',attachments:[]}]]),selected:'1',list:{rows:[{id:'1',title:'Saved room',agent_name:'Agent',state:'active'}],total:1,query:'',pages:1}};
  vi.mocked(listResource).mockRejectedValueOnce(new ApiError('Sign in',401));
  const { ConversationsWorkspace } = await import('./ConversationsWorkspace');
  const host=document.createElement('div');document.body.append(host);const root=createRoot(host);
  try {
    await act(async()=>root.render(<ConversationsWorkspace workspace="1" permissions={new Set(['conversations.read'])} form={undefined} session={session}/>));
    expect(host.querySelector('[data-conversation-content]')).not.toBeNull();
    expect(session.drafts.get('1')?.prompt).toBe('Keep draft');
    await act(async()=>window.dispatchEvent(new Event('session:renewed')));
    expect(host.textContent).toContain('Private chat');
    expect(host.textContent).not.toContain('Sign in');
  } finally {await act(async()=>root.unmount());host.remove();}
});

it("badges private and group conversations that have approvals waiting for the viewer", async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  const { ConversationsWorkspace } = await import("./ConversationsWorkspace");
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(<ConversationsWorkspace workspace="1" permissions={new Set(["conversations.read"])} form={undefined} />));
    const badges = [...host.querySelectorAll("[data-pending-badge]")];
    expect(badges.map((badge) => badge.textContent)).toEqual(["2", "1"]);
    expect(badges[0]?.getAttribute("aria-label")).toBe(`${conversationText("pendingFilter")} 2`);
    expect(badges[1]?.closest("a")?.textContent).toContain("Team room");
    // The active conversation takes precedence over a stale list snapshot.
    expect(activeConversation.onPendingChange).toBeDefined();
    await act(async () => activeConversation.onPendingChange!("1", 1));
    expect([...host.querySelectorAll("[data-pending-badge]")].map(badge => badge.textContent)).toEqual(["1", "1"]);
    await act(async () => activeConversation.onPendingChange!("1", 0));
    expect([...host.querySelectorAll("[data-pending-badge]")].map(badge => badge.textContent)).toEqual(["1"]);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

it("restores the local copy on reload while an older node rejects draft requests", async () => {
  const { ConversationsWorkspace } = await import("./ConversationsWorkspace");
  vi.mocked(api).mockImplementation(async path => {
    if (path.endsWith("/draft")) throw new ApiError("missing", 404);
    return { items: [] } as never;
  });
  const host = document.createElement("div");
  document.body.append(host);
  let root = createRoot(host);
  const page = <ConversationsWorkspace account="1" workspace="1" permissions={new Set(["conversations.read"])} form={undefined} />;
  try {
    await act(async () => root.render(page));
    await act(async () => activeConversation.draftSync?.edit({ prompt: "offline copy", attachments: [] }));
    await act(async () => root.unmount());
    root = createRoot(host);
    await act(async () => root.render(page));
    expect(activeConversation.draftSync?.body.prompt).toBe("offline copy");
    expect(host.textContent).toContain(conversationText("draftUnsynced"));
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

it("keeps the local edit on a conflicting version until the user chooses", async () => {
  const { ConversationsWorkspace } = await import("./ConversationsWorkspace");
  let remote = { version: 1, body: { prompt: "first version", attachments: [] } };
  vi.mocked(api).mockImplementation(async path => (path.endsWith("/draft") ? remote : { items: [] }) as never);
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(<ConversationsWorkspace account="1" workspace="1" permissions={new Set(["conversations.read"])} form={undefined} />));
    await act(async () => activeConversation.draftSync?.edit({ prompt: "local edit", attachments: [] }));
    remote = { ...remote, version: 2, body: { ...remote.body, prompt: "remote edit" } };
    await act(async () => activeConversation.draftSync?.refresh(2));
    expect(activeConversation.draftSync?.body.prompt).toBe("local edit");
    expect(host.textContent).toContain(conversationText("draftConflict"));
    await act(async () => Array.from(host.querySelectorAll("button"))
      .find(button => button.textContent === conversationText("draftUseRemote"))?.click());
    expect(activeConversation.draftSync?.body.prompt).toBe("remote edit");
    expect(host.textContent).not.toContain(conversationText("draftConflict"));
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

it("rebases input typed during send and discards a queued stale draft wake", async () => {
  const { ConversationsWorkspace } = await import("./ConversationsWorkspace");
  let remote = { version: 1, body: { prompt: "send me", attachments: [] } };
  vi.mocked(api).mockImplementation(async (path, options) => {
    if (!path.endsWith("/draft")) return { items: [] } as never;
    if (options?.method !== "PUT") return remote as never;
    const input = JSON.parse(String(options.body));
    if (input.version !== remote.version) throw new ApiError("conflict", 409);
    remote = { version: remote.version + 1, body: input.body };
    return { version: remote.version } as never;
  });
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(<ConversationsWorkspace account="1" workspace="1" permissions={new Set(["conversations.read"])} form={undefined} />));
    const sync = activeConversation.draftSync!;
    await act(async () => {
      const sending = sync.begin();
      // The composer is free at once; nothing waits for a save.
      expect(sync.body.prompt).toBe("");
      const sent = await sending;
      expect(sent.version).toBe(1);
      expect(remote.version).toBe(1);
      sync.edit({ prompt: "typed during send", attachments: [] });
      await sync.refresh(0);
      remote = { version: 2, body: { prompt: "", attachments: [] } };
      sent.finish(true, 2);
      await sync.flush();
    });
    expect(sync.body.prompt).toBe("typed during send");
    expect(remote.version).toBe(3);
    expect(remote.body.prompt).toBe("typed during send");
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

it("returns a rejected message to the composer ahead of what was typed since", async () => {
  const { ConversationsWorkspace } = await import("./ConversationsWorkspace");
  let remote = { version: 3, body: { prompt: "first", attachments: [] } };
  vi.mocked(api).mockImplementation(async (path, options) => {
    if (!path.endsWith("/draft")) return { items: [] } as never;
    if (options?.method !== "PUT") return remote as never;
    remote = { version: remote.version + 1, body: JSON.parse(String(options.body)).body };
    return { version: remote.version } as never;
  });
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(<ConversationsWorkspace account="1" workspace="1" permissions={new Set(["conversations.read"])} form={undefined} />));
    const sync = activeConversation.draftSync!;
    await act(async () => {
      const sent = await sync.begin();
      sync.edit({ prompt: "second", attachments: [] });
      sent.finish(false);
      await sync.flush();
    });
    expect(sync.body.prompt).toBe("first\nsecond");
    expect(remote.body.prompt).toBe("first\nsecond");
    // A repeated message leaves the composer alone and only settles the version.
    await act(async () => {
      const again = await sync.begin(true);
      expect(sync.body.prompt).toBe("first\nsecond");
      again.finish(true, null);
    });
    expect(sync.body.prompt).toBe("first\nsecond");
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

it("shows the other draft, lets the person combine both, and never asks about an emptied one", async () => {
  const { ConversationsWorkspace } = await import("./ConversationsWorkspace");
  let remote = { version: 1, body: { prompt: "", attachments: [] } };
  let offline = false;
  vi.mocked(api).mockImplementation(async (path, options) => {
    if (!path.endsWith("/draft")) return { items: [] } as never;
    if (offline) throw new ApiError("offline", 0);
    if (options?.method !== "PUT") return remote as never;
    const input = JSON.parse(String(options.body));
    if (input.version !== remote.version) throw new ApiError("conflict", 409);
    remote = { version: remote.version + 1, body: input.body };
    return { version: remote.version } as never;
  });
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(<ConversationsWorkspace account="1" workspace="1" permissions={new Set(["conversations.read"])} form={undefined} />));
    const sync = activeConversation.draftSync!;
    const elsewhere = async (text: string) => act(async () => {
      offline = true;
      sync.edit({ prompt: "mine " + remote.version, attachments: [] });
      await sync.flush();
      offline = false;
      remote = { version: remote.version + 1, body: { prompt: text, attachments: [] } };
      await sync.refresh(remote.version);
    });
    await elsewhere("theirs");
    expect(host.querySelector("[data-other-draft]")?.textContent).toBe("theirs");
    await act(async () => Array.from(host.querySelectorAll("button"))
      .find(button => button.textContent === conversationText("draftCombine"))?.click());
    expect(sync.body.prompt).toBe("mine 1\ntheirs");
    expect(remote.body.prompt).toBe("mine 1\ntheirs");
    const version = remote.version;
    await elsewhere("");
    expect(host.querySelector("[data-draft-notice]")).toBeNull();
    await act(async () => { await sync.flush(); });
    expect(remote.body.prompt).toBe("mine " + version);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
