import { useMemo, useState, type ReactNode } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { cn } from "cn";
import { formatDate, useWorkspaceTimezone } from "../../shared/timezone";
import { EmptyState } from "../../shared/ui/EmptyState";
import { isPlaced, rt, type Review, type ReviewComment } from "./api";
import { CommentCard, type CardActions, type CardDraft } from "./CommentCard";
import { touch } from "./parts";

const line = (comment: ReviewComment) => isPlaced(comment.position) ? comment.position.start : comment.anchor?.start ?? 0;

function Fold({ title, open: forced, children }: { title: string; open: boolean; children: ReactNode }) {
  const [toggled, setToggled] = useState(false);
  const open = forced || toggled;
  return <section className="flex min-w-0 flex-col gap-2">
    <button type="button" aria-expanded={open} disabled={forced} onClick={() => setToggled(!toggled)} className={cn("flex items-center gap-1 rounded text-left text-sm font-medium outline-none focus-visible:ring-2 focus-visible:ring-ring", touch)}>
      {open ? <ChevronDown aria-hidden className="size-4" /> : <ChevronRight aria-hidden className="size-4" />}{title}
    </button>
    {open && children}
  </section>;
}

/** Lost positions first, then unresolved comments in document order; resolved ones and rounds fold away. */
export function CommentPanel({ review, comments, me, writable, active, drafts, onDraft, actions, conversationHref, composer, latest }: {
  review: Review; comments: ReviewComment[]; me: string; writable: boolean; active: { id: string; nonce: number };
  drafts: Record<string, CardDraft>; onDraft: (id: string, draft: CardDraft | undefined) => void;
  actions: CardActions; conversationHref: (id: string) => string; composer: ReactNode; latest: boolean;
}) {
  const timezone = useWorkspaceTimezone();
  const [lost, unresolved, resolved] = useMemo(() => {
    const sorted = [...comments].sort((a, b) => line(a) - line(b) || a.number - b.number);
    const worktree = review.subject_kind === "worktree";
    const isLost = (comment: ReviewComment) => comment.position_state === "lost" && (!worktree || latest);
    return [
      sorted.filter(comment => isLost(comment) && (worktree || comment.state !== "resolved")),
      sorted.filter(comment => !isLost(comment) && comment.state !== "resolved"),
      sorted.filter(comment => comment.state === "resolved" && (!worktree || !isLost(comment))),
    ];
  }, [comments, latest, review.subject_kind]);
  const cards = (list: ReviewComment[]) => list.map(comment => <CommentCard key={comment.id} review={review} comment={comment} me={me} writable={writable} active={active.id === comment.id ? active.nonce : 0}
    draft={drafts[comment.id]} onDraft={draft => onDraft(comment.id, draft)} actions={actions} conversationHref={conversationHref} latest={latest} />);
  const rounds = [...review.rounds].sort((a, b) => b.number - a.number);
  const drifted = [...lost, ...unresolved].some(comment => comment.position_state === "lost" || comment.position_state === "changed");
  return <div data-review-panel className="flex min-w-0 flex-col gap-3">
    {composer}
    {!comments.length && !composer && <div className="py-8"><EmptyState>{rt(!writable ? "emptyReadOnly" : review.subject_kind === "worktree" ? "diffEmptyComments" : "empty")}</EmptyState></div>}
    {drifted && review.subject_kind === "knowledge_doc" && <p className="text-xs text-muted-foreground">{rt("editorNote")}</p>}
    {lost.length > 0 && <section aria-label={rt("lostCount", { count: lost.length })} data-review-lost className="flex min-w-0 flex-col gap-2">
      <h3 className="text-sm font-medium">{rt("lostCount", { count: lost.length })}</h3>{cards(lost)}
    </section>}
    {unresolved.length > 0 && <section aria-label={rt("unresolvedCount", { count: unresolved.length })} className="flex min-w-0 flex-col gap-2">
      <h3 className="text-sm font-medium">{rt("unresolvedCount", { count: unresolved.length })}</h3>{cards(unresolved)}
    </section>}
    {resolved.length > 0 && <Fold title={rt("resolvedCount", { count: resolved.length })} open={resolved.some(comment => comment.id === active.id || !!drafts[comment.id])}>{cards(resolved)}</Fold>}
    {rounds.length > 0 && <Fold title={rt("roundCount", { count: rounds.length })} open={false}><ol className="flex flex-col divide-y rounded-md border text-xs">{rounds.map(round => {
      const revision = review.revisions.find(item => item.id === round.revision_id);
      return <li key={round.id} className="flex min-w-0 flex-col gap-1 p-2">
        <span className="font-medium">{rt("round", { number: round.number })}{revision && ` · ${rt("version", { number: revision.number })}`} · {rt("itemCount", { count: round.items.length })}</span>
        <span className="break-words text-muted-foreground">{[round.agent_name, round.created_by_name, formatDate(round.created_at, timezone)].filter(Boolean).join(" · ")}</span>
        {round.conversation_deleted ? <span className="text-muted-foreground">{rt("conversationDeleted")}</span>
          : <a className={cn("inline-flex w-fit items-center text-primary underline-offset-4 hover:underline", touch)} href={conversationHref(round.conversation_id)}>{rt("openConversation")}</a>}
      </li>;
    })}</ol></Fold>}
  </div>;
}
