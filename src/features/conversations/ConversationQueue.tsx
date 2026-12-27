import { useEffect, useId, useRef, useState } from "react";
import { ChevronDown, GripVertical, MoreHorizontal } from "lucide-react";
import { toast } from "sonner";
import { api, errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "../../shared/ui/dropdown-menu";
import { useCoarsePointer, usePhone } from "../../shared/ui/use-phone";
import { randomUUID } from "../../shared/uuid";
import { Composer, type ComposerDraft } from "./Composer";
import {
  editableQueueItem, isConflict, mergeBlock, moveQueueItem, queueReply, resumeQueue,
  type QueueContent, type QueueItem, type QueueView, type QueueWrite,
} from "./conversation-queue";
import { conversationText as t } from "./resource-config";

const reasons: Record<string, string> = {
  stopped: "queueStopped",
  unconfirmed: "queueUnconfirmed",
  "conversations.archived": "queueArchived",
  "conversations.interrupted": "queueInterrupted",
  "conversations.queueLastTurnFailed": "queueLastFailed",
  "conversations.queueUnresolved": "queueUnresolved",
  "conversations.queueWorktreeBusy": "queueWorktreeWait",
  "conversations.queueWorktreeUnavailable": "queueWorktreeUnavailable",
  "conversations.optionsChanged": "queueOptionsChanged",
};

const approval: Record<string, string> = {
  request: "approvalRequest",
  assisted: "approvalAssisted",
  yolo: "approvalYolo",
};

export function queueSteerBlock(item: QueueItem, supported: boolean) {
  if (item.options_changed) return t("queueOptionsChanged");
  if (item.editing) return t("queueOtherEditor");
  if (item.state !== "queued" || item.attachments.length || queueReply(item.reply_to) || !supported) return t("queueSteerUnavailable");
}

type Editor = { id: string; version: number; token?: string | undefined; draft: ComposerDraft; original: ComposerDraft };

function toDraft(content: QueueContent): ComposerDraft {
  const reply = queueReply(content.reply_to);
  return { prompt: content.prompt, attachments: content.attachments, ...(reply ? { reply_to: reply } : {}) };
}

export function ConversationQueue({
  endpoint, viewer, view, read, write, apply, canSteer, background, disabled, blocked, replies, recover,
}: {
  endpoint: string;
  viewer: string;
  view: QueueView;
  read: () => Promise<QueueView>;
  write: QueueWrite;
  apply: (view: QueueView) => void;
  canSteer: boolean;
  background: boolean;
  disabled: boolean;
  blocked: boolean;
  replies: readonly { id: string; text: string }[];
  recover: (draft: ComposerDraft) => boolean;
}) {
  const phone = usePhone();
  const coarse = useCoarsePointer();
  const listId = useId();
  const [expanded, setExpanded] = useState(false);
  const [drag, setDrag] = useState<{ id: string; was: string[] }>();
  const [announcement, announce] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [adopted, setAdopted] = useState<Record<string, number>>({});
  const [editor, setEditor] = useState<Editor>();
  const active = useRef<Editor | undefined>(undefined);
  const openRequest = useRef(0);
  const operation = useRef(false);
  const mounted = useRef(false);
  const latestRecover = useRef(recover);
  latestRecover.current = recover;
  const cards = view.items;
  const was = cards.map(card => card.id);
  const canOrder = cards.every(editableQueueItem) && !disabled && view.enabled;
  const changedOptions = (item: QueueItem) =>
    item.options_changed && !(item.reason === "conversations.optionsChanged" && adopted[item.id] === item.version);
  const mergeReason = mergeBlock(cards.map(item => ({ ...item, options_changed: changedOptions(item) })));
  const storageKey = (id: string) => "ui.chat.queueDraft:" + viewer + ":" + endpoint + ":" + id;
  function rememberDraft(id: string, draft?: ComposerDraft) {
    try {
      if (draft) sessionStorage.setItem(storageKey(id), JSON.stringify(draft));
      else sessionStorage.removeItem(storageKey(id));
    } catch { /* The open editor still keeps the draft. */ }
  }
  function draftFor(id: string): ComposerDraft | undefined {
    try { return JSON.parse(sessionStorage.getItem(storageKey(id)) ?? "null") ?? undefined; }
    catch { return undefined; }
  }
  function changeEditor(value?: Editor) {
    active.current = value;
    setEditor(value);
  }
  const claimPath = (id: string) => "/" + encodeURIComponent(id) + "/editing";
  function releaseClaim(id: string, token: string) {
    return api<QueueView>(endpoint + "/queue" + claimPath(id), {
      method: "DELETE", body: JSON.stringify({ token }), keepalive: true,
    });
  }
  function closeEditor() {
    openRequest.current++;
    const old = active.current;
    changeEditor(undefined);
    if (old?.token) void releaseClaim(old.id, old.token).then(apply).catch(() => {});
  }

  useEffect(() => {
    mounted.current = true;
    const release = () => {
      openRequest.current++;
      const old = active.current;
      if (old?.token) {
        active.current = { ...old, token: undefined };
        void releaseClaim(old.id, old.token).catch(() => {});
      }
    };
    const leave = () => { release(); setEditor(active.current); };
    window.addEventListener("pagehide", leave);
    return () => {
      mounted.current = false;
      window.removeEventListener("pagehide", leave);
      release();
    };
  }, [endpoint]);

  useEffect(() => {
    const id = editor?.id, token = editor?.token;
    if (!id || !token) return;
    let pending = false;
    const timer = setInterval(async () => {
      if (pending || active.current?.token !== token) return;
      pending = true;
      try {
        await write(claimPath(id), "POST", { token });
        if (active.current?.token !== token) await releaseClaim(id, token).catch(() => {});
      } catch (cause) {
        if (active.current?.token === token) {
          changeEditor({ ...active.current, token: undefined });
          setError(errorText(cause));
          void read().catch(() => {});
        }
      } finally { pending = false; }
    }, 20_000);
    return () => clearInterval(timer);
  }, [editor?.id, editor?.token, endpoint, read, write]);

  async function run(action: () => Promise<void>) {
    if (operation.current) return;
    operation.current = true;
    setBusy(true);
    setError("");
    try { await action(); }
    catch (cause) { if (mounted.current) setError(errorText(cause)); }
    finally {
      operation.current = false;
      if (mounted.current) setBusy(false);
    }
  }
  function begin(item: QueueItem, takeover = false) {
    void run(async () => {
      if (active.current?.id !== item.id) closeEditor();
      const token = randomUUID();
      const request = ++openRequest.current;
      try {
        const snapshot = await write(claimPath(item.id), "POST", { token, takeover });
        if (!mounted.current || request !== openRequest.current) {
          await releaseClaim(item.id, token).catch(() => {});
          return;
        }
        if (!snapshot.editing) throw new Error(t("queueEditLost"));
        const original = toDraft(snapshot.editing);
        changeEditor({ id: item.id, version: snapshot.editing.version, token, original,
          draft: draftFor(item.id) ?? original });
        setExpanded(true);
      } catch (cause) {
        if (isConflict(cause)) {
          const fresh = await read().catch(() => undefined);
          if (fresh && !fresh.items.some(next => next.id === item.id) && mounted.current) {
            const draft = draftFor(item.id) ?? toDraft(item);
            if (!latestRecover.current(draft)) {
              rememberDraft(item.id, draft);
              changeEditor({ id: item.id, version: item.version, original: draft, draft });
            } else rememberDraft(item.id);
          }
        }
        throw cause;
      }
    });
  }
  function changeDraft(draft: ComposerDraft) {
    if (!active.current) return;
    rememberDraft(active.current.id, draft);
    changeEditor({ ...active.current, draft });
  }
  function save() {
    return run(async () => {
      const old = active.current;
      if (!old?.token) return;
      try {
        await write("/" + encodeURIComponent(old.id), "PATCH", {
          token: old.token, version: old.version, prompt: old.draft.prompt,
          ...(JSON.stringify(old.draft.attachments) !== JSON.stringify(old.original.attachments)
            ? { attachments: old.draft.attachments } : {}),
          reply_to: old.draft.reply_to ?? null,
        });
        rememberDraft(old.id);
        closeEditor();
      } catch (cause) {
        if (isConflict(cause) && active.current?.token === old.token) {
          changeEditor({ ...old, token: undefined });
          void releaseClaim(old.id, old.token).catch(() => {});
          await read().catch(() => {});
        }
        throw cause;
      }
    });
  }
  function reOrder(before: string[], id: string, index: number) {
    const order = moveQueueItem(before, id, index);
    if (order.every((key, n) => key === before[n])) return;
    void run(async () => {
      try {
        await write("/order", "PUT", { was: before, order });
        announce(commonText("conversations:queueMoved", { position: index + 1, count: order.length }));
      } catch (cause) {
        if (isConflict(cause)) await read().catch(() => {});
        throw cause;
      }
    });
  }
  function remove(item: QueueItem) {
    void run(async () => {
      const retained = draftFor(item.id);
      let content: QueueContent | undefined = item.attachments.length ? undefined : item;
      if (item.attachments.length) {
        const token = randomUUID();
        try {
          const snapshot = await write(claimPath(item.id), "POST", { token });
          const captured = snapshot.editing;
          if (captured?.attachments.every(attachment => attachment.file_id)) content = captured;
        } finally {
          await releaseClaim(item.id, token).then(apply).catch(() => {});
        }
      }
      await write("/" + encodeURIComponent(item.id), "DELETE", { version: item.version });
      const draft = retained ?? (content && toDraft(content));
      rememberDraft(item.id);
      if (!draft) { toast.info(t("queueUndoUnavailable")); return; }
      toast(t("queueDeleted"), { action: { label: t("queueUndo"), onClick: () => {
        // An ordinary POST can deliver immediately if the turn ends before it reaches the server.
        if (mounted.current && latestRecover.current(draft)) {
          toast.info(t("queueUndoDraft"));
        } else {
          rememberDraft(item.id, draft);
          if (mounted.current) {
            closeEditor();
            changeEditor({ id: item.id, draft, original: draft, version: item.version });
          }
        }
      } } });
    });
  }
  function resume(id?: string) {
    const version = view.pause_version;
    void run(async () => {
      if (!id || view.paused) await resumeQueue(write, read, version, id);
      else {
        try { await write("/resume", "POST", { id, pause_version: version }); }
        catch (cause) {
          if (isConflict(cause)) await read();
          throw cause;
        }
      }
    });
  }
  function sendAll() {
    void run(async () => {
      try { await write("/merge", "POST", { ids: was }); }
      catch (cause) {
        if (isConflict(cause)) {
          const fresh = await read();
          if (fresh.items.length !== was.length || fresh.items.some((item, index) => item.id !== was[index])) {
            throw new Error(t("queueChanged"));
          }
        }
        throw cause;
      }
    });
  }

  if (!cards.length && !editor && !error) return null;
  const visible = phone && !expanded && !editor ? cards.slice(0, 1) : cards;
  const editorItem = editor && cards.find(item => item.id === editor.id);
  const locked = busy || disabled || !view.enabled;
  const paused = view.reason && t(reasons[view.reason] ?? "queueRejected");
  const renderEditor = () => editor && <div className="mt-1 space-y-1 rounded-md border p-2">
    <div className="flex flex-wrap justify-end gap-1">
      {!editor.token && editorItem?.editing && view.enabled && <Button type="button" variant="outline"
        className="min-h-11" disabled={locked} onClick={() => begin(editorItem, true)}>{t("queueTakeOver")}</Button>}
      {!editor.token && <Button type="button" variant="outline" className="min-h-11"
        onClick={() => {
          if (recover(editor.draft)) { rememberDraft(editor.id); closeEditor(); }
          else setError(t("queueComposerOccupied"));
        }}>{t("queueRecoverDraft")}</Button>}
      <Button type="button" variant="ghost" className="min-h-11" onClick={closeEditor}>{t("queueCloseEditor")}</Button>
    </div>
    {editor.token && <label className="flex min-w-0 flex-wrap items-center gap-2 text-xs">
      {t("queueReply")}
      <select className="min-h-11 min-w-0 max-w-full flex-1 rounded-md border bg-background px-2" value={editor.draft.reply_to ?? ""}
        onChange={event => {
          const { reply_to: _, ...rest } = editor.draft;
          changeDraft(event.target.value ? { ...rest, reply_to: event.target.value } : rest);
        }}>
        <option value="">{t("queueNoReply")}</option>
        {editor.draft.reply_to && !replies.some(reply => reply.id === editor.draft.reply_to) &&
          <option value={editor.draft.reply_to}>{t("queueReply")}</option>}
        {replies.map(reply => <option key={reply.id} value={reply.id}>{reply.text.slice(0, 100)}</option>)}
      </select>
    </label>}
    <Composer endpoint={endpoint} messageId={"queue-edit-" + editor.id} queueEditor draft={editor.draft}
      onChange={changeDraft} onSend={save} busy={busy} disabled={locked || !editor.token}
      group={false} agents={[]} onStop={() => {}} />
  </div>;

  return <section data-conversation-queue aria-label={t("queueTitle")}
    className={"mx-auto mb-2 flex w-full min-w-0 max-w-4xl flex-col rounded-lg border bg-card/90 text-sm " +
      (background ? "max-h-[min(212px,max(5.5rem,15dvh))]" : "max-h-[212px]")}>
    <header className="flex min-w-0 shrink-0 flex-wrap items-center gap-x-2 px-2 text-xs">
      {phone && cards.length > 1 ? <Button type="button" variant="ghost" className="min-h-11 min-w-11 max-w-full whitespace-normal"
        aria-expanded={expanded || !!editor} aria-controls={listId} onClick={() => setExpanded(!expanded)}>
        <ChevronDown className={expanded || editor ? "rotate-180" : ""} />{commonText("conversations:queueCount", { count: cards.length, limit: view.limit })}
      </Button> : <span className="min-w-0 flex-1 py-2 [overflow-wrap:anywhere]">{commonText("conversations:queueCount", { count: cards.length, limit: view.limit })}</span>}
      {view.paused && !!cards.length && <Button type="button" variant="outline" className="min-h-11 max-w-full whitespace-normal"
        disabled={locked || blocked || cards[0]?.editing || !cards[0] || !editableQueueItem(cards[0]) || changedOptions(cards[0])}
        onClick={() => resume()}>{t("queueResume")}</Button>}
      {cards.length > 1 && <Button type="button" variant="ghost" className="min-h-11 max-w-full whitespace-normal"
        disabled={locked || !!mergeReason} aria-describedby={mergeReason ? listId + "-merge" : undefined} onClick={sendAll}>{t("queueSendAll")}</Button>}
    </header>
    <div id={listId} data-queue-scroll className="min-h-0 min-w-0 touch-pan-y overflow-auto overscroll-contain px-2 pb-2">
      {paused && <p className="pb-1 text-xs [overflow-wrap:anywhere]">{paused}</p>}
      {cards.length > 1 && mergeReason && <p id={listId + "-merge"} className="pb-1 text-xs text-muted-foreground [overflow-wrap:anywhere]">{t(mergeReason)}</p>}
      {error && <p role="alert" className="pb-1 text-xs text-destructive [overflow-wrap:anywhere]">{error}</p>}
      <ol className="space-y-1">
        {visible.map((item, index) => {
          const steerReason = queueSteerBlock(item, canSteer);
          const editingHere = editor?.id === item.id;
          const reply = queueReply(item.reply_to);
          const replyPreview = reply && replies.find(message => message.id === reply)?.text;
          const dragEnabled = canOrder && !coarse && !phone && !locked && !editingHere && cards.length > 1;
          const move = (at: number) => reOrder(was, item.id, at);
          return <li key={item.id} data-queue-item={item.id} className="min-w-0 rounded-md border bg-background px-2 py-1"
            onDragOver={event => { if (drag && canOrder) event.preventDefault(); }}
            onDrop={event => { if (drag && canOrder) { event.preventDefault(); reOrder(drag.was, drag.id, index); setDrag(undefined); } }}>
            <div className="flex min-w-0 items-start gap-1">
              {dragEnabled && <span aria-hidden draggable className="hidden min-[1200px]:inline-block mt-2 cursor-grab text-muted-foreground"
                onDragStart={event => { event.dataTransfer.setData("text/plain", item.id); setDrag({ id: item.id, was }); }}
                onDragEnd={() => setDrag(undefined)}><GripVertical className="size-4" /></span>}
              <div className="min-w-0 flex-1">
                <p className="line-clamp-2 whitespace-pre-wrap [overflow-wrap:anywhere]">{item.prompt}</p>
                <p className="flex flex-wrap gap-x-2 text-xs text-muted-foreground [overflow-wrap:anywhere]">
                  <span>{t(item.state === "queued" ? "queueAction" : item.state === "paused" ? "queuePaused" : item.state === "steering" ? "queueDelivering" : "queueReadOnly")}</span>
                  {!!item.attachments.length && <span>{commonText("conversations:queueAttachmentCount", { count: item.attachments.length })}</span>}
                  {reply && <span className="min-w-0 max-w-full truncate" title={replyPreview}>
                    {t("queueReply")}{replyPreview && <> ? {replyPreview.slice(0, 100)}</>}
                  </span>}
                  {approval[item.approval_mode] && <span>{t("approvalMode")}: {t(approval[item.approval_mode]!)}</span>}
                </p>
                {item.reason && <p className="text-xs [overflow-wrap:anywhere]">{t(reasons[item.reason] ?? "queueRejected")}</p>}
                {item.options_changed && item.reason !== "conversations.optionsChanged" &&
                  <p className="text-xs font-medium [overflow-wrap:anywhere]">{t("queueOptionsChanged")}</p>}
                {item.editing && !(editingHere && editor?.token) && <p className="text-xs [overflow-wrap:anywhere]">{t("queueOtherEditor")}</p>}
              </div>
              {editableQueueItem(item) && <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button type="button" variant="ghost" size="icon" disabled={locked} className="size-11 shrink-0"
                    aria-label={commonText("conversations:queueItemActions", { position: index + 1 })}><MoreHorizontal /></Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end" side="top" className="max-w-[calc(100vw-1rem)]">
                  <DropdownMenuItem className="min-h-11" disabled={!!steerReason} title={steerReason}
                    onSelect={() => void run(async () => { await write("/" + item.id + "/steer", "POST", { version: item.version }); })}>{t("queueSteer")}</DropdownMenuItem>
                  {steerReason && !item.options_changed && !item.editing && <p className="max-w-60 px-2 py-1 text-xs text-muted-foreground">{steerReason}</p>}
                  <DropdownMenuItem className="min-h-11" disabled={editingHere && !!editor?.token}
                    onSelect={() => begin(item, item.editing)}>{t(item.editing && !editingHere ? "queueTakeOver" : "queueEdit")}</DropdownMenuItem>
                  <DropdownMenuItem className="min-h-11" disabled={blocked || item.editing || changedOptions(item)}
                    onSelect={() => resume(item.id)}>{t("queuedSendNow")}</DropdownMenuItem>
                  {changedOptions(item) && <DropdownMenuItem className="min-h-11" disabled={item.editing}
                    onSelect={() => void run(async () => {
                      const fresh = await write("/" + item.id, "PATCH", { version: item.version, use_current_options: true });
                      const updated = fresh.items.find(card => card.id === item.id);
                      if (updated) setAdopted(previous => ({ ...previous, [item.id]: updated.version }));
                    })}>{t("queueUseCurrent")}</DropdownMenuItem>}
                  {cards.length > 1 && <>
                    <DropdownMenuSeparator />
                    {([["queueMoveUp", index - 1], ["queueMoveDown", index + 1], ["queueMoveFirst", 0], ["queueMoveLast", cards.length - 1]] as const)
                      .map(([label, at]) => <DropdownMenuItem key={label} className="min-h-11"
                        disabled={!canOrder || at === index || at < 0 || at >= cards.length} onSelect={() => move(at)}>{t(label)}</DropdownMenuItem>)}
                  </>}
                  <DropdownMenuItem className="min-h-11" variant="destructive" disabled={item.editing} onSelect={() => remove(item)}>{t("queueDelete")}</DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>}
            </div>
            {editingHere && renderEditor()}
          </li>;
        })}
      </ol>
      {editor && !editorItem && renderEditor()}
    </div>
    <span className="sr-only" role="status" aria-live="polite">{announcement}</span>
  </section>;
}
