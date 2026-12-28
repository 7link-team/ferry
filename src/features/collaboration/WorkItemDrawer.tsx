import { Dialog } from "radix-ui";
import { Bot, CopyPlus, GitBranch, MessageSquare, Plus, UserPlus, Workflow, X } from "lucide-react";
import { cn } from "cn";
import { currentLocale, localizedPath } from "../../shared/i18n/locale";
import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";
import { ApiError, errorText } from "../../shared/api/api";
import { useAutoRefresh } from "../../shared/api/use-auto-refresh";
import { commonText } from "../../shared/i18n/i18n";
import { formatDate, useWorkspaceTimezone } from "../../shared/timezone";
import { copyName } from "../../shared/resources/standard-actions";
import { Button } from "../../shared/ui/button";
import { DeleteConfirmDialog } from "../../shared/ui/DeleteConfirmDialog";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { reviewApi, rt } from "../result-review/api";
import { collaborationApi, listAllWorkItems } from "./api";
import { AttentionCard } from "./AttentionCard";
import { Breakdown, canHandOver } from "./Assist";
import { AssigneeChip, AttentionBadge, BlockedBadge, KindIcon, StatusBadge } from "./StatusBadge";
import { blankDraft, changes, draftOf, input, missingField, WorkItemForm, type Draft } from "./WorkItemForm";
import { DuplicateHint, relationOf, WorkItemLinks } from "./WorkItemLinks";
import { WorkItemTime } from "./WorkItemTime";
import { RequirementTests } from "./RequirementTests";
import { ct, hours, movesOf, STATUSES, statusLabel, type Assignee, type Iteration, type Kind, type Milestone, type Scheme, type WorkItem, type WorkItemEvent } from "./types";

function WorkItemReviews({ workspace, id, reviewHref }: { workspace: string; id: string; reviewHref: (id: string) => string }) {
  const [reviews, setReviews] = useState<Awaited<ReturnType<typeof reviewApi.forWorkItem>>>([]);
  const [error, setError] = useState("");
  useEffect(() => {
    const request = new AbortController();
    void reviewApi.forWorkItem(workspace, id, request.signal).then(items => {
      if (!request.signal.aborted) setReviews(items);
    }, failure => {
      if (!request.signal.aborted && !(failure instanceof ApiError && failure.status === 404)) setError(errorText(failure));
    });
    return () => request.abort();
  }, [workspace, id]);

  if (error) return <InlineAlert className="mt-4">{error}</InlineAlert>;
  if (!reviews.length) return null;
  return <section className="mt-4 min-w-0" aria-label={rt("workItemReviews")}>
    <h2 className="text-sm font-semibold">{rt("workItemReviews")}</h2>
    <ul>
      {reviews.map(review => <li key={review.id} className="flex min-w-0 flex-wrap items-center gap-x-2">
        <Button asChild variant="link" className="h-auto min-h-11 min-w-11 max-w-full justify-start whitespace-normal px-0 text-left min-[1200px]:min-h-8">
          <a href={reviewHref(review.id)}><span className="min-w-0 break-words">{review.title}</span></a>
        </Button>
        <span className="text-xs text-muted-foreground">{rt(review.state === "open" || review.state === "accepted" ? `review.${review.state}` : "unknownState")}</span>
      </li>)}
    </ul>
  </section>;
}

function reviewEventDetail({ action, detail }: WorkItemEvent) {
  if ((action !== "review_sent" && action !== "review_accepted") || typeof detail !== "object" || !detail) return null;
  const { round, rounds, revision, comments } = detail as { round?: number; rounds?: number; revision?: number; comments?: number };
  if (typeof revision !== "number" || typeof comments !== "number") return null;
  if (action === "review_sent" && typeof round === "number") return ct("event.review_sent.detail", { round, revision, comments });
  if (action === "review_accepted" && typeof rounds === "number") return ct("event.review_accepted.detail", { rounds, revision, comments });
  return null;
}

/** A `worklog` history entry's detail: what happened to whose time. */
function worklogDetail(event: WorkItemEvent) {
  if (event.action !== "worklog" || typeof event.detail !== "object" || !event.detail) return null;
  return event.detail as { op: "added" | "updated" | "deleted"; minutes: number; date: string; author_name: string };
}

/** Who may hand an item to its Agent, and when (design §10 状态操作). */
export const canExecute = (item: WorkItem, permissions: Set<string>) =>
  item.kind !== "goal" && item.assignee_kind === "agent" && !["done", "closed"].includes(item.status)
  && permissions.has("collaboration.update") && permissions.has("conversations.run")
  // Without a live room, the first run creates one.
  && (item.conversation_state === "active" || permissions.has("conversations.create"));

/** Where a workflow or pipeline the item's Agent created or ran opens. */
export function runHref(workspace: string, run: NonNullable<WorkItem["runs"]>[number]) {
  const ws = encodeURIComponent(workspace);
  if (run.kind === "pipeline") return localizedPath(run.run_id ? `/workspaces/${ws}/pipeline-runs/${run.run_id}` : `/workspaces/${ws}/pipelines/${run.resource_id}`, currentLocale());
  const path = localizedPath(`/workspaces/${ws}/workflows/${run.resource_id}`, currentLocale());
  return run.run_id ? `${path}?execution=${run.run_id}` : path;
}

/** What a sub-item of `kind` may be (the breakdown tree's rules). */
export const childKinds = (kind: Kind): Kind[] => kind === "goal" ? ["goal", "requirement", "task", "defect"] : kind === "requirement" ? ["requirement", "task", "defect"] : ["task", "defect"];

export function WorkItemDrawer({ workspace, id, create, permissions, parents, milestones = [], iterations = [], assignees, schemes = [], conversationHref, docHref, reviewHref, onClose, onChanged, openItem, createChild, clone, me }: {
  workspace: string;
  /** Existing item, or null with `create` for a new one. */
  id: string | null;
  create?: { kind: Kind; parent_id?: string; due_date?: string; /** Start from this item's values. */ copy_of?: string };
  permissions: Set<string>;
  /** Goals and requirements, for the parent field. */
  parents: WorkItem[];
  milestones?: Milestone[] | undefined;
  iterations?: Iteration[] | undefined;
  assignees: Assignee[];
  /** Each type's custom fields and workflow. */
  schemes?: Scheme[] | undefined;
  conversationHref: (id: string) => string;
  /** Where a `doc:` link opens (the knowledge base). */
  docHref?: ((id: string) => string) | undefined;
  reviewHref?: ((id: string) => string) | undefined;
  onClose: () => void;
  onChanged: (item: WorkItem | null) => void;
  /** Open another item (a sub-item or the parent) in place of this one. */
  openItem?: ((id: string) => void) | undefined;
  /** Start a new sub-item of `parent`. */
  createChild?: ((kind: Kind, parent: string) => void) | undefined;
  /** Start a new item from this one. */
  clone?: ((item: WorkItem) => void) | undefined;
  /** The signed-in user, for claiming an item that waits for a person. */
  me?: string | undefined;
}) {
  const timezone = useWorkspaceTimezone();
  const [item, setItem] = useState<WorkItem | null>(null);
  const [events, setEvents] = useState<WorkItemEvent[]>([]);
  const [draft, setDraft] = useState<Draft>(() => ({ ...blankDraft(create?.kind, create?.parent_id), ...(create?.due_date ? { due_date: create.due_date } : {}) }));
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const [deleting, setDeleting] = useState(false);
  const [children, setChildren] = useState<WorkItem[]>([]);
  // A task's parent may be another task, outside the goal/requirement list.
  const [parentItem, setParentItem] = useState<WorkItem | null>(null);
  const editable = id ? permissions.has("collaboration.update") : permissions.has("collaboration.create");

  const load = useCallback(async () => {
    if (!id) return;
    try {
      const [next, history] = await Promise.all([collaborationApi.get(workspace, id), collaborationApi.events(workspace, id)]);
      setItem(current => {
        // Keep unsaved edits; refresh the baseline only when nothing was changed.
        setDraft(previous => !current || JSON.stringify(previous) === JSON.stringify(draftOf(current)) ? draftOf(next) : previous);
        return next;
      });
      setEvents(history.items);
      setChildren(next.children_count ? await listAllWorkItems(workspace, { parent_id: id, sort: "number" }) : []);
      setError("");
    } catch (failure) { setError(errorText(failure)); }
  }, [workspace, id]);
  useEffect(() => { void load(); }, [load]);
  const source = id ? undefined : create?.copy_of;
  const [copying, setCopying] = useState(!!source);
  useEffect(() => {
    if (!source) return;
    let live = true;
    // What the work is, not how far it got: the clone starts open and unblocked.
    collaborationApi.get(workspace, source).then(found => { if (live) setDraft({ ...draftOf(found), title: copyName(found.title, 180), blocked_reason: "" }); }, failure => { if (live) setError(errorText(failure)); })
      .finally(() => { if (live) setCopying(false); });
    return () => { live = false; };
  }, [workspace, source]);
  const parentId = draft.parent_id;
  useEffect(() => {
    if (parentId === "0" || parents.some(p => p.id === parentId)) { setParentItem(null); return; }
    let live = true;
    collaborationApi.get(workspace, parentId).then(found => { if (live) setParentItem(found); }, () => {});
    return () => { live = false; };
  }, [workspace, parentId, parents]);
  // While the Agent works the item, follow it closely.
  const agentRunning = !!item && item.assignee_kind === "agent" && item.status === "in_progress" && item.conversation_id !== "0";
  useAutoRefresh(agentRunning ? 5 : 0, load);

  const act = async (work: () => Promise<WorkItem | null | void>, done?: string) => {
    setBusy(true); setError("");
    try {
      const result = await work();
      if (result) { setItem(result); setDraft(draftOf(result)); onChanged(result); }
      if (done) toast.success(done);
      if (id) void load();
    } catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };

  const save = () => act(async () => {
    if (!id) {
      const created = await collaborationApi.create(workspace, input(draft));
      onChanged(created);
      onClose();
      return null;
    }
    const diff = item ? changes(draftOf(item), draft) : input(draft);
    return Object.keys(diff).length ? collaborationApi.update(workspace, id, diff) : item;
  }, ct("saved"));
  const dirty = !item || JSON.stringify(draftOf(item)) !== JSON.stringify(draft);
  const fields = schemes.find(s => s.kind === draft.kind)?.fields ?? [];
  // Required custom fields are enforced when creating or editing values.
  const missing = !item || JSON.stringify(draftOf(item).custom_fields) !== JSON.stringify(draft.custom_fields) ? missingField(fields, draft) : undefined;
  const status = item ? (() => {
    const current = { key: item.stage?.key ?? item.status, label: item.stage?.name || statusLabel(item) };
    const moves = movesOf(item);
    const workflow = schemes.find(scheme => scheme.kind === item.kind)?.workflow;
    const options = workflow?.statuses.map(stage => ({ key: stage.key, label: stage.name }))
      ?? (item.stage ? [current, ...moves] : STATUSES.map(key => ({ key, label: statusLabel({ status: key, kind: item.kind }) })));
    return {
      current: current.key,
      options: options.map(option => ({ ...option, disabled: option.key !== current.key && !moves.some(move => move.key === option.key) })),
      disabled: busy || draft.kind !== item.kind || moves.length === 0,
    };
  })() : undefined;

  const title = id ? item ? `#${item.number} ${item.title}` : ct("details") : ct(create ? ({ goal: "newGoal", requirement: "newRequirement", task: "newTask", defect: "newDefect" } as const)[create.kind] : "new");
  const linked = item && item.conversation_id !== "0" ? item.conversation_state : null;
  return <Dialog.Root open onOpenChange={open => { if (!open && !busy) onClose(); }}>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-40 bg-black/40" />
      <Dialog.Content aria-describedby={undefined} data-work-item-drawer className="fixed inset-0 z-50 flex min-w-0 flex-col bg-background shadow-xl md:inset-y-0 md:right-0 md:left-auto md:w-[min(48rem,calc(100vw-4rem))] md:border-l">
        <div className="flex min-w-0 items-start gap-2 border-b px-4 py-3">
          {item && <KindIcon kind={item.kind} className="mt-1 size-4" />}
          <Dialog.Title className="min-w-0 flex-1 text-base font-semibold break-words">{title}</Dialog.Title>
          <Dialog.Close asChild><Button variant="ghost" size="icon" className="size-11 shrink-0 md:size-9" aria-label={commonText("common.close")}><X className="size-4" /></Button></Dialog.Close>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto px-4 py-3">
          {error && <InlineAlert className="mb-3" onDismiss={() => setError("")}>{error}</InlineAlert>}
          {(id && !item && !error) || copying ? <LoadingSkeleton /> : <>
            {item && <div className="mb-3 flex flex-wrap items-center gap-2">
              <BlockedBadge blocked={item.blocked} />
              <AttentionBadge item={item} />
              {item.overdue && <span className="rounded-full border border-destructive/40 px-2 py-0.5 text-xs text-destructive">{ct("overdue")}</span>}
              {item.progress !== null && <span className="text-xs text-muted-foreground">{ct("progress")} {item.progress}%</span>}
              {item.assignee_kind !== "agent" && linked === "active" && (
                <Button asChild variant="outline" size="sm" className="h-auto min-h-11 min-w-0 max-w-full whitespace-normal text-left [overflow-wrap:anywhere] min-[1200px]:min-h-8">
                  <a href={conversationHref(item.conversation_id)}><MessageSquare className="size-4" />{ct("openConversation")}</a>
                </Button>
              )}
            </div>}
            {item && me && <AttentionCard className="mb-3" workspace={workspace} item={item} me={me} permissions={permissions} assignees={assignees} conversationHref={conversationHref} onChanged={next => { setItem(next); setDraft(draftOf(next)); onChanged(next); void load(); }} />}
            {item && item.assignee_kind === "agent" && item.kind !== "goal" && <section aria-label={ct("assigneeGroup.agent")} className="mb-4 rounded-md border p-3">
              {linked === "deleted" && <p className="mb-2 text-sm text-muted-foreground">{ct("conversationDeleted")}</p>}
              {linked && !["active", "deleted"].includes(linked) && <p className="mb-2 text-sm text-muted-foreground">{ct("conversationArchived")}</p>}
              {item.assignee?.state && item.assignee.state !== "enabled" && <p className="mb-2 text-sm text-destructive">{ct("agentDisabled")}</p>}
              {canExecute(item, permissions) && <div className="flex flex-col gap-2 sm:flex-row">
                <Input aria-label={ct("note")} placeholder={ct("note")} maxLength={2000} className="min-h-11 sm:min-h-9" value={note} onChange={event => setNote(event.target.value)} />
                <Button className="min-h-11 shrink-0 sm:min-h-9" disabled={busy || dirty} onClick={() => void act(async () => { const next = await collaborationApi.execute(workspace, item.id, note); setNote(""); return next; }, ct("started"))}>
                  <Bot className="size-4" />{linked === "active" ? ct("continue") : ct("execute")}
                </Button>
              </div>}
              {linked === "active" && <div className="mt-2 flex flex-wrap gap-2">
                <Button asChild variant="outline" size="sm" className="min-h-11 md:min-h-8"><a href={conversationHref(item.conversation_id)}><MessageSquare className="size-4" />{ct("openConversation")}</a></Button>
                {!item.joined && permissions.has("collaboration.update") && permissions.has("conversations.read") && <Button variant="outline" size="sm" className="min-h-11 md:min-h-8" disabled={busy} onClick={() => void act(async () => { await collaborationApi.join(workspace, item.id); }, ct("joined"))}><UserPlus className="size-4" />{ct("join")}</Button>}
              </div>}
            </section>}
            {item && !!item.runs?.length && <section aria-label={ct("runs.title")} data-runs className="mb-4 rounded-md border">
              <h2 className="border-b px-3 py-2 text-sm font-semibold">{ct("runs.title")}</h2>
              <ul className="flex flex-col divide-y">{item.runs.map(run => <li key={`${run.kind}:${run.resource_id}:${run.run_id ?? ""}`}>
                <a href={runHref(workspace, run)} data-run={run.run_id ?? run.resource_id} className={cn("flex min-h-11 min-w-0 items-center gap-2 px-3 text-sm hover:bg-accent sm:min-h-9", run.deleted && "pointer-events-none text-muted-foreground")}>
                  {run.kind === "pipeline" ? <GitBranch className="size-4 shrink-0" aria-hidden /> : <Workflow className="size-4 shrink-0" aria-hidden />}
                  <span className="min-w-0 flex-1 truncate">{run.deleted ? ct("runs.deleted") : run.name}{run.run_id && <span className="text-muted-foreground"> · #{run.run_id}</span>}</span>
                  <span className="shrink-0 rounded-full bg-muted px-2 text-xs text-muted-foreground">{run.run_id ? run.state ?? "" : ct("runs.created")}</span>
                </a>
              </li>)}</ul>
            </section>}
            {parentItem && openItem && <p className="mb-2 text-sm text-muted-foreground">{ct("parentItem")}: <button type="button" data-parent-link className="text-primary hover:underline" onClick={() => openItem(parentItem.id)}>#{parentItem.number} {parentItem.title}</button></p>}
            <WorkItemForm workspace={workspace} docHref={docHref} fields={fields} milestones={milestones} iterations={iterations} draft={draft} status={status} parents={[...parents, ...(parentItem ? [parentItem] : [])].filter(g => g.id !== id)} assignees={assignees} readOnly={!editable} onChange={setDraft} />
            {!id && <div className="mt-3"><DuplicateHint workspace={workspace} title={draft.title} open={openItem} /></div>}
            {item && <section className="mt-6" aria-label={ct("subItems")} data-sub-items>
              <div className="mb-2 flex min-w-0 flex-wrap items-center gap-2">
                <h2 className="text-sm font-semibold">{ct("subItems")}{item.progress !== null && <span className="ml-2 font-normal text-muted-foreground tabular-nums">{item.progress}%</span>}</h2>
                {createChild && permissions.has("collaboration.create") && <div className="ml-auto flex flex-wrap gap-1">
                  {childKinds(item.kind).map(kind => <Button key={kind} type="button" variant="outline" size="sm" className="min-h-11 md:min-h-8" disabled={dirty} onClick={() => createChild(kind, item.id)}><Plus className="size-3.5" />{ct(`kind.${kind}`)}</Button>)}
                </div>}
              </div>
              {(item.kind === "goal" || item.kind === "requirement") && permissions.has("collaboration.create") && !dirty && <div className="mb-2"><Breakdown key={item.id} workspace={workspace} item={item} assignees={assignees} canRun={canHandOver(permissions)} conversationHref={conversationHref} openItem={openItem} onCreated={() => void load()} /></div>}
              {!children.length ? <p className="text-sm text-muted-foreground">{ct("noSubItems")}</p> : <ul className="flex min-w-0 flex-col divide-y rounded-md border">
                {children.map(child => <li key={child.id}>
                  <button type="button" data-sub-item={child.id} disabled={!openItem} onClick={() => openItem?.(child.id)} className="flex min-h-11 w-full min-w-0 items-center gap-2 px-3 py-1.5 text-left text-sm hover:bg-accent/60">
                    <KindIcon kind={child.kind} className="size-3.5 shrink-0" />
                    <span className="shrink-0 text-xs text-muted-foreground">#{child.number}</span>
                    <span className="min-w-0 flex-1 truncate">{child.title}</span>
                    {!!child.children_count && <span className="shrink-0 text-xs text-muted-foreground tabular-nums">{child.progress ?? 0}%</span>}
                    <AssigneeChip assignee={child.assignee} compact />
                    <StatusBadge item={child} />
                  </button>
                </li>)}
              </ul>}
            </section>}
            {item && <WorkItemLinks key={item.id} workspace={workspace} item={item} editable={permissions.has("collaboration.update")} open={openItem} onChanged={() => void load()} />}
            {item && item.kind === "requirement" && <RequirementTests key={`tests:${item.id}`} workspace={workspace} item={item} permissions={permissions} openItem={openItem} />}
            {item && <WorkItemTime key={`time:${item.id}`} workspace={workspace} item={item} editable={permissions.has("collaboration.update")} onChanged={() => void load()} />}
            {item && reviewHref && permissions.has("collaboration.read") &&
              <WorkItemReviews key={`${workspace}/${item.id}`} workspace={workspace} id={item.id} reviewHref={reviewHref} />}
            {item && <section className="mt-6" aria-label={ct("history")}>
              <h2 className="mb-2 text-sm font-semibold">{ct("history")}</h2>
              {!events.length ? <p className="text-sm text-muted-foreground">{ct("noHistory")}</p> : <ol className="space-y-1.5 text-sm">
                {events.map(event => <li key={event.id} className="flex min-w-0 flex-wrap gap-x-2 text-muted-foreground">
                  <span className="text-foreground">{event.created_by === "0" ? worklogDetail(event)?.author_name || ct("system") : event.created_by_name ?? event.created_by}</span>
                  <span>{ct(`event.${event.action}`)}</span>
                  {reviewEventDetail(event)}
                  {event.action === "status" && typeof event.detail === "object" && event.detail && "after" in event.detail && <span>→ {(event.detail as { stage_after?: string | null }).stage_after || statusLabel({ status: (event.detail as { after: WorkItem["status"] }).after, kind: item.kind })}</span>}
                  {(event.action === "linked" || event.action === "unlinked") && typeof event.detail === "object" && event.detail && <span>{(() => {
                    const d = event.detail as { kind: "blocks" | "relates" | "duplicates"; direction?: "outgoing" | "incoming"; number: number; title: string };
                    return `${d.direction ? `${ct(`links.${relationOf({ kind: d.kind, direction: d.direction })}`)} ` : ""}#${d.number} ${d.title}`;
                  })()}</span>}
                  {(() => {
                    const d = worklogDetail(event);
                    if (!d) return null;
                    // Someone else's entry (a manager correcting it) names whose time it is.
                    const whose = event.created_by !== "0" && d.author_name && d.author_name !== event.created_by_name ? ` · ${d.author_name}` : "";
                    return <span data-worklog-event>{ct(`time.op.${d.op}`)} {hours(d.minutes)}h · {d.date}{whose}</span>;
                  })()}
                  {(event.action === "automation" || event.action === "automation_note") && typeof event.detail === "object" && event.detail && <span data-automation-event className="min-w-0 break-words">{(() => {
                    const d = event.detail as { rule_name: string; result?: "succeeded" | "failed" | "skipped"; text?: string };
                    return `${d.rule_name}${d.result ? ` · ${ct(`automation.result.${d.result}`)}` : ""}${d.text ? ` · “${d.text}”` : ""}`;
                  })()}</span>}
                  <time className="ml-auto">{formatDate(event.created_at, timezone)}</time>
                </li>)}
              </ol>}
            </section>}
          </>}
        </div>
        {editable && <div className="flex flex-wrap justify-end gap-2 border-t px-4 py-3 pb-[max(.75rem,env(safe-area-inset-bottom))]">
          {item && permissions.has("collaboration.delete") && <Button variant="outline" className="mr-auto min-h-11 text-destructive md:min-h-9" disabled={busy} onClick={() => setDeleting(true)}>{commonText("common.delete")}</Button>}
          {item && clone && permissions.has("collaboration.create") && <Button variant="outline" className="min-h-11 md:min-h-9" disabled={busy || dirty} onClick={() => clone(item)}><CopyPlus className="size-4" />{commonText("common.clone")}</Button>}
          <Button variant="outline" className="min-h-11 md:min-h-9" disabled={busy} onClick={onClose}>{commonText("common.cancel")}</Button>
          {missing && <p role="status" data-missing-field className="mr-auto self-center text-sm text-destructive">{ct("fieldRequired", { name: missing.name })}</p>}
          <Button className="min-h-11 md:min-h-9" disabled={busy || !draft.title.trim() || !!missing || (!!item && !dirty)} onClick={() => void save()}>{commonText("common.save")}</Button>
        </div>}
        {deleting && item && <DeleteConfirmDialog target={`#${item.number} ${item.title}`} onClose={() => setDeleting(false)} onConfirm={async () => { await collaborationApi.remove(workspace, item.id); onChanged(null); onClose(); }} />}
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}
