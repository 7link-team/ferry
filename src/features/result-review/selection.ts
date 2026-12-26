import { LIMITS, isPlaced, type Anchor, type AnchorRange, type Review, type ReviewComment } from "./api";

export interface Lines { start: number; end: number }
/** `from` is the block the selection started at, so Shift can extend it either way. */
export interface Selection extends Lines { from: Lines }

export const select = (block: Lines): Selection => ({ start: block.start, end: block.end, from: { start: block.start, end: block.end } });
export const extend = (from: Lines, block: Lines): Selection => ({
  start: Math.min(from.start, block.start), end: Math.max(from.end, block.end), from: { start: from.start, end: from.end },
});
/** Tapping: the first tap starts, the second one ends, a third starts again. */
export function tap(current: Selection | null, block: Lines): Selection {
  const single = current && current.start === current.from.start && current.end === current.from.end;
  return single ? extend(current.from, block) : select(block);
}

export const quoteOf = (lines: string[], range: Lines) => lines.slice(range.start - 1, range.end).join("\n");
/** Why this range cannot carry a comment, or "" when it can. */
export function rangeProblem(lines: string[], range: Lines): "" | "tooManyLines" | "tooLong" | "emptyLines" {
  if (range.end - range.start + 1 > LIMITS.lines) return "tooManyLines";
  const quote = quoteOf(lines, range);
  if (new TextEncoder().encode(quote).length > LIMITS.quoteBytes) return "tooLong";
  return quote.trim() ? "" : "emptyLines";
}
export const markdownAnchor = (range: Lines): AnchorRange => ({ path: "", side: "new", start: range.start, end: range.end });

/** The place to show on one revision: where it is now, or where it was made when that is an older revision. */
export function placeOn(comment: ReviewComment, revisionId: string, latest: boolean): Anchor | null {
  if (comment.anchor_kind !== "lines") return null;
  if (latest) return comment.position_state !== "lost" && comment.position_revision_id === revisionId && isPlaced(comment.position) ? comment.position : null;
  return comment.anchor_revision_id === revisionId ? comment.anchor : null;
}

export const everSent = (review: Review, comment: ReviewComment) =>
  comment.state === "sent" || comment.state === "replied" || review.rounds.some(round => round.items.some(item => item.comment_id === comment.id));
/** Unsent comments, and sent ones whose round ended without an answer. */
export const sendable = (review: Review) => review.comments.filter(comment => comment.state === "open" || comment.state === "sent");
export const newestRevision = (review: Review) => review.revisions.reduce<Review["revisions"][number] | undefined>((a, b) => (!a || b.number > a.number ? b : a), undefined);
export const newestRound = (review: Review) => review.rounds.reduce<Review["rounds"][number] | undefined>((a, b) => (!a || b.number > a.number ? b : a), undefined);
