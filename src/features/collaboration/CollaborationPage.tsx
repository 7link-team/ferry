import { Plus, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import { errorText } from "../../shared/api/api";
import { useQueryValue } from "../../shared/routing/url-state";
import { useWorkspaceTimezone } from "../../shared/timezone";
import { Button } from "../../shared/ui/button";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { cn } from "cn";
import { collaborationApi } from "./api";
import { AssigneePicker } from "./AssigneePicker";
import { monthRange, today, weekRange } from "./dates";
import { BoardView } from "./BoardView";
import { CalendarView } from "./CalendarView";
import { OverviewView } from "./OverviewView";
import { WorkItemDrawer } from "./WorkItemDrawer";
import { workItemListConfig } from "./WorkItemList";
import type { ListConfig } from "../../shared/resources/types";
import { ct, KINDS, listConditions, PRIORITIES, VIEWS, type Assignee, type Filters, type Kind, type View, type ViewProps, type WorkItem } from "./types";

const selectClass = "min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm";

export function CollaborationPage({ workspace, permissions, view, viewHref, goTo, conversationHref, table }: {
  workspace: string;
  permissions: Set<string>;
  view: View;
  viewHref: (view: View, query?: Record<string, string>) => string;
  goTo: (view: View, query: Record<string, string>) => void;
  conversationHref: (id: string) => string;
  /** Renders the shared resource table for the list view. */
  table: (config: ListConfig<WorkItem>, refreshKey: number) => ReactNode;
}) {
  const timezone = useWorkspaceTimezone();
  const [goal, setGoal] = useQueryValue("goal", "");
  const [assignee, setAssignee] = useQueryValue("assignee", "");
  const [kind, setKind] = useQueryValue("kind", "");
  const [priority, setPriority] = useQueryValue("priority", "");
  const [rangeKind, setRangeKind] = useQueryValue("range", "week");
  const [from, setFrom] = useQueryValue("from", "");
  const [to, setTo] = useQueryValue("to", "");
  const [opened, setOpened] = useQueryValue("item", "");
  /** A key number from the overview (blocked/overdue/due this week) narrowing the list. */
  const [focus, setFocus] = useQueryValue("focus", "");
  const [goals, setGoals] = useState<WorkItem[]>([]);
  const [assignees, setAssignees] = useState<Assignee[]>([]);
  const [error, setError] = useState("");
  const [refreshKey, setRefreshKey] = useState(0);

  const loadOptions = useCallback(async () => {
    try {
      const [goalList, people] = await Promise.all([
        collaborationApi.list(workspace, { kind: "goal", page_size: "200", sort: "number" }),
        collaborationApi.assignees(workspace),
      ]);
      setGoals(goalList.items); setAssignees(people.items); setError("");
    } catch (failure) { setError(errorText(failure)); }
  }, [workspace]);
  useEffect(() => { void loadOptions(); }, [loadOptions]);

  const day = today(timezone);
  const range = rangeKind === "month" ? monthRange(day) : rangeKind === "custom" && from && to && from <= to ? { from, to } : weekRange(day);
  const filters: Filters = { goal, assignee, kind, priority, range: rangeKind === "month" || rangeKind === "custom" ? rangeKind : "week", from, to };
  const conditions = useMemo(() => ({ ...listConditions({ goal, assignee, kind, priority }), ...(focus ? { focus } : {}) }), [goal, assignee, kind, priority, focus]);
  const changed = useCallback(() => { setRefreshKey(key => key + 1); void loadOptions(); }, [loadOptions]);
  const open = useCallback((item: WorkItem) => setOpened(item.id), [setOpened]);
  /** From a key number: the overview's own scope (goal, assignee) plus what the number counts. */
  const showList = (values: Record<string, string>) => {
    const query = Object.fromEntries(Object.entries({ goal, assignee, ...values }).filter(([, value]) => value));
    goTo("list", query);
  };
  /** Filters are shared by the four views, so switching keeps them. */
  const shared = Object.fromEntries(Object.entries({ goal, assignee, kind, priority, range: rangeKind === "week" ? "" : rangeKind, from, to }).filter(([, value]) => value));
  const props: ViewProps = { workspace, permissions, filters, range, today: day, refreshKey, open, showList, changed };
  const creating = opened.startsWith("new:") ? (opened.slice(4) as Kind) : null;
  const canCreate = permissions.has("collaboration.create");
  const listConfig = useMemo(() => workItemListConfig(conditions, open), [conditions, open]);
  const focusLabel: Record<string, string> = { total: ct("stat.total"), in_progress: ct("stat.inProgress"), done: ct("status.done"), blocked: ct("stat.blocked"), overdue: ct("stat.overdue"), due_this_week: ct("stat.dueThisWeek") };
  const body: ReactNode = view === "overview" ? <OverviewView {...props} /> : view === "board" ? <BoardView {...props} /> : view === "calendar" ? <CalendarView {...props} /> : <div key={JSON.stringify(conditions)} className="flex min-h-min min-w-0 flex-col gap-2">
    {focus && <div><button type="button" data-focus={focus} aria-label={`${focusLabel[focus] ?? focus} · ${ct("focus.clear")}`} onClick={() => setFocus("")} className="inline-flex min-h-11 items-center gap-1.5 rounded-full border bg-accent px-3 text-sm sm:min-h-8">{focusLabel[focus] ?? focus}<X className="size-3.5" /></button></div>}
    {table(listConfig, refreshKey)}
  </div>;

  return <div className="flex min-w-0 flex-col gap-3 pb-4">
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      <nav aria-label={ct("views")} className="flex min-w-0 max-w-full overflow-x-auto rounded-md border p-0.5">
        {VIEWS.map(entry => <a key={entry} href={viewHref(entry, shared)} aria-current={entry === view ? "page" : undefined} className={cn("inline-flex min-h-11 items-center rounded px-3 text-sm whitespace-nowrap sm:min-h-8", entry === view ? "bg-primary font-medium text-primary-foreground" : "text-muted-foreground hover:bg-accent hover:text-accent-foreground")}>{ct(`view.${entry}`)}</a>)}
      </nav>
      {canCreate && <div className="ml-auto flex gap-2">
        <Button variant="outline" className="min-h-11 sm:min-h-9" onClick={() => setOpened("new:goal")}><Plus className="size-4" />{ct("newGoal")}</Button>
        <Button className="min-h-11 sm:min-h-9" onClick={() => setOpened("new:task")}><Plus className="size-4" />{ct("newTask")}</Button>
      </div>}
    </div>
    <section aria-label={ct("filters")} className="grid min-w-0 grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-6">
      <select aria-label={ct("filter.goal")} className={selectClass} value={goal} onChange={event => setGoal(event.target.value)}>
        <option value="">{ct("filter.goal")}: {ct("filter.all")}</option>
        {goals.map(g => <option key={g.id} value={g.id}>#{g.number} {g.title}</option>)}
      </select>
      <AssigneePicker id="collaboration-assignee" label={ct("assignee")} includeAll value={assignee} options={assignees} onChange={setAssignee} />
      {/* The overview counts every type and priority, so those two filters belong to the other views. */}
      {view !== "overview" && <>
        <select aria-label={ct("kind")} className={selectClass} value={kind} onChange={event => setKind(event.target.value)}>
          <option value="">{ct("kind")}: {ct("filter.all")}</option>
          {KINDS.map(k => <option key={k} value={k}>{ct(`kind.${k}`)}</option>)}
        </select>
        <select aria-label={ct("priority")} className={selectClass} value={priority} onChange={event => setPriority(event.target.value)}>
          <option value="">{ct("priority")}: {ct("filter.all")}</option>
          {PRIORITIES.map(p => <option key={p} value={p}>{ct(`priority.${p}`)}</option>)}
        </select>
      </>}
      <select aria-label={ct("filter.range")} className={selectClass} value={filters.range} onChange={event => setRangeKind(event.target.value)}>
        {(["week", "month", "custom"] as const).map(r => <option key={r} value={r}>{ct(`range.${r}`)}</option>)}
      </select>
      {filters.range === "custom" && <div className="col-span-2 flex min-w-0 gap-2 sm:col-span-1 lg:col-span-1">
        <input type="date" aria-label={ct("range.from")} className={selectClass} value={from} max={to || undefined} onChange={event => setFrom(event.target.value)} />
        <input type="date" aria-label={ct("range.to")} className={selectClass} value={to} min={from || undefined} onChange={event => setTo(event.target.value)} />
      </div>}
    </section>
    {error && <InlineAlert action={<RetryButton onClick={() => void loadOptions()} />}>{error}</InlineAlert>}
    {body}
    {(opened && (creating || !opened.startsWith("new:"))) && <WorkItemDrawer
      key={opened}
      workspace={workspace}
      id={creating ? null : opened}
      {...(creating ? { create: { kind: creating, ...(goal && creating !== "goal" ? { parent_id: goal } : {}) } } : {})}
      permissions={permissions}
      goals={goals}
      assignees={assignees}
      conversationHref={conversationHref}
      onClose={() => setOpened("")}
      onChanged={changed}
    />}
  </div>;
}
