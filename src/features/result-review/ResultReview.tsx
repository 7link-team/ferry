import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { cn } from "cn";
import { toast } from "sonner";
import { CheckCircle2, Files, Info, MessageSquareText, RefreshCw, Send, X } from "lucide-react";
import { ApiError, errorText } from "../../shared/api/api";
import { useUpdateGuard } from "../../shared/api/updateSafety";
import { useAutoRefresh } from "../../shared/api/use-auto-refresh";
import { commonText, useCommonTranslation } from "../../shared/i18n/i18n";
import { formatDate, useWorkspaceTimezone } from "../../shared/timezone";
import { randomUUID } from "../../shared/uuid";
import { Badge } from "../../shared/ui/badge";
import { Button } from "../../shared/ui/button";
import { DeleteConfirmDialog } from "../../shared/ui/DeleteConfirmDialog";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { Tabs, TabsList, TabsTrigger } from "../../shared/ui/tabs";
import { useCoarsePointer, usePhone } from "../../shared/ui/use-phone";
import { workItemHref } from "../collaboration/ConversationWork";
import { Dialog, DialogContent, DialogTitle, Sheet, SheetContent, SheetTitle, SheetTrigger } from "../files/compat";
import { AcceptDialog } from "./AcceptDialog";
import { isActive, isPlaced, LIMITS, reviewApi, rt, type AnchorRange, type DiffSnapshot, type ReviewComment, type RevisionResult } from "./api";
import type { CardActions, CardDraft } from "./CommentCard";
import { CommentPanel } from "./CommentPanel";
import { closeTouch, Composer, field, positionLabel, problem, Quote, touch } from "./parts";
import { DiffFileList } from "./DiffFileList";
import { FileChoice } from "./FileChoice";
import { ReviewContent } from "./ReviewContent";
import { ReviewDiff, type DiffSelection } from "./ReviewDiff";
import { SendDialog } from "./SendDialog";
import { markdownAnchor, newestRevision, newestRound, placeOn, quoteOf, rangeProblem, sendable, type Selection } from "./selection";
import { useReview, useWide } from "./use-review";

export interface ResultReviewProps {
  workspace: string;
  /** The review to show. */
  id: string;
  /** The signed-in user's id. */
  me: string;
  docHref: (id: string) => string;
  conversationHref: (id: string) => string;
  reviewHref: (id: string) => string;
}
/** A comment being written. It lives in memory only and outlasts refreshes and layout changes. */
interface NewComment { range: AnchorRange | null; text: string; key: string; revision: string; quote: string }
type ReviewSelection = Selection | DiffSelection;
const anchorRange = (selection: ReviewSelection): AnchorRange => "path" in selection
  ? { path: selection.path, side: selection.side, start: selection.start, end: selection.end }
  : markdownAnchor(selection);
const NO_FILES: DiffSnapshot["files"] = [];

const POLL_SECONDS = 3;
/** With no round running, only a withdrawn file can change what is shown. */
const IDLE_POLL_SECONDS = 15;
const NO_COMMENTS: ReviewComment[] = [];
function Poll({ load, seconds }: { load: () => Promise<void>; seconds: number }) { useAutoRefresh(seconds, load); return null; }

/** Asks before leaving while something typed here is not saved. */
function useLeaveGuard(dirty: boolean) {
  // Also before the page reloads for an update or the desktop app switches servers.
  useUpdateGuard(() => dirty);
  useEffect(() => {
    if (!dirty) return;
    const unload = (event: BeforeUnloadEvent) => { event.preventDefault(); event.returnValue = ""; };
    const click = (event: globalThis.MouseEvent) => {
      if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
      const anchor = event.target instanceof Element ? event.target.closest<HTMLAnchorElement>("a[href]") : null;
      if (!anchor || anchor.hasAttribute("download") || (anchor.target && anchor.target !== "_self")) return;
      const url = new URL(anchor.href, location.href);
      if (url.origin !== location.origin || url.pathname === location.pathname || window.confirm(rt("leave"))) return;
      event.preventDefault();
      event.stopImmediatePropagation();
    };
    const leave = (event: Event) => { if (!window.confirm(rt("leave"))) event.preventDefault(); };
    window.addEventListener("beforeunload", unload);
    window.addEventListener("ferry:confirm-leave", leave);
    document.addEventListener("click", click, true);
    return () => { window.removeEventListener("beforeunload", unload); window.removeEventListener("ferry:confirm-leave", leave); document.removeEventListener("click", click, true); };
  }, [dirty]);
}

function Banner({ children, action, tone = "info" }: { children: ReactNode; action?: ReactNode; tone?: "info" | "warning" | "success" }) {
  return <div role="status" className={cn("flex min-w-0 flex-wrap items-center gap-2 rounded-md border px-3 py-1.5 text-sm", tone === "warning" ? "border-warning/60 bg-warning/10" : tone === "success" ? "border-success/60 bg-success/10" : "bg-muted/50")}>
    {tone === "success" ? <CheckCircle2 aria-hidden className="size-4 shrink-0 text-success" /> : <Info aria-hidden className="size-4 shrink-0 text-muted-foreground" />}
    <div className="min-w-0 flex-1 [overflow-wrap:anywhere]">{children}</div>{action}
  </div>;
}

/** Comment on a result, send comments to the Agent, and accept a version. */
export function ResultReview(props: ResultReviewProps) {
  useCommonTranslation();
  return <ReviewPage key={`${props.workspace}/${props.id}`} {...props} />;
}

function ReviewPage({ workspace, id, me, docHref, conversationHref, reviewHref }: ResultReviewProps) {
  const timezone = useWorkspaceTimezone();
  const wide = useWide(), phone = usePhone(), coarse = useCoarsePointer();
  const { review, failure, load, change } = useReview(workspace, id);
  const [viewed, setViewed] = useState<number | null>(null);
  const [selection, setSelection] = useState<ReviewSelection | null>(null);
  const [draft, setDraft] = useState<NewComment | null>(null);
  const [draftError, setDraftError] = useState("");
  const [saving, setSaving] = useState(false);
  const [drafts, setDrafts] = useState<Record<string, CardDraft>>({});
  const [moving, setMoving] = useState("");
  const [active, setActive] = useState({ id: "", nonce: 0 });
  const [jump, setJump] = useState<(AnchorRange & { revision: string }) | null>(null);
  const [tab, setTab] = useState("content");
  const [drawer, setDrawer] = useState(false);
  const [fileDrawer, setFileDrawer] = useState(false);
  const [filePath, setFilePath] = useState("");
  const [composing, setComposing] = useState(false);
  const [dialog, setDialog] = useState<"" | "send" | "accept">("");
  const [removing, setRemoving] = useState<ReviewComment | null>(null);
  const [candidates, setCandidates] = useState<RevisionResult["candidates"]>();
  const [notice, setNotice] = useState("");
  const [other, setOther] = useState("");
  const [busy, setBusy] = useState(false);
  const checking = useRef(false);

  const newest = review ? newestRevision(review) : undefined;
  const revision = review?.revisions.find(item => item.number === viewed) ?? newest;
  const latest = !!revision && revision.id === newest?.id;
  const hidden = !!review && !!revision && review.hidden_revisions.includes(revision.number);
  const hiddenKey = review?.hidden_revisions.join() ?? "";
  const markdown = review?.subject_kind === "knowledge_doc" || review?.subject_kind === "chat_file";
  const worktree = review?.subject_kind === "worktree";
  useEffect(() => {
    if (worktree && newest && viewed === null) setViewed(newest.number);
  }, [worktree, newest, viewed]);
  const running = !!review && isActive(review.turn_state);
  const round = review ? newestRound(review) : undefined;
  const writable = !!review && review.state === "open" && review.capabilities.write && latest && !hidden;
  const comments = useMemo(() => !review || !revision ? NO_COMMENTS : latest ? review.comments : review.comments.filter(comment => comment.anchor_revision_id === revision.id), [review, revision, latest]);

  // Snapshots never change, but one can be withdrawn; then its text must go.
  const [body, setBody] = useState<{ key: string; text?: string; diff?: DiffSnapshot; error?: string }>();
  const [retry, setRetry] = useState(0);
  const bodyKey = revision && (markdown || worktree) && !hidden ? `${revision.id}|${hiddenKey}` : "";
  const number = revision?.number;
  useEffect(() => {
    if (!bodyKey || number === undefined) { setBody(undefined); return; }
    let live = true;
    const snapshot = worktree
      ? reviewApi.diff(workspace, id, number).then(diff => ({ diff }))
      : reviewApi.text(workspace, id, number);
    snapshot.then(value => { if (live) setBody({ key: bodyKey, ...value }); })
      .catch((cause: unknown) => { if (live) setBody({ key: bodyKey, error: errorText(cause) }); });
    return () => { live = false; };
  }, [workspace, id, bodyKey, number, retry, worktree]);
  const text = body?.key === bodyKey ? body.text : undefined;
  const diff = body?.key === bodyKey ? body.diff : undefined;
  const files = diff?.files ?? NO_FILES;
  const file = files.find(item => item.path === filePath);
  const lines = useMemo(() => text?.split("\n") ?? [], [text]);
  useEffect(() => { setSelection(null); }, [revision?.id]);

  const dirty = !!draft?.text.trim() || Object.values(drafts).some(item => item.text.trim() !== "" && item.text !== item.base);
  useLeaveGuard(dirty);

  const loadRevision = async (sourceId?: string, quiet = false) => {
    if (!review || checking.current) return;
    checking.current = true;
    setBusy(true); setNotice("");
    try {
      const result = await change(() => reviewApi.loadRevision(workspace, id, { version: review.version, ...(sourceId ? { source_id: sourceId } : {}) }));
      setCandidates(result.candidates?.length ? result.candidates : undefined);
      if (result.unchanged) {
        if (!result.candidates?.length && !quiet) toast.info(rt("noNewVersion"));
      } else if (!worktree || (quiet && !draft && !moving)) setViewed(null);
    } catch (cause) { setNotice(worktree ? errorText(cause) : problem(cause)); }
    finally { checking.current = false; setBusy(false); }
  };
  // The Agent just finished. Keep the viewed worktree version pinned while a place is being chosen.
  const wasRunning = useRef(false);
  useEffect(() => {
    if (!review) return;
    const finished = wasRunning.current && !running;
    wasRunning.current = running;
    if (finished && review.state === "open" && review.capabilities.write && (worktree || (!draft && !moving))) void loadRevision(undefined, true);
  }, [review, running]);

  const showComments = () => { if (phone) setTab("comments"); else if (!wide) setDrawer(true); };
  const showContent = () => { setTab("content"); setDrawer(false); };
  const act = async (selected: ReviewSelection) => {
    if (!review || !newest || busy || !writable) return;
    const wrong = "path" in selected ? "" : rangeProblem(lines, selected);
    if (wrong) { setSelection(selected); setNotice(rt(wrong, { max: LIMITS.lines })); return; }
    setNotice("");
    const place = anchorRange(selected);
    const target = review.comments.find(comment => comment.id === moving);
    if (target) {
      setBusy(true);
      try {
        await change(() => reviewApi.changeComment(workspace, id, target.id, { version: target.version, revision_id: newest.id, anchor: place }));
        setMoving(""); setSelection(null);
        setActive({ id: target.id, nonce: Date.now() }); showComments();
      } catch (cause) { setNotice(problem(cause)); }
      finally { setBusy(false); }
      return;
    }
    if (!draft && review.comments.length >= LIMITS.comments) { setNotice(rt("commentLimit", { max: LIMITS.comments })); return; }
    setSelection(selected);
    setDraftError("");
    setDraft(current => ({ text: current?.text ?? "", key: current?.key ?? randomUUID(), revision: newest.id, quote: "path" in selected ? selected.quote : quoteOf(lines, place), range: place }));
    if (phone) setComposing(true); else showComments();
  };
  const writeReviewFeedback = () => {
    if (!review || !newest || !writable || busy || saving) return;
    setDialog("");
    if (!draft) {
      if (review.comments.length >= LIMITS.comments) {
        setNotice(rt("commentLimit", { max: LIMITS.comments }));
        return;
      }
      setSelection(null);
      setDraftError("");
      setDraft({ text: "", key: randomUUID(), revision: newest.id, quote: "", range: null });
    }
    if (phone) setComposing(true); else showComments();
  };
  const misplaced = !!draft && (draft.revision !== newest?.id || !writable);
  const saveNew = async () => {
    if (!draft || misplaced) return;
    setSaving(true); setDraftError("");
    try {
      const added = await change(() => reviewApi.addComment(workspace, id, { client_key: draft.key, revision_id: draft.revision, anchor: draft.range, body: draft.text.trim() }));
      setDraft(null); setComposing(false); setSelection(null);
      if (!phone) setActive({ id: added.id, nonce: Date.now() });
      toast.success(rt("added"));
    } catch (cause) {
      // The key now belongs to other content, or to an outdated version.
      if (cause instanceof ApiError && cause.status === 409) setDraft(current => current && { ...current, key: randomUUID() });
      setDraftError(problem(cause));
    } finally { setSaving(false); }
  };
  const dropNew = () => {
    if (draft?.text.trim() && !window.confirm(rt("discard"))) return;
    setDraft(null); setDraftError(""); setComposing(false); setSelection(null);
  };
  const patch = async (comment: ReviewComment, body: { body: string } | { state: "resolved" } | { state: "open"; body?: string }) => {
    await change(() => reviewApi.changeComment(workspace, id, comment.id, { version: comment.version, ...body }));
  };
  const actions: CardActions = {
    edit: (comment, text) => patch(comment, { body: text }),
    resolve: comment => patch(comment, { state: "resolved" }),
    reopen: (comment, text) => patch(comment, { state: "open", ...(text ? { body: text } : {}) }),
    remove: setRemoving,
    reattach: comment => { setMoving(comment.id); setSelection(null); setNotice(""); showContent(); },
    locate: (comment, original) => {
      const source = original ? review?.revisions.find(item => item.id === comment.anchor_revision_id) : revision;
      const place = original ? comment.anchor : worktree && source ? placeOn(comment, source.id, latest) : isPlaced(comment.position) ? comment.position : null;
      if (!source || !place) return;
      setViewed(!worktree && source.id === newest?.id ? null : source.number);
      setActive({ id: comment.id, nonce: 0 });
      setJump({ path: place.path, side: place.side, start: place.start, end: place.end, revision: source.id });
      if (worktree) { setFilePath(place.path); setSelection(null); }
      showContent();
    },
  };
  const reopenReview = async () => {
    if (!review) return;
    setBusy(true); setNotice(""); setOther("");
    try { await change(() => reviewApi.decide(workspace, id, { version: review.version, decision: "reopen" })); }
    catch (cause) {
      setNotice(problem(cause));
      if (cause instanceof ApiError && cause.status === 409) {
        const live = await reviewApi.live(workspace, review.subject_kind, review.subject_id).catch(() => undefined);
        if (live && live.id !== id) setOther(live.id);
      }
    } finally { setBusy(false); }
  };
  const positions = useMemo(() => !revision ? [] : comments.flatMap(comment => {
    const position = placeOn(comment, revision.id, latest);
    return position ? [{ ...position, id: comment.id, number: comment.number, state: comment.state }] : [];
  }), [comments, revision, latest]);
  const marks = useMemo(() => positions.filter(mark => worktree ? mark.path === filePath : mark.state !== "resolved" || mark.id === active.id), [positions, worktree, filePath, active.id]);
  const commentCounts = useMemo(() => {
    const counts = new Map<string, number>();
    if (!worktree || !revision) return counts;
    for (const comment of comments) {
      const place = placeOn(comment, revision.id, latest) ?? (latest && comment.position_state === "lost" ? comment.anchor : null);
      if (place?.path) counts.set(place.path, (counts.get(place.path) ?? 0) + 1);
    }
    return counts;
  }, [worktree, revision, comments, latest]);
  const clearJump = useCallback(() => setJump(null), []);

  if (!review || !revision) {
    if (failure && [403, 404].includes(failure.status)) return <div data-review-unavailable className="p-6"><Banner>{rt("unavailable")}</Banner></div>;
    if (failure) return <div className="p-6"><InlineAlert action={<RetryButton onClick={() => void load(true)} />}>{failure.message}</InlineAlert></div>;
    return <LoadingSkeleton variant="editor" />;
  }

  const waiting = sendable(review);
  const unsent = waiting.filter(comment => comment.state === "open").length;
  const canSend = review.state === "open" && review.capabilities.send && latest && !hidden;
  const sendButton = canSend && <Button data-review-open-send className={cn("h-auto min-h-9 min-w-0 flex-1 whitespace-normal", touch)} disabled={!waiting.length || running} onClick={() => setDialog("send")}>
    <Send aria-hidden /><span className="min-w-0 break-words">{running ? rt("roundRunning") : unsent || !waiting.length ? rt("send", { count: Math.min(unsent, LIMITS.perRound) }) : rt("resend")}</span>
  </Button>;
  const acceptButton = writable && <Button data-review-open-accept variant="outline" className={cn(!wide && "h-auto min-w-0 flex-1 whitespace-normal", touch)} onClick={() => setDialog("accept")}><CheckCircle2 aria-hidden /><span className="min-w-0 break-words">{rt("accept", { number: revision.number })}</span></Button>;
  const actionLabel = rt(moving || draft ? "useHere" : "add");
  const movingNumber = review.comments.find(comment => comment.id === moving)?.number;

  const composer = draft && <Composer label={rt(draft.range ? "newComment" : "writeFeedback")} value={draft.text} busy={saving} error={draftError} blocked={misplaced} submitLabel={rt("saveComment")}
    onChange={value => setDraft({ ...draft, text: value })} onSubmit={() => void saveNew()} onCancel={dropNew}>
    {misplaced ? <InlineAlert>{rt(writable ? "draftMoved" : "draftReadOnly")}</InlineAlert>
      : draft.range && <Quote label={positionLabel(draft.range)} rows={6}>{draft.quote}</Quote>}
  </Composer>;
  const panel = <CommentPanel review={review} comments={comments} me={me} writable={writable} active={active} drafts={drafts} actions={actions} conversationHref={conversationHref} latest={latest}
    onDraft={(comment, value) => setDrafts(current => { const { [comment]: _, ...rest } = current; return value ? { ...rest, [comment]: value } : rest; })}
    composer={!phone && composer ? <div className="rounded-md border border-primary p-3">{composer}</div> : null} />;
  // The range already used by the comment being written offers to continue it instead.
  const selectedRange = selection ? anchorRange(selection) : null;
  const taken = !!draft?.range && !misplaced && !!selectedRange && draft.range.path === selectedRange.path && draft.range.side === selectedRange.side && draft.range.start === selectedRange.start && draft.range.end === selectedRange.end;
  const picking = !wide && writable && (!phone || tab === "content") && !!selection && !taken;
  const fileList = diff && <DiffFileList files={files} selectedPath={filePath} commentCounts={commentCounts} onSelect={path => {
    if (path !== filePath) {
      setSelection(null);
      setNotice("");
    }
    setFilePath(path); setFileDrawer(false);
  }} />;
  const onMark = (comment: string) => { setActive({ id: comment, nonce: Date.now() }); showComments(); };
  const shownJump = jump?.revision === revision.id ? jump : null;

  return <div data-result-review className="flex h-full min-h-0 min-w-0 flex-col gap-2">
    <header className="flex min-w-0 shrink-0 flex-wrap items-center gap-2">
      <div className="min-w-0 flex-1 basis-60">
        <h1 className="line-clamp-2 text-base font-semibold [overflow-wrap:anywhere]">{review.title || rt("title")}</h1>
        <p className="flex min-w-0 flex-wrap items-center gap-x-3 text-xs text-muted-foreground">
          <span>{rt("title")}</span>
          {review.subject_kind === "knowledge_doc" && <a className={cn("inline-flex items-center text-primary underline-offset-4 hover:underline", touch)} href={docHref(review.subject_id)}>{rt("openDocument")}</a>}
          {review.work_item && <a className={cn("inline-flex min-w-0 items-center text-primary underline-offset-4 hover:underline", touch)} href={workItemHref(workspace, review.work_item)}><span className="line-clamp-1 [overflow-wrap:anywhere]">#{review.work_item.number} {review.work_item.title}</span></a>}
        </p>
      </div>
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <Badge variant={review.state === "accepted" ? "default" : "outline"}>{["open", "accepted"].includes(review.state) ? rt(`review.${review.state}`) : rt("unknownState")}</Badge>
        <select aria-label={rt("versionSelect")} className={cn(field, "w-auto max-w-full min-[1200px]:max-w-56")} value={revision.number} onChange={event => { const next = Number(event.target.value); setViewed(!worktree && next === newest!.number ? null : next); }}>
          {[...review.revisions].sort((a, b) => b.number - a.number).map(item => <option key={item.id} value={item.number} disabled={review.hidden_revisions.includes(item.number)}>{rt("version", { number: item.number })} · {review.hidden_revisions.includes(item.number) ? rt("withdrawn") : formatDate(item.created_at, timezone, "date")}</option>)}
        </select>
        {review.state === "open" && review.capabilities.write && (worktree
          ? <Button data-review-load-current variant="outline" className={cn(touch, "h-auto min-w-0 max-w-full whitespace-normal")} disabled={busy || running} onClick={() => void loadRevision()}><RefreshCw aria-hidden className={cn(busy && "animate-spin motion-reduce:animate-none")} />{rt("loadCurrentState")}</Button>
          : <Button variant="ghost" size="icon" className={cn(touch, "max-[1199px]:size-11 pointer-coarse:size-11")} disabled={busy || running} aria-label={rt("checkVersion")} title={rt("checkVersion")} onClick={() => void loadRevision()}><RefreshCw aria-hidden className={cn(busy && "animate-spin motion-reduce:animate-none")} /></Button>)}
        {!wide && !phone && <Button variant="outline" className={touch} onClick={() => setDrawer(true)}><MessageSquareText aria-hidden />{rt("commentsTab", { count: comments.length })}</Button>}
        {wide && acceptButton}
      </div>
    </header>

    <div className="flex shrink-0 flex-col gap-2 empty:hidden">
      {failure && <InlineAlert action={<RetryButton onClick={() => void load()} />}>{rt("refreshFailed")} {failure.message}</InlineAlert>}
      {notice && <InlineAlert onDismiss={() => { setNotice(""); setOther(""); }} action={other && <a className="inline-flex min-h-11 items-center underline underline-offset-4" href={reviewHref(other)}>{rt("openOther")}</a>}>{notice}</InlineAlert>}
      {running && <Banner action={round && <a className={cn("inline-flex items-center text-primary underline-offset-4 hover:underline", touch)} href={conversationHref(round.conversation_id)}>{rt("openConversation")}</a>}>{rt("answering")}</Banner>}
      {review.state === "accepted" && <Banner tone="success" action={review.capabilities.write && <Button variant="outline" size="sm" className={touch} disabled={busy} onClick={() => void reopenReview()}>{rt("reopenReview")}</Button>}>{rt("acceptedAs", { number: review.revisions.find(item => item.id === review.accepted_revision_id)?.number ?? "?" })}</Banner>}
      {review.state === "open" && review.source_changed && !running && review.capabilities.write && <Banner tone="warning" action={<Button size="sm" className={touch} disabled={busy} onClick={() => void loadRevision()}>{rt("newVersion")}</Button>}>{rt(draft || moving ? "newVersionDraft" : "newVersionHelp")}</Banner>}
      {!latest && <Banner action={<Button data-review-new-version={worktree || undefined} variant="outline" size="sm" className={cn(touch, "h-auto whitespace-normal")} onClick={() => setViewed(worktree ? newest!.number : null)}>{rt(worktree ? "newVersion" : "backToLatest")}</Button>}>{rt("oldVersion", { number: revision.number })}</Banner>}
      {review.state === "open" && !review.capabilities.write && <Banner>{rt("readOnly")}</Banner>}
      {moving && <Banner tone="warning" action={<Button variant="outline" size="sm" className={touch} onClick={() => { setMoving(""); setSelection(null); }}>{commonText("common.cancel")}</Button>}>{rt("choosing", { number: movingNumber ?? "" })}</Banner>}
    </div>

    {phone && <Tabs value={tab} onValueChange={setTab} className="shrink-0"><TabsList className="h-auto w-full"><TabsTrigger value="content" className="min-h-11">{rt("content")}</TabsTrigger><TabsTrigger value="comments" className="min-h-11">{rt("commentsTab", { count: comments.length })}</TabsTrigger></TabsList></Tabs>}

    <div className={cn("grid min-h-0 flex-1 grid-cols-[minmax(0,1fr)] gap-3", wide && (worktree ? "grid-cols-[minmax(0,14rem)_minmax(0,1fr)_360px]" : "grid-cols-[minmax(0,1fr)_360px]"))}>
      {wide && worktree && <aside aria-label={rt("diffFiles")} className="min-h-0 min-w-0 overflow-y-auto overscroll-contain rounded-md border p-3">
        {fileList}
      </aside>}
      <section data-review-scroll aria-label={rt("content")} hidden={phone && tab !== "content"} className="min-h-0 min-w-0 overflow-x-hidden overflow-y-auto overscroll-contain rounded-md border bg-background py-3">
        {!markdown && !worktree ? <p className="p-4 text-sm text-muted-foreground">{rt("needsUpdate")}</p>
          : hidden ? <p className="p-4 text-sm text-muted-foreground">{rt("versionHidden")}</p>
          : body?.key === bodyKey && body.error ? <InlineAlert className="m-3" action={<RetryButton onClick={() => { setBody(undefined); setRetry(retry + 1); }} />}>{body.error}</InlineAlert>
          : worktree ? !diff ? <LoadingSkeleton variant="editor" /> : <div className="flex h-full min-h-0 min-w-0 flex-col gap-2 px-3">
            {diff.truncated && <div data-review-truncated><Banner tone="warning">{rt("diffTruncated")}</Banner></div>}
            {!wide && files.length > 0 && <Sheet open={fileDrawer} onOpenChange={setFileDrawer}>
              <SheetTrigger><Button data-review-files-toggle variant="outline" className={cn(touch, "h-auto min-w-0 self-start whitespace-normal")}><Files aria-hidden />{rt("diffFiles")}</Button></SheetTrigger>
              <SheetContent side={phone ? "bottom" : "left"} className={cn(phone ? "h-[min(65dvh,32rem)] rounded-t-lg" : "w-[min(26rem,85vw)]", closeTouch)}>
                <SheetTitle className="shrink-0 p-4 pr-14 pb-0">{rt("diffFiles")}</SheetTitle>
                <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain px-4 pb-[max(1rem,env(safe-area-inset-bottom))]">{fileList}</div>
              </SheetContent>
            </Sheet>}
            {file ? <ReviewDiff key={file.path} file={file} selectable={writable} tapRange={!wide || coarse} floating={wide && !taken}
              selection={selection && "path" in selection && selection.path === file.path ? selection : null} onSelect={setSelection}
              onProblem={key => setNotice(key ? rt(key, { max: LIMITS.lines }) : "")} actionLabel={actionLabel} onAction={selected => void act(selected)}
              marks={marks} active={active.id} onMark={onMark} jump={shownJump?.path === file.path ? shownJump : null} onJumped={clearJump} />
              : <p className="p-1 text-sm text-muted-foreground">{rt(files.length ? "diffChooseFile" : "diffNoFiles")}</p>}
          </div>
          : text === undefined ? <LoadingSkeleton variant="editor" />
          : !text.trim() ? <p className="p-4 text-sm text-muted-foreground">{rt("emptyDocument")}</p>
          : <div className="mx-auto max-w-4xl">
            <ReviewContent kind={review.subject_kind} text={text} endpoint={`/workspaces/${encodeURIComponent(workspace)}/conversations/${encodeURIComponent(review.conversation_id)}`} docHref={docHref}
              selectable={writable} tapRange={!wide || coarse} floating={wide && !taken} selection={selection} onSelect={setSelection} actionLabel={actionLabel} onAction={selected => void act(selected)}
              marks={marks} active={active.id} onMark={onMark}
              jump={shownJump} onJumped={clearJump} />
          </div>}
      </section>
      {wide && <aside aria-label={rt("comments")} className="flex min-h-0 min-w-0 flex-col rounded-md border">
        <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain p-3">{panel}</div>
        {sendButton && <div className="flex shrink-0 border-t p-3">{sendButton}</div>}
      </aside>}
      {phone && tab === "comments" && <section aria-label={rt("comments")} className="min-h-0 min-w-0 overflow-y-auto overscroll-contain">{panel}</section>}
    </div>
    <p role="status" className="sr-only">{selectedRange ? rt("selected", { lines: positionLabel(selectedRange) }) : ""}</p>

    {!wide && (picking || draft || sendButton || acceptButton) && <footer data-review-bar className="-mx-4 flex shrink-0 flex-wrap items-center gap-2 border-t bg-background px-4 pt-2 pb-[max(.5rem,env(safe-area-inset-bottom))]">
      {picking ? <>
        <span className="line-clamp-2 min-w-0 flex-1 text-sm [overflow-wrap:anywhere]">{rt("selected", { lines: positionLabel(anchorRange(selection)) })}</span>
        <Button variant="ghost" size="icon" className="size-11" aria-label={rt("clearSelection")} onClick={() => setSelection(null)}><X aria-hidden /></Button>
        <Button data-review-add className="min-h-11" disabled={busy} onClick={() => void act(selection)}>{actionLabel}</Button>
      </> : draft ? <Button variant="outline" className="min-h-11 flex-1" onClick={() => { if (phone) setComposing(true); else setDrawer(true); }}>{rt("continueDraft")}</Button>
        : <>{acceptButton}{sendButton}</>}
    </footer>}

    {!wide && !phone && <Sheet open={drawer} onOpenChange={setDrawer}><SheetContent className={cn("w-[min(26rem,85vw)] sm:max-w-none", closeTouch)} onCloseAutoFocus={event => event.preventDefault()}>
      <SheetTitle className="shrink-0 p-4 pr-14 pb-0">{rt("commentsTab", { count: comments.length })}</SheetTitle>
      <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain px-4 pb-[max(1rem,env(safe-area-inset-bottom))]">{panel}</div>
    </SheetContent></Sheet>}
    {phone && composer && <Sheet open={composing} onOpenChange={setComposing}><SheetContent side="bottom" onCloseAutoFocus={event => event.preventDefault()}
      className={cn("top-[calc(var(--app-viewport-top,0px)+var(--app-viewport-height,100dvh))] bottom-auto h-auto max-h-[calc(var(--app-viewport-height,100dvh)*.9)] -translate-y-full overflow-y-auto rounded-t-lg p-4 pb-[max(1rem,env(safe-area-inset-bottom))]", closeTouch)}>
      <SheetTitle className="pr-12">{rt("newComment")}</SheetTitle>{composer}
    </SheetContent></Sheet>}
    {dialog === "send" && canSend && <SendDialog workspace={workspace} review={review} change={change} onClose={() => setDialog("")} onSent={() => { setDialog(""); toast.success(rt("roundSent")); }} />}
    {dialog === "accept" && newest && <AcceptDialog workspace={workspace} review={review} revision={newest} change={change} onWriteFeedback={writeReviewFeedback} onClose={() => setDialog("")} />}
    {removing && <DeleteConfirmDialog target={`#${removing.number}`} onClose={() => setRemoving(null)} onConfirm={async () => {
      try { await change(() => reviewApi.removeComment(workspace, id, removing.id, removing.version)); }
      catch (cause) {
        // The comment changed meanwhile, so this confirmation is about an old one: ask again.
        if (cause instanceof ApiError && cause.status === 409) { setNotice(problem(cause)); return; }
        throw new Error(problem(cause));
      }
    }} />}
    {candidates && <Dialog open onOpenChange={open => { if (!open) setCandidates(undefined); }}><DialogContent className={cn("flex", closeTouch)}>
      <DialogTitle className="pr-10">{rt("chooseFile")}</DialogTitle>
      <FileChoice files={candidates} folder={`/api/workspaces/${workspace}/conversations/${review.conversation_id}/files`}
        timezone={timezone} busy={busy} onChoose={id => void loadRevision(id)} />
    </DialogContent></Dialog>}
    {(running || review.subject_kind === "chat_file") && <Poll key={String(running)} load={load} seconds={running ? POLL_SECONDS : IDLE_POLL_SECONDS} />}
  </div>;
}
