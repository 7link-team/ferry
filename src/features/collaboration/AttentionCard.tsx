import { Check, Hand, MessageSquare, SquareArrowOutUpRight, Undo2, UserCheck, UserPlus } from "lucide-react";
import { useState } from "react";
import { cn } from "cn";
import { toast } from "sonner";
import { errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { collaborationApi } from "./api";
import { AssigneePicker } from "./AssigneePicker";
import { KindIcon } from "./StatusBadge";
import { ct, statusLabel, type Assignee, type WorkItem } from "./types";

/** Whether an item waits for a person (and is not finished). */
export const waitsForPerson = (item: Pick<WorkItem, "attention" | "status">) =>
  item.attention === "human" && !["done", "closed"].includes(item.status);

/**
 * A work item asking for a person, with what to do about it: claim it,
 * assign someone, go to the conversation, send it back to the Agent with a
 * note (reject a review), or mark it handled. The same card appears in the
 * conversation, on the item and in My work, all on the same item.
 */
export function AttentionCard({ workspace, item, me, permissions, assignees, conversationHref, openItem, onChanged, showTitle = false, className }: {
  workspace: string;
  item: WorkItem;
  me: string;
  permissions: Set<string>;
  /** People to assign; loaded on demand when not given. */
  assignees?: Assignee[] | undefined;
  conversationHref?: ((id: string) => string) | undefined;
  openItem?: ((item: WorkItem) => void) | undefined;
  onChanged: (item: WorkItem) => void;
  showTitle?: boolean | undefined;
  className?: string | undefined;
}) {
  const [mode, setMode] = useState<null | "assign" | "return">(null);
  const [people, setPeople] = useState<Assignee[] | null>(assignees ?? null);
  const [target, setTarget] = useState("");
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  if (!waitsForPerson(item)) return null;
  const canUpdate = permissions.has("collaboration.update");
  const mine = item.assignee_kind === "user" && item.assignee_id === me;
  const toAgent = item.assignee_kind === "agent" && canUpdate && permissions.has("conversations.run");
  // The conversation the work came from, else the Agent's room.
  const origin = item.origin_conversation_id && item.origin_conversation_id !== "0" ? item.origin_conversation_id : null;
  const roomId = origin ?? (item.conversation_id !== "0" && item.conversation_state === "active" ? item.conversation_id : null);
  const room = roomId && conversationHref ? conversationHref(roomId) : null;
  const act = async (work: () => Promise<WorkItem>, done: string) => {
    setBusy(true);
    try { onChanged(await work()); setMode(null); setNote(""); setError(""); toast.success(done); }
    catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };
  const startAssign = async () => {
    setMode("assign");
    if (!people) {
      try { setPeople((await collaborationApi.assignees(workspace)).items); }
      catch (failure) { setError(errorText(failure)); }
    }
  };
  const asker = item.attention_agent?.name;
  return <section data-attention={item.id} aria-label={ct("attention.title")} className={cn("flex min-w-0 flex-col gap-2 rounded-md border border-amber-500/50 bg-amber-500/10 p-3 text-sm", className)}>
    <div className="flex min-w-0 items-start gap-2">
      <Hand className="mt-0.5 size-4 shrink-0 text-amber-600 dark:text-amber-400" />
      <div className="min-w-0 flex-1">
        <p className="font-medium">{asker ? ct("attention.askedBy", { name: asker }) : ct("attention.title")}</p>
        {showTitle && <button type="button" data-attention-item className="mt-0.5 flex min-w-0 max-w-full items-center gap-1.5 text-left hover:underline" onClick={() => openItem?.(item)} disabled={!openItem}>
          <KindIcon kind={item.kind} className="size-3.5 shrink-0" /><span className="truncate">#{item.number} {item.title}</span>
          <span className="shrink-0 text-xs text-muted-foreground">· {statusLabel(item)}{item.assignee ? ` · ${item.assignee.name}` : ""}</span>
        </button>}
        {item.attention_note && <p data-attention-note className="mt-1 break-words whitespace-pre-wrap text-muted-foreground">{item.attention_note}</p>}
      </div>
    </div>
    {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
    {canUpdate && <div className="flex flex-wrap gap-2">
      {!mine && <Button size="sm" className="min-h-11 sm:min-h-8" disabled={busy} onClick={() => void act(() => collaborationApi.update(workspace, item.id, { assignee_kind: "user", assignee_id: me }), ct("attention.claimed"))}><UserCheck className="size-4" />{ct("attention.claim")}</Button>}
      <Button variant="outline" size="sm" aria-pressed={mode === "assign"} className="min-h-11 sm:min-h-8" disabled={busy} onClick={() => mode === "assign" ? setMode(null) : void startAssign()}><UserPlus className="size-4" />{ct("attention.assign")}</Button>
      {room && <Button asChild variant="outline" size="sm" className="min-h-11 sm:min-h-8"><a href={room}><MessageSquare className="size-4" />{ct("attention.handle")}</a></Button>}
      {!room && openItem && showTitle && <Button variant="outline" size="sm" className="min-h-11 sm:min-h-8" onClick={() => openItem(item)}><SquareArrowOutUpRight className="size-4" />{ct("attention.handle")}</Button>}
      {toAgent && <Button variant="outline" size="sm" aria-pressed={mode === "return"} className="min-h-11 sm:min-h-8" disabled={busy} onClick={() => setMode(mode === "return" ? null : "return")}><Undo2 className="size-4" />{item.status === "review" ? ct("attention.reject") : ct("attention.return")}</Button>}
      <Button variant="ghost" size="sm" className="min-h-11 sm:min-h-8" disabled={busy} onClick={() => void act(() => collaborationApi.update(workspace, item.id, { attention: "" }), ct("attention.cleared"))}><Check className="size-4" />{ct("attention.done")}</Button>
    </div>}
    {mode === "assign" && <div className="flex min-w-0 flex-col gap-2 sm:flex-row sm:items-end">
      <div className="min-w-0 flex-1">
        <AssigneePicker id={`attention-assign-${item.id}`} label={ct("attention.assignTo")} value={target} options={(people ?? []).filter(p => p.kind === "user")} membersOnly placeholder={ct("attention.pick")} onChange={setTarget} />
      </div>
      <Button size="sm" className="min-h-11 shrink-0 sm:min-h-9" disabled={busy || !target} onClick={() => {
        const [kind, id] = target.split(":");
        void act(() => collaborationApi.update(workspace, item.id, { assignee_kind: kind as "user", assignee_id: id! }), ct("attention.assigned"));
      }}>{commonText("common.confirm")}</Button>
    </div>}
    {mode === "return" && <div className="flex min-w-0 flex-col gap-2 sm:flex-row">
      <Input autoFocus aria-label={ct("attention.returnNote")} placeholder={ct("attention.returnNote")} maxLength={2000} className="min-h-11 sm:min-h-9" value={note} onChange={event => setNote(event.target.value)} />
      <Button size="sm" className="min-h-11 shrink-0 sm:min-h-9" disabled={busy || !note.trim()} onClick={() => void act(() => collaborationApi.execute(workspace, item.id, note.trim()), ct("attention.returned"))}>{ct("attention.send")}</Button>
    </div>}
  </section>;
}
