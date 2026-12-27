import { useEffect, useMemo, useRef, useState } from "react";
import { cn } from "cn";
import { Send, TriangleAlert } from "lucide-react";
import { ApiError } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { randomUUID } from "../../shared/uuid";
import { Button } from "../../shared/ui/button";
import { Checkbox } from "../../shared/ui/checkbox";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { roomAgentLabel } from "../conversations/room-agents";
import { Dialog, DialogContent, DialogTitle } from "../files/compat";
import { isActive, LIMITS, reviewApi, rt, type Review, type RoundPreview, type RoundTarget, type TargetAgent, type TargetConversation } from "./api";
import { closeTouch, field, problem, touch } from "./parts";
import { newestRound, sendable } from "./selection";

type Attempt = RoundTarget & { request_id: string };

/** Chooses comments and the Agent, and shows the exact message before it is sent. */
export function SendDialog({ workspace, review, change, onClose, onSent }: {
  workspace: string; review: Review;
  change: <T>(run: () => Promise<T>) => Promise<T>;
  onClose: () => void; onSent: () => void;
}) {
  const last = newestRound(review);
  const choosable = review.subject_kind === "knowledge_doc";
  const worktree = review.subject_kind === "worktree";
  const candidates = useMemo(() => [...sendable(review)].sort((a, b) => a.number - b.number), [review]);
  const [picked, setPicked] = useState<Record<string, boolean>>({});
  // Everything unsent, up to what one round can carry.
  const preset = new Set(candidates.filter(comment => comment.state === "open").slice(0, LIMITS.perRound));
  const chosen = candidates.filter(comment => picked[comment.id] ?? preset.has(comment));
  const [rooms, setRooms] = useState<TargetConversation[]>();
  const [roomsError, setRoomsError] = useState("");
  const [conversation, setConversation] = useState(choosable ? (last && !last.conversation_deleted ? last.conversation_id : "") : review.conversation_id);
  const [agents, setAgents] = useState<{ conversation: string; group: boolean; list: TargetAgent[] }>();
  const [agent, setAgent] = useState("");
  const [worktreeAgent, setWorktreeAgent] = useState<string>();
  const [reload, setReload] = useState(0);
  const [preview, setPreview] = useState<{ key: string; value?: RoundPreview; error?: string }>();
  const [again, setAgain] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  /** A send whose answer never arrived: only repeating it exactly is safe. */
  const [unknown, setUnknown] = useState<Attempt | null>(null);
  const request = useRef({ key: "", id: "" });

  useEffect(() => {
    if (!choosable) return;
    let live = true; setRoomsError("");
    reviewApi.conversations(workspace).then(items => {
      if (!live) return;
      setRooms(items);
      setConversation(current => items.some(item => item.id === current) ? current : "");
    }).catch((cause: unknown) => { if (live) setRoomsError(problem(cause)); });
    return () => { live = false; };
  }, [workspace, choosable, reload]);
  useEffect(() => {
    if (!conversation) return;
    if (worktree) {
      const controller = new AbortController();
      setRoomsError("");
      reviewApi.worktreeAgent(workspace, conversation, review.subject_id, controller.signal)
        .then(value => { if (!controller.signal.aborted) setWorktreeAgent(value); })
        .catch((cause: unknown) => { if (!controller.signal.aborted) setRoomsError(problem(cause)); });
      return () => controller.abort();
    }
    let live = true; setRoomsError("");
    reviewApi.conversation(workspace, conversation).then(detail => {
      if (!live) return;
      const list = (detail.agents ?? []).filter(item => item.room_agent_id);
      setAgents({ conversation, group: detail.kind === "group", list });
      const before = last?.conversation_id === conversation ? list.find(item => item.room_agent_id === last.chat_agent_id) : undefined;
      setAgent((before ?? (list.length === 1 ? list[0] : undefined))?.room_agent_id ?? "");
    }).catch((cause: unknown) => { if (live) setRoomsError(problem(cause)); });
    return () => { live = false; };
    // The last round only supplies the starting choice.
  }, [workspace, conversation, reload, worktree, review.subject_id]);

  const targetAgent = worktree ? worktreeAgent : agents?.conversation === conversation ? agents.group ? agent : "0" : undefined;
  const target: RoundTarget | null = targetAgent && chosen.length > 0 && chosen.length <= LIMITS.perRound
    ? { version: review.version, comment_ids: chosen.map(comment => comment.id), conversation_id: conversation, chat_agent_id: targetAgent } : null;
  const key = target ? JSON.stringify(target) : "";
  useEffect(() => {
    if (!key) return;
    let live = true;
    const timer = setTimeout(() => {
      reviewApi.preview(workspace, review.id, JSON.parse(key) as RoundTarget)
        .then(value => { if (live) setPreview({ key, value }); })
        .catch((cause: unknown) => { if (live) setPreview({ key, error: problem(cause) }); });
    }, 200);
    return () => { live = false; clearTimeout(timer); };
  }, [workspace, review.id, key, again]);
  const shown = preview?.key === key ? preview : undefined;
  const running = isActive(review.turn_state);

  const send = async (attempt: Attempt) => {
    setBusy(true); setError(""); setUnknown(null);
    try { await change(() => reviewApi.send(workspace, review.id, attempt)); onSent(); }
    catch (cause) {
      if (cause instanceof ApiError && cause.status === 0) setUnknown(attempt);
      else request.current = { key: "", id: "" };
      setError(problem(cause));
    } finally { setBusy(false); }
  };
  const submit = () => {
    if (!target) return;
    if (request.current.key !== key) request.current = { key, id: randomUUID() };
    void send({ ...target, request_id: request.current.id });
  };
  const toggle = (id: string, on: boolean) => { setUnknown(null); setError(""); setPicked(current => ({ ...current, [id]: on })); };

  return <Dialog open onOpenChange={open => { if (!open && !busy) onClose(); }}>
    <DialogContent className={cn("flex max-w-2xl max-sm:p-4", closeTouch)} data-review-send-dialog>
      <DialogTitle className="pr-10">{rt("sendTitle")}</DialogTitle>
      <div className="dialog-body flex flex-col gap-4">
        <fieldset disabled={busy} className="min-w-0">
          <legend className="mb-1 text-sm font-medium">{rt("chooseComments", { count: chosen.length })}</legend>
          <ul className="max-h-48 divide-y overflow-y-auto rounded-md border">{candidates.map(comment => <li key={comment.id}>
            <label className={cn("flex min-w-0 cursor-pointer items-start gap-2 px-3 py-2 text-sm hover:bg-accent", touch)}>
              <Checkbox className="mt-0.5 min-h-5! min-w-5!" checked={chosen.includes(comment)} onCheckedChange={on => toggle(comment.id, on === true)} aria-label={rt("commentNumber", { number: comment.number })} />
              <span className="shrink-0 font-medium tabular-nums">#{comment.number}</span>
              <span className="line-clamp-2 min-w-0 flex-1 [overflow-wrap:anywhere]">{comment.body}</span>
              {comment.state === "sent" && <span className="shrink-0 text-xs text-muted-foreground">{rt("sendAgain")}</span>}
            </label>
          </li>)}</ul>
          {chosen.length > LIMITS.perRound && <p role="alert" className="mt-1 text-sm text-destructive">{rt("tooManyComments", { max: LIMITS.perRound })}</p>}
        </fieldset>
        {!worktree && <div className="grid gap-3 sm:grid-cols-2">
          {choosable && <label className="flex min-w-0 flex-col gap-1 text-sm font-medium">{rt("conversation")}
            <select className={cn(field, "font-normal")} value={conversation} disabled={busy || !rooms} onChange={event => { setUnknown(null); setAgent(""); setConversation(event.target.value); }}>
              <option value="">{rooms ? rooms.length ? commonText("common.select") : rt("noConversations") : commonText("common.loading")}</option>
              {rooms?.map(room => <option key={room.id} value={room.id}>{room.title}</option>)}
            </select>
          </label>}
          {agents?.conversation === conversation && agents.group && <label className="flex min-w-0 flex-col gap-1 text-sm font-medium">{rt("agent")}
            <select className={cn(field, "font-normal")} value={agent} disabled={busy} onChange={event => { setUnknown(null); setAgent(event.target.value); }}>
              <option value="">{commonText("common.select")}</option>
              {agents.list.map(item => <option key={item.room_agent_id} value={item.room_agent_id}>{roomAgentLabel(item)}</option>)}
            </select>
          </label>}
        </div>}
        {worktree && !worktreeAgent && !roomsError && <LoadingSkeleton variant="editor" />}
        {roomsError && <InlineAlert action={<RetryButton onClick={() => setReload(reload + 1)} />}>{roomsError}</InlineAlert>}
        {target && <section aria-label={rt("preview")} className="flex min-w-0 flex-col gap-1">
          <h3 className="text-sm font-medium">{rt("preview")}</h3>
          {!shown ? <LoadingSkeleton variant="inline" /> : shown.error ? <InlineAlert action={<RetryButton onClick={() => { setPreview(undefined); setAgain(again + 1); }} />}>{shown.error}</InlineAlert>
            : <pre tabIndex={0} data-review-message className="max-h-64 overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs whitespace-pre-wrap [font-variant-ligatures:none] outline-none [overflow-wrap:anywhere] focus-visible:ring-2 focus-visible:ring-ring">{shown.value!.message}</pre>}
        </section>}
        {(running || !!shown?.value?.blocked.length) && <div role="status" data-review-blocked className="rounded-md border border-warning/60 bg-warning/10 p-3 text-sm">
          <p className="font-medium">{rt("cannotSend")}</p>
          <ul className="list-disc pl-5">{running && <li>{rt("roundRunning")}</li>}{shown?.value?.blocked.map(item => <li key={item.code} className="break-words">{item.code === "no_role" ? rt("noRole") : item.message}</li>)}</ul>
        </div>}
      </div>
      <div className="dialog-footer">
        <div data-review-visibility className="mr-auto flex min-w-0 basis-full items-start gap-2 text-sm">
          <TriangleAlert aria-hidden className="mt-0.5 size-4 shrink-0 text-warning" />
          <p>{rt("visible")}{shown?.value?.notices.includes("restricted") && <strong className="block font-medium">{rt("restricted")}</strong>}</p>
        </div>
        {error && <InlineAlert className="basis-full" action={unknown && <RetryButton disabled={busy} onClick={() => void send(unknown)} />}>{error}</InlineAlert>}
        <Button variant="outline" className={touch} disabled={busy} onClick={onClose}>{commonText("common.cancel")}</Button>
        <Button data-review-send className={touch} disabled={busy || running || !shown?.value || shown.value.blocked.length > 0} onClick={submit}><Send aria-hidden />{busy ? commonText("common.processing") : rt("send", { count: chosen.length })}</Button>
      </div>
    </DialogContent>
  </Dialog>;
}
