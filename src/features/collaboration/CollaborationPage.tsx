import { CalendarDays, Columns3, List, Plus, X } from "lucide-react";
import { Fragment, useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import { errorText } from "../../shared/api/api";
import { useQueryValue } from "../../shared/routing/url-state";
import { useWorkspaceTimezone } from "../../shared/timezone";
import { Button } from "../../shared/ui/button";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { collaborationApi } from "./api";
import { AssigneePicker } from "./AssigneePicker";
import { monthRange, today, weekRange } from "./dates";
import { BoardView } from "./BoardView";
import { CalendarView } from "./CalendarView";
import { OverviewView } from "./OverviewView";
import { WorkItemDrawer } from "./WorkItemDrawer";
import { workItemListConfig } from "./WorkItemList";
import type { ListConfig } from "../../shared/resources/types";
import { ct, DISPLAYS, listConditions, PRIORITIES, type Assignee, type Display, type Filters, type Kind, type Section, type ViewProps, type WorkItem } from "./types";

const selectClass = "min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm";
const toolbarSelect = "min-h-11 min-w-0 max-w-full rounded-md border bg-background px-2 text-base sm:min-h-8 sm:w-44 sm:text-sm";
const displayIcon = { list: List, board: Columns3, calendar: CalendarDays } as const;
const newLabel: Record<Kind, string> = { goal: "newGoal", task: "newTask", defect: "newDefect" };

/**
 * One menu entry each: the overview, and a page per type (goals, tasks,
 * defects). A type page is the shared resource list by default and can switch
 * to a board or calendar of the same items.
 */
export function CollaborationPage({ workspace, permissions, section, goTo, conversationHref, table }: {
  workspace: string;
  permissions: Set<string>;
  section: Section;
  /** Opens another section with these query values. */
  goTo: (section: Section, query: Record<string, string>) => void;
  conversationHref: (id: string) => string;
  /** Renders the shared resource table for the list display. */
  table: (config: ListConfig<WorkItem>, refreshKey: number) => ReactNode;
}) {
  const timezone = useWorkspaceTimezone();
  const [goal, setGoal] = useQueryValue("goal", "");
  const [assignee, setAssignee] = useQueryValue("assignee", "");
  const [priority, setPriority] = useQueryValue("priority", "");
  const [rangeKind, setRangeKind] = useQueryValue("range", "week");
  const [from, setFrom] = useQueryValue("from", "");
  const [to, setTo] = useQueryValue("to", "");
  const [opened, setOpened] = useQueryValue("item", "");
  const [displayValue, setDisplay] = useQueryValue("display", "");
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

  const kind: Kind | "" = section === "overview" ? "" : section;
  const display: Display = (DISPLAYS as readonly string[]).includes(displayValue) ? displayValue as Display : "list";
  const day = today(timezone);
  const range = rangeKind === "month" ? monthRange(day) : rangeKind === "custom" && from && to && from <= to ? { from, to } : weekRange(day);
  const filters: Filters = { goal, assignee, kind, priority, range: rangeKind === "month" || rangeKind === "custom" ? rangeKind : "week", from, to };
  const conditions = useMemo(() => ({ ...listConditions({ goal, assignee, kind, priority: "" }), ...(focus ? { focus } : {}) }), [goal, assignee, kind, focus]);
  const changed = useCallback(() => { setRefreshKey(key => key + 1); void loadOptions(); }, [loadOptions]);
  const open = useCallback((item: WorkItem) => setOpened(item.id), [setOpened]);
  /** From a key number: that type's page, in the overview's scope, narrowed to what the number counts. */
  const showList = ({ kind: target, ...values }: Record<string, string>) => {
    const query = Object.fromEntries(Object.entries({ goal, assignee, ...values }).filter(([, value]) => value));
    goTo(target === "defect" ? "defect" : "task", query);
  };
  const props: ViewProps = { workspace, permissions, filters, range, today: day, refreshKey, open, showList, changed };
  const creating = opened.startsWith("new:") ? (opened.slice(4) as Kind) : null;
  const canCreate = permissions.has("collaboration.create");
  const focusLabel: Record<string, string> = { total: ct("stat.total"), in_progress: ct("stat.inProgress"), done: ct("status.done"), blocked: ct("stat.blocked"), overdue: ct("stat.overdue"), due_this_week: ct("stat.dueThisWeek") };

  const goalSelect = (className: string) => <select aria-label={ct("filter.goal")} className={className} value={goal} onChange={event => setGoal(event.target.value)}>
    <option value="">{ct("filter.goal")}: {ct("filter.all")}</option>
    {goals.map(g => <option key={g.id} value={g.id}>#{g.number} {g.title}</option>)}
  </select>;
  const assigneeSelect = <AssigneePicker id="collaboration-assignee" label={ct("assignee")} includeAll value={assignee} options={assignees} onChange={setAssignee} />;
  const rangeSelect = <>
    <select aria-label={ct("filter.range")} className={selectClass} value={filters.range} onChange={event => setRangeKind(event.target.value)}>
      {(["week", "month", "custom"] as const).map(r => <option key={r} value={r}>{ct(`range.${r}`)}</option>)}
    </select>
    {filters.range === "custom" && <div className="col-span-2 flex min-w-0 gap-2 sm:col-span-1">
      <input type="date" aria-label={ct("range.from")} className={selectClass} value={from} max={to || undefined} onChange={event => setFrom(event.target.value)} />
      <input type="date" aria-label={ct("range.to")} className={selectClass} value={to} min={from || undefined} onChange={event => setTo(event.target.value)} />
    </div>}
  </>;
  const displaySwitch = <div role="group" aria-label={ct("display")} className="inline-flex shrink-0 rounded-md border p-0.5">
    {DISPLAYS.map(entry => {
      const Icon = displayIcon[entry];
      return <Button key={entry} type="button" size="sm" variant={display === entry ? "secondary" : "ghost"} aria-pressed={display === entry}
        onClick={() => setDisplay(entry === "list" ? "" : entry)}><Icon className="size-4" />{ct(`view.${entry}`)}</Button>;
    })}
  </div>;
  const createButton = kind && canCreate && <Button type="button" size="sm" className="min-h-11 sm:min-h-8" onClick={() => setOpened(`new:${kind}`)}><Plus className="size-4" />{ct(newLabel[kind])}</Button>;
  const focusChip = focus && <div><button type="button" data-focus={focus} aria-label={`${focusLabel[focus] ?? focus} · ${ct("focus.clear")}`} onClick={() => setFocus("")} className="inline-flex min-h-11 items-center gap-1.5 rounded-full border bg-accent px-3 text-sm sm:min-h-8">{focusLabel[focus] ?? focus}<X className="size-3.5" /></button></div>;
  const drawer = opened && (creating || !opened.startsWith("new:")) && <WorkItemDrawer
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
  />;
  const alert = error && <InlineAlert action={<RetryButton onClick={() => void loadOptions()} />}>{error}</InlineAlert>;
  const listConfig = useMemo<ListConfig<WorkItem>>(() => ({
    ...workItemListConfig(conditions, open),
    toolbar: { content: { render: () => <div className="flex min-w-0 max-w-full flex-wrap items-center gap-2">
      {displaySwitch}
      {kind !== "goal" && goalSelect(toolbarSelect)}
      <div className="min-w-0 sm:w-44">{assigneeSelect}</div>
      {createButton}
    </div> } },
  // The toolbar reads the latest filters and goals through this render.
  }), [conditions, open, goals, assignees, display, canCreate, kind]); // eslint-disable-line react-hooks/exhaustive-deps

  if (section === "overview") return <div className="flex min-w-0 flex-col gap-3 pb-4">
    <section aria-label={ct("filters")} className="grid min-w-0 grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-4">
      {goalSelect(selectClass)}
      {assigneeSelect}
      {rangeSelect}
    </section>
    {alert}
    <OverviewView {...props} />
    {drawer}
  </div>;

  // The list fills the page like every other resource list: this element is
  // the shell's stretched row, and the table inside it grows into it.
  if (display === "list") return <div className="flex min-h-min min-w-0 flex-col gap-2">
    {alert}
    {focusChip}
    <Fragment key={JSON.stringify(conditions)}>{table(listConfig, refreshKey)}</Fragment>
    {drawer}
  </div>;

  return <div className="flex min-w-0 flex-col gap-3 pb-4">
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      {displaySwitch}
      <div className="ml-auto">{createButton}</div>
    </div>
    <section aria-label={ct("filters")} className="grid min-w-0 grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-4">
      {kind !== "goal" && goalSelect(selectClass)}
      {assigneeSelect}
      <select aria-label={ct("priority")} className={selectClass} value={priority} onChange={event => setPriority(event.target.value)}>
        <option value="">{ct("priority")}: {ct("filter.all")}</option>
        {PRIORITIES.map(p => <option key={p} value={p}>{ct(`priority.${p}`)}</option>)}
      </select>
    </section>
    {alert}
    {display === "board" ? <BoardView {...props} /> : <CalendarView {...props} />}
    {drawer}
  </div>;
}
