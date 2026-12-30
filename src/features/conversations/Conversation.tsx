import { emptyDraft, returnDraft } from "./draft-storage";
import type { DraftSend, useConversationDraft } from "./use-draft";
import { useWorkspaceTimezone, formatDate, dayKey } from "../../shared/timezone";
import { ConversationWork } from "../collaboration/ConversationWork";
import { ConversationMembers, type ConversationMember } from "./ConversationMembers";
import { normalizeRoom, worktreeBlocksRun } from "./room-agents";
import { treeStatus, wt, type Tree } from "./worktrees";
import { ConversationWorktrees } from "./ConversationWorktrees";
import { HeldRelays, RoomControls } from "./room-controls";
import { ExternalAgents } from "./ExternalAgents";
import { SharedChannels } from "./SharedChannels";
import { ActionCardDecision } from "./ActionCardDecision";
import { RoomThreadList, RoomThreadPanel, type RoomThread } from "./RoomThreads";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { cliToolLabel } from "../../shared/forms/cli-tools";
import { randomUUID } from "../../shared/uuid";
import { IdentityAvatar, type AvatarValue } from "../../shared/ui/identity-avatar";
import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type SetStateAction } from "react";
import { addEarlier, beforeMessage, readEarlier, withEarlier, type EarlierPages } from "./history-pages";
import { forgetPlaces, readPlace, readMark, visibleMessages, type ReadingPlace, type ReadingScope } from "./reading-place";
import { useReadingPlace } from "./use-reading-place";
import { MessageSearch, type SearchHit } from "./MessageSearch";
import { api, ApiError, errorText } from "../../shared/api/api";
import { sessionGeneration } from "../../shared/api/session";
import { turnHasMoreEvents, useLive } from "./use-live";
import { StepOutputFeed, useStepOutputSelection } from "./step-output-feed";
import { NodeTimeline } from "./NodeTimeline";
import { buildForest, withApprovers, type LiveEvent, type RunNode } from "./run-tree";
import { createExecutionViewCache } from "./execution-view";
import { executionRunNodes, type ExecutionTarget } from "./ExecutionRows";
import { executionOpenKey, useExecutionOpen } from "./execution-open";
import { BackgroundStrip, backgroundItems } from "./BackgroundStrip";
import { ConversationQueue, queueSteerBlock } from "./ConversationQueue";
import { sendWithQueueFallback, useConversationQueue, type QueueAction } from "./conversation-queue";
import { RunTreeBlock } from "./RunTreeBlock";
import { RunStatusBar } from "./RunStatusBar";
import { RunThreadPanel } from "./RunThreadPanel";
import { base } from "../../shared/api/resource";
import { useQueryValue } from "../../shared/routing/url-state";
import { AlertDialog, Dialog } from "radix-ui";
import { toast } from "sonner";
import {
  Trash2,
  Bot,
  Users,
  Info,
  Search,
  X,
  Copy,
  Check,
  ArrowDown,
  Bookmark,
  MessageSquare,
  Pencil,
  Undo2,
  RotateCcw,
  Ellipsis,
} from "lucide-react";
import { ConversationMessage } from "./ConversationMarkdown";
import { CollapsibleMessage } from "./CollapsibleMessage";
import { ConversationAppearance, conversationBackground, type ChatAppearance } from "./ConversationAppearance";
import { AttachmentView, type Attachment } from "./AttachmentView";
import { ContextUsage } from "./ContextUsage";
import { Composer, type ComposerDraft } from "./Composer";
import { commonText, i18n, useCommonTranslation, workflowText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { Input } from "../../shared/ui/input";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { conversationText as t } from "./resource-config";
import {
  awaitingDecision,
  EndedDecisionCard,
  endedDecision,
  ExecutionTimeline,
  ExecutionDetailsPanel,
  QuestionCard,
  ConversationApproval,
  liveDecision,
  PendingDecisionCard,
  timelineSummary,
  type ActivityEvent,
  type Decision,
} from "./TurnActivity";
export type ConversationDraft = ComposerDraft;

// An old node rejects the new fields during JSON extraction, before accepting input.
async function withDraftCompatibility<T>(versioned: boolean, write: (legacy: boolean) => Promise<T>, beforeLegacy?: () => void) {
  try { return { receipt: await write(false), legacy: false }; }
  catch (cause) {
    if (!versioned || !(cause instanceof ApiError) || cause.status !== 422) throw cause;
    beforeLegacy?.();
    return { receipt: await write(true), legacy: true };
  }
}
function refused(cause: unknown) {
  return cause instanceof ApiError && cause.status >= 400 && cause.status < 500
    && ![408, 425, 429, 499].includes(cause.status);
}

export function approvalInstructionClient(turn: string, request: string, text: string) {
  // FNV-1a, for an idempotency key scoped to a single approval.
  let value = 0x6c62272e07bb014262b821756295c58dn;
  for (const byte of new TextEncoder().encode(JSON.stringify([turn, request, text])))
    value = BigInt.asUintN(128, (value ^ BigInt(byte)) * 0x1000000000000000000013bn);
  return "approval-" + value.toString(16).padStart(32, "0");
}

type OutgoingMessage = {
  client_id: string;
  prompt: string;
  attachments: Attachment[];
  reply_to?: string | undefined;
  agents: string[];
  mentions: string[];
  receipt?: string | undefined;
  draftVersion?: number | undefined;
  uncertain?: boolean | undefined;
  error?: string | undefined;
};
interface Turn {
  id: string;
  owner_id: string;
  message_id?: string;
  purpose?: "message" | "introduction";
  introduction_id?: string;
  can_retry_introduction?: boolean;
  can_continue_missing_session?: boolean;
  introduction_retry_warning?: string | null;
  introduction_retry_reason?: string | null;
  agent_id?: string;
  room_agent_id?: string;
  hop?: number;
  state: string;
  retry?: {
    next_attempt_at: number | null;
    manual_after?: number | null;
    attempt: number;
    max_attempts: number;
    can_cancel: boolean;
    can_retry: boolean;
  };
  prompt: string;
  attachments: Attachment[];
  error: string;
  /** Identity of the error message, for the action that answers it. */
  error_key?: string | null;
  error_reset_at?: number;
  usage: import("./TurnActivity").TokenUsage | null;
  decisions: Record<string, Decision>;
  created_at?: number;
  updated_at?: number;
}
interface BoundHost {
  id: string;
  name: string;
}
interface ChatMessage {
  id: string;
  /** "notice" lines come from the platform itself, e.g. a host switch. */
  /** "relay" is one room Agent writing to others. */
  role: "user" | "assistant" | "notice" | "relay";
  /** Who wrote it: a workspace member, a shared-channel guest, a room Agent, an outside Agent or the platform. */
  kind?: "member" | "guest" | "agent" | "external_agent" | "notice";
  turn_id: string | null;
  reply_to: string | null;
  agent_id: string;
  sender_name: string;
  owner_id: string;
  prompt: string;
  attachments: Attachment[];
  targets: string[];
  created_at: number;
  version?: number;
  edited_at?: number | null;
  retracted_at?: number | null;
  mentions?: string[];
  saved?: boolean;
  unread?: boolean;
  /** Set when the message belongs to a pipeline/workflow thread. */
  thread_id?: string | null;
}
interface NativeGoal {
  objective: string;
  status: "active" | "paused" | "blocked" | "usage_limited" | "budget_limited" | "complete";
}

interface ConversationData {
  native_goal?: NativeGoal;
  kind: "private" | "group";
  viewer_id: string;
  can_manage: boolean;
  agent_id: string;
  agent_avatar?: AvatarValue;
  /** False when the Agent has no configured model and therefore cannot run. */
  agent_has_model?: boolean;
  members: { id: string; name: string; avatar?: AvatarValue }[];
  shared_members?: { id: string; name: string }[];
  agents: { id: string; name: string; state: string; avatar?: AvatarValue; runtime?: string; model?: string; revision_id?: string; host?: BoundHost | null; room_agent_id?: string; agent_id?: string; added_by?: string; sponsor_name?: string; approval_mode?: string; removing?: boolean; native_goal?: NativeGoal }[];
  messages: ChatMessage[];
  id: string;
  title: string;
  state: string;
  revision_id: string;
  config: { name: string; runtime: string; model: string; cwd: string; appearance?: ChatAppearance; approval_mode?: string; relay_enabled?: boolean };
  /** API execution has no binding; CLI execution binds at its first message. */
  binding: { execution_user: string; canonical_directory: string } | null;
  host?: BoundHost | null;
  turns: Turn[];
  /** Older messages exist before the returned page. */
  has_earlier?: boolean;
  last_read_id?: string;
  version: number;
  owner_id: string;
  members_version: string;
  threads?: RoomThread[];
  action_cards?: {
    id: string;
    state: "pending" | "submitted" | "rejected" | "expired";
    title: string;
    targets: { id: string; name: string }[];
    members: string[];
    result_id: string;
    can_feedback?: boolean;
  }[];
  reminders?: {
    id: string;
    title: string;
    state: "scheduled" | "due" | "cancelled" | "completed";
    due_at: number;
    triggered_at: number;
    version: number;
  }[];
}
/** Pages of finished runs fetched at most, back to the oldest loaded message. */
const RUN_PAGES = 20;
const readRunView = () => {
  const query = new URLSearchParams(location.search);
  const root = query.get("run");
  return root ? { root, node: query.get("node") ?? "" } : undefined;
};
const runUrl = (view: { root: string; node: string } | undefined) => {
  const url = new URL(location.href);
  if (view) {
    url.searchParams.set("run", view.root);
    url.searchParams.set("node", view.node);
  } else {
    url.searchParams.delete("run");
    url.searchParams.delete("node");
  }
  return url;
};
const fetchConversation = (endpoint: string, init?: RequestInit) =>
  api<ConversationData>(endpoint, init).then(row => normalizeRoom(row));
const needsReadingHistory = (room: ConversationData, place?: ReadingPlace) => {
  const oldest = room.messages[0]?.id;
  if (!oldest || !room.has_earlier) return false;
  if (place) return !place.following && beforeMessage(place.messageId, oldest);
  return (room.last_read_id !== undefined || room.messages.some(message => message.unread))
    && beforeMessage(room.last_read_id || "0", oldest);
};
type Event = LiveEvent;
export interface ConversationSnapshot {
  id: string;
  data: ConversationData;
  events: Event[];
  cursor: number;
}
// "waiting": for a fixed host to come back; it can be stopped like a queued turn.
const active = (value: string) =>
  ["queued", "running", "stopping", "waiting"].includes(value);
type ExecutionItem = { name?: string | undefined; state?: string | undefined; result?: unknown };
const NO_ITEMS: ReadonlyMap<string, ExecutionItem> = new Map();
const NO_EVENTS: readonly ActivityEvent[] = [];
/** Consecutive platform notices fold into one line from this many on. */
const QUIET_NOTICES = 3;
/** The run of notices that the entry at `index` belongs to. */
export function noticeRun(entries: { message?: { id: string; role: string } | undefined }[], index: number) {
  const notice = (i: number) => entries[i]?.message?.role === "notice";
  let start = index;
  while (start > 0 && notice(start - 1)) start--;
  let end = index;
  while (notice(end + 1)) end++;
  return { first: entries[start]!.message!.id, length: end - start + 1 };
}
// Keep a room's human messages and concurrent Agent replies in actual arrival
// order. A reply link is metadata, not permission to move a later reply backwards.
export function conversationTimeline(messages: ChatMessage[], turns: Turn[]) {
  const entries: {
    id: string;
    created_at: number;
    message: ChatMessage | undefined;
    turn: Turn | undefined;
  }[] = messages.map((message) => ({
    id: message.id,
    created_at: message.created_at,
    message,
    turn: turns.find((turn) => turn.id === message.turn_id),
  }));
  for (const turn of turns) {
    if (
      !messages.some(
        (message) =>
          message.role === "assistant" && message.turn_id === turn.id,
      )
    ) {
      entries.push({
        id: turn.id,
        created_at:
          messages.find(
            (message) =>
              message.id === turn.message_id || message.turn_id === turn.id,
          )?.created_at ?? 0,
        message: undefined,
        turn,
      });
    }
  }
  return entries.sort(
    (a, b) => a.id.length - b.id.length || a.id.localeCompare(b.id),
  );
}
function useRetrySeconds(deadline: number | null | undefined) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (deadline == null) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const refresh = () => {
      clearTimeout(timer);
      const current = Date.now();
      setNow(current);
      const remaining = deadline - current;
      if (remaining > 0 && !document.hidden) timer = setTimeout(refresh, remaining % 1000 || 1000);
    };
    refresh();
    document.addEventListener("visibilitychange", refresh);
    window.addEventListener("focus", refresh);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", refresh);
      window.removeEventListener("focus", refresh);
    };
  }, [deadline]);
  return deadline == null ? null : Math.max(0, Math.ceil((deadline - now) / 1000));
}

function RetryCountdown({ retry }: { retry: NonNullable<Turn["retry"]> }) {
  const seconds = useRetrySeconds(retry.next_attempt_at);
  const progress = { attempt: retry.attempt, max: retry.max_attempts };
  return <span aria-live="off">
    {seconds == null
      ? commonText("conversations:retryAttempt", progress)
      : commonText("conversations:retryCountdown", { ...progress, seconds })}
  </span>;
}

function ManualRetry({ availableAt, busy, onRetry }: {
  availableAt: number | null | undefined;
  busy: boolean;
  onRetry: () => void;
}) {
  const seconds = useRetrySeconds(availableAt) ?? 0;
  return <>
    <Button type="button" variant="outline" size="sm" className="min-h-11" disabled={busy || seconds > 0}
      onClick={onRetry}>{t("retryNow")}</Button>
    {seconds > 0 && <span aria-live="off" className="self-center text-xs text-muted-foreground">
      {commonText("conversations:retryAvailableIn", { seconds })}
    </span>}
  </>;
}

function CopyMessage({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);
  return (
    <Button
      type="button"
      size="icon"
      variant="ghost"
      className="size-7"
      aria-label={t(copied ? "copiedMessage" : "copyMessage")}
      title={t(copied ? "copiedMessage" : "copyMessage")}
      onClick={async () => {
        try {
          await navigator.clipboard.writeText(text);
          setCopied(true);
          clearTimeout(timer.current);
          timer.current = setTimeout(() => setCopied(false), 1800);
        } catch {
          setCopied(false);
          toast.error(commonText("common.copyFailed"));
        }
      }}
    >
      {copied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
    </Button>
  );
}
export function Conversation({
  workspace,
  id,
  account,
  permissions,
  headerActions,
  initialDraft,
  draftSync,
  draftNotice,
  onDraftChange,
  onDeleted,
  onOpenConversation,
  onPendingChange,
  onRead,
  initialSnapshot,
  onSnapshotChange,
  navigationAction,
  appActions,
}: {
  workspace: string;
  id: string;
  account?: string | undefined;
  permissions: Set<string>;
  headerActions?: ReactNode;
  initialDraft?: ConversationDraft | undefined;
  draftSync?: ReturnType<typeof useConversationDraft> | undefined;
  draftNotice?: ReactNode;
  onDraftChange?: (draft: ConversationDraft) => void;
  onDeleted?: () => void;
  onOpenConversation?: (id: string) => void;
  onPendingChange?: (id: string, count: number) => void;
  onRead?: () => void;
  initialSnapshot?: ConversationSnapshot | undefined;
  onSnapshotChange?: (snapshot: ConversationSnapshot | undefined) => void;
  navigationAction?: ReactNode;
  appActions?: ReactNode;
}) {
  useCommonTranslation();
  const timezone = useWorkspaceTimezone();
  const endpoint = `${base(workspace, "conversations")}/${encodeURIComponent(id)}`;
  const serverQueue = useConversationQueue(endpoint);
  const restored = initialSnapshot?.id === id ? initialSnapshot : undefined;
  const [data, setRawData] = useState<ConversationData | undefined>(restored?.data);
  // Older pages the reader loaded; every refresh of the newest page keeps them.
  const earlier = useRef<EarlierPages<ChatMessage, Turn> | undefined>(undefined);
  const earlierFor = useRef(endpoint);
  if (earlierFor.current !== endpoint) {
    earlierFor.current = endpoint;
    earlier.current = undefined;
  }
  const setData = (next: SetStateAction<ConversationData | undefined>) =>
    setRawData((previous) => {
      const value = typeof next === "function" ? next(previous) : next;
      if (!value) return value;
      const prior = previous?.id === value.id ? previous : undefined;
      const last = prior?.messages.at(-1)?.id;
      const first = value.messages[0]?.id;
      if (last && first && value.has_earlier && beforeMessage(last, first)) {
        // The live refresh fills this gap before replacing the displayed page.
        return prior;
      }
      return withEarlier(value, earlier.current, prior);
    });
  const [loadingEarlier, setLoadingEarlier] = useState(false);
  // Runs of platform notices fold into one quiet line until opened.
  const [openNotices, setOpenNotices] = useState<ReadonlySet<string>>(new Set());
  const earlierRequest = useRef<AbortController>(undefined);
  const autoEarlier = useRef<string>(undefined);
  const displayed = useRef(data);
  useLayoutEffect(() => {
    displayed.current = data;
  }, [data]);
  useLayoutEffect(() => {
    return () => {
      earlierRequest.current?.abort();
      earlierRequest.current = undefined;
      autoEarlier.current = undefined;
    };
  }, [endpoint]);
  // Invalidate reads started before a decision write completed.
  const decisionRevision = useRef(0);
  const [events, setEvents] = useState<Event[]>(restored?.events ?? []);
  const [localDraft, setLocalDraft] = useState(initialDraft ?? emptyDraft);
  const composer = draftSync?.body ?? localDraft;
  const composerRef = useRef(composer);
  composerRef.current = composer;
  const { prompt: draft, attachments, targets = [], mentions = [], reply_to: thread = "" } = composer;
  function changeComposer(update: (previous: ConversationDraft) => ConversationDraft) {
    const next = update(draftSync?.body ?? composerRef.current);
    composerRef.current = next;
    if (draftSync) draftSync.edit(next);
    else {
      setLocalDraft(next);
      onDraftChange?.(next);
    }
  }
  const setDraft = (prompt: string) => changeComposer(value => ({ ...value, prompt }));
  const setTargets = (update: (ids: string[]) => string[]) =>
    changeComposer(value => ({ ...value, targets: update(value.targets ?? []) }));
  const setMentions = (update: (ids: string[]) => string[]) =>
    changeComposer(value => ({ ...value, mentions: update(value.mentions ?? []) }));
  const setThread = (reply_to: string) => changeComposer(value => ({ ...value, reply_to }));
  const [worktrees, setWorktrees] = useState<Tree[]>([]);
  const [treesReady, setTreesReady] = useState(false);
  const [treeReload, reloadTrees] = useState(0);
  const [detaching, setDetaching] = useState("");
  // A room with no remaining Agents may still have historical worktrees.
  const mayHaveTrees = data?.kind === "private" ? data.config.runtime !== "api"
    : !data?.agents?.length || data.agents.some(agent => agent.runtime !== "api" || agent.removing);
  const blockedTargets = (ids: string[]) => (detaching !== "" && ids.includes(detaching)) ||
    data?.agents?.some(agent => agent.removing && ids.includes(agent.id)) ||
    (mayHaveTrees && worktreeBlocksRun(worktrees, data?.kind === "private" ? ["0"] : ids));
  const memberTree = (id:string) => mayHaveTrees ? worktrees.find(row =>
    row.current && row.chat_agent_id === (data?.kind === "private" ? "0" : id)) : undefined;
  const treeDetails = (id:string, removing = false) => {
    const tree = memberTree(id);
    const status = tree && treeStatus(tree);
    const settled = !tree?.operation || ["succeeded","failed"].includes(tree.operation.state);
    return {
      removing: removing || tree?.removing === true,
      worktreeStatus: tree ? status ?? "failed" : undefined,
      removalTarget: tree?.removing && tree.id && treesReady && status && settled && Number.isSafeInteger(tree.version) && tree.version > 0
        ? {id:tree.id,version:tree.version} : undefined,
    };
  };
  const [activity, setActivity] = useState("allMessages");
  const [messageAction, setMessageAction] = useState<{
    message: ChatMessage;
    action: "edit" | "retract";
  }>();
  const [editDraft, setEditDraft] = useState("");
  const [actionError, setActionError] = useState("");
  const [memberPicker, setMemberPicker] = useState(false);
  const [memberOptions, setMemberOptions] = useState<
    { id: string; name: string }[]
  >([]);
  const [agentOptions, setAgentOptions] = useState<
    { id: string; name: string }[]
  >([]);
  const [memberIds, setMemberIds] = useState<string[]>([]);
  const [agentIds, setAgentIds] = useState<string[]>([]);
  const [openThread, setOpenThread] = useState("");
  const [threadViewport, setThreadViewport] = useState<HTMLDivElement | null>(null);
  // Phones show a message's actions after a long press, like messaging apps.
  const [pressed, setPressed] = useState("");
  const pressTimer = useRef<ReturnType<typeof setTimeout>>(undefined);
  useEffect(() => {
    if (!pressed) return;
    const dismiss = (event: PointerEvent) => {
      if (!(event.target as Element | null)?.closest?.(`[data-message-id="${pressed}"]`)) setPressed("");
    };
    document.addEventListener("pointerdown", dismiss);
    return () => document.removeEventListener("pointerdown", dismiss);
  }, [pressed]);
  const [membersVersion, setMembersVersion] = useState("");
  const [memberSearch, setMemberSearch] = useState("");
  const [deleting, setDeleting] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleteError, setDeleteError] = useState("");
  const [infoOpen, setInfoOpen] = useState(false);
  const [selectedMember, setSelectedMember] = useState("");
  const [searchOpen, setSearchOpen] = useState(false);
  const [moreOpen, setMoreOpen] = useState(false);
  const searchInput = useRef<HTMLInputElement>(null);
  const [destination, setDestination] = useState<SearchHit>();
  useEffect(() => {
    setSearchOpen(false);
    setDestination(undefined);
    setLoadingEarlier(false);
  }, [endpoint]);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [outgoing, setOutgoing] = useState<OutgoingMessage[]>([]);
  const sending = useRef(false);
  useEffect(() => {
    if (!data) return;
    setOutgoing(previous => {
      const remaining = previous.filter(message => !message.receipt || !data.messages.some(
        item => item.id === message.receipt || (item.role === "user" && item.turn_id === message.receipt),
      ));
      return remaining.length === previous.length ? previous : remaining;
    });
  }, [data, outgoing]);
  const cursor = useRef(restored?.cursor ?? 0);
  const eventSequence = events.at(-1)?.sequence ?? 0;
  // The last conversation snapshot applied, so an unchanged poll renders nothing.
  const applied = useRef("");
  useEffect(() => {
    // The network cursor can be ahead while text waits for its render batch.
    onSnapshotChange?.(data ? { id, data, events, cursor: eventSequence } : undefined);
  }, [id, data, events, eventSequence, onSnapshotChange]);
  // A private message typed while a reply runs is sent once that reply finishes.
  const [queue, setQueue] = useState<{ after: string; state: "waiting" | "paused" }>();
  const queueSent = useRef("");
  // Execution items per turn, built once per event change instead of per row.
  // Files each turn delivered on its reply, for the member activity summary.
  const turnFiles = useMemo(() => {
    const counts = new Map<string, number>();
    for (const message of data?.messages ?? []) {
      if (message.role === "assistant" && message.turn_id && message.attachments?.length)
        counts.set(message.turn_id, message.attachments.length);
    }
    return counts;
  }, [data?.messages]);
  const turnItems = useMemo(() => {
    const index = new Map<string, Map<string, ExecutionItem>>();
    for (const { turn_id, event } of events) {
      const key =
        event.type === "tool" ? event.item_id : event.type === "platform_result" ? event.request_id : undefined;
      if (!key) continue;
      let items = index.get(turn_id);
      if (!items) index.set(turn_id, (items = new Map()));
      items.set(
        key,
        event.type === "tool"
          ? { name: event.name, state: event.state }
          : { name: t("platformResult"), result: event.result },
      );
    }
    return index;
  }, [events]);
  // Raw execution events per turn, for the readable timeline.
  const turnEvents = useMemo(() => {
    const index = new Map<string, ActivityEvent[]>();
    for (const { turn_id, event } of events) {
      if (!["tool", "platform_result", "approval"].includes(event.type)) continue;
      let list = index.get(turn_id);
      if (!list) index.set(turn_id, (list = []));
      list.push(event);
    }
    return index;
  }, [events]);
  // Every event per turn, for the live step timeline of a running reply.
  const turnLive = useMemo(() => {
    const index = new Map<string, LiveEvent[]>();
    for (const item of events) {
      let list = index.get(item.turn_id);
      if (!list) index.set(item.turn_id, (list = []));
      list.push(item as LiveEvent);
    }
    return index;
  }, [events]);
  // Count actionable requests, matching the conversation list API.
  const attention = useMemo(() => {
    const turns = new Set<string>();
    let count = (data?.action_cards?.filter(card => card.state === "pending").length ?? 0)
      + (data?.reminders?.filter(reminder => reminder.state === "due").length ?? 0);
    for (const turn of data?.turns ?? []) {
      for (const decision of Object.values(turn.decisions)) {
        if (!awaitingDecision(turn, decision)) continue;
        turns.add(turn.id);
        count++;
      }
    }
    return { turns, count };
  }, [data?.turns, data?.action_cards, data?.reminders]);
  useEffect(() => {
    if (data) onPendingChange?.(id, attention.count);
  }, [id, data, attention.count, onPendingChange]);
  const viewer = account ?? data?.viewer_id;
  const scope = useMemo<ReadingScope | undefined>(() => viewer ? [viewer, workspace, id] : undefined,
    [viewer, workspace, id]);
  const place = useMemo(() => scope && readPlace(scope), [scope]);
  const [openingComplete, setOpeningComplete] = useState(false);
  const ready = !!data && (openingComplete || !needsReadingHistory(data, place));
  const unread = data?.messages.find(message => message.unread && !message.thread_id)?.id;
  const mainFeed = activity === "allMessages";
  const last = data?.messages.at(-1);
  const reading = useReadingPlace(scope, place, unread, ready, mainFeed,
    `${last?.id ?? ""}/${last?.prompt.length ?? 0}/${eventSequence}/${data?.turns.length ?? 0}/${outgoing.length}`);
  const { scroll, follow, following } = reading;
  const stopExecutionFollow = reading.pause;
  const executionCache = useMemo(() => createExecutionViewCache(), [endpoint, data?.viewer_id]);
  const completeTurns = useMemo(() => new Set<string>(), [executionCache]);
  const executionOpen = useExecutionOpen(data ? executionOpenKey(data.viewer_id, endpoint) : undefined);
  const runScroll = useMemo(() => new Map<string, number>(), [executionCache]);
  const readPending = useRef<string>(undefined);
  const lastMessage = data?.messages.at(-1)?.id;
  const executing = !!data?.turns.some((turn) => active(turn.state));
  useEffect(() => {
    if (!ready || !data?.messages || (!openThread && (!mainFeed || infoOpen))) return;
    const unread = new Set(data.messages.filter(message =>
      message.unread && (openThread ? message.thread_id === openThread : !message.thread_id)
    ).map(message => message.id));
    if (!unread.size) return;
    let frame = 0;
    let panel: HTMLElement | null | undefined;
    const mark = () => {
      frame = 0;
      if (!panel || panel.closest('[aria-hidden="true"], [inert]') || document.visibilityState !== "visible" || !document.hasFocus()) return;
      const newest = readMark(visibleMessages(panel, unread),
        openThread ? data.messages.filter(message => message.unread && message.thread_id !== openThread).map(message => message.id) : []);
      if (!newest || readPending.current && !beforeMessage(readPending.current, newest)) return;
      readPending.current = newest;
      void api(endpoint + "/read", {
        method: "POST", body: JSON.stringify({ message_id: newest }),
      }).then(() => {
        for (const id of unread) if (!beforeMessage(newest, id)) unread.delete(id);
        setData(previous => previous ? { ...previous, messages: previous.messages.map(message =>
          message.unread && !beforeMessage(newest, message.id) ? { ...message, unread: false } : message,
        ) } : previous);
        onRead?.();
      }).catch(() => {}).finally(() => {
        if (readPending.current === newest) readPending.current = undefined;
      });
    };
    const schedule = () => { if (!frame) frame = requestAnimationFrame(mark); };
    panel = openThread ? threadViewport : scroll.current;
    const observer = panel && typeof IntersectionObserver !== "undefined"
      ? new IntersectionObserver(schedule, { root: panel }) : undefined;
    panel?.querySelectorAll("[data-message-id]").forEach(node => observer?.observe(node));
    panel?.addEventListener("scroll", schedule, { passive: true });
    window.addEventListener("focus", schedule);
    window.addEventListener("resize", schedule);
    document.addEventListener("visibilitychange", schedule);
    schedule();
    return () => {
      observer?.disconnect();
      cancelAnimationFrame(frame);
      panel?.removeEventListener("scroll", schedule);
      window.removeEventListener("focus", schedule);
      window.removeEventListener("resize", schedule);
      document.removeEventListener("visibilitychange", schedule);
    };
  }, [data?.messages, endpoint, infoOpen, mainFeed, onRead, openThread, ready, scroll, threadViewport]);
  type HistoryPage = { messages: ChatMessage[]; turns: Turn[]; has_earlier: boolean };
  const fetchEarlier = async (room: ConversationData, before: string, signal: AbortSignal) => {
    const page = await api<HistoryPage>(endpoint + "/earlier?before=" + encodeURIComponent(before), { signal });
    const agents = room.agents.map((agent) => agent.room_agent_id && agent.agent_id
      ? { ...agent, id: agent.agent_id } : agent);
    const normalized = normalizeRoom({ ...room, agents, ...page });
    return { ...page, messages: normalized.messages, turns: normalized.turns };
  };
  const stepOutputSelection = useStepOutputSelection();
  const liveFeed = useLive(endpoint, {
    outputQuery: stepOutputSelection.query,
    cursor,
    watching: () => follow.current,
    onDraft: draftSync && (version => { void draftSync.refresh(version); }),
    load: async (signal) => {
      const revision = decisionRevision.current;
      const row = await fetchConversation(endpoint, { signal });
      if (signal.aborted) return;
      const storedPlace = scope ? place : readPlace([row.viewer_id, workspace, id]);
      if (row.kind === "private" && row.owner_id === row.viewer_id && permissions.has("conversations.run")) {
        void serverQueue.read(signal).catch(() => {});
      }
      const snapshot = JSON.stringify(row);
      if (revision !== decisionRevision.current || snapshot === applied.current) return;
      // A byte-limited refresh can move wholly past the last displayed page.
      // Fill that gap before using the older page's cursor again.
      const previous = displayed.current;
      const last = previous?.id === row.id ? previous.messages.at(-1)?.id : undefined;
      const before = row.messages[0]?.id;
      let bridge: EarlierPages<ChatMessage, Turn> | undefined;
      if (!openingComplete && before && needsReadingHistory(row, storedPlace)) {
        const target = storedPlace?.messageId ?? row.last_read_id ?? "0";
        try {
          const result = await readEarlier(before, signal,
            (cursor, signal) => fetchEarlier(row, cursor, signal),
            oldest => beforeMessage(target, oldest),
          );
          if (!result || signal.aborted) return;
          earlier.current = result.pages;
        } catch (cause) {
          if (signal.aborted) return;
          if (cause instanceof ApiError && [401, 403, 404].includes(cause.status)) throw cause;
          // The newest page still gives a usable place if older history fails.
          toast.error(errorText(cause));
        }
      }
      if (last && before && beforeMessage(last, before) && row.has_earlier) {
        const result = await readEarlier(before, signal,
          (cursor, signal) => fetchEarlier(row, cursor, signal),
          oldest => beforeMessage(last, oldest),
        );
        if (!result || result.stalled) return;
        bridge = result.pages;
      }
      if (revision !== decisionRevision.current) return;
      applied.current = snapshot;
      const contiguous = withEarlier(row, bridge);
      setRawData((current) => withEarlier(contiguous, earlier.current, current?.id === row.id ? current : undefined));
      setOpeningComplete(true);
    },
    onEvents: (fresh) => setEvents((old) => [...old, ...fresh]),
    onReset: () => {
      executionCache.clear();
      completeTurns.clear();
      setEvents([]);
    },
    onLost: status => {
      draftSync?.revoke();
      if (status === 404 && viewer) forgetPlaces(([a, w, c]) => a === viewer && w === workspace && c === id);
      earlierRequest.current?.abort();
      earlierRequest.current = undefined;
      autoEarlier.current = undefined;
      displayed.current = undefined;
      setLoadingEarlier(false);
      setDestination(undefined);
      setSearchOpen(false);
      earlier.current = undefined;
      executionCache.clear();
      completeTurns.clear();
      setData(undefined);
      setEvents([]);
      cursor.current = 0;
      applied.current = "";
    },
  });
  const connection = liveFeed.connection;
  // Finished trees come from /runs; live ones replace them by root.
  const [listed, setListed] = useState<RunNode[]>([]);
  const liveRoots = useMemo(
    () => [...new Set(liveFeed.nodes.map((node) => node.root_message_id))].sort().join(","),
    [liveFeed.nodes],
  );
  // Pages of finished runs reach back to the oldest message on the page.
  const oldest = useMemo(() => {
    const ids = (data?.messages ?? []).map((message) => BigInt(message.id));
    return ids.length ? ids.reduce((a, b) => (b < a ? b : a)).toString() : "";
  }, [data?.messages]);
  useEffect(() => {
    const controller = new AbortController();
    void (async () => {
      const all: RunNode[] = [];
      let url = `${endpoint}/runs`;
      for (let page = 0; page < RUN_PAGES; page++) {
        const result = await api<{ items?: unknown; next?: string | null; has_more?: boolean }>(url, { signal: controller.signal });
        if (controller.signal.aborted) return;
        const items = Array.isArray(result?.items) ? (result.items as RunNode[]) : [];
        all.push(...items);
        const last = items.reduce<bigint | undefined>((low, node) => {
          const id = BigInt(node.root_message_id);
          return low === undefined || id < low ? id : low;
        }, undefined);
        if (!result?.has_more || !result.next || !oldest || last === undefined || last <= BigInt(oldest)) break;
        url = `${endpoint}/runs?before=${encodeURIComponent(result.next)}`;
      }
      setListed(all);
    })().catch(() => {});
    return () => controller.abort();
  }, [endpoint, liveRoots, oldest]);
  const liveNodes = useMemo(
    () => (data ? withApprovers(liveFeed.nodes, data.turns, data.members ?? [], data.viewer_id) : liveFeed.nodes),
    [liveFeed.nodes, data],
  );
  const indexes = useMemo(() => {
    const nodes = new Map<string, RunNode[]>();
    for (const node of [...listed, ...liveNodes]) {
      let list = nodes.get(node.turn_id);
      if (!list) nodes.set(node.turn_id, list = []);
      list.push(node);
    }
    return new Map((data?.turns ?? []).map(turn => {
      const items = turnLive.get(turn.id) ?? [];
      const has_more = turnHasMoreEvents(turn, items, events[0], liveFeed.historyPending, completeTurns.has(turn.id));
      return [turn.id, executionCache.index({ turn, events: items, has_more, nodes: nodes.get(turn.id) ?? [] })];
    }));
  }, [completeTurns, data?.turns, events, executionCache, listed, liveFeed.historyPending, liveNodes, turnLive]);
  useEffect(() => {
    if (liveFeed.historyPending) return;
    for (const turn of data?.turns ?? []) {
      if (turnLive.get(turn.id)?.length && !active(turn.state) && turn.state !== "held" && !indexes.get(turn.id)?.partial) {
        completeTurns.add(turn.id);
      }
    }
  }, [completeTurns, data?.turns, indexes, liveFeed.historyPending, turnLive]);
  const knownNodes = useMemo(() => {
    const server = new Map([...listed, ...liveNodes].map(node => [node.id, node]));
    const nodes = new Map(server);
    for (const turn of data?.turns ?? []) {
      const index = indexes.get(turn.id);
      if (!index || !turnLive.get(turn.id)?.length) continue;
      const serverRoot = nodes.get(index.root);
      const root = serverRoot ? { ...serverRoot, state: turn.state } : {
        id: index.root, kind: "turn" as const, parent: null, turn_id: turn.id,
        root_message_id: data?.kind === "private" ? turn.id : turn.message_id ?? turn.id,
        agent_name: data?.agents.find(agent => agent.id === turn.agent_id)?.name ?? data?.config.name ?? "",
        state: turn.state, current: null, waiting: null,
        steps: index.nodes.get(index.root)?.steps.length ?? 0, steer: false,
        started_at: turn.created_at ?? 0, updated_at: turn.updated_at ?? turn.created_at ?? 0,
      };
      nodes.set(root.id, root);
      if (!index.partial) {
        for (const [id, child] of nodes) if (child.kind === "subagent" && child.turn_id === turn.id) nodes.delete(id);
      }
      for (const child of executionRunNodes(index, root, server)) nodes.set(child.id, child);
    }
    return nodes;
  }, [data?.agents, data?.config.name, data?.kind, data?.turns, indexes, listed, liveNodes, turnLive]);
  const forest = useMemo(() => {
    return buildForest([...knownNodes.values()]);
  }, [knownNodes]);
  const background = useMemo(() => [...indexes.values()].flatMap(backgroundItems), [indexes]);
  // The open run thread lives in the address (?run=<root>&node=<node>), so
  // reload, share and the phone's back button all work.
  const [runView, setRunView] = useState(readRunView);
  const [runTarget, setRunTarget] = useState<ExecutionTarget>();
  const runAnchor = useRef<{ focus: HTMLElement | null }>(undefined);
  useEffect(() => {
    const sync = () => {
      setRunTarget(undefined);
      setRunView(readRunView());
    };
    window.addEventListener("popstate", sync);
    return () => window.removeEventListener("popstate", sync);
  }, []);
  useLayoutEffect(() => {
    if (runView) {
      runAnchor.current ??= { focus: null };
      return;
    }
    const anchor = runAnchor.current;
    if (!anchor) return;
    runAnchor.current = undefined;
    const focused = document.activeElement;
    if (focused && focused !== document.body && focused !== document.documentElement) return;
    const opener = anchor.focus;
    if (opener?.isConnected && opener !== document.body && opener !== document.documentElement) {
      opener.focus({ preventScroll: true });
      if (document.activeElement === opener) return;
    }
    scroll.current?.focus({ preventScroll: true });
  }, [runView]);
  const openRun = (nodeId: string, step?: string) => {
    const node = knownNodes.get(nodeId);
    if (!node) return;
    const view = { root: node.root_message_id, node: nodeId };
    if (runView) history.replaceState(history.state, "", runUrl(view));
    else {
      runAnchor.current = {
        focus: document.activeElement instanceof HTMLElement ? document.activeElement : null,
      };
      stopExecutionFollow();
      history.pushState({ ...(history.state ?? {}), ferryRun: true }, "", runUrl(view));
    }
    setRunTarget(step ? { node: nodeId, step } : undefined);
    setRunView(view);
  };
  const selectRunNode = (nodeId: string) => {
    if (!runView) return;
    const view = { root: runView.root, node: nodeId };
    history.replaceState(history.state, "", runUrl(view));
    setRunTarget(undefined);
    setRunView(view);
  };
  const closeRun = () => {
    if ((history.state as { ferryRun?: boolean } | null)?.ferryRun) history.back();
    else history.replaceState(history.state, "", runUrl(undefined));
    setRunTarget(undefined);
    setRunView(undefined);
  };
  useEffect(() => {
    applied.current = "";
  }, [endpoint]);
  const loadHistory = async (hit?: SearchHit) => {
    const room = displayed.current;
    if (!room || earlierFor.current !== endpoint || (!hit && earlierRequest.current)) return;
    if (earlierRequest.current) {
      earlierRequest.current.abort();
      autoEarlier.current = undefined;
    }
    const request = new AbortController();
    earlierRequest.current = request;
    setLoadingEarlier(true);
    setDestination(undefined);
    if (hit) setSearchOpen(false);
    try {
      const before = room.messages[0]?.id;
      if (before && room.has_earlier && (!hit || beforeMessage(hit.id, before))) {
        autoEarlier.current = before;
        const result = await readEarlier(before, request.signal,
          (cursor, signal) => fetchEarlier(room, cursor, signal),
          oldest => !!hit && beforeMessage(hit.id, oldest),
        );
        if (!result || request.signal.aborted) return;
        if (result.stalled) autoEarlier.current = result.stalled;
        const fetched = result.pages;
        if (fetched) {
          earlier.current = addEarlier(earlier.current, {
            messages: fetched.messages, turns: fetched.turns, has_earlier: fetched.hasEarlier,
          });
          setData(old => old && { ...old });
        }
      }
      if (!hit) return;
      const history = withEarlier(displayed.current ?? room, earlier.current);
      const message = history.messages.find(m => m.id === hit.id);
      if (!message || message.retracted_at) {
        toast.error(t("searchUnavailable"));
        return;
      }
      reading.pause();
      setActivity("allMessages");
      if (hit.thread_id) setOpenThread(hit.thread_id);
      else if (message.role === "notice") {
        const entries = conversationTimeline(history.messages.filter(m => !m.thread_id), history.turns);
        const run = noticeRun(entries, entries.findIndex(entry => entry.message?.id === hit.id));
        setOpenNotices(old => new Set(old).add(run.first));
      }
      setDestination(hit);
    } catch (error) {
      if (!request.signal.aborted) toast.error(errorText(error));
    } finally {
      if (earlierRequest.current === request) {
        earlierRequest.current = undefined;
        setLoadingEarlier(false);
      }
    }
  };
  useEffect(() => {
    const node = scroll.current;
    const cursor = data?.messages[0]?.id;
    if (!ready || !node || activity !== "allMessages" || thread || destination ||
        !cursor || !data?.has_earlier || loadingEarlier || autoEarlier.current === cursor) return;
    const fill = () => {
      if (autoEarlier.current !== cursor && node.clientHeight > 0 && node.scrollHeight <= node.clientHeight) {
        void loadHistory();
      }
    };
    fill();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(fill);
    observer.observe(node);
    return () => observer.disconnect();
  }, [endpoint, data, activity, thread, destination, loadingEarlier, ready]);

  const [inboxTarget, clearInboxTarget] = useQueryValue("inbox", "");
  const inboxPage = useRef("");
  useEffect(() => {
    if (!inboxTarget) { inboxPage.current = ""; return; }
    if (!data || !scroll.current || loadingEarlier) return;
    if (activity !== "allMessages" || searchOpen || openThread || runView) {
      setActivity("allMessages");
      setSearchOpen(false);
      setOpenThread("");
      setRunView(undefined);
      return;
    }
    // Request IDs are opaque and only unique within a turn. Never interpolate
    // them into selectors. Keep the target while earlier history is loaded.
    const nodes = scroll.current.querySelectorAll<HTMLElement>("[data-inbox-target], [data-pending-decision], [data-ended-decision], [data-user-question]");
    const target = [...nodes].find(node => {
      if (node.dataset.inboxTarget) return node.dataset.inboxTarget === inboxTarget;
      const turn = node.closest<HTMLElement>("[data-turn-id]")?.dataset.turnId;
      const request = node.dataset.pendingDecision ?? node.dataset.endedDecision ?? node.dataset.userQuestion;
      return inboxTarget === `turn:${turn}:${request}`;
    });
    if (!target) {
      if (restored && !applied.current) return;
      // Only finished turns may fall outside the latest page. Never issue the
      // same history read twice if a page fails or doesn't move the cursor.
      const turn = /^turn:(\d+):/.exec(inboxTarget)?.[1];
      const before = data.messages[0]?.id;
      const page = `${inboxTarget}/${before}`;
      if (turn && before && data.has_earlier && !data.turns.some(row => row.id === turn) && inboxPage.current !== page) {
        inboxPage.current = page;
        void loadHistory();
      } else {
        clearInboxTarget("");
      }
      return;
    }
    reading.pause();
    target.tabIndex = -1;
    target.focus({ preventScroll: true });
    target.scrollIntoView?.({ block: "center" });
    reading.recordPosition();
    clearInboxTarget("");
  }, [inboxTarget, clearInboxTarget, data, activity, searchOpen, openThread, runView, loadingEarlier]);

  useEffect(() => {
    if (!destination || !data) return;
    const { id, thread_id } = destination;
    const frame = requestAnimationFrame(() => {
      const node = thread_id
        ? document.querySelectorAll<HTMLElement>("[data-thread-panel] article")[
            data.messages.filter(m => m.thread_id === thread_id).findIndex(m => m.id === id)
          ]
        : scroll.current?.querySelector<HTMLElement>(`[data-message-id="${id}"]`);
      setDestination(undefined);
      if (!node) {
        toast.error(t("searchUnavailable"));
        return;
      }
      node.scrollIntoView?.({ block: "center" });
      if (!thread_id) reading.recordPosition();
      node.tabIndex = -1;
      node.focus({ preventScroll: true });
      node.animate?.([{ boxShadow: "inset 0 0 0 3px var(--primary)" }, { boxShadow: "inset 0 0 0 3px transparent" }], 1800);
    });
    return () => cancelAnimationFrame(frame);
  }, [destination, data]);
  const current = data?.turns.find(
    (turn) => active(turn.state) && turn.owner_id === data.viewer_id,
  );
  const steerTurn = data?.kind === "group"
    ? data.turns.find(turn => targets.length === 1 && turn.state === "running" &&
      turn.owner_id === data.viewer_id && turn.agent_id === targets[0])
    : current;
  const steerSupported = steerTurn?.state === "running" &&
    liveNodes.some(node => node.turn_id === steerTurn.id && node.steer);
  const canSteerDraft = !attachments.length && !thread && !mentions.length && steerSupported;
  const queueOwner = data?.kind === "private" && data.owner_id === data.viewer_id &&
    permissions.has("conversations.run");
  const queueView = queueOwner ? serverQueue.view : undefined;
  const localQueue = queueView?.enabled === false ? queue : undefined;
  useEffect(() => {
    if (queueView?.enabled) setQueue(undefined);
  }, [queueView?.enabled]);
  const serverEnabled = queueView?.enabled === true;
  const head = queueView?.items[0];
  const headSteerReason = head && queueSteerBlock(head, !!steerSupported);
  const queueWait = queueView?.reason === "conversations.queueWorktreeBusy" ||
    queueView?.reason === "conversations.queueWorktreeUnavailable";
  const cannotBypassQueue = !!head && (head.editing || queueWait ||
    queueView!.items.some(item => item.state === "steering"));
  const recoverable = data?.kind === "private" && data.state === "interrupted" &&
    data.owner_id === data.viewer_id && permissions.has("conversations.update");
  const runnable = permissions.has("conversations.run") &&
    (data?.state === "active" || recoverable);
  useEffect(() => {
    if (!localQueue || localQueue.state !== "waiting" || !data || busy) return;
    const queue = localQueue;
    if (data.turns.some((turn) => active(turn.state) && turn.owner_id === data.viewer_id)) return;
    const after = data.turns.find((turn) => turn.id === queue.after);
    if ((after && after.state !== "completed") || blockedTargets(targets)) {
      setQueue({ ...queue, state: "paused" });
      return;
    }
    if (queueSent.current === queue.after) return;
    queueSent.current = queue.after;
    setQueue(undefined);
    if (draft.trim() || attachments.length) void send();
    // send reads the latest draft and data of this render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [localQueue, data, busy, worktrees, targets, detaching]);
  const lastTurn = data?.turns.at(-1);
  const introductionRetryClients = useRef(new Map<string, string>());
  const canContinueMissingSession = recoverable && runnable &&
    lastTurn?.state === "failed" && lastTurn.owner_id === data?.viewer_id &&
    lastTurn.can_continue_missing_session === true;
  const retryable = lastTurn && ["failed", "interrupted", "timed_out", "cancelled"].includes(lastTurn.state);
  function updateDecision(turnId: string, request: string, patch: Partial<Decision>) {
    setData(previous => previous ? { ...previous, turns: previous.turns.map(turn => turn.id === turnId ? {
      ...turn, decisions: { ...turn.decisions, [request]: { ...turn.decisions[request]!, ...patch } },
    } : turn) } : previous);
  }
  async function act(path: string, body: unknown = {}, committed?: () => void, method = "POST") {
    setError("");
    setBusy(true);
    let accepted = false;
    try {
      await api(endpoint + path, {
        method,
        body: JSON.stringify(body),
      });
      accepted = true;
      const revision = ++decisionRevision.current;
      committed?.();
      const latest = await fetchConversation(endpoint);
      if (revision === decisionRevision.current) setData(latest);
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setBusy(false);
    }
    return accepted;
  }
  /** Words typed beside an approval reach the agent before the decision does, so that a
   * refusal is never left unexplained. A repeated attempt does not send them twice. */
  async function instruct(turn: Turn, request: string, text: string) {
    const client_id = approvalInstructionClient(turn.id, request, text);
    const signal = sessionGeneration();
    // A reload may change the available delivery route. Check the common
    // receipt before sending the same words through a different route.
    const prior = await api<{ client_id: string; id: string | null }>(
      endpoint + "/send-receipts/" + encodeURIComponent(client_id),
      { signal: AbortSignal.any([signal, AbortSignal.timeout(2500)]) },
    ).catch(cause => {
      if (cause instanceof ApiError && cause.status === 404) return undefined;
      throw cause;
    });
    if (prior?.client_id === client_id && prior.id) return;
    const post = (path: string, body: unknown) => api(endpoint + path, { method: "POST", signal, body: JSON.stringify(body) });
    if (turn.owner_id === data?.viewer_id && liveNodes.some(node => node.turn_id === turn.id && node.steer)) {
      try {
        await withDraftCompatibility(true, legacy => post(`/turns/${turn.id}/steers`, legacy ? { text } : { text, client_id }));
        return;
      } catch (cause) {
        // Only a confirmed rejection permits another way for the same words.
        if (!(cause instanceof ApiError && cause.status === 409)) throw cause;
      }
    }
    if (data?.kind === "group") {
      await post("/messages", { client_id, prompt: text, attachments: [], agents: turn.agent_id ? [turn.agent_id] : [], mentions: [] });
    } else if (serverEnabled) {
      await serverQueue.write("", "POST", { client_id, prompt: text, attachments: [] }, signal);
      toast.info(t("steerQueuedState"));
    } else {
      // Without a queue on the server the text waits in the composer for this reply to end.
      return () => {
        changeComposer(typed => returnDraft({ prompt: text, attachments: [] }, typed));
        setQueue({ after: turn.id, state: "waiting" });
      };
    }
  }
  async function decide(turn: Turn, request: string, allow: boolean, instruction?: string) {
    let queueLocally: (() => void) | undefined;
    if (instruction) {
      setError("");
      setBusy(true);
      try { queueLocally = await instruct(turn, request, instruction); }
      catch (cause) { setError(errorText(cause)); return false; }
      finally { setBusy(false); }
    }
    return act(`/turns/${turn.id}/decisions`, { request_id: request, allow },
      () => {
        queueLocally?.();
        updateDecision(turn.id, request, { decision: allow });
      });
  }
  function stopTurn(id: string) {
    void act(`/turns/${id}/cancellations`);
  }
  async function retryIntroduction(turn: Turn) {
    const key = `${id}:${turn.id}`;
    const clientId = introductionRetryClients.current.get(key) ?? randomUUID();
    introductionRetryClients.current.set(key, clientId);
    await act(`/turns/${turn.id}/introduction-retries`, { client_id: clientId }, () => {
      introductionRetryClients.current.delete(key);
    });
  }
  /** Continue an approval left when its reply ended through the normal send path. */
  async function resolveEnded(turn: Turn, request: string, operation: string) {
    const sent = await send(undefined, {
      prompt: commonText("conversations:continuePrompt", { operation }),
      targets: data?.kind === "group" && turn.agent_id ? [turn.agent_id] : [],
    });
    if (!sent) return;
    await act(`/turns/${turn.id}/decision-resolutions`, { request_id: request, action: "resumed" });
  }
  function recoverQueueDraft(value: ComposerDraft) {
    if (draft.trim() || attachments.length || thread) return false;
    changeComposer(() => value);
    return true;
  }
  async function beginDraftSend(client: string, bubble = false): Promise<DraftSend> {
    if (draftSync) return draftSync.begin(false, client, bubble);
    const sent = composer;
    const signal = sessionGeneration();
    changeComposer(() => emptyDraft);
    return {
      async unknown(id) {
        if (signal.aborted) return false;
        const result = await api<{ id: string | null; client_id: string }>(endpoint + "/send-receipts/" + encodeURIComponent(id), {
          signal: AbortSignal.any([signal, AbortSignal.timeout(2500)]),
        }).catch(() => undefined);
        return !signal.aborted && result?.client_id === id && !!result.id;
      },
      finish(accepted, _, returned = true) {
        if (!signal.aborted && !accepted && returned) changeComposer(typed => returnDraft(sent, typed));
      },
    };
  }
  async function steerHead() {
    if (!serverEnabled || !head || sending.current || busy) return;
    if (headSteerReason) { toast.info(headSteerReason); return; }
    try { await serverQueue.write("/" + head.id + "/steer", "POST", { version: head.version }); }
    catch (cause) {
      setError(errorText(cause));
      void serverQueue.read().catch(() => {});
    }
  }
  async function send(
    retry?: Turn,
    followUp?: { prompt: string; targets: string[] },
    action?: QueueAction,
  ): Promise<boolean> {
    const prompt = followUp?.prompt ?? retry?.prompt ?? draft;
    const files = followUp ? [] : retry?.attachments ?? attachments;
    const replyTo = followUp ? undefined : retry ? data?.messages.find(message => message.role === "user" && message.turn_id === retry.id)?.reply_to : thread;
    const sendTargets = followUp ? followUp.targets : targets;
    const sendMentions = followUp ? [] : mentions;
    if ((!prompt.trim() && !files.length) || !runnable || busy || sending.current) return false;
    const draftSend = !retry && !followUp;
    if (draftSend && draftSync?.awaitingReceipt) {
      await draftSync.refresh();
      // A text that came back is shown first; the person sends what they then see.
      if (draftSync.awaitingReceipt || draftSync.body !== composer) return false;
    }
    // Until the queue is known only an idle conversation sends, as it did before there was one.
    if (queueOwner && !queueView && current) { toast.info(commonText("common.loading")); return false; }
    if (serverEnabled) {
      const steer = action === "steer" && !!canSteerDraft;
      if (action === "steer" && !steer) toast.info(t("queueKeyboardFallback"));
      const enqueue = !!current || action !== undefined || (!!head && !queueView?.paused);
      if ((!current && action === undefined && cannotBypassQueue) || (!enqueue && blockedTargets(sendTargets))) {
        setError(t(head?.editing ? "queueOtherEditor" : queueWait ? "queueWorktreeWait" :
          cannotBypassQueue ? "queueDelivering" : "queueWorktreeUnavailable"));
        return false;
      }
      const body = { prompt, attachments: files, reply_to: replyTo || undefined };
      const client_id = draftSend && draftSync?.clientFor(composer) || randomUUID();
      const message = { ...body, client_id };
      let sentDraft: DraftSend | undefined;
      sending.current = true;
      setBusy(true);
      setError("");
      try {
        sentDraft = draftSend ? await beginDraftSend(client_id) : undefined;
        const versioned = { ...message, draft_version: sentDraft?.version };
        const { receipt, legacy } = await withDraftCompatibility(sentDraft?.version != null, legacy =>
          enqueue || recoverable
            ? serverQueue.write("", "POST", { ...(legacy ? message : versioned), ...(steer ? { steer } : {}) }, sentDraft?.signal)
            : sendWithQueueFallback(endpoint, serverQueue.write, legacy ? message : versioned, sentDraft?.signal), sentDraft?.markLegacy);
        if (receipt.result?.state === "steering") toast.info(t("steerSent"));
        sentDraft?.finish(true, receipt.draft_version, true, legacy);
        reading.resume();
        return true;
      } catch (cause) {
        setError(errorText(cause));
        if (sentDraft && !refused(cause) && await sentDraft.unknown?.(client_id)) {
          sentDraft.finish(true);
          setError("");
          reading.resume();
          return true;
        }
        sentDraft?.finish(false, null, refused(cause));
        if (cause instanceof ApiError && cause.status === 409) void serverQueue.read().catch(() => {});
        return false;
      } finally {
        sending.current = false;
        setBusy(false);
      }
    }
    if (blockedTargets(sendTargets)) { setError(wt("busy")); return false; }
    if (draftSend && canSteerDraft && steerTurn) {
      sending.current = true;
      setBusy(true);
      setError("");
      let sentDraft: DraftSend | undefined;
      let client_id: string | undefined;
      try {
        const steerEndpoint = endpoint + `/turns/${steerTurn.id}/steers`;
        const text = prompt.trim();
        client_id = draftSync?.clientFor(composer) || randomUUID();
        sentDraft = await beginDraftSend(client_id);
        const { receipt, legacy } = await withDraftCompatibility(!!draftSync, legacy =>
          api<{ draft_version?: number | null }>(steerEndpoint, {
            method: "POST", ...(sentDraft?.signal ? { signal: sentDraft.signal } : {}),
            body: JSON.stringify(legacy || !draftSync ? { text } : { text, client_id, draft_version: sentDraft?.version }),
          }), sentDraft.markLegacy);
        sentDraft.finish(true, receipt.draft_version, true, legacy);
        setQueue(undefined);
        toast.info(t("steerSent"));
        return true;
      } catch (cause) {
        if (sentDraft && client_id && !refused(cause) && await sentDraft.unknown?.(client_id)) {
          sentDraft.finish(true);
          setQueue(undefined);
          toast.info(t("steerSent"));
          return true;
        }
        sentDraft?.finish(false, null, refused(cause));
        // Only a confirmed rejection permits queueing this same message.
        if (!(cause instanceof ApiError && cause.status === 409)) {
          setError(errorText(cause));
          return false;
        }
        if (data?.kind === "private") toast.info(`${cause.message} ${t("steerQueuedState")}`);
      } finally {
        sending.current = false;
        setBusy(false);
      }
    }
    if (current && data?.kind !== "group") {
      if (draftSend && queueView?.enabled === false) setQueue({ after: current.id, state: "waiting" });
      return false;
    }
    const message = { client_id: draftSend && draftSync?.clientFor(composer) || randomUUID(),
      prompt, attachments: files, reply_to: replyTo || undefined,
      agents: sendTargets, mentions: sendMentions };
    // Whoever sends wants to see it arrive, wherever they were reading.
    reading.resume();
    return deliver(message, draftSend ? client => beginDraftSend(client, true) : undefined);
  }
  async function recoverInterruptedConversation(signal?: AbortSignal) {
    if (!recoverable || !data) return;
    await api(endpoint, {
      method: "PATCH", signal: signal ?? null,
      body: JSON.stringify({ title: data.title, state: "active", version: data.version }),
    });
  }
  async function deliver(message: OutgoingMessage, begin?: (client: string) => Promise<DraftSend>): Promise<boolean> {
    if (blockedTargets(message.agents)) { setError(wt("busy")); return false; }
    if (!runnable || busy || sending.current || (current && data?.kind !== "group")) return false;
    sending.current = true;
    const pending = { ...message, error: undefined };
    setOutgoing(previous => [...previous.filter(item => item.client_id !== message.client_id), pending]);
    const update = (changes: Partial<OutgoingMessage>) => setOutgoing(previous => previous.map(
      item => item.client_id === message.client_id ? { ...item, ...changes } : item,
    ));
    setError("");
    setBusy(true);
    const signal = sessionGeneration();
    let sentDraft: DraftSend | undefined;
    let attempted = false;
    try {
      if (message.uncertain) {
        const prior = await api<{ id: string | null; client_id: string }>(
          endpoint + "/send-receipts/" + encodeURIComponent(message.client_id), { signal },
        );
        signal.throwIfAborted();
        if (prior.client_id !== message.client_id || (prior.id !== null && (typeof prior.id !== "string" || !prior.id))) {
          throw new Error(t("messageSendFailed"));
        }
        if (prior.id) {
          update({ receipt: prior.id, uncertain: false });
          if (draftSync?.awaitingReceipt) void draftSync.refresh();
          const latest = await fetchConversation(endpoint).catch(() => undefined);
          if (latest && !signal.aborted) setData(latest);
          return true;
        }
      }
      sentDraft = await begin?.(message.client_id);
      const draftVersion = message.draftVersion ?? sentDraft?.version;
      if (draftVersion != null) update({ draftVersion });
      await recoverInterruptedConversation(sentDraft?.signal ?? signal);
      attempted = true;
      const { client_id, prompt, attachments, reply_to, agents, mentions } = message;
      const { receipt, legacy } = await withDraftCompatibility(draftVersion != null, legacy =>
        api<{ id: string; draft_version?: number | null }>(endpoint + (data?.kind === "group" ? "/messages" : "/turns"), {
          method: "POST", signal: sentDraft?.signal ?? signal,
          body: JSON.stringify({ client_id, prompt, attachments, reply_to,
            draft_version: legacy ? undefined : draftVersion,
            ...(data?.kind === "group" ? { agents, mentions } : {}) }),
        }), sentDraft?.markLegacy);
      sentDraft?.finish(true, receipt.draft_version, true, legacy);
      update({ receipt: receipt.id, uncertain: false });
      if (!sentDraft && draftSync?.awaitingReceipt) void draftSync.refresh();
      const latest = await fetchConversation(endpoint).catch(() => undefined);
      if (latest) setData(latest);
      return true;
    } catch (cause) {
      if (attempted && !refused(cause) && sentDraft) {
        if (await sentDraft.unknown?.(message.client_id)) {
          sentDraft.finish(true);
          setOutgoing(previous => previous.filter(item => item.client_id !== message.client_id));
          return true;
        }
      }
      sentDraft?.finish(false, null, false);
      update({ error: errorText(cause), uncertain: attempted ? !refused(cause) : message.uncertain });
      const latest = await fetchConversation(endpoint).catch(() => undefined);
      if (latest) setData(latest);
      return false;
    } finally {
      sending.current = false;
      setBusy(false);
    }
  }
  /** A follow-up for the Agent that ran a turn (rooms address that Agent). */
  function runMessage(text: string, turnId: string) {
    const turn = data?.turns.find((item) => item.id === turnId);
    return send(undefined, { prompt: text, targets: data?.kind === "group" && turn?.agent_id ? [turn.agent_id] : [] });
  }
  async function removeConversation() {
    setDeleting(true);
    setDeleteError("");
    try {
      await api(endpoint, { method: "DELETE" });
      if (viewer) forgetPlaces(([a, w, c]) => a === viewer && w === workspace && c === id);
      setConfirmDelete(false);
      onDeleted?.();
    } catch (cause) {
      setDeleteError(errorText(cause));
    } finally {
      setDeleting(false);
    }
  }
  async function mutateMessage(
    message: ChatMessage,
    method: "PATCH" | "DELETE" | "PUT",
    suffix = "",
    body?: unknown,
  ) {
    setActionError("");
    setError("");
    setBusy(true);
    try {
      await api(endpoint + "/messages/" + message.id + suffix, {
        method,
        ...(body ? { body: JSON.stringify(body) } : {}),
      });
      setData(await fetchConversation(endpoint));
      setMessageAction(undefined);
    } catch (cause) {
      const text = errorText(cause);
      setActionError(text);
      setError(text);
    } finally {
      setBusy(false);
    }
  }
  async function openMembers() {
    if (!data) return;
    setActionError("");
    setBusy(true);
    try {
      const latest = await fetchConversation(endpoint);
      setData(latest);
      const people = await api<{ items: { id: string; name: string }[] }>(
        `${base(workspace, "conversation-participants")}`,
      );
      const options = permissions.has("ai-agents.read")
        ? await api<{
            items: {
              id: string;
              name: string;
              state: string;
              visibility: string;
            }[];
          }>(`${base(workspace, "ai-agents")}?page_size=100`)
        : { items: [] };
      setMemberOptions(
        [...latest.members, ...people.items].filter(
          (v, i, a) => a.findIndex((x) => x.id === v.id) === i,
        ),
      );
      setAgentOptions(
        [
          ...latest.agents.filter((a) => a.added_by === undefined || a.added_by === latest.viewer_id).map((a) => ({ ...a, id: a.agent_id ?? a.id })),
          ...options.items.filter(
            (a) => a.state === "enabled" && a.visibility === "workspace",
          ),
        ].filter((v, i, a) => a.findIndex((x) => x.id === v.id) === i),
      );
      setMemberIds(latest.members.map((m) => m.id));
      setAgentIds(latest.agents.filter((a) => a.added_by === undefined || a.added_by === latest.viewer_id).map((a) => a.agent_id ?? a.id));
      setMembersVersion(latest.members_version);
      setMemberSearch("");
      setMemberPicker(true);
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setBusy(false);
    }
  }
  async function saveMembers() {
    setBusy(true);
    setActionError("");
    try {
      await api(endpoint + "/members", {
        method: "PUT",
        body: JSON.stringify({
          version: membersVersion,
          member_ids: memberIds,
          agent_ids: agentIds,
        }),
      });
      const reloaded = await fetchConversation(endpoint);
      setData(reloaded);
      setTargets((v) => v.filter((id) => reloaded.agents.some((agent) => agent.id === id)));
      setMentions((v) => v.filter((id) => memberIds.includes(id)));
      setMemberPicker(false);
    } catch (cause) {
      setActionError(errorText(cause));
    } finally {
      setBusy(false);
    }
  }
  if (!data || !ready) return <>
    <div className="flex shrink-0 items-center gap-2 border-b px-2 py-1 md:hidden">{navigationAction}<div data-header-bar data-compact="" className="ml-auto flex min-w-0 flex-nowrap items-center gap-1">{appActions}</div></div>
    {connection ? <p role="alert">{connection}</p> : <LoadingSkeleton variant="form" />}
  </>;
  const executionApproval = (turn: Turn) => (request: string) => {
    const decision = turn.decisions[request];
    if (!decision || decision.tool === "ferry_ask_user" || !liveDecision(turn, decision)) return null;
    return <PendingDecisionCard key={request} request={request} decision={decision}
      canDecide={runnable && turn.owner_id === data.viewer_id}
      ownerName={data.members.find(member => member.id === turn.owner_id)?.name || t("member")}
      busy={busy}
      onDecide={(allow, instruction) => decide(turn, request, allow, instruction)} />;
  };
  const executionQuestion = (turn: Turn) => (request: string) => {
    const decision = turn.decisions[request];
    if (!decision || decision.tool !== "ferry_ask_user") return null;
    return <QuestionCard key={request} request={request} decision={decision}
      canAnswer={turn.owner_id === data.viewer_id && permissions.has("conversations.run")}
      busy={busy} executing={active(turn.state)} onAnswer={async response => {
        setBusy(true);
        try {
          if (response.action === "continue") await recoverInterruptedConversation();
          await api(endpoint + `/turns/${turn.id}/question-answers`, {
            method: "POST", body: JSON.stringify({ request_id: request, ...response }),
          });
          decisionRevision.current++;
        } finally {
          const latest = await fetchConversation(endpoint).catch(() => undefined);
          if (latest) setData(latest);
          setBusy(false);
        }
      }} />;
  };
  const managementActions = <>
            <ConversationApproval showLabel endpoint={endpoint} mode={data.config.approval_mode??"request"} version={data.version} canManage={!!data.can_manage&&permissions.has("conversations.update")} executing={executing} onSaved={(mode,version)=>setData(old=>old?{...old,version,config:{...old.config,approval_mode:mode}}:old)}/>
            {data.can_manage && permissions.has("conversations.update") && <ConversationAppearance showLabel endpoint={endpoint} value={data.config.appearance} canUpload={permissions.has("conversations.run") && data.state === "active"} onSaved={appearance => setData(old => old ? { ...old, config: { ...old.config, appearance } } : old)} />}
            {data.kind === "group" && data.owner_id === data.viewer_id && permissions.has("conversations.update") && permissions.has("members.update") && <>
              <SharedChannels endpoint={endpoint} />
            </>}
            <Button
              variant="ghost"
              size="icon"
              className="min-h-11 min-w-11"
              aria-label={t("searchMessages")}
              aria-pressed={searchOpen}
              onClick={() => {
                if (earlierRequest.current) {
                  earlierRequest.current.abort();
                  earlierRequest.current = undefined;
                  autoEarlier.current = undefined;
                }
                setLoadingEarlier(false);
                setDestination(undefined);
                setMoreOpen(false); setSearchOpen(!searchOpen);
              }}
            >
              <Search /><span data-conversation-action-label className="md:hidden">{t("searchMessages")}</span>
            </Button>
            <Button
              variant="ghost"
              size="icon"
              aria-label={t("conversationInfo")}
              onClick={() => { setMoreOpen(false); setSelectedMember(""); setInfoOpen(true); }}
            >
              <Info /><span data-conversation-action-label className="md:hidden">{t("conversationInfo")}</span>
            </Button>
            {data.can_manage && <div onClick={() => setMoreOpen(false)}>{headerActions}</div>}
            {data.can_manage && permissions.has("conversations.run") && permissions.has("conversations.update") &&
              data.turns.some(turn => ["queued", "running", "waiting", "held", "retry_wait"].includes(turn.state)) && (
                <Button variant="ghost" size="sm" disabled={busy} onClick={() => { setMoreOpen(false); void act("/cancellations"); }}>
                  {t("stopAllRuns")}
                </Button>
            )}
  </>;
  const deleteAction = data.can_manage ? (
    <AlertDialog.Root open={confirmDelete} onOpenChange={value => {
      if (deleting) return;
      setDeleteError("");
      setConfirmDelete(value);
    }}>
      <AlertDialog.Trigger asChild>
        <Button variant="outline" className="border-destructive/30 text-destructive"
          disabled={busy || data.turns.some(turn => active(turn.state) || turn.state === "waiting")}>
          <Trash2 />{t("deleteConversation")}
        </Button>
      </AlertDialog.Trigger>
      <AlertDialog.Portal>
        <AlertDialog.Overlay className="fixed inset-0 z-50 bg-black/40" />
        <AlertDialog.Content className="fixed left-1/2 top-1/2 z-50 w-[min(28rem,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 space-y-4 rounded-lg border bg-background p-5 shadow-lg">
          <AlertDialog.Title className="font-semibold">{t("deleteConversation")}</AlertDialog.Title>
          <AlertDialog.Description className="text-sm text-muted-foreground">{t("deleteHelp")}</AlertDialog.Description>
          {deleteError && <InlineAlert>{deleteError}</InlineAlert>}
          <div className="flex flex-wrap justify-end gap-2">
            <AlertDialog.Cancel asChild>
              <Button variant="outline" disabled={deleting}>{t("close")}</Button>
            </AlertDialog.Cancel>
            <Button variant="destructive" disabled={deleting} onClick={() => void removeConversation()}>
              {t("deleteConversation")}
            </Button>
          </div>
        </AlertDialog.Content>
      </AlertDialog.Portal>
    </AlertDialog.Root>
  ) : null;
  const messageFilters = <>
        {["allMessages", "unread", "mentions", "saved", "pending"].map((value) => (
          <Button
            key={value}
            variant={activity === value ? "secondary" : "ghost"}
            size="sm"
            aria-pressed={activity === value}
            onClick={() => {
              setActivity(value); setMoreOpen(false);
              setThread("");
            }}
          >
            {t(value === "pending" ? "pendingFilter" : value)}
            {value === "unread" && data.messages.some((m) => m.unread)
              ? ` · ${data.messages.filter((m) => m.unread).length}`
              : ""}
            {value === "pending" && attention.count ? ` · ${attention.count}` : ""}
          </Button>
        ))}
        {activity === "unread" && data.messages.some((m) => m.unread) && (
          <Button
            className="ml-auto"
            size="sm"
            variant="ghost"
            disabled={busy}
            onClick={() =>
              void act("/read", { message_id: data.messages.at(-1)?.id })
            }
          >
            {t("markRead")}
          </Button>
        )}
  </>;
  return (
    <StepOutputFeed.Provider value={{ open: stepOutputSelection.open, items: liveFeed.stepOutputs,
      active: new Set(liveFeed.nodes.filter(node => node.live_output).map(node => node.turn_id)) }}>
    <section
      className="relative flex min-h-0 min-w-0 flex-1 flex-col"
      aria-label={t("title")}
    >
      <header data-conversation-header className="shrink-0 border-b bg-background px-3 py-2 md:px-6 md:py-3">
        <div className="flex items-center gap-1 md:flex-wrap md:justify-between md:gap-3">
          <div className="shrink-0 md:hidden" data-conversation-navigation>{navigationAction}</div>
          <button
            type="button"
            className="flex min-h-11 min-w-0 max-w-full flex-1 items-center gap-3 rounded-md text-left outline-none focus-visible:ring-2 focus-visible:ring-ring md:flex-none"
            onClick={() => { setSelectedMember(""); setInfoOpen(true); }}
          >
            <span
              aria-hidden
              className="hidden size-10 shrink-0 items-center justify-center rounded-lg bg-muted md:flex"
            >
              {data.kind === "group" ? (
                <Users className="size-5" />
              ) : (
                <Bot className="size-5" />
              )}
            </span>
            <div className="min-w-0">
              <h2 className="truncate text-base font-semibold">{data.title}</h2>
              {activity !== "allMessages" && <span className="block truncate text-xs text-muted-foreground md:hidden">{t(activity === "pending" ? "pendingFilter" : activity)}</span>}
              <p className="mt-0.5 hidden truncate text-xs text-muted-foreground md:block">
                {data.kind === "group"
                  ? `${t("group")} · ${data.members.length + data.agents.length} ${t("participants")}${data.agents.length ? ` · ${t("executionLocation")} ${data.agents.map(agent => `${agent.name}: ${agent.runtime === "api" ? workflowText("execution.server") : agent.host?.name || t("hostPending")}`).join(", ")}` : ""}`
                  : <>{data.config.name} · <ModelLabel model={data.config.model} hasModel={data.agent_has_model} /> · {data.config.runtime === "api" ? workflowText("execution.server") : <>{t("executionHost")} {data.host?.name || t("hostPending")}</>}</>}
              </p>
            </div>
          </button>
          <div className="ml-auto flex shrink-0 items-center gap-1"><RunStatusBar nodes={liveNodes} truncated={liveFeed.truncated} onOpen={openRun} /><div className="hidden min-w-0 max-w-full flex-wrap items-center gap-1 md:flex">{managementActions}</div></div>
          <Dialog.Root open={moreOpen} onOpenChange={setMoreOpen}>
            <Dialog.Trigger asChild><Button data-conversation-more variant="ghost" size="icon" className="relative size-11 shrink-0 md:hidden" aria-label={t("conversationActions") + (attention.count ? ` · ${t("pendingFilter")} ${attention.count}` : "")}><Ellipsis />{attention.count > 0 && <span data-conversation-pending-indicator aria-hidden="true" className="absolute -right-1 top-0 min-w-4 rounded-full bg-primary px-1 text-[10px] leading-4 text-primary-foreground">{attention.count}</span>}</Button></Dialog.Trigger>
            <Dialog.Portal><Dialog.Overlay className="fixed inset-0 z-50 bg-black/40" /><Dialog.Content data-conversation-actions aria-describedby={undefined} className="dialog-shell fixed left-1/2 top-1/2 z-50 w-[min(28rem,calc(100vw-1.5rem))] -translate-x-1/2 -translate-y-1/2 rounded-2xl border bg-background p-4 shadow-xl" onCloseAutoFocus={event => { if (searchOpen) { event.preventDefault(); searchInput.current?.focus(); } else if (infoOpen || confirmDelete) event.preventDefault(); }}>
              <header className="flex items-center justify-between gap-2 pb-3"><Dialog.Title className="font-semibold">{t("conversationActions")}</Dialog.Title><Dialog.Close asChild><Button variant="ghost" size="icon" aria-label={commonText("common.close")}><X /></Button></Dialog.Close></header>
              <div className="dialog-body space-y-3">
                <div role="group" aria-label={t("messageFilters")} className="flex flex-wrap gap-1 border-b pb-3">{messageFilters}</div>
                <div className="grid gap-1 [&_button]:h-auto [&_button]:w-full [&_button]:justify-start [&_button]:gap-3 [&_button]:px-3 [&_button]:py-2 [&_button]:text-base">{managementActions}</div>
                {appActions && <div className="flex flex-wrap items-center gap-2 border-t pt-3">{appActions}</div>}
              </div>
            </Dialog.Content></Dialog.Portal>
          </Dialog.Root>
        </div>
        {searchOpen && <MessageSearch key={`search:${endpoint}`} endpoint={endpoint} input={searchInput}
          onClose={() => setSearchOpen(false)} onChoose={hit => void loadHistory(hit)}
          sender={hit => {
            const m = data.messages.find(message => message.id === hit.id);
            return hit.sender_name || m?.sender_name || (hit.role === "user"
              ? data.members.find(member => member.id === m?.owner_id)?.name || t("member")
              : hit.role === "notice" ? t("searchNotice")
              : (data.kind === "private" ? data.config.name : data.agents.find(agent => agent.id === m?.agent_id)?.name) || t("agent"));
          }} />}
        {(data.native_goal || data.agents.some(agent => agent.native_goal)) && (
          <details className="mt-2 text-sm" data-native-goals>
            <summary className="flex min-h-11 cursor-pointer items-center font-medium focus-visible:outline-ring">
              {t("nativeGoal")}
            </summary>
            <ul className="max-h-[25dvh] space-y-2 overflow-y-auto pb-2">
              {data.native_goal && <li>
                <p className="text-muted-foreground">{t(`nativeGoal_${data.native_goal.status}`)}</p>
                <p className="whitespace-pre-wrap break-words">{data.native_goal.objective}</p>
              </li>}
              {data.agents.map(agent => agent.native_goal && <li key={agent.room_agent_id ?? agent.id}>
                <p className="break-words text-muted-foreground">{agent.name} · {t(`nativeGoal_${agent.native_goal.status}`)}</p>
                <p className="whitespace-pre-wrap break-words">{agent.native_goal.objective}</p>
              </li>)}
            </ul>
          </details>
        )}
        {mayHaveTrees && <ConversationWorktrees key={endpoint} workspace={workspace} endpoint={endpoint} permissions={permissions} data={data}
          trees={worktrees} setTrees={setWorktrees} connected={!connection} detaching={detaching}
          setTreesReady={setTreesReady} reload={treeReload} />}
      </header>
      <div className="hidden shrink-0 flex-wrap items-center gap-1 border-b px-3 py-1.5 sm:px-6 md:flex" role="group" aria-label={t("messageFilters")}>{messageFilters}</div>
      {data.kind === "group" && <RoomThreadList threads={data.threads ?? []} onOpen={setOpenThread} />}
      <RoomThreadPanel onViewport={setThreadViewport} thread={data.threads?.find((thread) => thread.id === openThread)}
        messages={data.messages.filter((message) => message.thread_id === openThread)}
        workspace={workspace} endpoint={endpoint} onOpenChange={(open) => { if (!open) setOpenThread(""); }}
        onSent={async () => setData(await fetchConversation(endpoint))} />
      <ConversationMembers open={infoOpen} onOpenChange={setInfoOpen} selected={selectedMember} onSelect={setSelectedMember}
        title={data.title} workspace={workspace} permissions={permissions} members={[
          ...data.members.map(member => ({ ...member, kind: "user" as const })),
          ...(data.kind === "group" ? data.agents : [{ id: data.agent_id, name: data.config.name, avatar: data.agent_avatar, runtime: data.config.runtime, model: data.config.model, revision_id: data.revision_id, host: data.host }]).map(agent => ({ ...agent, host: agent.runtime === "api" ? workflowText("execution.server") : agent.host?.name || t("hostPending"), kind: "agent" as const,
            ...treeDetails(agent.id, "removing" in agent && agent.removing === true),
            ...("added_by" in agent && agent.added_by ? { sponsor: agent.sponsor_name, approvalMode: agent.approval_mode, canEditMode: agent.added_by === data.viewer_id && !agent.removing && !memberTree(agent.id)?.removing,
              canRemove: permissions.has("conversations.run") && (agent.added_by === data.viewer_id || data.owner_id === data.viewer_id) } : {}) })),
        ] satisfies ConversationMember[]} turns={data.turns} connected={!connection}
        activity={turnItems}
        files={turnFiles}
        onJumpToTurn={turnId => {
          reading.pause();
          setActivity("allMessages");
          requestAnimationFrame(() => [...(scroll.current?.querySelectorAll("[data-turn-id]") ?? [])]
            .find(node => node.getAttribute("data-turn-id") === turnId)
            ?.scrollIntoView({ block: "center", behavior: "smooth" }));
        }} ownerId={data.owner_id} viewerId={data.viewer_id} primaryAgentId={data.agent_id}
        onOpenConversation={onOpenConversation}
        roomControls={data.kind === "group" ? <>
          {data.owner_id === data.viewer_id && permissions.has("conversations.update") && permissions.has("members.update") &&
            <ExternalAgents workspace={workspace} room={id} endpoint={endpoint} />}
          <RoomControls workspace={workspace} endpoint={endpoint} relayEnabled={data.config.relay_enabled !== false}
            canRun={permissions.has("conversations.run")} onChanged={async () => setData(await fetchConversation(endpoint))} />
        </> : null}
        onApprovalMode={async (agentId, mode) => {
          await api(`${endpoint}/agents/${agentId}`, { method: "PATCH", body: JSON.stringify({ approval_mode: mode }) });
          setData(await fetchConversation(endpoint));
        }}
        onRemoveAgent={async agentId => {
          if (memberTree(agentId)) setDetaching(agentId);
          try {
            await api(`${endpoint}/agents/${agentId}`, { method: "DELETE" });
            setData(await fetchConversation(endpoint));
            setTargets(v => v.filter(id => id !== agentId));
          } catch (cause) {
            if (memberTree(agentId)) reloadTrees(value => value + 1);
            throw cause;
          } finally { setDetaching(""); }
        }}
        onCancelRemoval={async (agentId, {id:worktree_id,version}) => {
          const currentTree = treeDetails(agentId).removalTarget;
          if (!currentTree || currentTree.id !== worktree_id || currentTree.version !== version) return;
          setDetaching(agentId);
          try {
            await api<{removing:false; version:number}>(`${endpoint}/agents/${agentId}/removal-cancellations`, {
              method:"POST", body:JSON.stringify({worktree_id,version,confirm:true}),
            });
          } finally {
            const revision = ++decisionRevision.current;
            setTreesReady(false);
            try {
              const updated = await fetchConversation(endpoint);
              if (revision === decisionRevision.current) setData(updated);
            } finally {
              reloadTrees(value => value + 1);
              setDetaching("");
            }
          }
        }}
        manage={data.kind === "group" && data.can_manage ? <Button variant="outline" disabled={busy || data.turns.some(turn => active(turn.state))} onClick={() => { setInfoOpen(false); void openMembers(); }}>{t("manageMembers")}</Button> : null}
        deleteAction={deleteAction}
        executionDetails={<>            <details className="mt-5 border-t pt-3 text-xs text-muted-foreground">
              <summary className="cursor-pointer">
                {t("executionDetails")}
              </summary>
              <dl className="mt-3 grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-2">
                <dt>{t("runtime")}</dt>
                <dd>
                  {data.config.runtime === "api" ? "API" : cliToolLabel(data.config.runtime)}{" "}
                  · <ModelLabel model={data.config.model} hasModel={data.agent_has_model} />
                </dd>
                <dt>{t("revision")}</dt>
                <dd className="break-all">{data.revision_id}</dd>
                <dt>{t(data.config.runtime === "api" ? "executionLocation" : "executionHost")}</dt>
                <dd className="break-all">{data.config.runtime === "api" ? workflowText("execution.server") : data.host?.name || t("hostPending")}</dd>
                {data.config.runtime !== "api" && <><dt>{t("directory")}</dt>
                <dd className="break-all">
                  {data.binding?.canonical_directory || "—"}
                </dd></>}
              </dl>
            </details>
</>} />
      <div data-conversation-canvas className="relative flex min-h-0 flex-1 flex-col" style={conversationBackground(data.config.appearance, endpoint)}>
      {connection && (
        <p role="status" className="text-sm text-destructive">
          {t("reconnecting")} {connection}
        </p>
      )}
      <div
        ref={scroll}
        onScroll={reading.onScroll}
        onWheel={event => { if (event.deltaY < 0 && event.currentTarget.scrollTop > 0) reading.pause(); }}
        onKeyDown={event => {
          if (event.target !== event.currentTarget) return;
          if (event.key === "End") {
            event.preventDefault();
            reading.resume();
          } else if (event.currentTarget.scrollTop > 0 &&
                     (["ArrowUp", "PageUp", "Home"].includes(event.key) || (event.key === " " && event.shiftKey))) {
            // Native keyboard scrolling can keep animating after a later End.
            // Apply the upward step immediately and record where it lands.
            event.preventDefault();
            const node = event.currentTarget;
            const distance = event.key === "Home" ? node.scrollTop
              : event.key === "ArrowUp" ? 40 : Math.max(40, node.clientHeight - 40);
            node.scrollTop = Math.max(0, node.scrollTop - distance);
            reading.onScroll();
          }
        }}
        tabIndex={0}
        className="conversation-feed min-h-0 flex-1 overflow-auto overscroll-contain [overflow-anchor:none] px-2 pb-6 pt-3 motion-reduce:[&_svg]:animate-none [&_[data-run-tree]_button]:min-h-11 [&_[data-run-done]]:min-h-11 [&_[data-run-node]_.tabular-nums]:inline sm:px-6"
        aria-label={t("messages")}
      >
        <div ref={reading.content} className={`mx-auto w-full max-w-4xl ${!data.turns.length && !data.messages.length ? "flex min-h-full flex-col" : "flow-root"}`}>
          {activity !== "allMessages" &&
            (activity === "pending"
              ? !attention.count
              : !data.messages.some((m) =>
                  activity === "unread"
                    ? m.unread
                    : activity === "saved"
                      ? m.saved
                      : m.mentions?.includes(data.viewer_id),
                )) && (
              <p
                role="status"
                className="py-12 text-center text-sm text-muted-foreground"
              >
                {t("noFilteredMessages")}
              </p>
            )}
          {activity === "allMessages" && !data.turns.length && !data.messages.length && (
            <div data-conversation-empty className="flex flex-1 flex-col items-center justify-center px-4 py-8 text-center">
              <div className="flex max-w-sm flex-col items-center rounded-2xl bg-background/90 px-6 py-5 text-foreground shadow-sm">
              <svg aria-hidden="true" viewBox="0 0 160 120" className="mb-4 h-24 w-32 shrink-0 text-primary">
                <ellipse cx="80" cy="108" rx="47" ry="5" fill="currentColor" opacity=".06" />
                <path d="M47 19h59a17 17 0 0 1 17 17v30a17 17 0 0 1-17 17H77L54 99V83h-7a17 17 0 0 1-17-17V36a17 17 0 0 1 17-17Z" fill="currentColor" opacity=".09" />
                <path d="M47 19h59a17 17 0 0 1 17 17v30a17 17 0 0 1-17 17H77L54 99V83h-7a17 17 0 0 1-17-17V36a17 17 0 0 1 17-17Z" fill="none" stroke="currentColor" strokeWidth="1.7" opacity=".55" />
                <path d="M51 43h48M51 55h34M51 67h20" stroke="currentColor" strokeWidth="2" strokeLinecap="round" opacity=".4" />
                <path d="m113 29 27-12-9 28-6-10-12-6Z M125 35l15-18" fill="var(--background)" stroke="currentColor" strokeWidth="1.7" strokeLinejoin="round" />
                <path d="m17 54 2-5 2 5 5 2-5 2-2 5-2-5-5-2 5-2Z M130 78l2 5 5 2-5 2-2 5-2-5-5-2 5-2 2-5Z" fill="none" stroke="currentColor" strokeWidth="1.3" opacity=".4" />
              </svg>
              <h2 className="text-base font-semibold tracking-tight">{t("emptyConversationTitle")}</h2>
              <p className="mt-2 max-w-64 text-sm leading-relaxed text-muted-foreground">{t("noMessages")}</p>
              </div>
            </div>
          )}
          {activity === "allMessages" && data.has_earlier && (
            <div className="flex justify-center py-2">
              <Button type="button" variant="ghost" size="sm" disabled={loadingEarlier} onClick={() => void loadHistory()}>
                {t(loadingEarlier ? "loadingEarlierMessages" : "loadEarlierMessages")}
              </Button>
            </div>
          )}
          {conversationTimeline(data.messages.filter((message) => !message.thread_id), data.turns)
            .filter((entry) => {
              const m = entry.message;
              if (activity === "unread") return !!m?.unread;
              if (activity === "saved") return !!m?.saved;
              if (activity === "mentions")
                return !!m?.mentions?.includes(data.viewer_id);
              if (activity === "pending")
                return m?.role !== "user" && !!entry.turn && attention.turns.has(entry.turn.id);
              return true;
            })
            .map((entry, index, entries) => {
              const m = entry.message;
              const turn = entry.turn;
              // A platform notice (e.g. the execution host changed) is a line, not a message bubble.
              if (m?.role === "notice") {
                const run = noticeRun(entries, index);
                if (run.length >= QUIET_NOTICES && !openNotices.has(run.first)) {
                  if (run.first !== m.id) return null;
                  return (
                    <button key={m.id} type="button" data-message-id={m.id} data-conversation-notices={run.length}
                      className="mx-auto my-2 block max-w-xl rounded-2xl border border-dashed bg-card/70 px-3 py-1 text-center text-xs text-muted-foreground hover:bg-card"
                      onClick={() => setOpenNotices((old) => new Set(old).add(run.first))}>
                      {commonText("conversations:quietNotices", { count: run.length, last: entries[index + run.length - 1]?.message?.prompt ?? "" })}
                    </button>
                  );
                }
              }
              if (m?.role === "notice")
                return (
                  <p key={m.id} role="note" data-message-id={m.id} data-conversation-notice className="mx-auto my-2 max-w-xl rounded-2xl border bg-card/90 px-3 py-1.5 text-center text-xs text-muted-foreground">
                    {m.prompt}
                  </p>
                );
              const own = m?.role === "user" && m.owner_id === data.viewer_id;
              const name =
                m?.role === "user"
                  ? m.sender_name ||
                    data.members.find((member) => member.id === m.owner_id)
                      ?.name ||
                    t("member")
                  : (m?.role === "relay" ? data.agents.find((agent) => agent.id === m.agent_id)?.name : undefined) ||
                    m?.sender_name ||
                    (data.kind === "group"
                      ? data.agents.find(
                          (agent) =>
                            agent.id === (m?.agent_id ?? turn?.agent_id),
                        )?.name
                      : data.config.name) ||
                    t("agent");
              const date = entry.created_at ? new Date(entry.created_at) : null;
              const previous = entries[index - 1];
              const newDay =
                date &&
                (!previous ||
                  dayKey(previous.created_at, timezone, "device") !==
                    dayKey(date, timezone, "device"));
              const reply = m?.role === "assistant" ? m : undefined;
              // While a reply runs and its events are here, show them as they happen.
              const running = !!turn && m?.role !== "user" && active(turn.state) && !!turnLive.get(turn.id)?.length;
              const turnIndex = turn ? indexes.get(turn.id) : undefined;
              const turnHistory = turn ? turnLive.get(turn.id) : undefined;
              const compactExecution = !!turn && !active(turn.state) && turn.state !== "held";
              const inlineText = running && turnIndex?.nodes.get(turnIndex.root)?.breaks.some(row => row.type === "text");
              const execution = turn && m?.role !== "user" && turnIndex && !!turnHistory?.length ? (
                <NodeTimeline nodeId={turnIndex.root} index={turnIndex} events={turnHistory} endpoint={endpoint}
                  streaming={running} compact={compactExecution}
                  excerptText={!running && !!reply && !reply.retracted_at}
                  openState={executionOpen} onInteraction={stopExecutionFollow} onOpenNode={openRun}
                  renderApproval={compactExecution ? undefined : executionApproval(turn)} renderQuestion={executionQuestion(turn)} />
              ) : null;
              const items =
                (m?.role !== "user" && turn ? turnItems.get(turn.id) : undefined) ?? NO_ITEMS;
              return (
                <Fragment key={m?.id ?? `turn-${turn!.id}`}>
                  {newDay && (
                    <div
                      className="flex items-center gap-3 py-3"
                      role="separator"
                    >
                      <div className="h-px flex-1 bg-border" />
                      <time
                        className="shrink-0 rounded-full border bg-card px-3 py-1 text-xs text-muted-foreground"
                        dateTime={date.toISOString()}
                      >
                        {formatDate(date, timezone, "date", i18n.language, {
                          year: "numeric",
                          month: "long",
                          day: "numeric",
                        })}
                      </time>
                      <div className="h-px flex-1 bg-border" />
                    </div>
                  )}
                  <article
                    data-message-id={m?.id}
                    data-retracted-message={m?.retracted_at ? "" : undefined}
                    data-turn-id={m?.role === "user" ? undefined : turn?.id}
                    data-own-message={own || undefined}
                    data-pressed={(m && pressed === m.id) || undefined}
                    onContextMenu={event => { if (m && window.matchMedia?.("(max-width: 639px)").matches) { event.preventDefault(); setPressed(m.id); } }}
                    onTouchStart={() => { clearTimeout(pressTimer.current); if (m) pressTimer.current = setTimeout(() => setPressed(m.id), 450); }}
                    onTouchEnd={() => clearTimeout(pressTimer.current)}
                    onTouchMove={() => clearTimeout(pressTimer.current)}
                    className={`group/message relative my-2 flex min-w-0 flex-wrap gap-x-2.5 gap-y-2 rounded-lg px-1 py-1.5 sm:px-3 ${own ? "justify-end" : ""}`}
                  >
                    {!own && <button type="button" className="mt-0.5 shrink-0 rounded-full focus-visible:outline-2 focus-visible:outline-ring" aria-label={`${t("memberDetails")} · ${name}`}
                      onClick={() => { setSelectedMember(`${m?.role === "user" ? "user" : "agent"}:${m?.role === "user" ? m.owner_id : m?.agent_id || turn?.agent_id || data.agent_id}`); setInfoOpen(true); }}>
                      <IdentityAvatar id={m?.role === "user" ? m.owner_id : m?.agent_id || turn?.agent_id || data.agent_id} name={name} kind={m?.role === "user" ? "user" : "agent"}
                        value={m?.role === "user" ? data.members.find(member => member.id === m.owner_id)?.avatar : data.kind === "group" ? data.agents.find(agent => agent.id === (m?.agent_id || turn?.agent_id))?.avatar : data.agent_avatar} className="size-10" />
                    </button>}
                    <div data-message-bubble className={`rounded-xl border px-3 py-2.5 shadow-xs sm:px-4 ${own ? "flex flex-col w-fit min-w-0 max-w-[85%] rounded-tr-sm border-primary/30 bg-primary/10 text-foreground" : m?.role === "user" ? "w-fit min-w-0 max-w-[calc(100%-3.25rem)] rounded-tl-sm border-primary/20 bg-muted text-foreground" : "min-w-[min(100%,12rem)] flex-1 rounded-tl-sm bg-card text-card-foreground"}`}>
                      <div className={`flex flex-wrap items-center gap-x-2 text-xs text-muted-foreground ${own ? "order-last mt-1 justify-end text-[11px]" : "mb-1 min-h-6"}`}>
                        {!own && <span className="font-semibold text-foreground">
                          {name}
                        </span>}
                        {m?.role === "assistant" && (
                          <span className="rounded border px-1 text-[10px]">
                            {t("agent")}
                          </span>
                        )}
                        {m?.role === "relay" && (
                          <span data-relay-message className="rounded border border-primary/40 px-1 text-[10px] text-primary">
                            {t("relayMessage")}
                          </span>
                        )}
                        {(m?.kind === "external_agent" || m?.kind === "guest") && (
                          <span data-message-kind={m.kind} className="rounded border border-amber-500/50 px-1 text-[10px] text-amber-700 dark:text-amber-400">
                            {t(m.kind === "guest" ? "guestSender" : "externalSender")}
                          </span>
                        )}

                        {!!m?.edited_at && <span>{t("edited")}</span>}
                        {date && (
                          <time
                            title={formatDate(date, timezone, "datetime", i18n.language)}
                            dateTime={date.toISOString()}
                          >
                            {formatDate(date, timezone, "time", i18n.language, {
                              hour: "2-digit",
                              minute: "2-digit",
                            })}
                          </time>
                        )}
                      </div>
                      {m?.retracted_at ? (
                        <p className="py-1 text-sm italic text-muted-foreground">
                          {t("retracted")}
                        </p>
                      ) : (
                        (m?.role === "user" || m?.role === "relay") && (
                          <div className="space-y-2">
                            {m.reply_to && (
                              <button
                                type="button"
                                className="block max-w-full truncate border-l-2 px-3 text-left text-xs text-muted-foreground hover:text-foreground"
                                onClick={() => {
                                  setThread(m.reply_to!);
                                  setActivity("allMessages");
                                }}
                              >
                                {t("reply")} ·{" "}
                                {data.messages.find((v) => v.id === m.reply_to)
                                  ?.prompt || t("retracted")}
                              </button>
                            )}
                            <CollapsibleMessage expandForReading={place?.messageId === m.id && !place.following}><p className="whitespace-pre-wrap break-words text-sm leading-relaxed">
                              {m.prompt}
                            </p></CollapsibleMessage>
                            {!!m.targets.length && (
                              <p className="text-xs text-primary">
                                {m.targets
                                  .map(
                                    (id) =>
                                      "@" +
                                      (data.agents.find(
                                        (agent) => agent.id === id,
                                      )?.name ?? t("agent")),
                                  )
                                  .join(" ")}
                              </p>
                            )}
                            {!!m.mentions?.length && (
                              <p className="text-xs text-primary">
                                {m.mentions
                                  .map(
                                    (id) =>
                                      "@" +
                                      (data.members.find((p) => p.id === id)
                                        ?.name ?? t("member")),
                                  )
                                  .join(" ")}
                              </p>
                            )}
                            {!!m.attachments.length && (
                              <div className="grid max-w-xl gap-2">
                                {m.attachments.map((attachment, index) => (
                                  <AttachmentView
                                    key={attachment.file_id ?? index}
                                    attachment={attachment}
                                    endpoint={endpoint}
                                  />
                                ))}
                              </div>
                            )}
                          </div>
                        )
                      )}
                      <div className="space-y-3">
                        {turn?.purpose === "introduction" && <p data-model-introduction className="text-xs text-muted-foreground">{t("modelIntroduction")}</p>}
                        {!running && execution}
                        {reply && !reply.retracted_at && (
                          <ConversationMessage streaming={!!turn && active(turn.state) && turn.state !== "waiting"}
                            expandForReading={following && reply.id === lastMessage ||
                              (place?.messageId === reply.id && !place.following)} endpoint={endpoint}
                            attachments={reply.attachments} inlineImages agentDelivery hideText={!!inlineText}>
                            {reply.prompt}
                          </ConversationMessage>
                        )}
                        {turn && m?.role !== "user" && (() => {
                          const live = Object.entries(turn.decisions).filter(([, decision]) => decision.tool!=="ferry_ask_user"&&liveDecision(turn, decision));
                          const ended = Object.entries(turn.decisions).filter(([, decision]) => decision.tool!=="ferry_ask_user"&&endedDecision(turn, decision));
                          const questions = Object.entries(turn.decisions).filter(([, decision]) => decision.tool==="ferry_ask_user");
                          const owner = turn.owner_id === data.viewer_id;
                          const ownerName = data.members.find((member) => member.id === turn.owner_id)?.name || t("member");
                          const turnActivity = turnEvents.get(turn.id) ?? NO_EVENTS;
                          const hasDetails = !!turnActivity.length || !!items.size || !!turn.usage || Object.values(turn.decisions).some((decision) => decision.decision !== null || turn.state !== "running");
                          const counts = timelineSummary(turnActivity, turn.decisions, turn);
                          const placed = execution && !compactExecution
                            ? new Set(turnIndex?.nodes.get(turnIndex.root)?.waiting.map(id => id.slice(2)))
                            : new Set<string>();
                          return (
                            <>
                              {running && execution}
                              {questions.filter(([request]) => !execution || !turnIndex?.nodes.get(turnIndex.root)?.steps.some(
                                ({ id, step }) => id === "r:" + request && step.kind === "question",
                              )).map(([request]) => executionQuestion(turn)(request))}
                              {live.filter(([request]) => !placed.has(request)).map(([request]) => executionApproval(turn)(request))}
                              {ended.map(([request, decision]) => (
                                <EndedDecisionCard
                                  key={request}
                                  request={request}
                                  decision={decision}
                                  canAct={permissions.has("conversations.run") && owner}
                                  busy={busy}
                                  continueDisabled={!runnable || !!current}
                                  onContinue={(operation) => void resolveEnded(turn, request, operation)}
                                  onDismiss={async () => {
                                    await api(endpoint + `/turns/${turn.id}/decision-resolutions`, {
                                      method: "POST", body: JSON.stringify({ request_id: request, action: "dismissed" }),
                                    });
                                    const revision = ++decisionRevision.current;
                                    updateDecision(turn.id, request, { resolved: "dismissed" });
                                    const latest = await fetchConversation(endpoint);
                                    if (revision === decisionRevision.current) setData(latest);
                                  }}
                                />
                              ))}
                              {hasDetails && (
                                <ExecutionDetailsPanel summary={counts ? `${t("executionDetails")} · ${counts}` : t("executionDetails")}>
                                  {() => (
                                    <ExecutionTimeline
                                    key={data.viewer_id}
                                    viewerId={data.viewer_id}
                                      events={turnActivity}
                                      decisions={turn.decisions}
                                      turnState={turn.state}
                                      usage={turn.usage}
                                      stateLabel={t(turn.state)}
                                      deciderName={ownerName}
                                    deciders={data.members}
                                    />
                                  )}
                                </ExecutionDetailsPanel>
                              )}
                            </>
                          );
                        })()}
                        {turn && m?.role !== "user" && (
                          <>
                            {(active(turn.state) || turn.state === "held") && (
                              <p
                                role="status"
                                className="flex items-center gap-2 text-xs text-muted-foreground"
                              >
                                <span className="size-1.5 animate-pulse rounded-full bg-current" />
                                {data.kind === "group" && ["queued", "held"].includes(turn.state)
                                  ? commonText("conversations:queueGroupWaiting", {
                                    agent: data.agents.find(agent => (agent.room_agent_id ?? agent.id) === turn.agent_id || agent.id === turn.agent_id)?.name || t("agent"),
                                  })
                                  : turn.state === "waiting" && turn.error ? turn.error : t(turn.state)}
                              </p>
                            )}
                            {(turn.state === "retry_wait" || (runnable && turn.retry?.can_retry)) && (
                              <div data-turn-retry={turn.id} className="space-y-1.5">
                                {turn.state === "retry_wait" && <div className="flex flex-wrap items-center gap-x-2 text-xs text-muted-foreground">
                                  <span role="status">{t("retry_wait")}</span>
                                  {turn.retry && <RetryCountdown retry={turn.retry} />}
                                </div>}
                                {runnable && (turn.retry?.can_cancel || turn.retry?.can_retry) && (
                                  <div className="flex flex-wrap gap-2">
                                    {turn.state === "retry_wait" && turn.retry.can_cancel && (
                                      <Button type="button" variant="outline" size="sm" className="min-h-11" disabled={busy}
                                        onClick={() => stopTurn(turn.id)}>{t("cancelRetry")}</Button>
                                    )}
                                    {turn.retry.can_retry && (
                                      <ManualRetry availableAt={turn.retry.manual_after} busy={busy}
                                        onRetry={() => void act(`/turns/${turn.id}/retries`)} />
                                    )}
                                  </div>
                                )}
                              </div>
                            )}
                            {turn.state !== "retry_wait" && (["failed", "interrupted", "timed_out", "cancelled"].includes(turn.state) || (turn.error && turn.state !== "waiting")) && (
                              <div data-turn-failure={turn.id} className="space-y-1.5">
                                <p role="status" className="break-words text-sm text-destructive">
                                  {turn.error && turn.error_reset_at
                                    ? commonText("conversations:usageLimitReset", {
                                      error: turn.error,
                                      time: formatDate(turn.error_reset_at * 1000, timezone, "datetime", i18n.language),
                                    })
                                    : turn.error || t(turn.state)}
                                </p>
                                {/* A conversation in a chosen directory does not move by itself; the user may. */}
                                {turn.error_key === "conversations.hostUnavailable" && permissions.has("conversations.run") && turn.id === (data.kind === "group" ? data.turns.filter(item => item.agent_id === turn.agent_id).at(-1)?.id : lastTurn?.id) && (
                                  <Button type="button" variant="outline" size="sm" className="min-h-11" disabled={busy || data.turns.some(item => active(item.state))} onClick={() => void act("/host-releases", data.kind === "group" ? { agent_id: turn.agent_id } : {})}>
                                    {t("useAnotherHost")}
                                  </Button>
                                )}
                                {turn.purpose === "introduction" && <>
                                  {turn.introduction_retry_warning && <p className="break-words text-xs text-muted-foreground">{turn.introduction_retry_warning}</p>}
                                  {turn.can_retry_introduction && runnable ? <Button type="button" variant="outline" size="sm" className="min-h-11" disabled={busy || !!current} onClick={() => void retryIntroduction(turn)}><RotateCcw className="size-3.5" />{t("retryIntroduction")}</Button> : turn.introduction_retry_reason && <p className="break-words text-xs text-muted-foreground">{turn.introduction_retry_reason}</p>}
                                </>}
                                {canContinueMissingSession && turn.id === lastTurn?.id && (
                                  <Button type="button" variant="outline" size="sm" className="min-h-11"
                                    disabled={busy || !!current}
                                    onClick={() => void act(`/turns/${turn.id}/continuations`, { client_id: `native-continuation-${turn.id}` })}>
                                    <RotateCcw className="size-3.5" />{t("continueInNewSession")}
                                  </Button>
                                )}
                                {!turn.retry && turn.purpose !== "introduction" && !turn.can_continue_missing_session && data.kind === "private" && runnable && retryable && turn.id === lastTurn?.id && (
                                  <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
                                    <Button type="button" variant="ghost" size="sm" className="min-h-11 px-2 text-foreground" disabled={busy || !!current} onClick={() => void send(turn)}>
                                      <RotateCcw className="size-3.5" />{t("retryLastTurn")}
                                    </Button>
                                    <span className="text-xs text-muted-foreground">{t("retryEffectsHint")}</span>
                                  </div>
                                )}
                              </div>
                            )}
                          </>
                        )}
                      </div>
                    </div>
                    {m && !m.retracted_at && (
                      <div data-message-actions className={`${own ? "ml-auto justify-end" : "ml-11"} ${pressed === m.id ? "" : "max-sm:hidden"} flex w-[calc(100%-2.75rem)] items-center text-muted-foreground sm:absolute sm:right-2 sm:top-0 sm:ml-0 sm:w-auto sm:rounded-md sm:border sm:bg-background sm:p-0.5 sm:shadow-sm sm:opacity-0 sm:group-hover/message:opacity-100 sm:group-focus-within/message:opacity-100`}>
                        {m.prompt && <CopyMessage text={m.prompt} />}
                        <Button
                          type="button"
                          size="icon"
                          variant="ghost"
                          className="size-7"
                          aria-label={t("reply")}
                          title={t("reply")}
                          disabled={!runnable}
                          onClick={() => {
                            setThread(m.id);
                            requestAnimationFrame(() =>
                              document
                                .querySelector<HTMLTextAreaElement>("#conversation-message")
                                ?.focus({ preventScroll: true }),
                            );
                          }}
                        >
                          <MessageSquare className="size-3.5" />
                        </Button>
                        <Button
                          type="button"
                          size="icon"
                          variant="ghost"
                          className="size-7"
                          aria-label={t(
                            m.saved ? "unsaveMessage" : "saveMessage",
                          )}
                          title={t(m.saved ? "unsaveMessage" : "saveMessage")}
                          aria-pressed={!!m.saved}
                          disabled={busy}
                          onClick={() =>
                            void mutateMessage(
                              m,
                              m.saved ? "DELETE" : "PUT",
                              "/saved",
                            )
                          }
                        >
                          <Bookmark
                            className={`size-3.5 ${m.saved ? "fill-current" : ""}`}
                          />
                        </Button>
                        {own && runnable && (
                          <>
                            <Button
                              type="button"
                              size="icon"
                              variant="ghost"
                              className="size-7"
                              aria-label={t("editMessage")}
                              title={t("editMessage")}
                              disabled={
                                busy || data.turns.some((v) => active(v.state))
                              }
                              onClick={() => {
                                setEditDraft(m.prompt);
                                setActionError("");
                                setMessageAction({
                                  message: m,
                                  action: "edit",
                                });
                              }}
                            >
                              <Pencil className="size-3.5" />
                            </Button>
                            <Button
                              type="button"
                              size="icon"
                              variant="ghost"
                              className="size-7"
                              aria-label={t("retractMessage")}
                              title={t("retractMessage")}
                              disabled={
                                busy || data.turns.some((v) => active(v.state))
                              }
                              onClick={() => {
                                setActionError("");
                                setMessageAction({
                                  message: m,
                                  action: "retract",
                                });
                              }}
                            >
                              <Undo2 className="size-3.5" />
                            </Button>
                          </>
                        )}
                      </div>
                    )}
                    {m && (m.role === "user" || m.role === "relay") && forest.has(m.id) && (
                      <div className={`min-w-0 basis-full ${own ? "flex justify-end" : "sm:ps-12"}`}>
                        <RunTreeBlock roots={forest.get(m.id)!} group={data.kind === "group"} onOpen={openRun} />
                      </div>
                    )}
                  </article>
                </Fragment>
              );
            })}
          {(activity === "allMessages" || activity === "pending") && data.action_cards
            ?.filter(card => activity !== "pending" || card.state === "pending")
            .map(card => (
              <section key={card.id} data-inbox-target={`card:${card.id}`} aria-label={t("actionCardCreateGroup")} className="my-3 min-w-0 space-y-2 rounded-lg border bg-card p-3 text-sm">
                <h3 className="font-semibold">{t("actionCardCreateGroup")}</h3>
                {card.title && <p className="[overflow-wrap:anywhere]">{card.title}</p>}
                <p className="text-muted-foreground [overflow-wrap:anywhere]">{[...card.targets.map(agent => agent.name), ...card.members].join(", ")}</p>
                {card.state === "pending" ? (
                  <ActionCardDecision
                    endpoint={endpoint + `/action-cards/${card.id}`}
                    canCreate={permissions.has("conversations.create")}
                    canFeedback={card.can_feedback === true && runnable}
                    busy={busy}
                    onDecision={submit => void act(`/action-cards/${card.id}/decisions`, { submit })}
                  />
                ) : card.state === "submitted" ? (
                  <a className="inline-flex min-h-11 items-center text-primary underline"
                    href={`/${i18n.language}/workspaces/${encodeURIComponent(workspace)}/conversations/${encodeURIComponent(card.result_id)}`}
                    onClick={event => {
                      if (!onOpenConversation || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
                      event.preventDefault();
                      onOpenConversation(card.result_id);
                    }}>{t("actionCardOpenGroup")}</a>
                ) : (
                  <p role="status">{t(card.state === "rejected" ? "actionCardRejected" : "actionCardExpired")}</p>
                )}
              </section>
            ))}
          {(activity === "allMessages" || activity === "pending") && data.reminders
            ?.filter(reminder => activity !== "pending" || reminder.state === "due")
            .map(reminder => {
              const available = reminder.state === "scheduled" || reminder.state === "due";
              const change = (operation: "snooze" | "cancel" | "complete") => void act(
                `/reminders/${reminder.id}`, { operation, version: reminder.version }, undefined, "PATCH",
              );
              return (
                <section key={reminder.id} data-inbox-target={`reminder:${reminder.id}`} className="my-3 min-w-0 space-y-2 rounded-lg border bg-card p-3 text-sm" aria-label={t("reminder")}>
                  <h3 className="font-semibold [overflow-wrap:anywhere]">{reminder.title}</h3>
                  <p className="text-muted-foreground">
                    {t(`reminderState.${reminder.state}`)} · {formatDate(reminder.due_at, timezone, "datetime", i18n.language)}
                  </p>
                  {reminder.triggered_at > 0 && <p className="text-muted-foreground">{t("reminderTriggered")} · {formatDate(reminder.triggered_at, timezone, "datetime", i18n.language)}</p>}
                  {available && <div className="flex flex-wrap gap-2">
                    {reminder.state === "due" && <Button className="min-h-11" disabled={busy} onClick={() => change("complete")}>{t("reminderComplete")}</Button>}
                    <Button className="min-h-11" variant="outline" disabled={busy} onClick={() => change("snooze")}>{t("reminderSnooze")}</Button>
                    <Button className="min-h-11" variant="ghost" disabled={busy} onClick={() => change("cancel")}>{t("reminderCancel")}</Button>
                  </div>}
                </section>
              );
            })}
          {activity === "allMessages" && outgoing.map(message => (
            <article key={message.client_id} className="my-3 flex min-w-0 flex-col items-end gap-1 px-2">
              <div className="max-w-[85%] min-w-0 rounded-xl bg-primary/10 px-3 py-2 text-sm">
                <p className="whitespace-pre-wrap [overflow-wrap:anywhere]">{message.prompt}</p>
                {message.attachments.map((attachment, index) => <AttachmentView key={index} attachment={attachment} endpoint={endpoint} />)}
              </div>
              {message.error ? <div className="flex max-w-full flex-wrap items-center gap-2 text-xs text-destructive">
                <span role="alert">{t("messageSendFailed")} {message.error}</span>
                <Button type="button" size="sm" variant="ghost" className="min-h-11" disabled={busy || !runnable || (!!current && data.kind !== "group")} onClick={() => void deliver(message)}>{t("resendMessage")}</Button>
              </div> : !message.receipt && <span role="status" className="text-xs text-muted-foreground">{t("messageSending")}</span>}
            </article>
          ))}
        </div>
      </div>
      {mainFeed && !following && (
        <Button
          variant="secondary"
          size="sm"
          className="min-h-11 shrink-0 self-center shadow-sm"
          onClick={() => { reading.resume(); scroll.current?.focus({ preventScroll: true }); }}
        >
          <ArrowDown className="size-3.5" />
          {t(reading.newBelow ? "newMessagesBelow" : "latestMessages")}
        </Button>
      )}
      {data.state === "archived" && (
        <p role="status" className="px-3 text-sm text-muted-foreground sm:px-6">{t("archived")}</p>
      )}
      {data.kind === "group" && data.turns.some(turn => turn.state === "held") && (
        <HeldRelays endpoint={endpoint} onChanged={async () => setData(await fetchConversation(endpoint))} />
      )}
      {runView && (
        <RunThreadPanel
          endpoint={endpoint}
          root={runView.root}
          node={runView.node}
          nodes={[...knownNodes.values()]}
          events={events}
          indexes={indexes}
          turnEvents={turnLive}
          openState={executionOpen}
          target={runTarget}
          scrollPositions={runScroll}
          onOpenNode={openRun}
          approval={turnId => { const turn = data.turns.find(item => item.id === turnId); return turn ? executionApproval(turn) : () => null; }}
          question={turnId => { const turn = data.turns.find(item => item.id === turnId); return turn ? executionQuestion(turn) : () => null; }}
          canAct={(turnId) => permissions.has("conversations.run") && data.turns.find((turn) => turn.id === turnId)?.owner_id === data.viewer_id}
          reassignAgents={data.agents.filter(agent => agent.state === "active" && !blockedTargets([agent.id])).map(agent => ({ id: agent.room_agent_id ?? agent.id, name: agent.name }))}
          onSelect={selectRunNode}
          onClose={closeRun}
          onQueue={async (text, turnId) => {
            if (data.kind === "group") return runMessage(text, turnId);
            if (serverEnabled) return send(undefined, { prompt: text, targets: [] }, "queue");
            if (queueView?.enabled !== false) return false;
            if (draft.trim() && draft !== text) return false;
            setDraft(text);
            setQueue({ after: turnId, state: "waiting" });
            return true;
          }}
          onMessage={runMessage}
        />
      )}
      <div className={`shrink-0 px-3 pb-[max(0.75rem,env(safe-area-inset-bottom))] pt-2 sm:px-6 sm:pb-5 ${background.length ? "[&_[data-composer-queue]]:max-h-[15dvh] [&_[data-composer-queue]]:overflow-auto" : ""}`}>
        <ConversationWork workspace={workspace} conversation={id} me={data.viewer_id} permissions={permissions} refreshKey={`${data.turns.length}:${data.turns.at(-1)?.state ?? ""}`} />
        {error && (
          <InlineAlert className="mb-2" onDismiss={() => setError("")}>
            {error}
          </InlineAlert>
        )}
        <BackgroundStrip key={endpoint} items={background} onOpen={openRun}
          answered={data.turns.flatMap(turn => {
            const index = indexes.get(turn.id);
            if (!index?.backgroundWaiting) return [];
            return [{
              id: turn.id,
              agent: data.kind === "group" ? knownNodes.get(index.root)?.agent_name : undefined,
              count: index.runningBackground,
              canStop: permissions.has("conversations.run") && turn.owner_id === data.viewer_id,
              stopping: busy || turn.state === "stopping",
            }];
          })}
          onStop={stopTurn}
          queued={!!localQueue || !!queueView?.items.length} />
        {queueOwner && serverQueue.error && <InlineAlert action={
          <button type="button" className="min-h-11 underline" onClick={() => void serverQueue.read().catch(() => {})}>
            {t("queueReload")}
          </button>
        }>{serverQueue.error}</InlineAlert>}
        {queueView && (serverEnabled || queueView.items.length > 0) &&
          <ConversationQueue key={endpoint + ":" + data.viewer_id} endpoint={endpoint} viewer={data.viewer_id}
            view={queueView} read={serverQueue.read} write={serverQueue.write} apply={serverQueue.apply}
            canSteer={!!steerSupported} background={!!background.length}
            disabled={busy || data.state === "archived"} blocked={queueWait}
            replies={data.messages.filter(message => !message.retracted_at).map(message => ({
              id: message.id, text: message.prompt || message.attachments?.map(file => file.name).join(", ") || t("attach"),
            }))}
            recover={recoverQueueDraft} />}
        {!permissions.has("conversations.run") ? (
          // Like messaging apps: say plainly that this member cannot send, instead of an inert input.
          <p data-read-only-composer role="status" className="rounded-2xl border bg-muted px-4 py-3 text-center text-sm text-muted-foreground">{t("readOnlyComposer")}</p>
        ) : (<>
          {data.kind !== "group" && <ContextUsage turns={data.turns} />}
          {draftNotice}
          <Composer
            key={endpoint}
            editWhileSending
            endpoint={endpoint}
            uploadOwner={viewer}
            draft={{
              prompt: draft,
              attachments,
              targets,
              mentions,
              reply_to: thread,
            }}
            onChange={value => changeComposer(previous => ({ ...value, reply_to: previous.reply_to ?? "" }))}
            reply={thread ? (() => {
              const message = data.messages.find((m) => m.id === thread);
              return {
                name: message?.sender_name || data.agents?.find((a) => a.id === message?.agent_id)?.name || t("agent"),
                text: message?.retracted_at || !message ? t("retracted") : message.prompt || message.attachments?.map((a) => a.name).join(", ") || t("attach"),
              };
            })() : undefined}
            onCancelReply={() => setThread("")}
            onSend={async () => { await send(); }}
            serverQueue={serverEnabled ? {
              canSteer: !!canSteerDraft,
              canSteerHead: !!head && !headSteerReason,
              headSteerReason,
              onAction: action => { void send(undefined, undefined, action); },
              onHead: () => { void steerHead(); },
            } : undefined}
            queue={localQueue ? {
              state: localQueue.state,
              onCancel: () => setQueue(undefined),
              onSendNow: () => { setQueue(undefined); void send(); },
            } : undefined}
            disabled={!runnable || (!serverEnabled && data.kind === "private" && blockedTargets([]))}
            busy={busy}
            current={current}
            steers={canSteerDraft}
            group={data.kind === "group"}
            agents={(data.agents ?? []).filter(agent => targets.includes(agent.id) || !blockedTargets([agent.id]))}
            people={[...new Map([...data.members, ...(data.shared_members ?? [])].map(member => [member.id, member])).values()].filter(member => member.id !== data.viewer_id)}
            onStop={() => {
              if (current) stopTurn(current.id);
            }}
          />
        </>)}
      </div>
      </div>
      <Dialog.Root
        open={!!messageAction}
        onOpenChange={(open) => {
          if (!open && !busy) setMessageAction(undefined);
        }}
      >
        <Dialog.Portal>
          <Dialog.Overlay className="fixed inset-0 z-50 bg-black/40" />
          <Dialog.Content
            aria-describedby={undefined}
            className="fixed left-1/2 top-1/2 z-50 w-[min(34rem,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 space-y-4 rounded-lg border bg-background p-5 shadow-lg"
          >
            <Dialog.Title className="font-semibold">
              {t(
                messageAction?.action === "edit"
                  ? "editMessage"
                  : "retractMessage",
              )}
            </Dialog.Title>
            <p className="text-sm text-muted-foreground">
              {t(
                messageAction?.action === "edit"
                  ? "editHistoryHelp"
                  : "retractConfirm",
              )}
            </p>
            {messageAction?.action === "edit" && (
              <textarea
                aria-label={t("editMessage")}
                className="min-h-36 w-full resize-y rounded-md border bg-background p-3 text-sm"
                value={editDraft}
                maxLength={48000}
                disabled={busy}
                onChange={(e) => setEditDraft(e.target.value)}
              />
            )}
            {actionError && (
              <InlineAlert>{actionError}</InlineAlert>
            )}
            <div className="flex justify-end gap-2">
              <Button
                variant="outline"
                disabled={busy}
                onClick={() => setMessageAction(undefined)}
              >
                {t("close")}
              </Button>
              <Button
                variant={
                  messageAction?.action === "retract"
                    ? "destructive"
                    : "default"
                }
                disabled={
                  busy ||
                  (messageAction?.action === "edit" && !editDraft.trim())
                }
                onClick={() => {
                  if (messageAction)
                    void mutateMessage(
                      messageAction.message,
                      messageAction.action === "edit" ? "PATCH" : "DELETE",
                      "",
                      {
                        version: messageAction.message.version,
                        prompt:
                          messageAction.action === "edit"
                            ? editDraft
                            : undefined,
                      },
                    );
                }}
              >
                {t(
                  messageAction?.action === "edit"
                    ? "saveChanges"
                    : "retractMessage",
                )}
              </Button>
            </div>
          </Dialog.Content>
        </Dialog.Portal>
      </Dialog.Root>
      <Dialog.Root
        open={memberPicker}
        onOpenChange={(open) => {
          if (!busy) setMemberPicker(open);
        }}
      >
        <Dialog.Portal>
          <Dialog.Overlay className="fixed inset-0 z-50 bg-black/40" />
          <Dialog.Content
            aria-describedby={undefined}
            className="fixed left-1/2 top-1/2 z-50 flex max-h-[85dvh] w-[min(34rem,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 flex-col gap-4 rounded-lg border bg-background p-5 shadow-lg"
          >
            <Dialog.Title className="font-semibold">
              {t("manageMembers")}
            </Dialog.Title>
            <Input
              aria-label={t("memberSearch")}
              placeholder={t("memberSearch")}
              value={memberSearch}
              onChange={(e) => setMemberSearch(e.target.value)}
            />
            <div className="min-h-0 space-y-4 overflow-auto">
              {[
                {
                  label: "people",
                  options: memberOptions,
                  ids: memberIds,
                  set: setMemberIds,
                },
                {
                  label: "agent",
                  options: agentOptions,
                  ids: agentIds,
                  set: setAgentIds,
                },
              ].map(({ label, options, ids, set }) => (
                <fieldset key={label} className="space-y-1">
                  <legend className="mb-2 text-sm font-medium">
                    {t(label)}
                  </legend>
                  {options
                    .filter((p) =>
                      p.name
                        .toLocaleLowerCase()
                        .includes(memberSearch.toLocaleLowerCase()),
                    )
                    .map((p) => (
                      <label
                        key={p.id}
                        className="flex min-h-10 items-center gap-3 rounded-md px-2 text-sm hover:bg-muted"
                      >
                        <input
                          type="checkbox"
                          checked={ids.includes(p.id)}
                          disabled={
                            busy ||
                            (label === "people" && p.id === data.owner_id)
                          }
                          onChange={(e) =>
                            set(
                              e.target.checked
                                ? [...ids, p.id]
                                : ids.filter((id) => id !== p.id),
                            )
                          }
                        />
                        {p.name}
                      </label>
                    ))}
                </fieldset>
              ))}
            </div>
            {actionError && (
              <InlineAlert>{actionError}</InlineAlert>
            )}
            <div className="flex justify-end gap-2">
              <Button
                variant="outline"
                disabled={busy}
                onClick={() => setMemberPicker(false)}
              >
                {t("close")}
              </Button>
              <Button disabled={busy} onClick={() => void saveMembers()}>
                {t("saveChanges")}
              </Button>
            </div>
          </Dialog.Content>
        </Dialog.Portal>
      </Dialog.Root>
    </section>
    </StepOutputFeed.Provider>
  );
}

/** The model a private conversation runs with; an Agent without a model is called out. */
function ModelLabel({ model, hasModel }: { model: string; hasModel?: boolean | undefined }) {
  if (hasModel === false) return <span className="text-amber-700 dark:text-amber-400">{t("noModel")}</span>;
  return <>{model || t("nativeModel")}</>;
}
