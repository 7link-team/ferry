import { useEffect, useRef, useState } from "react";
import { cn } from "cn";
import { Check, Crosshair, MapPin, Pencil, RotateCcw, Trash2 } from "lucide-react";
import { commonText } from "../../shared/i18n/i18n";
import { formatDate, useWorkspaceTimezone } from "../../shared/timezone";
import { Badge } from "../../shared/ui/badge";
import { Button } from "../../shared/ui/button";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { isActive, isPlaced, rt, type Review, type ReviewComment } from "./api";
import { Composer, positionLabel, PlainText, problem, Quote, touch } from "./parts";
import { everSent, newestRound } from "./selection";

/** Text typed on a card. `base` is the comment's text when typing began. */
export interface CardDraft { mode: "edit" | "reopen"; text: string; base: string }
export interface CardActions {
  edit: (comment: ReviewComment, body: string) => Promise<void>;
  resolve: (comment: ReviewComment) => Promise<void>;
  reopen: (comment: ReviewComment, body?: string) => Promise<void>;
  reattach: (comment: ReviewComment) => void;
  remove: (comment: ReviewComment) => void;
  /** Shows the comment's place, on the revision where it was made when `original`. */
  locate: (comment: ReviewComment, original: boolean) => void;
}
const STATES = ["open", "sent", "replied", "resolved"];
const POSITIONS = ["moved", "changed", "manual", "lost"];
const OUTCOMES: Record<string, string> = { fixed: "fixed", not_fixed: "notFixed", question: "question" };
const LOST_REASONS = ["removed", "repeated", "neighbors", "headings", "size", "outside"];

export function CommentCard({ review, comment, me, writable, active, draft, onDraft, actions, conversationHref, latest: currentVersion }: {
  review: Review; comment: ReviewComment; me: string;
  /** The newest revision of an open review, with the right to change it. */
  writable: boolean;
  /** Changes each time this comment is opened; 0 when it is not the open one. */
  active: number;
  draft: CardDraft | undefined; onDraft: (draft: CardDraft | undefined) => void;
  actions: CardActions; conversationHref: (id: string) => string; latest: boolean;
}) {
  const timezone = useWorkspaceTimezone();
  const root = useRef<HTMLElement>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    if (!active) return;
    root.current?.scrollIntoView?.({ block: "nearest" });
    root.current?.focus({ preventScroll: true });
  }, [active]);

  const known = STATES.includes(comment.state);
  const author = comment.created_by === me;
  const governs = author || review.created_by === me;
  const sent = everSent(review, comment);
  const latest = newestRound(review);
  const running = isActive(review.turn_state) && !!latest?.items.some(item => item.comment_id === comment.id);
  const can = writable && known && !running;
  const lines = comment.anchor_kind === "lines";
  const general = comment.anchor_kind === "review";
  const historicalDiff = review.subject_kind === "worktree" && !currentVersion;
  const positionState = historicalDiff ? "exact" : comment.position_state;
  const lost = positionState === "lost";
  const position = historicalDiff ? comment.anchor : isPlaced(comment.position) ? comment.position : null;
  const reason = comment.position && !isPlaced(comment.position) ? comment.position.reason : undefined;
  const needsText = comment.state === "replied" || (comment.state === "resolved" && sent);
  const history = review.rounds.flatMap(round => round.items.filter(item => item.comment_id === comment.id).map(item => ({ round, item }))).sort((a, b) => b.round.number - a.round.number);

  const run = async (action: () => Promise<void>) => {
    setBusy(true); setError("");
    try { await action(); onDraft(undefined); }
    catch (cause) { setError(problem(cause)); }
    finally { setBusy(false); }
  };
  const cancel = () => {
    if (draft && draft.text.trim() !== (draft.mode === "edit" || !needsText ? draft.base.trim() : "") && !window.confirm(rt("discard"))) return;
    setError(""); onDraft(undefined);
  };
  // Someone else changed it, or it was sent, while this was being typed.
  const overtaken = !!draft && (draft.base !== comment.body || (draft.mode === "edit" ? comment.state !== "open" : comment.state === "open"));
  const closed = !!draft && (!can || (draft.mode === "edit" ? comment.state !== "open" : comment.state === "open"));

  return <article ref={root} tabIndex={-1} data-review-comment={comment.id} data-state={comment.state} aria-label={rt("commentNumber", { number: comment.number })}
    className={cn("flex min-w-0 flex-col gap-2 rounded-md border bg-card p-3 text-sm text-card-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring", active > 0 && "border-primary")}>
    <header className="flex min-w-0 flex-wrap items-center gap-1.5">
      <span className="font-semibold tabular-nums">#{comment.number}</span>
      <Badge variant={comment.state === "replied" ? "default" : comment.state === "open" ? "outline" : "secondary"}>{known ? rt(comment.state) : rt("unknownState")}</Badge>
      {lines && POSITIONS.includes(positionState) && <Badge variant="outline" className={cn((lost || positionState === "changed") && "border-warning")}>{rt(positionState)}</Badge>}
      <span className="ml-auto min-w-0 truncate text-xs text-muted-foreground">{comment.created_by_name ?? ""} {formatDate(comment.created_at, timezone)}</span>
      {comment.body_by && comment.body_by !== comment.created_by && <span data-review-text-by className="basis-full text-xs text-muted-foreground">{rt("textBy", { name: comment.body_by_name ?? "" })}</span>}
    </header>

    {general ? <p className="text-xs text-muted-foreground">{rt("wholeResult")}</p> : !comment.anchor ? <p className="text-xs text-muted-foreground">{rt("quoteHidden")}</p> : <>
      <Quote label={lost && comment.anchor.path ? positionLabel(comment.anchor)
        : position && (position.start !== comment.anchor.start || position.path !== comment.anchor.path || position.side !== comment.anchor.side || position.quote !== comment.anchor.quote)
          ? rt("originalQuote", { lines: positionLabel(comment.anchor) }) : undefined}>{comment.anchor.quote}</Quote>
      {position && position.quote !== comment.anchor.quote && <Quote label={rt("currentQuote", { lines: positionLabel(position) })}>{position.quote}</Quote>}
    </>}
    {!lines && !general && <p className="text-xs text-muted-foreground">{rt("needsUpdate")}</p>}
    {lines && lost && <p className="text-xs text-muted-foreground">{rt(LOST_REASONS.includes(reason ?? "") ? `lost.${reason}` : "lost.other")}</p>}
    {lines && <div className="-my-1 flex flex-wrap gap-x-3">
      {position && <Button variant="link" size="sm" className={cn("h-auto min-h-7 min-w-0 max-w-full px-0 text-left text-xs whitespace-normal has-[>svg]:px-0", touch)} onClick={() => actions.locate(comment, false)}><MapPin aria-hidden /><span className="min-w-0 [overflow-wrap:anywhere]">{positionLabel(position)}</span></Button>}
      {(lost || positionState === "changed") && comment.anchor && <Button variant="link" size="sm" className={cn("h-7 px-0 text-xs has-[>svg]:px-0", touch)} onClick={() => actions.locate(comment, true)}>{rt("viewOriginal")}</Button>}
    </div>}

    {draft ? <Composer label={rt(draft.mode === "edit" ? "editComment" : needsText ? "reopenNote" : "reopenOptional")} value={draft.text} busy={busy} error={error}
      blocked={closed} optional={draft.mode === "reopen" && !needsText}
      submitLabel={draft.mode === "edit" ? commonText("common.save") : rt("reopen")}
      onChange={text => onDraft({ ...draft, text })} onCancel={cancel}
      onSubmit={() => void run(() => draft.mode === "edit"
        ? actions.edit(comment, draft.text.trim())
        : actions.reopen(comment, draft.text.trim() && draft.text.trim() !== comment.body ? draft.text.trim() : undefined))}>
      {overtaken && <InlineAlert>{rt(closed ? "draftClosed" : "draftOvertaken")}<PlainText rows={3}>{comment.body}</PlainText></InlineAlert>}
      {draft.mode === "reopen" && needsText && <PlainText rows={6}>{comment.body}</PlainText>}
    </Composer> : <PlainText rows={8}>{comment.body}</PlainText>}

    {history.length > 0 && <ol className="flex min-w-0 flex-col gap-2 border-t pt-2">{history.map(({ round, item }) => {
      const answering = round.id === latest?.id && isActive(review.turn_state);
      return <li key={round.id} data-review-reply={round.number} className="min-w-0 text-xs">
        <p className="flex flex-wrap items-center gap-x-2 text-muted-foreground">
          <span>{rt("round", { number: round.number })}</span>
          <span className="font-medium text-foreground">{item.outcome ? rt(OUTCOMES[item.outcome] ?? "unknownState") : rt(answering ? "answering" : "noReply")}</span>
          {!item.outcome && !answering && !round.conversation_deleted && <a className={cn("inline-flex items-center text-primary underline-offset-4 hover:underline", touch)} href={conversationHref(round.conversation_id)}>{rt("openConversation")}</a>}
        </p>
        {item.body !== comment.body && <div className="mt-1 text-muted-foreground"><PlainText rows={3}>{rt("sentText", { text: item.body })}</PlainText></div>}
        {item.reply && <div className="mt-1 text-sm"><PlainText rows={6}>{item.reply}</PlainText></div>}
      </li>;
    })}</ol>}

    {error && !draft && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
    {running && <p className="text-xs text-muted-foreground">{rt("lockedByRound")}</p>}
    {can && !draft && <footer className="flex flex-wrap gap-1.5">
      {comment.state !== "resolved" && governs && <Button variant="outline" size="sm" className={touch} disabled={busy} onClick={() => void run(() => actions.resolve(comment))}><Check aria-hidden />{rt("resolve")}</Button>}
      {comment.state !== "open" && governs && <Button variant="outline" size="sm" className={touch} disabled={busy}
        // Only its author may word a comment that was never sent; others reopen it as it is.
        onClick={() => author || sent ? onDraft({ mode: "reopen", text: needsText ? "" : comment.body, base: comment.body }) : void run(() => actions.reopen(comment))}><RotateCcw aria-hidden />{rt("reopen")}</Button>}
      {lines && governs && comment.state !== "resolved" && (lost || comment.position_state === "changed" || comment.position_state === "moved") && <Button variant={lost ? "default" : "ghost"} size="sm" className={touch} disabled={busy} onClick={() => actions.reattach(comment)}><Crosshair aria-hidden />{rt("reattach")}</Button>}
      {comment.state === "open" && author && <Button variant="ghost" size="sm" className={touch} disabled={busy} onClick={() => onDraft({ mode: "edit", text: comment.body, base: comment.body })}><Pencil aria-hidden />{commonText("common.edit")}</Button>}
      {comment.state === "open" && author && !sent && <Button variant="ghost" size="sm" className={touch} disabled={busy} onClick={() => actions.remove(comment)}><Trash2 aria-hidden />{commonText("common.delete")}</Button>}
    </footer>}
  </article>;
}
