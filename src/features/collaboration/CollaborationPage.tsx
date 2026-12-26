import { ChevronDown, FileUp, Plus, X } from "lucide-react";
import { Fragment, useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import { errorText } from "../../shared/api/api";
import { useQueryValue } from "../../shared/routing/url-state";
import { useWorkspaceTimezone } from "../../shared/timezone";
import { Button } from "../../shared/ui/button";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "../../shared/ui/dropdown-menu";
import { KnowledgeView } from "./KnowledgeView";
import { AutomationView } from "./AutomationView";
import { TestingView } from "./TestingView";
import { FilesPage } from "../files/FilesPage";
import { ImportDialog } from "./ImportDialog";
import { IterationsView } from "./IterationsView";
import { iterationListConfig, nextIteration } from "./IterationList";
import { milestoneListConfig } from "./MilestoneList";
import { PlanDialog, planCopy, type PlanKind, type PlanValue } from "./PlanDialog";
import { RoadmapView } from "./RoadmapView";
import { SchemesView } from "./SchemesView";
import { KindIcon } from "./StatusBadge";
import { collaborationApi, listAllWorkItems } from "./api";
import { AssigneePicker } from "./AssigneePicker";
import { monthRange, today, weekRange } from "./dates";
import { BoardView } from "./BoardView";
import { CalendarView } from "./CalendarView";
import { OverviewView } from "./OverviewView";
import { ReportsView } from "./ReportsView";
import { WorkItemDrawer } from "./WorkItemDrawer";
import { firstChildKind, workItemListConfig } from "./WorkItemList";
import { SavedViews } from "./SavedViews";
import { extraConditions, readViewFilters, resolveAssignee, sectionFor, viewQuery, writeViewFilters, type ViewFilters } from "./saved-views";
import { inPlaceActions } from "../../shared/resources/standard-actions";
import type { ListConfig } from "../../shared/resources/types";
import { ct, KINDS, listConditions, PRIORITIES, type Assignee, type Filters, type Kind, type Iteration, type Milestone, type Scheme, type Section, type ViewProps, type WorkItem } from "./types";

const selectClass = "min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm";
const toolbarSelect = "min-h-11 min-w-0 max-w-full rounded-md border bg-background px-2 text-base sm:min-h-8 sm:w-44 sm:text-sm";
const newLabel: Record<Kind, string> = { goal: "newGoal", requirement: "newRequirement", task: "newTask", defect: "newDefect" };

/**
 * The overview, board and calendar show every type at a glance, with quick
 * actions (open, move, assign). Goals, requirements, tasks and defects each
 * have their own page: the shared resource list, sized like any other list.
 */
export function CollaborationPage({ workspace, permissions, section, me, goTo, conversationHref, reviewHref, openReview, sectionHref, table }: {
  workspace: string;
  permissions: Set<string>;
  section: Section;
  /** Opens another section with these query values. */
  goTo: (section: Section, query: Record<string, string>) => void;
  conversationHref: (id: string) => string;
  reviewHref: (id: string) => string;
  openReview: (id: string) => void;
  /** The signed-in user's id. */
  me?: string | undefined;
  /** A link to a section with these query values. */
  sectionHref: (section: Section, query: Record<string, string>) => string;
  /** Renders the shared resource table for a type's list. */
  table: <T,>(config: ListConfig<T>, refreshKey: number) => ReactNode;
}) {
  const timezone = useWorkspaceTimezone();
  const [goal, setGoal] = useQueryValue("goal", "");
  const [assignee, setAssignee] = useQueryValue("assignee", "");
  const [kindFilter, setKindFilter] = useQueryValue("kind", "");
  const [priority, setPriority] = useQueryValue("priority", "");
  const [rangeKind, setRangeKind] = useQueryValue("range", "week");
  const [from, setFrom] = useQueryValue("from", "");
  const [to, setTo] = useQueryValue("to", "");
  const [opened, setOpened] = useQueryValue("item", "");
  /** A key number from the overview (blocked/overdue/due this week) narrowing the list. */
  const [focus, setFocus] = useQueryValue("focus", "");
  const [docId, setDocId] = useQueryValue("doc", "");
  const [iterationId, setIterationId] = useQueryValue("iteration", "");
  /** The saved view the list's filters came from. */
  const [saved] = useQueryValue("saved", "");
  const viewFilters = readViewFilters();
  const viewFiltersKey = JSON.stringify(viewFilters);
  // A list opened without any filter starts from the member's default view.
  const [unfiltered] = useState(() => !saved && !Object.keys(viewFilters).length && ![...new URLSearchParams(location.search).keys()].some(key => key.startsWith("list.") || key === "focus"));
  const [viewKey, setViewKey] = useState(0);
  const assigneeValue = resolveAssignee(assignee, me);
  const [milestones, setMilestones] = useState<Milestone[]>([]);
  const [iterations, setIterations] = useState<Iteration[]>([]);
  const [planning, setPlanning] = useState<{ kind: PlanKind; value: PlanValue } | null>(null);
  const [importing, setImporting] = useState(false);
  const [parents, setParents] = useState<WorkItem[]>([]);
  const [assignees, setAssignees] = useState<Assignee[]>([]);
  const [schemes, setSchemes] = useState<Scheme[]>([]);
  const [error, setError] = useState("");
  const [refreshKey, setRefreshKey] = useState(0);

  const loadOptions = useCallback(async () => {
    try {
      const [goals, requirements, people, plannedMilestones, plannedIterations, kindSchemes] = await Promise.all([
        listAllWorkItems(workspace, { kind: "goal", sort: "number" }),
        listAllWorkItems(workspace, { kind: "requirement", sort: "number" }),
        collaborationApi.assignees(workspace),
        collaborationApi.milestones(workspace),
        collaborationApi.iterations(workspace),
        collaborationApi.schemes(workspace),
      ]);
      setParents([...goals, ...requirements]); setAssignees(people.items);
      setMilestones(plannedMilestones.items); setIterations(plannedIterations.items); setSchemes(kindSchemes.items); setError("");
    } catch (failure) { setError(errorText(failure)); }
  }, [workspace]);
  useEffect(() => { void loadOptions(); }, [loadOptions]);

  const typed = (KINDS as readonly string[]).includes(section);
  const kind: Kind | "" = typed ? section as Kind : (KINDS as readonly string[]).includes(kindFilter) ? kindFilter as Kind : "";
  const goals = useMemo(() => parents.filter(p => p.kind === "goal"), [parents]);
  const day = today(timezone);
  const range = rangeKind === "month" ? monthRange(day) : rangeKind === "custom" && from && to && from <= to ? { from, to } : weekRange(day);
  const filters: Filters = { goal, assignee: assigneeValue, kind, priority, range: rangeKind === "month" || rangeKind === "custom" ? rangeKind : "week", from, to };
  const conditions = useMemo(() => ({ ...listConditions({ goal, assignee: assigneeValue, kind, priority: "" }), ...(typed ? extraConditions(JSON.parse(viewFiltersKey) as ViewFilters) : {}), ...(focus ? { focus } : {}) }), [goal, assigneeValue, kind, focus, typed, viewFiltersKey]);
  /** Applies a view's (or the plain-language box's) filters; a view of another type opens that type's list. */
  const applyView = useCallback((next: ViewFilters, view: string) => {
    const target = typed ? sectionFor(next, section as Kind) : section;
    if (target !== section) { goTo(target, viewQuery(next, view)); return; }
    writeViewFilters(next, view); setViewKey(key => key + 1);
  }, [typed, section, goTo]);
  const changed = useCallback(() => { setRefreshKey(key => key + 1); void loadOptions(); }, [loadOptions]);
  const open = useCallback((item: WorkItem) => setOpened(item.id), [setOpened]);
  /** From a key number: that type's list, in the overview's scope, narrowed to what the number counts. */
  const showList = ({ kind: target, ...values }: Record<string, string>) => {
    const query = Object.fromEntries(Object.entries({ goal, assignee, ...values }).filter(([, value]) => value));
    goTo(target === "defect" ? "defect" : "task", query);
  };
  const canCreate = permissions.has("collaboration.create");
  // `new:{kind}` or `new:{kind}:{due date}` opens the drawer for a new item.
  // `@{parent}` starts a sub-item from its parent's drawer; `~{item}` clones an item.
  const [, newKind, newDue, newParent, newFrom] = /^new:([a-z]+)(?::(\d{4}-\d{2}-\d{2}))?(?:@(\d+))?(?:~(\d+))?$/.exec(opened) ?? [];
  const creating = newKind && (KINDS as readonly string[]).includes(newKind) ? newKind as Kind : null;
  const cloneItem = (item: WorkItem) => setOpened(`new:${item.kind}~${item.id}`);
  const create = canCreate ? (type: Kind, due?: string) => setOpened(`new:${type}${due ? `:${due}` : ""}`) : undefined;
  const props: ViewProps = { workspace, permissions, filters, range, today: day, refreshKey, open, showList, changed, create, me, conversationHref };
  const docHref = useCallback((id: string) => sectionHref("knowledge", { doc: id }), [sectionHref]);
  const itemHref = useCallback((id: string) => sectionHref("task", { item: id }), [sectionHref]);
  const focusLabel: Record<string, string> = { total: ct("stat.total"), in_progress: ct("stat.inProgress"), done: ct("status.done"), blocked: ct("stat.blocked"), overdue: ct("stat.overdue"), due_this_week: ct("stat.dueThisWeek") };

  const goalSelect = (className: string) => <select aria-label={ct("filter.goal")} className={className} value={goal} onChange={event => setGoal(event.target.value)}>
    <option value="">{ct("filter.goal")}: {ct("filter.all")}</option>
    {goals.map(g => <option key={g.id} value={g.id}>#{g.number} {g.title}</option>)}
  </select>;
  const assigneeSelect = <AssigneePicker id="collaboration-assignee" label={ct("assignee")} includeAll value={assigneeValue} options={assignees} onChange={setAssignee} />;
  const createButton = (type: Kind) => canCreate && <Button type="button" size="sm" className="min-h-11 sm:min-h-8" onClick={() => setOpened(`new:${type}`)}><Plus className="size-4" />{ct(newLabel[type])}</Button>;
  const drawer = opened && (creating || !opened.startsWith("new:")) && <WorkItemDrawer
    key={opened}
    workspace={workspace}
    id={creating ? null : opened}
    {...(creating ? { create: { kind: creating, ...(newParent ? { parent_id: newParent } : goal && creating !== "goal" ? { parent_id: goal } : {}), ...(newDue ? { due_date: newDue } : {}), ...(newFrom ? { copy_of: newFrom } : {}) } } : {})}
    docHref={docHref}
    permissions={permissions}
    parents={parents}
    milestones={milestones}
    iterations={iterations}
    assignees={assignees}
    schemes={schemes}
    conversationHref={conversationHref}
    reviewHref={reviewHref}
    onClose={() => setOpened("")}
    onChanged={changed}
    openItem={setOpened}
    clone={cloneItem}
    createChild={(kind, parent) => setOpened(`new:${kind}@${parent}`)}
    me={me}
  />;
  const alert = error && <InlineAlert action={<RetryButton onClick={() => void loadOptions()} />}>{error}</InlineAlert>;
  const listConfig = useMemo<ListConfig<WorkItem>>(() => ({
    ...workItemListConfig(conditions, open, canCreate ? row => setOpened(`new:${firstChildKind(row.kind)}@${row.id}`) : undefined,
      inPlaceActions<WorkItem>("collaboration", { view: open, edit: open, clone: cloneItem, remove: async row => { await collaborationApi.remove(workspace, row.id); changed(); } })),
    toolbar: { content: { render: () => <div className="flex min-w-0 max-w-full flex-wrap items-center gap-2">
      {kind !== "goal" && goalSelect(toolbarSelect)}
      <div className="min-w-0 sm:w-44">{assigneeSelect}</div>
      {kind && createButton(kind)}
      {canCreate && <Button type="button" size="sm" variant="outline" data-import-open className="min-h-11 sm:min-h-8" onClick={() => setImporting(true)}><FileUp className="size-4" />{ct("import.action")}</Button>}
    </div> } },
  // The toolbar reads the latest filters and options through this render.
  }), [conditions, open, goals, assignees, canCreate, kind]); // eslint-disable-line react-hooks/exhaustive-deps

  const plan = (kind: PlanKind, value: PlanValue) => setPlanning({ kind, value });
  const planActions = <T extends Iteration | Milestone>(kind: PlanKind, view: (row: T) => void) => inPlaceActions<T>("collaboration", {
    view, edit: row => plan(kind, row), clone: row => plan(kind, planCopy(row)),
    remove: async row => { await collaborationApi.removePlan(workspace, kind, row.id); changed(); },
  });
  const planDialog = planning && <PlanDialog workspace={workspace} kind={planning.kind} value={planning.value} milestones={milestones} permissions={permissions} onClose={() => setPlanning(null)} onSaved={changed} />;
  if (section === "roadmap") return <>
    {alert}
    <RoadmapView workspace={workspace} permissions={permissions} refreshKey={refreshKey} plan={plan} openIteration={id => goTo("iterations", { iteration: id })} />
    {planDialog}
  </>;
  // Iterations are a list like milestones; a row opens that iteration's board.
  if (section === "iterations" && !iterationId) return <div className="flex min-h-min min-w-0 flex-col gap-2">
    {alert}
    {table({ ...iterationListConfig(milestones, row => setIterationId(row.id), planActions<Iteration>("iterations", row => setIterationId(row.id))), toolbar: { content: { render: () => canCreate && <Button type="button" size="sm" className="min-h-11 sm:min-h-8" onClick={() => plan("iterations", nextIteration(iterations, milestones, day))}><Plus className="size-4" />{ct("plan.newIteration")}</Button> } } }, refreshKey)}
    {planDialog}
  </div>;
  if (section === "iterations") return <>
    {alert}
    <IterationsView {...props} iterations={iterations} milestones={milestones} selected={iterationId} select={setIterationId} back={() => setIterationId("")} plan={plan} />
    {drawer}{planDialog}
  </>;
  if (section === "milestones") return <div className="flex min-h-min min-w-0 flex-col gap-2">
    {alert}
    {table({ ...milestoneListConfig(row => plan("milestones", row), planActions<Milestone>("milestones", row => plan("milestones", row))), toolbar: { content: { render: () => canCreate && <Button type="button" size="sm" className="min-h-11 sm:min-h-8" onClick={() => plan("milestones", {})}><Plus className="size-4" />{ct("plan.newMilestone")}</Button> } } }, refreshKey)}
    {planDialog}
  </div>;
  if (section === "customize") return <SchemesView workspace={workspace} />;
  if (section === "files") return <div className="mb-3 flex min-h-96 min-w-0 flex-col overflow-hidden rounded-md border bg-background"><FilesPage workspace={workspace} permissions={permissions} /></div>;
  if (section === "reports") return <>
    {alert}
    <ReportsView workspace={workspace} permissions={permissions} today={day} iterations={iterations} assignees={assignees} conversationHref={conversationHref} openItem={setOpened} />
    {drawer}
  </>;
  if (section === "automation") return <>{alert}<AutomationView workspace={workspace} permissions={permissions} assignees={assignees} iterations={iterations} milestones={milestones} itemHref={itemHref} /></>;
  if (section === "testing") return <>{alert}<TestingView workspace={workspace} permissions={permissions} iterations={iterations} milestones={milestones} openItem={setOpened} />{drawer}</>;
  if (section === "knowledge") return <KnowledgeView workspace={workspace} permissions={permissions} selected={docId} select={setDocId} docHref={docHref} itemHref={itemHref} openReview={openReview} people={assignees} />;

  // A type's list fills the page like every other resource list: this element
  // is the shell's stretched row, and the table inside it grows into it.
  if (typed) return <div className="flex min-h-min min-w-0 flex-col gap-2">
    {alert}
    <SavedViews workspace={workspace} permissions={permissions} filters={viewFilters} saved={saved} names={{ assignees, iterations, milestones, goals }} apply={applyView} applyDefault={unfiltered && (next => sectionFor(next, section as Kind) === section)} />
    {focus && <div><button type="button" data-focus={focus} aria-label={`${focusLabel[focus] ?? focus} · ${ct("focus.clear")}`} onClick={() => setFocus("")} className="inline-flex min-h-11 items-center gap-1.5 rounded-full border bg-accent px-3 text-sm sm:min-h-8">{focusLabel[focus] ?? focus}<X className="size-3.5" /></button></div>}
    <Fragment key={`${JSON.stringify(conditions)}:${viewKey}`}>{table(listConfig, refreshKey)}</Fragment>
    {drawer}
    {importing && <ImportDialog workspace={workspace} people={assignees} onClose={() => setImporting(false)} onImported={changed} />}
  </div>;

  return <div className="flex min-w-0 flex-col gap-3 pb-4">
    <section aria-label={ct("filters")} className="grid min-w-0 grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-5">
      {goalSelect(selectClass)}
      {assigneeSelect}
      {section === "overview" ? <>
        <select aria-label={ct("filter.range")} className={selectClass} value={filters.range} onChange={event => setRangeKind(event.target.value)}>
          {(["week", "month", "custom"] as const).map(r => <option key={r} value={r}>{ct(`range.${r}`)}</option>)}
        </select>
        {filters.range === "custom" && <div className="col-span-2 flex min-w-0 gap-2 sm:col-span-1">
          <input type="date" aria-label={ct("range.from")} className={selectClass} value={from} max={to || undefined} onChange={event => setFrom(event.target.value)} />
          <input type="date" aria-label={ct("range.to")} className={selectClass} value={to} min={from || undefined} onChange={event => setTo(event.target.value)} />
        </div>}
        {filters.range === "custom" && !(from && to && from <= to) && <p role="status" data-range-invalid className="col-span-2 self-center text-sm text-amber-700 sm:col-span-3 lg:col-span-5 dark:text-amber-400">{ct("range.invalid")}</p>}
      </> : <>
        <select aria-label={ct("kind")} className={selectClass} value={kind} onChange={event => setKindFilter(event.target.value)}>
          <option value="">{ct("kind")}: {ct("filter.all")}</option>
          {KINDS.filter(k => k !== "goal" || section === "calendar").map(k => <option key={k} value={k}>{ct(`kind.${k}`)}</option>)}
        </select>
        <select aria-label={ct("priority")} className={selectClass} value={priority} onChange={event => setPriority(event.target.value)}>
          <option value="">{ct("priority")}: {ct("filter.all")}</option>
          {PRIORITIES.map(p => <option key={p} value={p}>{ct(`priority.${p}`)}</option>)}
        </select>
      </>}
      {create && <DropdownMenu>
        <DropdownMenuTrigger asChild><Button type="button" className="min-h-11 sm:min-h-9 lg:col-start-5 lg:justify-self-end"><Plus className="size-4" />{ct("quickCreate")}<ChevronDown className="size-3.5" /></Button></DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          {KINDS.map(type => <DropdownMenuItem key={type} className="min-h-11 sm:min-h-8" onSelect={() => create(type)}><KindIcon kind={type} className="size-4" />{ct(newLabel[type])}</DropdownMenuItem>)}
        </DropdownMenuContent>
      </DropdownMenu>}
    </section>
    {alert}
    {section === "overview" ? <OverviewView {...props} /> : section === "board" ? <BoardView {...props} /> : <CalendarView {...props} />}
    {drawer}
  </div>;
}
