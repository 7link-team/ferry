import { useState } from "react";
import { cn } from "cn";
import { commonText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { Checkbox } from "../../shared/ui/checkbox";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { Dialog, DialogContent, DialogTitle } from "../files/compat";
import { isActive, reviewApi, rt, type Review, type Revision } from "./api";
import { closeTouch, problem, touch } from "./parts";

/** Accepting is final for this version, so everything in its way is listed first. */
export function AcceptDialog({ workspace, review, revision, change, onWriteFeedback, onClose }: {
  workspace: string; review: Review; revision: Revision;
  change: <T>(run: () => Promise<T>) => Promise<T>; onWriteFeedback: () => void; onClose: () => void;
}) {
  // The version the person decided on; a newer one needs a fresh look.
  const [seen] = useState(revision);
  const [complete, setComplete] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const unresolved = review.comments.filter(comment => comment.state !== "resolved").length;
  const reasons = [
    unresolved > 0 && rt("unresolvedCount", { count: unresolved }),
    isActive(review.turn_state) && rt("roundRunning"),
    ((review.subject_kind === "knowledge_doc" && review.source_changed) || seen.id !== revision.id) && rt("loadFirst"),
    review.hidden_revisions.includes(revision.number) && rt("versionHidden"),
  ].filter((reason): reason is string => !!reason);
  const item = review.capabilities.complete_item && review.work_item?.status === "review" ? review.work_item : null;
  const accept = async () => {
    setBusy(true); setError("");
    try {
      await change(() => reviewApi.decide(workspace, review.id, { version: review.version, decision: "accept", revision_id: seen.id, complete_item: !!item && complete }));
      onClose();
    } catch (cause) { setError(problem(cause)); }
    finally { setBusy(false); }
  };
  return <Dialog open onOpenChange={open => { if (!open && !busy) onClose(); }}>
    <DialogContent className={cn("flex", closeTouch)} data-review-accept-dialog>
      <DialogTitle className="pr-10">{rt("accept", { number: seen.number })}</DialogTitle>
      <div className="dialog-body flex flex-col gap-3 text-sm">
        <p>{rt("acceptHelp")}</p>
        <Button type="button" variant="outline" className={cn(touch, "self-start whitespace-normal")} disabled={busy} onClick={onWriteFeedback}>{rt("writeFeedback")}</Button>
        {review.subject_kind === "worktree" && <p>{rt("acceptCode")}</p>}
        {reasons.length > 0 && <div role="status" className="rounded-md border border-warning/60 bg-warning/10 p-3"><p className="font-medium">{rt("cannotAccept")}</p><ul className="list-disc pl-5">{reasons.map(reason => <li key={reason}>{reason}</li>)}</ul></div>}
        {item && <label className={cn("flex cursor-pointer items-start gap-2 rounded-md border p-3", touch)}>
          <Checkbox className="mt-0.5 min-h-5! min-w-5!" checked={complete} disabled={busy} onCheckedChange={on => setComplete(on === true)} />
          <span className="min-w-0 [overflow-wrap:anywhere]">{rt("completeItem", { number: item.number, title: item.title })}</span>
        </label>}
        {error && <InlineAlert>{error}</InlineAlert>}
      </div>
      <div className="dialog-footer">
        <Button variant="outline" className={touch} disabled={busy} onClick={onClose}>{commonText("common.cancel")}</Button>
        <Button data-review-accept-confirm className={cn(touch, "h-auto max-w-full whitespace-normal")} disabled={busy || reasons.length > 0} onClick={() => void accept()}>{busy ? commonText("common.processing") : rt("accept", { number: seen.number })}</Button>
      </div>
    </DialogContent>
  </Dialog>;
}
