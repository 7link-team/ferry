import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { cn } from "cn";
import {
  ArrowLeft,
  Bot,
  MessageSquare,
  Network,
  Pencil,
  Plus,
  Search,
  Terminal as TerminalIcon,
  Users,
  X,
} from "lucide-react";
import { Dialog } from "radix-ui";
import { href, navigate, useQueryValue, useRoute } from "../router";
import { ResourceForm } from "../resources/ResourceForm";
import { api, ApiError, errorText } from "../../shared/api/api";
import { canResumeSession } from "../../shared/api/session";
import { watchPageResume } from "../../shared/api/use-auto-refresh";
import { base, listResource } from "../../shared/api/resource";
import { commonText, useCommonTranslation } from "../../shared/i18n/i18n";
import type { AnyRow } from "../../shared/resources/config";
import type { FormConfig } from "../../shared/resources/types";
import { Button } from "../../shared/ui/button";
import { Input } from "../../shared/ui/input";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import {
  Conversation,
  type ConversationDraft,
  type ConversationSnapshot,
} from "../../features/conversations/Conversation";
import { conversationText as t } from "../../features/conversations/resource-config";
import { draftKey, forgetDrafts } from "../../features/conversations/draft-storage";
import { useConversationDraft } from "../../features/conversations/use-draft";
import { forgetPlaces } from "../../features/conversations/reading-place";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { usePhone } from "../../shared/ui/use-phone";
import { SharedConversation, type Share } from "../../features/conversations/SharedChannels";
import { NewTerminalConversation, TerminalConversation, terminalCapability } from "../../features/conversations/TerminalConversation";

interface Summary {
  id: string;
  title: string;
  agent_name: string;
  state: string;
  kind?: string;
  updated_at?: number;
  work_status?: "held" | "waiting" | "queued" | "stopping" | "running";
  unread?: number;
  mentions?: number;
  /** Approvals waiting for the viewer, including ones left when a reply ended. */
  pending?: number;
  /** The latest message, as a one-line preview. */
  last_message?: { text: string; sender_name: string; role: string; created_at: number } | null;
}
/** Messaging-app list time: clock time today, otherwise the date. */
function previewTime(at: number) {
  const date = new Date(at), now = new Date();
  return date.toDateString() === now.toDateString()
    ? date.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" })
    : date.toLocaleDateString(undefined, { month: "numeric", day: "numeric" });
}
interface ConversationTab {
  id: string;
  title: string;
  terminal: boolean;
}
/** Navigation and display state owned by the authenticated shell. */
export interface ConversationsSession {
  list?: { rows: Summary[]; total: number; query: string; pages: number } | undefined;
  selected?: string | undefined;
  selectedTerminal?: boolean | undefined;
  snapshot?: ConversationSnapshot | undefined;
  tabs?: ConversationTab[];
  tabSnapshots?: Map<string, ConversationSnapshot>;
  hideAutoSelection?: boolean;
  drafts: Map<string, ConversationDraft>;
}
export function ConversationsWorkspace({
  account,
  workspace,
  permissions,
  form,
  session: storedSession,
  inboxBadge,
  appActions,
}: {
  account?: string;
  workspace: string;
  permissions: Set<string>;
  form: FormConfig<AnyRow> | undefined;
  session?: ConversationsSession;
  inboxBadge?: ReactNode;
  appActions?: ReactNode;
}) {
  useCommonTranslation();
  const route = useRoute();
  const [sharedId] = useQueryValue("shared", "");
  const [sharedList, setSharedList] = useState<{ workspace: string; items: Share[]; error?: string }>();
  const shared = sharedList?.workspace === workspace ? sharedList : undefined;
  const sharedEndpoint = base(workspace, "shared-channels");
  const [localSession] = useState<ConversationsSession>(() => ({ drafts: new Map() }));
  const session = storedSession ?? localSession;
  const tabs = session.tabs ?? (session.tabs = []);
  const snapshots = session.tabSnapshots ?? (session.tabSnapshots = new Map());
  const [, setTabRevision] = useState(0);
  const refreshTabs = useCallback(() => setTabRevision(value => value + 1), []);
  const [rows, setRows] = useState<Summary[]>(session.list?.rows ?? []);
  const [loaded, setLoaded] = useState(!!session.list);
  const [error, setError] = useState("");
  const [denied, setDenied] = useState(false);
  const [search, setSearch] = useState(session.list?.query ?? "");
  const [query, setQuery] = useState(session.list?.query ?? "");
  const [pages, setPages] = useState(session.list?.pages ?? 1);
  const [total, setTotal] = useState(session.list?.total ?? 0);
  // Phones work like messaging apps: the list first, a conversation as its own page.
  const phone = usePhone();
  const [revision, setRevision] = useState(0);
  const refreshAfterRead = useCallback(() => setRevision(value => value + 1), []);
  const [activePending, setActivePending] = useState<{ id: string; count: number }>();
  const updatePending = useCallback((id: string, count: number) => {
    setActivePending(previous => previous?.id === id && previous.count === count ? previous : { id, count });
  }, []);
  const readable = permissions.has("conversations.read");
  const terminalReadable = readable && permissions.has("hosts.terminal");
  const terminalWritable = terminalReadable && ["conversations.run", "ai-agents.read", "ai-agents.use"]
    .every(permission => permissions.has(permission));
  const [terminalCheck, setTerminalCheck] = useState<{ workspace: string; allowed: boolean }>();
  const [newTerminal, setNewTerminal] = useState(false);
  const [terminalSidebar, setTerminalSidebar] = useState(false);
  useEffect(() => {
    setTerminalCheck(undefined);
    if (!terminalReadable) return;
    const controller = new AbortController();
    void terminalCapability(workspace, controller.signal).then(value => {
      if (!controller.signal.aborted) setTerminalCheck({ workspace, allowed: value });
    });
    return () => controller.abort();
  }, [workspace, terminalReadable]);
  const terminalEnabled = terminalCheck?.workspace === workspace ? terminalCheck.allowed : undefined;
  const showTerminal = terminalReadable && terminalEnabled === true;
  const visibleRows = showTerminal ? rows : rows.filter(row => row.kind !== "terminal");
  const visibleTabs = showTerminal ? tabs : tabs.filter(tab => !tab.terminal);
  const editing = route.mode === "new" || route.mode === "edit";
  useEffect(() => { if (route.mode !== "new") setNewTerminal(false); }, [route.mode]);
  const selected = route.mode === "new" || sharedId ? undefined : route.id ?? (route.mode === "list" && loaded
    && !phone && !session.hideAutoSelection ? (!session.selectedTerminal || showTerminal ? session.selected : undefined)
      ?? (!query ? visibleRows[0]?.id : undefined) : undefined);
  const selectedTerminal = route.terminal ?? (visibleRows.some(row => row.id === selected && row.kind === "terminal") ||
    (session.selected === selected && session.selectedTerminal === true));
  const drafts = useRef(session.drafts);
  const draftPanel = useRef<HTMLDivElement>(null);
  // A terminal conversation has its own composer and no stored draft.
  const key = account && selected && !selectedTerminal && readable && !denied ? draftKey(account, workspace, selected) : undefined;
  const draftSync = useConversationDraft(key, `${base(workspace, "conversations")}/${selected ?? ""}`, session.drafts, selected);
  const other = draftSync.conflict?.body;
  const draftNotice = key && (draftSync.conflict || draftSync.failed && draftSync.dirty || draftSync.removed) ? (
    <div ref={draftPanel} data-draft-notice className="space-y-2 rounded-lg border p-2 text-sm [overflow-wrap:anywhere]">
      <p role="status">
        {t(draftSync.conflict ? "draftConflict" : draftSync.failed && draftSync.dirty ? "draftUnsynced" : "draftReferencesRemoved")}
      </p>
      {other && <>
        <blockquote data-other-draft className="line-clamp-3 whitespace-pre-wrap border-l-2 pl-2 text-muted-foreground">
          {[other.prompt.trim(), ...other.attachments.map(file => file.name)].filter(Boolean).join("\n") || t("draftOtherReferences")}
        </blockquote>
        <div className="flex flex-wrap gap-2 [&>button]:min-h-11 [&>button]:whitespace-normal">
          <Button type="button" variant="outline" onClick={() => draftSync.choose("local")}>{t("draftKeepLocal")}</Button>
          <Button type="button" variant="outline" onClick={() => draftSync.choose("remote")}>{t("draftUseRemote")}</Button>
          <Button type="button" variant="outline" onClick={() => {
            // Neither may be right: put both into the composer for the person to write what they want.
            const field = draftPanel.current?.parentElement?.querySelector("textarea");
            draftSync.choose("both");
            requestAnimationFrame(() => {
              field?.focus();
              field?.setSelectionRange(field.value.length, field.value.length);
            });
          }}>{t("draftCombine")}</Button>
        </div>
      </>}
    </div>
  ) : undefined;
  const saveSnapshot = useCallback((snapshot: ConversationSnapshot | undefined) => {
    if (!selected) return;
    if (snapshot) {
      snapshots.set(selected, snapshot);
      const tab = tabs.find(item => item.id === selected);
      if (tab && tab.title !== snapshot.data.title) {
        tab.title = snapshot.data.title;
        refreshTabs();
      }
    } else {
      snapshots.delete(selected);
    }
  }, [selected, snapshots, tabs, refreshTabs]);
  const selectedRow = visibleRows.find(row => row.id === selected);
  const selectedTitle = selectedRow?.title || snapshots.get(selected ?? "")?.data.title;
  useEffect(() => {
    if (!selected || !readable || denied || editing) return;
    session.selected = selected;
    session.selectedTerminal = selectedTerminal;
    session.hideAutoSelection = false;
    const tab = tabs.find(item => item.id === selected);
    if (!tab) {
      tabs.push({ id: selected, title: selectedTitle ?? "", terminal: selectedTerminal });
      refreshTabs();
    } else if ((selectedTitle && tab.title !== selectedTitle) || tab.terminal !== selectedTerminal) {
      tab.title = selectedTitle || tab.title;
      tab.terminal = selectedTerminal;
      refreshTabs();
    }
  }, [selected, selectedTerminal, selectedTitle, readable, denied, editing, refreshTabs, session, tabs]);
  const clearTabs = useCallback(() => {
    tabs.length = 0;
    snapshots.clear();
    session.hideAutoSelection = false;
    refreshTabs();
  }, [tabs, snapshots, session, refreshTabs]);
  const saveDraft = useCallback(
    (draft: ConversationDraft) => {
      if (selected) drafts.current.set(selected, draft);
    },
    [selected],
  );
  useEffect(() => {
    const timer = setTimeout(() => {
      setQuery(search);
      if (search !== query) setPages(1);
    }, 200);
    return () => clearTimeout(timer);
  }, [search]);
  useEffect(() => {
    if (!readable) {
      setRows([]);
      session.list = undefined;
      session.snapshot = undefined;
      clearTabs();
      session.selected = undefined;
      session.selectedTerminal = undefined;
      session.drafts.clear();
      if (account) forgetDrafts(account, workspace);
      return;
    }
    let controller = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    let sharedRequest: AbortSignal | undefined;
    function refreshShares(signal: AbortSignal) {
      if (sharedRequest === signal) return;
      sharedRequest = signal;
      void api<{ items: Share[] }>(sharedEndpoint, { signal }).then(
        result => { if (!signal.aborted) setSharedList({ workspace, items: result.items }); },
        cause => {
          if (signal.aborted) return;
          const forbidden = cause instanceof ApiError && [401, 403].includes(cause.status);
          setSharedList(previous => ({ workspace, items: !forbidden && previous?.workspace === workspace ? previous.items : [], error: errorText(cause) }));
        },
      ).finally(() => { if (sharedRequest === signal) sharedRequest = undefined; });
    }
    async function refresh(controller: AbortController) {
      if (document.hidden) return;
      refreshShares(controller.signal);
      try {
        const results = await Promise.all(
          Array.from({ length: pages }, (_, index) =>
            listResource<Summary>(
              workspace,
              "conversations",
              { page: index + 1, page_size: 50, q: query, sort: "-updated_at", terminal_v: showTerminal ? 1 : undefined },
              controller.signal,
            ),
          ),
        );
        if (controller.signal.aborted) return;
        const rows = [
          ...new Map(
            results
              .flatMap((result) => result.items)
              .map((row) => [row.id, row]),
          ).values(),
        ];
        const total = results[0]?.total ?? 0;
        if (account && !query && rows.length === total) {
          const available = new Set(rows.map(row => row.id));
          forgetPlaces(([a, w, c]) => a === account && w === workspace && !available.has(c));
        }
        session.list = { rows, total, query, pages };
        setRows(rows);
        setTotal(total);
        setLoaded(true);
        setDenied(false);
        setError("");
      } catch (cause) {
        if (controller.signal.aborted) return;
        if (cause instanceof ApiError && [401, 403].includes(cause.status) &&
            !(cause.status === 401 && canResumeSession())) {
          setDenied(true);
          setRows([]);
          session.list = undefined;
          session.snapshot = undefined;
          clearTabs();
          session.selected = undefined;
          session.selectedTerminal = undefined;
          session.drafts.clear();
          if (account) forgetDrafts(account, workspace);
        }
        setError(errorText(cause));
        setLoaded(true);
      } finally {
        if (!controller.signal.aborted && !document.hidden)
          timer = setTimeout(() => void refresh(controller), 3000);
      }
    }
    const resume = () => {
      controller.abort();
      clearTimeout(timer);
      controller = new AbortController();
      void refresh(controller);
    };
    const stop = watchPageResume(resume);
    if (!document.hidden) void refresh(controller);
    return () => {
      stop();
      controller.abort();
      clearTimeout(timer);
    };
  }, [workspace, readable, query, pages, revision, session, sharedEndpoint, account, showTerminal, clearTabs]);
  useEffect(() => {
    if (route.mode === "list" && loaded && !error && selected)
      navigate(
        {
          workspace,
          group: "conversations",
          item: "conversations",
          mode: "view",
          id: selected,
          terminal: selectedTerminal,
        },
        {},
        { replace: true },
      );
  }, [workspace, route.mode, loaded, rows, query, error, selected, selectedTerminal]);
  const go = (id: string | undefined, mode: "new" | "view" | "edit" | "list", terminal = false) => {
    setTerminalSidebar(false);
    navigate(
      {
        workspace,
        group: "conversations",
        item: "conversations",
        mode,
        terminal,
        ...(id ? { id } : {}),
      },
      {},
    );
  };
  const closeTab = (id: string) => {
    const index = tabs.findIndex(tab => tab.id === id);
    if (index === -1) return;
    const position = visibleTabs.findIndex(tab => tab.id === id);
    tabs.splice(index, 1);
    snapshots.delete(id);
    if (id === selected) {
      const remaining = visibleTabs.filter(tab => tab.id !== id);
      const next = remaining[Math.min(position, remaining.length - 1)];
      session.selected = next?.id;
      session.selectedTerminal = next?.terminal;
      session.hideAutoSelection = !next;
      go(next?.id, next ? "view" : "list", next?.terminal);
    }
    refreshTabs();
  };
  const closeForm = () => go(selected, selected ? "view" : "list", selectedTerminal);
  const sharedRoute = { workspace, group: "conversations", item: "conversations", mode: "list" } as const;
  const sharedRows = (shared?.items ?? []).filter(item => item.title.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()));
  const entries = [
    ...visibleRows.map(row => ({ type: "local" as const, row, at: row.updated_at ?? row.last_message?.created_at ?? 0 })),
    ...sharedRows.map(row => ({ type: "shared" as const, row, at: row.updated_at ?? 0 })),
  ].sort((a, b) => b.at - a.at);
  const rowClass = (active: boolean) => cn(
    "flex items-center gap-3 rounded-lg px-3 py-3 text-sm outline-none transition-colors focus-visible:ring-2 focus-visible:ring-ring",
    active ? "sidebar-active-item bg-sidebar-primary text-sidebar-primary-foreground" : "hover:bg-sidebar-accent hover:text-sidebar-accent-foreground",
  );
  const sidebar = (
    <>
      <div className="space-y-3 border-b border-sidebar-border p-4">
        <div className="flex items-center justify-between gap-2">
          <h1 className="min-w-0 flex-1 text-sm font-semibold [overflow-wrap:anywhere]">{t("conversationList")}</h1>
          {readable && inboxBadge}
          {permissions.has("conversations.create") && (
            <Button
              size="icon"
              variant="ghost"
              aria-label={t("newConversation")}
              title={t("newConversation")}
              onClick={() => go(undefined, "new")}
            >
              <Plus />
            </Button>
          )}
        </div>
        <div className="relative">
          <Search
            aria-hidden
            className="pointer-events-none absolute left-2.5 top-2.5 size-4 text-muted-foreground"
          />
          <Input
            aria-label={t("searchConversations")}
            placeholder={t("searchConversations")}
            className="pl-9"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
          />
        </div>
      </div>
      <nav
        aria-label={t("conversationList")}
        className="min-h-0 flex-1 basis-0 space-y-1 overflow-y-auto p-2"
      >
        {!loaded && <LoadingSkeleton variant="page" />}
        {error && (
          <InlineAlert className="m-1">{error}</InlineAlert>
        )}
        {shared?.error && <InlineAlert className="m-1">{shared.error}</InlineAlert>}
        {loaded && !error && !entries.length && (
          <p className="p-3 text-sm text-muted-foreground">
            {t(query ? "noSearchResults" : "noConversations")}
          </p>
        )}
        {(readable && !denied ? entries : []).map(entry => {
          if (entry.type === "shared") {
            const row = entry.row;
            return <a key={`shared/${row.id}`} href={href(sharedRoute, { shared: row.id })} onClick={() => setTerminalSidebar(false)}
              aria-current={sharedId === row.id ? "page" : undefined} className={rowClass(sharedId === row.id)} title={row.title}>
              <span aria-hidden className="flex size-10 shrink-0 items-center justify-center rounded-lg bg-current/10"><Network className="size-5" /></span>
              <span className="min-w-0 flex-1">
                <span className="block truncate font-medium">{row.title}</span>
                <span className="mt-1 block truncate text-xs opacity-70">{t(row.can_open ? "sharedState.active" : `sharedState.${row.state}`)}</span>
              </span>
            </a>;
          }
          const listed = entry.row;
          // The selected conversation's detail is authoritative; a slow list poll
          // must not put back the badge that was just cleared by its owner.
          const row = activePending && activePending.id === selected && listed.id === selected ? { ...listed, pending: activePending.count } : listed;
          const time = row.last_message?.created_at ?? row.updated_at;
          return (
          <a
            key={row.id}
            href={href(
              {
                workspace,
                group: "conversations",
                item: "conversations",
                mode: "view",
                id: row.id,
                terminal: row.kind === "terminal",
              },
              {},
            )}
            onClick={(event) => {
              if (
                event.button !== 0 ||
                event.metaKey ||
                event.ctrlKey ||
                event.shiftKey ||
                event.altKey
              )
                return;
              event.preventDefault();
              go(row.id, "view", row.kind === "terminal");
            }}
            aria-current={selected === row.id ? "page" : undefined}
            className={rowClass(selected === row.id)}
            title={row.title}
          >
            <span
              aria-hidden
              className="flex size-10 shrink-0 items-center justify-center rounded-lg bg-current/10"
            >
              {row.kind === "terminal" ? (
                <TerminalIcon className="size-5" />
              ) : row.kind === "group" ? (
                <Users className="size-5" />
              ) : (
                <Bot className="size-5" />
              )}
            </span>
            <span className="min-w-0 flex-1">
              <span className="flex min-w-0 items-baseline gap-2">
                <span className="min-w-0 flex-1 truncate font-medium">{row.title}</span>
                {time != null && <time data-conversation-time dateTime={new Date(time).toISOString()} className="shrink-0 text-xs opacity-60">{previewTime(time)}</time>}
              </span>
              <span className="mt-1 flex min-w-0 gap-2 text-xs opacity-70">
                {row.work_status && <span data-conversation-work-status={row.work_status}
                  className="flex shrink-0 items-center gap-1 font-medium">
                  {row.work_status === "running" && <span aria-hidden className="size-1.5 rounded-full bg-current motion-safe:animate-pulse" />}
                  {t(row.work_status === "stopping" ? "listStopping" : row.work_status)}
                </span>}
                <span data-conversation-preview className="truncate">
                  {row.last_message
                    ? `${row.kind === "group" && row.last_message.sender_name ? `${row.last_message.sender_name}: ` : ""}${row.last_message.text}`
                    : row.kind === "terminal" ? t("terminalView") : row.kind === "group" ? t("group") : row.agent_name}
                </span>
                {row.state !== "active" && (
                  <span className="shrink-0">{t(row.state)}</span>
                )}
              </span>
            </span>
            {!!row.pending && (
              <span
                data-pending-badge
                className="shrink-0 rounded-full bg-amber-500 px-1.5 py-0.5 text-xs font-medium text-white"
                aria-label={`${t("pendingFilter")} ${row.pending}`}
                title={t("pendingFilter")}
              >
                {row.pending > 99 ? "99+" : row.pending}
              </span>
            )}
            {!!row.unread && (
              <span
                className="flex shrink-0 items-center gap-1 text-xs"
                aria-label={`${t("unread")} ${row.unread}`}
              >
                {!!row.mentions && <span>@</span>}
                <span className="rounded-full bg-sidebar-foreground px-1.5 py-0.5 text-sidebar">
                  {row.unread > 99 ? "99+" : row.unread}
                </span>
              </span>
            )}
          </a>
        ); })}
        {rows.length < total && (
          <Button
            className="w-full"
            variant="ghost"
            onClick={() => setPages((value) => value + 1)}
          >
            {t("loadMore")}
          </Button>
        )}
      </nav>
    </>
  );
  const backToList = (
    <Button
      className="size-11 md:hidden"
      variant="ghost"
      size="icon"
      aria-label={t("conversationList")}
      onClick={() => go(undefined, "list")}
    >
      <ArrowLeft />
    </Button>
  );
  const terminalNavigation = <Dialog.Root open={terminalSidebar} onOpenChange={setTerminalSidebar}>
      <Dialog.Trigger asChild>
        <Button className="size-11 shrink-0" variant="ghost" size="icon"
          aria-label={t("conversationList")}><ArrowLeft /></Button>
      </Dialog.Trigger>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-40 bg-black/40" />
        <Dialog.Content aria-describedby={undefined}
          className="fixed inset-y-0 left-0 z-50 flex w-[min(20rem,100vw)] flex-col bg-sidebar text-sidebar-foreground">
          <Dialog.Title className="sr-only">{t("conversationList")}</Dialog.Title>
          {sidebar}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>;
  return (
    <div className={cn("grid min-h-0 min-w-0 grid-cols-1 [&_.conversation-feed]:basis-0 [&_.conversation-feed]:overscroll-y-auto",
      selectedTerminal ? "min-[1200px]:grid-cols-[260px_minmax(0,1fr)]" : "md:grid-cols-[260px_minmax(0,1fr)]")}>
      <aside className={cn("hidden min-h-0 flex-col border-r border-sidebar-border bg-sidebar text-sidebar-foreground",
        selectedTerminal ? "min-[1200px]:flex" : "md:flex")}>
        {sidebar}
      </aside>
      <main className="relative flex min-h-0 min-w-0 flex-col">
        {readable && !denied && visibleTabs.length > 0 && <nav aria-label={t("conversationTabs")} className="flex shrink-0 gap-1 overflow-x-auto border-b px-2 py-1">
          {visibleTabs.map(tab => {
            const title = tab.title || t("conversationTabs");
            const active = selected === tab.id;
            return <div key={tab.id} className={cn("flex min-w-0 max-w-[min(75vw,18rem)] shrink-0 items-center rounded-md border", active && "border-primary/40 bg-muted")}>
              <Button variant="ghost" className="min-h-11 min-w-0 justify-start px-2" title={title}
                aria-current={active ? "page" : undefined} onClick={() => go(tab.id, "view", tab.terminal)}>
                <span className="truncate">{title}</span>
              </Button>
              <Button variant="ghost" size="icon" className="size-11 shrink-0"
                aria-label={`${commonText("common.close")} ${title}`} onClick={() => closeTab(tab.id)}><X /></Button>
            </div>;
          })}
        </nav>}
        {((!selected && !sharedId) || !readable) && <div className="flex shrink-0 items-center gap-2 border-b px-2 py-1 pt-[max(.25rem,env(safe-area-inset-top))] md:hidden"><div data-header-bar data-compact="" className="ml-auto flex min-w-0 flex-nowrap items-center gap-1">{appActions}</div></div>}
        {!readable || denied ? (
          <p role="alert">{error || commonText("shell.forbidden")}</p>
        ) : sharedId ? (
          <SharedConversation key={`${workspace}/${sharedId}`} endpoint={`${sharedEndpoint}/${sharedId}`}
            share={shared?.items.find(item => item.id === sharedId)} unavailable={!!shared && !shared.error} error={shared?.error}
            manage={permissions.has("members.update")} canSend={permissions.has("conversations.run")}
            navigationAction={backToList} appActions={appActions} onChanged={refreshAfterRead} />
        ) : selected && selectedTerminal ? (
          showTerminal ? <TerminalConversation
            key={`${workspace}/terminal/${selected}`} workspace={workspace} id={selected}
            writable={terminalWritable} navigationAction={terminalNavigation} appActions={appActions}
          /> : <div className="flex items-center gap-2 p-2">{terminalNavigation}
            {terminalReadable && terminalEnabled === undefined ? <LoadingSkeleton variant="form" /> : <InlineAlert>{t("terminalUnavailable")}</InlineAlert>}
          </div>
        ) : selected ? (
          <Conversation
            key={`${workspace}/${selected}`}
            account={account}
            workspace={workspace}
            id={selected}
            permissions={permissions}
            navigationAction={backToList}
            appActions={appActions}
            initialDraft={drafts.current.get(selected)}
            draftSync={key ? draftSync : undefined}
            draftNotice={draftNotice}
            initialSnapshot={snapshots.get(selected) ?? session.snapshot}
            onSnapshotChange={saveSnapshot}
            onRead={refreshAfterRead}
            onDraftChange={saveDraft}
            onPendingChange={updatePending}
            onOpenConversation={id => { setRevision(value => value + 1); go(id, "view"); }}
            onDeleted={() => {
              draftSync.revoke();
              drafts.current.delete(selected);
              session.snapshot = undefined;
              closeTab(selected);
              if (session.list) session.list.rows = session.list.rows.filter(row => row.id !== selected);
              setRows((old) => old.filter((row) => row.id !== selected));
              setRevision((value) => value + 1);
            }}
            headerActions={
              permissions.has("conversations.update") && (
                <Button
                  variant="ghost"
                  size="icon"
                  aria-label={t("editConversation")}
                  onClick={() => go(selected, "edit")}
                >
                  <Pencil />
                  <span data-conversation-action-label className="md:hidden">{t("editConversation")}</span>
                </Button>
              )
            }
          />
        ) : phone && route.mode !== "new" && (rows.length > 0 || !!shared?.items.length || !!query) ? (
          <div data-mobile-conversation-list className="flex min-h-0 flex-1 flex-col bg-sidebar text-sidebar-foreground">{sidebar}</div>
        ) : !loaded && route.mode !== "new" ? (
          <LoadingSkeleton variant="form" />
        ) : error && !rows.length && route.mode !== "new" ? (
          <InlineAlert>{error}</InlineAlert>
        ) : (
          <>
            <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-3 text-center">
              <MessageSquare
                className="size-8 text-muted-foreground"
                aria-hidden
              />
              <h1 className="text-xl font-medium">{t("startConversation")}</h1>
              <p className="max-w-sm text-sm text-muted-foreground">
                {t("empty")}
              </p>
              {permissions.has("conversations.create") && (
                <Button onClick={() => go(undefined, "new")}>
                  <Plus />
                  {t("newConversation")}
                </Button>
              )}
            </div>
          </>
        )}
      </main>
      <Dialog.Root
        open={editing}
        onOpenChange={(open) => {
          if (!open) closeForm();
        }}
      >
        <Dialog.Portal>
          <Dialog.Overlay className="fixed inset-0 z-40 bg-black/40" />
          <Dialog.Content
            aria-describedby={undefined}
            className="dialog-shell fixed left-1/2 top-1/2 z-50 max-h-[90dvh] w-[min(36rem,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 overflow-y-auto rounded-lg border bg-background px-5 pt-5 pb-0 shadow-lg"
          >
            <Dialog.Title className="mb-4 text-lg font-medium">
              {t(route.mode === "new" ? "newConversation" : "editConversation")}
            </Dialog.Title>
            {route.mode === "new" && showTerminal && terminalWritable && permissions.has("conversations.create") && (
              <div className="mb-3 flex flex-wrap gap-2" role="group" aria-label={t("terminalSwitch")}>
                <Button type="button" aria-pressed={!newTerminal} variant={!newTerminal ? "default" : "outline"} className="min-h-11"
                  onClick={() => setNewTerminal(false)}>{t("terminalChat")}</Button>
                <Button type="button" aria-pressed={newTerminal} variant={newTerminal ? "default" : "outline"} className="min-h-11"
                  onClick={() => setNewTerminal(true)}>{t("terminalView")}</Button>
              </div>
            )}
            {route.mode === "new" && showTerminal && terminalWritable && newTerminal ?
              <NewTerminalConversation workspace={workspace} cancel={closeForm} saved={id => {
                setRevision(value => value + 1);
                go(id, "view", true);
              }} />
            : form && (
              <ResourceForm
                key={`${route.mode}/${route.id ?? "new"}`}
                config={form}
                workspace={workspace}
                permissions={permissions}
                createInPlace={route.mode === "new"}
                editInPlace={route.mode === "edit"}
                onCancel={closeForm}
                onSaved={(id) => {
                  setRevision((value) => value + 1);
                  go(id, id ? "view" : "list");
                }}
              />
            )}
          </Dialog.Content>
        </Dialog.Portal>
      </Dialog.Root>
    </div>
  );
}
