import { useEffect, useEffectEvent, useRef, useState } from "react";
import { api, ApiError } from "../../shared/api/api";
import { queryString } from "../../shared/api/resource";
import { AutoForm } from "../../shared/forms/auto-form";
import { currentLocale } from "../../shared/i18n/locale";
import { formatDate, useWorkspaceTimezone } from "../../shared/timezone";
import { IdentityAvatar } from "../../shared/ui/identity-avatar";
import { conversationText as t } from "./resource-config";
import { CollapsibleMessage } from "./CollapsibleMessage";
import { ConversationMessage } from "./ConversationMarkdown";
import { Composer, type ComposerDraft } from "./Composer";
import { Button } from "../../shared/ui/button";
import { chatReason, terminalRequestId, type ChatBlock, type ChatReceipt, type ChatUpdate } from "./terminal-chat";

interface Block { line_offset: number; block_no: number; role: string; body: string; created_at?: number }
type Delivery = ChatReceipt["result"] | { status: "queued" };
interface Pending { id: string; body: string; receipt: Delivery }

function readPending(key: string): Pending[] {
  try { return JSON.parse(sessionStorage.getItem(key) ?? "[]"); } catch { return []; }
}

function writePending(key: string, items: Pending[]) {
  try { sessionStorage.setItem(key, JSON.stringify(items)); } catch { /* Storage can be disabled. */ }
}

export function TerminalHistory({ endpoint, active, revision, waiting, agentId, agentName, onRevoked,
  chat, generation, writable, goToTerminal }: {
  endpoint: string; active: boolean; revision: number; waiting: boolean;
  agentId: string | undefined; agentName: string | undefined;
  onRevoked: () => void;
  chat?: ChatUpdate | undefined; generation: number; writable: boolean; goToTerminal: () => void;
}) {
  const [blocks, setBlocks] = useState<Block[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [offline, setOffline] = useState(false);
  const tail = useRef<Block>(null);
  const revoke = useEffectEvent(onRevoked);
  const timezone = useWorkspaceTimezone();
  const storageKey = "terminal-chat/" + endpoint + "/" + generation;
  const [saved] = useState(() => readPending(storageKey));
  const [draft, setDraft] = useState<ComposerDraft>(() => ({
    prompt: saved.filter(item => item.receipt.status === "queued").map(item => item.body).join("\n\n"),
    attachments: [],
  }));
  const [pending, setPending] = useState(() => saved.filter(item => item.receipt.status !== "queued"));
  const latest = useRef(pending);
  const [rejected, setRejected] = useState<ChatBlock>();
  const [editing, setEditing] = useState<string>();
  const [dismissing, setDismissing] = useState<string>();
  const [dismissFailed, setDismissFailed] = useState<string>();
  const posting = useRef(false);
  const busyConnection = useRef<string>(undefined);
  const synced = useRef(new Set<string>());
  const receipt = chat?.chat.receipt;
  const connection = chat?.connection_id;
  const liveReason = chat?.chat.reason;
  const slash = draft.prompt.trimStart().startsWith("/");
  const sends = writable && !!connection && liveReason !== "unsupported";
  const canQueue = sends && (liveReason === null || liveReason === "busy" || liveReason === "pending");
  const reason = slash ? "slash" : (liveReason === "busy" ? undefined : liveReason) ?? rejected;

  const updatePending = (change: (items: Pending[]) => Pending[]) => {
    const next = change(latest.current);
    latest.current = next;
    writePending(storageKey, next.filter(item => item.receipt.status !== "sent" || item.receipt.line_offset == null));
    setPending(next);
  };
  const restore = (body: string) => setDraft(current => ({ ...current,
    prompt: [body, current.prompt].filter(Boolean).join("\n\n"),
  }));
  const applyReceipt = (reply: ChatReceipt) => {
    const item = latest.current.find(item => item.id === reply.send_id);
    if (!item || item.receipt.status === "queued" || reply.result.status === "sending"
      || item.receipt.status === "sent" && (reply.result.status !== "sent" || item.receipt.line_offset != null)) return;
    const result = reply.result;
    if (result.status === "not_sent" && result.reason === "busy") {
      busyConnection.current = connection;
      updatePending(items => items.map(current => current.id === item.id
        ? { ...current, id: terminalRequestId(), receipt: { status: "queued" } } : current));
    } else if (result.status === "dismissed") {
      updatePending(items => items.filter(current => current.id !== item.id));
    } else if (result.status === "never_admitted" || result.status === "not_sent") {
      updatePending(items => items.filter(current => current.id !== item.id));
      restore(item.body);
      if (result.status === "not_sent") setRejected(result.reason);
    } else {
      updatePending(items => items.map(current => current.id === item.id ? { ...current, receipt: result } : current));
    }
  };
  const finish = useEffectEvent(applyReceipt);
  useEffect(() => { if (receipt) finish(receipt); }, [receipt]);
  useEffect(() => {
    if (!connection) {
      // A reload or disconnect may lose the only channel that could finish the send.
      if (latest.current.some(item => item.receipt.status === "sending")) {
        updatePending(items => items.map(item => item.receipt.status === "sending"
          ? { ...item, receipt: { status: "unconfirmed" } } : item));
      }
      return;
    }
    const controller = new AbortController();
    const recover = async () => {
      const restored = latest.current.filter(item => item.receipt.status !== "queued"
        && !(item.receipt.status === "sent" && item.receipt.line_offset != null));
      for (const item of restored) {
        if (controller.signal.aborted) return;
        if (synced.current.has(connection + "/" + item.id)) continue;
        try {
          const reply = await api<ChatReceipt>(endpoint
            + "/message-receipts/" + item.id + queryString({ generation }), { signal: controller.signal });
          if (controller.signal.aborted) return;
          if (reply.result.status === "not_sent" || reply.result.status === "never_admitted"
            || reply.result.status === "dismissed"
            || reply.result.status === "sent" && reply.result.line_offset != null) {
            synced.current.add(connection + "/" + item.id);
          }
          finish(reply);
        } catch {
          if (!controller.signal.aborted) finish({ send_id: item.id, result: { status: "unconfirmed" } });
        }
      }
    };
    void recover();
    const interval = setInterval(() => { if (!posting.current) void recover(); }, 3000);
    return () => { controller.abort(); clearInterval(interval); };
  }, [connection, endpoint, generation]);

  const dispatch = useEffectEvent(async () => {
    if (liveReason !== null) { busyConnection.current = undefined; return; }
    if (!active || !connection || !writable || rejected || posting.current || busyConnection.current === connection || editing
      || latest.current.some(item => item.receipt.status === "sending" || item.receipt.status === "unconfirmed")) return;
    const next = latest.current.find(item => item.receipt.status === "queued");
    if (!next) return;
    posting.current = true;
    updatePending(items => items.map(item => item.id === next.id ? { ...item, receipt: { status: "sending" } } : item));
    try {
      const reply = await api<ChatReceipt>(endpoint + "/messages", {
        method: "POST", headers: { "x-terminal-connection": connection },
        body: JSON.stringify({ generation, request_id: next.id, text: next.body }),
      });
      posting.current = false;
      finish(reply.send_id === next.id && reply.result.status !== "sending" ? reply
        : { send_id: next.id, result: { status: "unconfirmed" } });
    } catch {
      posting.current = false;
      finish({ send_id: next.id, result: { status: "unconfirmed" } });
    }
  });
  useEffect(() => { void dispatch(); }, [active, connection, liveReason, writable, pending, editing, rejected]);

  const submit = () => {
    if (!canQueue || slash || !draft.prompt.trim()) return;
    setRejected(undefined);
    updatePending(items => [...items, { id: terminalRequestId(), body: draft.prompt, receipt: { status: "queued" } }]);
    setDraft({ prompt: "", attachments: [] });
  };
  const dismiss = async (id: string) => {
    setDismissing(id);
    setDismissFailed(undefined);
    try {
      const reply = await api<ChatReceipt>(endpoint + "/message-receipts/" + id
        + queryString({ generation }), { method: "DELETE" });
      if (reply.send_id !== id || reply.result.status === "sending" || reply.result.status === "unconfirmed") {
        setDismissFailed(id);
      } else {
        applyReceipt(reply);
      }
    } catch {
      setDismissFailed(id);
    } finally {
      setDismissing(undefined);
    }
  };

  const matches = new Map<number, Pending>();
  for (const item of pending) {
    if (item.receipt.status === "sent" && item.receipt.line_offset != null)
      matches.set(item.receipt.line_offset, item);
  }
  const optimistic = pending.filter(item => item.receipt.status !== "sent" || item.receipt.line_offset == null
    || !blocks.some(row => row.role === "user" && row.block_no === 0 && row.line_offset ===
      (item.receipt.status === "sent" ? item.receipt.line_offset : null)));

  useEffect(() => {
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    let fetching = false;
    const update = async () => {
      if (fetching) return;
      fetching = true;
      try {
        do {
          const { items } = await api<{ items: Block[] }>(`${endpoint}/messages${queryString({
            line_offset: tail.current?.line_offset, block_no: tail.current?.block_no, limit: 100,
          })}`, { signal: controller.signal });
          if (controller.signal.aborted) return;
          setOffline(false);
          setLoaded(true);
          if (items.length) {
            tail.current = items.at(-1)!;
            setBlocks(previous => {
              const last = previous.at(-1);
              return [...previous, ...items.filter(item => !last || item.line_offset > last.line_offset ||
                (item.line_offset === last.line_offset && item.block_no > last.block_no))];
            });
          }
          if (items.length < 100) break;
        } while (!controller.signal.aborted);
      } catch (cause) {
        if (controller.signal.aborted) return;
        if (cause instanceof ApiError && [401, 403, 404].includes(cause.status)) {
          setBlocks([]);
          revoke();
          return;
        }
        setOffline(true);
      } finally {
        fetching = false;
        if (!controller.signal.aborted) timer = setTimeout(update, 3000);
      }
    };
    void update();
    return () => { controller.abort(); clearTimeout(timer); };
  }, [endpoint, revision]);

  const feed = [...blocks.map(block => ({ ...block, key: block.block_no === 0
    ? (block.role === "user" ? matches.get(block.line_offset)?.id : undefined) ?? `${block.line_offset}/0`
    : `${block.line_offset}/${block.block_no}`, send: undefined })),
  ...optimistic.map(item => ({ role: "user", body: item.body, key: item.id, created_at: undefined, send: item.receipt }))];
  return <section hidden={!active} className={`${active ? "flex" : ""} min-h-0 min-w-0 flex-1 flex-col overflow-hidden`} aria-label={t("terminalChat")}>
    <div className="conversation-feed min-h-0 min-w-0 flex-1 overflow-y-auto px-3 py-3">
      <div className="mx-auto grid max-w-3xl gap-3">
        {!sends && <p className="text-sm text-muted-foreground">{t("terminalReplyInTerminal")}</p>}
        {offline ? <p role="status">{t("terminalOffline")}</p>
          : !loaded ? <p role="status">{t("terminalLoading")}</p>
          : blocks.length === 0 && <p role="status">{t(waiting ? "terminalWaiting" : "terminalEmpty")}</p>}
        <ol className="min-w-0">
          {feed.map(block => {
            const own = block.role === "user";
            const date = block.created_at ? new Date(block.created_at) : undefined;
            return <li key={block.key}
              className={`relative my-2 flex min-w-0 gap-2.5 rounded-lg px-1 py-1.5 sm:px-3 ${own ? "justify-end" : ""}`}>
              {!own && <IdentityAvatar kind="agent" id={agentId || ""} name={agentName || t("agent")} className="mt-0.5 size-10" />}
              <div data-message-bubble className={`min-w-0 rounded-xl border px-3 py-2.5 shadow-xs sm:px-4 ${own
                ? "flex w-fit max-w-[85%] flex-col rounded-tr-sm border-primary/30 bg-primary/10 text-foreground"
                : "flex-1 rounded-tl-sm bg-card text-card-foreground"}`}>
                {(!own || date) && <div className={`flex flex-wrap items-center gap-x-2 text-xs text-muted-foreground ${own ? "order-last mt-1 justify-end" : "mb-1 min-h-6"}`}>
                  {!own && <span className="font-semibold text-foreground">{agentName || t("agent")}</span>}
                  {date && <time dateTime={date.toISOString()} title={formatDate(date, timezone, "datetime", currentLocale())}>
                    {formatDate(date, timezone, "time", currentLocale(), { hour: "2-digit", minute: "2-digit" })}
                  </time>}
                </div>}
                {editing === block.key && block.send?.status === "queued" ? <AutoForm onSubmit={event => {
                  event.preventDefault();
                  const body = new FormData(event.currentTarget).get("message");
                  if (typeof body !== "string" || !body.trim() || body.trimStart().startsWith("/")) return;
                  updatePending(items => items.map(item => item.id === block.key ? { ...item, body } : item));
                  setEditing(undefined);
                }}>
                  <textarea name="message" aria-label={t("terminalChatEdit")} defaultValue={block.body} />
                  <Button type="submit" className="min-h-11">{t("terminalChatSave")}</Button>
                  <Button type="button" className="min-h-11" onClick={() => setEditing(undefined)}>{t("terminalChatCancel")}</Button>
                </AutoForm> : own ? <CollapsibleMessage><p className="whitespace-pre-wrap break-words text-sm leading-relaxed">{block.body}</p></CollapsibleMessage>
                  : <ConversationMessage endpoint={endpoint} streaming={false}>{block.body}</ConversationMessage>}
                {block.send && <span className="mt-1 text-end text-xs text-muted-foreground" role="status">
                  {t(block.send.status === "sending" ? "terminalChatSending" : block.send.status === "sent"
                    ? "terminalChatSent" : block.send.status === "queued" ? "terminalChatQueued" : "terminalChatUnconfirmed")}
                </span>}
                {block.send?.status === "queued" && editing !== block.key && <div className="flex flex-wrap justify-end">
                  <Button type="button" variant="ghost" className="min-h-11" onClick={() => setEditing(block.key)}>{t("terminalChatEdit")}</Button>
                  <Button type="button" variant="ghost" className="min-h-11" onClick={() => updatePending(items => items.filter(item => item.id !== block.key))}>{t("terminalChatCancel")}</Button>
                </div>}
                {block.send?.status === "unconfirmed" && <div className="flex flex-wrap justify-end">
                  {dismissFailed === block.key && <p role="alert" className="w-full text-end text-sm text-destructive">{t("terminalChatDismissFailed")}</p>}
                  <Button type="button" variant="ghost" className="min-h-11" disabled={!sends || !!dismissing}
                    onClick={() => void dismiss(block.key)}>{t("terminalChatDismiss")}</Button>
                  <Button type="button" variant="ghost" className="min-h-11" onClick={goToTerminal}>{t("terminalChatGo")}</Button>
                </div>}
              </div>
            </li>;
          })}
        </ol>
      </div>
    </div>
    {sends && <div className="shrink-0 border-t p-2">
      {reason && <div role="status" className={`mx-auto mb-2 flex max-w-4xl flex-wrap items-center justify-between gap-x-2 text-sm ${reason === "waiting" ? "rounded-md border bg-muted p-2" : ""}`}>
        <span>{t(chatReason[reason])}</span>
        <Button type="button" variant="outline" className="min-h-11" onClick={goToTerminal}>{t("terminalChatGo")}</Button>
      </div>}
      <Composer endpoint={endpoint} messageId="terminal-chat-message" textOnly draft={draft}
        onChange={next => { setDraft(next); setRejected(undefined); }} onSend={async () => submit()}
        disabled={false} sendDisabled={!canQueue || slash}
        busy={false} group={false} agents={[]} onStop={() => {}} />
    </div>}
  </section>;
}
