import { Dialog } from "radix-ui";
import { CopyPlus, Pencil } from "lucide-react";
import { useCallback, useEffect, useMemo, useState, type FormEvent, type ReactNode } from "react";
import { errorText } from "../../../shared/api/api";
import { AutoForm } from "../../../shared/forms/auto-form/auto-form";
import { commonText } from "../../../shared/i18n/i18n";
import { copyName, inPlaceActions } from "../../../shared/resources/standard-actions";
import type { ListConfig, RowAction } from "../../../shared/resources/types";
import { useQueryValue } from "../../../shared/routing/url-state";
import { useWorkspaceTimezone } from "../../../shared/timezone";
import { Button } from "../../../shared/ui/button";
import { InlineAlert, RetryButton } from "../../../shared/ui/inline-alert";
import { Input } from "../../../shared/ui/input";
import { LoadingSkeleton } from "../../../shared/ui/loading-skeleton";
import { RowActions, type RowActionItem } from "../../../shared/ui/row-actions";
import { today } from "../dates";
import { ct } from "../types";
import { goalsApi, measures, periods, scopes, states, type DeliveryLink, type Goal, type KeyResult, type Observation, type Team, type TeamMember } from "./api";

const t = (key: string) => ct(`okr.${key}`);
const choice = "min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base xl:min-h-9 xl:text-sm";
const objectives = "/okr-objectives";
const teamsPath = "/okr-teams";
const resultPath = (id: string) => `/okr-key-results/${id}`;
const option = (value: string) => ({ value, label: t(value) });
type Api = ReturnType<typeof goalsApi>;
type Person = { id: string; name: string };
type Align = { id: string; label: string; version: number };
type Detail = { item: Goal; results: KeyResult[] };

function Select({ name, label, options, value, initial, onChange, required }: {
  name: string; label: string; options: { value: string; label: string }[];
  value?: string | undefined; initial?: string | undefined; onChange?: ((value: string) => void) | undefined; required?: boolean;
}) {
  return <label className="grid min-w-0 gap-1 text-sm font-medium">
    {label}
    <select name={name} className={choice} value={value} defaultValue={initial} onChange={onChange && (event => onChange(event.currentTarget.value))} required={required}>
      {options.map(entry => <option key={entry.value} value={entry.value}>{entry.label}</option>)}
    </select>
  </label>;
}

function Field({ name, label, value, limit, type = "text", required, min, max }: {
  name: string; label: string; value?: string | undefined; limit?: number; type?: string; required?: boolean; min?: string; max?: string;
}) {
  return <label className="grid min-w-0 gap-1 text-sm font-medium">
    {label}
    <Input name={name} type={type} className="min-h-11 xl:min-h-9" defaultValue={value} maxLength={limit} required={required} min={min} max={max} />
  </label>;
}

function Panel({ title, close, actions, children }: { title: string; close: () => void; actions?: ReactNode; children: ReactNode }) {
  return <Dialog.Root open onOpenChange={open => { if (!open) close(); }}>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-40 bg-black/40" />
      <Dialog.Content aria-describedby={undefined} className="fixed inset-0 z-50 flex min-w-0 flex-col bg-background shadow-xl md:left-auto md:w-[min(48rem,calc(100vw-2rem))] md:border-l">
        <div className="flex min-w-0 items-center gap-3 border-b px-4 py-3">
          <Dialog.Title className="min-w-0 flex-1 font-semibold [overflow-wrap:anywhere]">{title}</Dialog.Title>
          {actions}
          <Dialog.Close asChild><Button type="button" variant="ghost" className="min-h-11 xl:min-h-9">{commonText("common.close")}</Button></Dialog.Close>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto px-4 pt-4 pb-[max(1rem,env(safe-area-inset-bottom))]">{children}</div>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

function SubmitForm({ children, submit, label = commonText("common.save") }: {
  children: ReactNode; submit: (data: Record<string, string>) => Promise<unknown>; label?: string;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const run = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const data = Object.fromEntries(new FormData(event.currentTarget)) as Record<string, string>;
    setBusy(true);
    setError("");
    try { await submit(data); } catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };
  return <AutoForm columns={1} onSubmit={event => run(event)} className="space-y-3">
    {error && <InlineAlert>{error}</InlineAlert>}
    <fieldset disabled={busy} className="grid min-w-0 gap-3 sm:grid-cols-2">{children}</fieldset>
    <Button type="submit" className="min-h-11 xl:min-h-9" disabled={busy}>{label}</Button>
  </AutoForm>;
}

function GoalFields({ goal, from = goal, me, teams, people, manage, api, save }: {
  goal?: Goal | undefined; /** Starting values of a clone. */ from?: Goal | undefined; me: string; teams: Team[]; people: Person[]; manage: boolean; api: Api;
  save: (data: Record<string, string | number>) => Promise<unknown>;
}) {
  const timezone = useWorkspaceTimezone();
  const [scope, setScope] = useState<string>(!goal && from?.scope === "company" && !manage ? "personal" : from?.scope ?? "personal");
  const [visibility, setVisibility] = useState(from?.visibility ?? "scoped");
  const [parentGoal, setParentGoal] = useState("");
  const [align, setAlign] = useState<Align[]>([]);
  const [candidates, setCandidates] = useState<Goal[]>([]);
  const [error, setError] = useState("");
  const [parent, setParent] = useState(goal?.parent_kr_id ?? "0");
  const locked = goal?.state === "active";
  const showTeam = scope === "team" || (scope === "personal" && visibility === "team_shared");
  return <SubmitForm submit={async data => {
    const previous = goal?.parent_kr_id ?? "0";
    await save({
      title: data.title ?? "", description: data.description ?? "",
      ...(goal ? { version: goal.version } : {}),
      scope, visibility: scope === "personal" ? visibility : "scoped",
      owner_id: locked ? goal.owner_id : scope === "personal" && !manage ? me : data.owner_id ?? me,
      team_id: showTeam ? (data.team_id ?? goal?.team_id ?? "0") : "0",
      period_kind: locked ? goal.period_kind : data.period_kind ?? "quarter",
      anchor_date: locked ? goal.start_date : data.anchor_date ?? "",
      ...(parent !== previous ? { parent_kr_id: parent } : {}),
      ...(parent !== previous && align.find(entry => entry.id === parent) ? { parent_version: align.find(entry => entry.id === parent)!.version } : {}),
      ...(parent !== previous && previous !== "0" && goal?.parent_version ? { previous_parent_version: goal.parent_version } : {}),
    });
  }}>
    <Field name="title" label={ct("title")} value={goal ? goal.title : from && copyName(from.title, 180)} limit={200} required />
    <Field name="description" label={ct("description")} value={from?.description} limit={8000} />
    {!locked && <>
      <Select name="scope_display" label={t("scope")} value={scope} onChange={setScope} options={scopes.filter(value => value !== "company" || manage).map(option)} />
      {(scope !== "personal" || manage) && <Select name="owner_id" label={ct("owner")} options={people.map(person => ({ value: person.id, label: person.name }))} initial={from?.owner_id ?? me} required />}
      <Select name="period_kind" label={t("period")} options={periods.map(option)} initial={from?.period_kind ?? "quarter"} />
      <Field name="anchor_date" label={t("anchor")} type="date" value={from?.start_date ?? today(timezone)} required />
    </>}
    {scope === "personal" && <Select name="visibility_display" label={t("visibility")} value={visibility} onChange={setVisibility} options={["scoped", "team_shared"].map(option)} />}
    {showTeam && (!locked || scope === "personal") && <Select name="team_id" label={t("team")} options={[{ value: "", label: ct("none") }, ...teams.filter(team => team.state === "active").map(team => ({ value: team.id, label: team.name }))]} initial={from?.team_id === "0" ? "" : from?.team_id} required />}
    <div className="space-y-2 sm:col-span-2">
      <Button type="button" variant="outline" className="min-h-11 xl:min-h-9" onClick={() => void api.list<Goal>(objectives).then(setCandidates, failure => setError(errorText(failure)))}>{t("align")}</Button>
      {parent !== "0" && <Button type="button" variant="ghost" className="min-h-11 xl:min-h-9" onClick={() => setParent("0")}>{t("unalign")}</Button>}
      {error && <InlineAlert>{error}</InlineAlert>}
      {!!candidates.length && <Select name="parent_goal_display" label={t("parent")} value={parentGoal} onChange={value => {
        setParentGoal(value);
        setAlign([]);
        setParent(value ? parent : "0");
        if (value) void Promise.all([api.get<Goal>(`${objectives}/${value}`), api.list<KeyResult>(`${objectives}/${value}/key-results`, { state: "active" })])
          .then(([selected, rows]) => setAlign(rows.map(row => ({ id: row.id, label: row.title, version: selected.version }))), failure => setError(errorText(failure)));
      }} options={[{ value: "", label: ct("none") }, ...candidates.filter(item => item.id !== goal?.id && !["closed", "archived"].includes(item.state))
        .map(item => ({ value: item.id, label: item.title }))]} />}
      {!!align.length && <Select name="parent_result_display" label={t("keyResult")} value={parent} onChange={setParent}
        options={[{ value: "0", label: ct("none") }, ...align.map(row => ({ value: row.id, label: row.label }))]} />}
    </div>
  </SubmitForm>;
}

function goalConfig(open: (id: string) => void, actions: RowAction<Goal>[], teams: Team[], people: Person[]): ListConfig<Goal> {
  return {
    resource: "okr-objectives", queryPrefix: "objectives", rowKey: row => row.id, onRowClick: row => open(row.id),
    toolbar: { create: false, export: false, import: false },
    filters: [
      { key: "q", label: ct("title"), type: "text" },
      { key: "scope", label: t("scope"), type: "select", options: scopes.map(option) },
      { key: "period_kind", label: t("period"), type: "select", options: periods.map(option) },
      { key: "state", label: ct("status"), type: "select", options: states.map(option) },
      { key: "team_id", label: t("team"), type: "select", options: teams.map(team => ({ value: team.id, label: team.name })) },
      { key: "owner_id", label: ct("owner"), type: "select", options: people.map(person => ({ value: person.id, label: person.name })) },
    ],
    columns: [
      { key: "title", label: ct("title"), sortable: true, render: row => <span className="break-words font-medium">{row.title}</span> },
      { key: "scope", label: t("scope"), width: 140, render: row => t(row.scope) },
      { key: "state", label: ct("status"), width: 120, render: row => t(row.state) },
      { key: "start_date", label: t("period"), sortable: true, render: row => <span>{t(row.period_kind)} · {row.start_date} – {row.end_date}</span> },
    ],
    actions,
    empty: t("empty"),
  };
}

function AlignmentTree({ api, open, parent = "0" }: { api: Api; open: (id: string) => void; parent?: string }) {
  const [items, setItems] = useState<Goal[]>();
  const [error, setError] = useState("");
  const load = useCallback(() => {
    setError("");
    void api.list<Goal>(objectives, { parent_kr_id: parent }).then(setItems, failure => setError(errorText(failure)));
  }, [api, parent]);
  useEffect(load, [load]);
  if (error) return <InlineAlert action={<RetryButton onClick={load} />}>{error}</InlineAlert>;
  if (!items) return <LoadingSkeleton />;
  return items.length ? <ul className="space-y-2">{items.map(goal => <TreeGoal key={goal.id} goal={goal} api={api} open={open} />)}</ul>
    : <p className="text-sm text-muted-foreground">{t("empty")}</p>;
}

function TreeGoal({ goal, api, open }: { goal: Goal; api: Api; open: (id: string) => void }) {
  const [results, setResults] = useState<KeyResult[]>();
  const [expanded, setExpanded] = useState(false);
  const [branch, setBranch] = useState("");
  const [error, setError] = useState("");
  return <li className="rounded-md border p-2">
    <div className="flex flex-wrap items-center gap-2">
      <Button variant="outline" size="sm" className="min-h-11 xl:min-h-8" aria-expanded={expanded} aria-label={t("keyResults")} onClick={() => {
        setExpanded(!expanded);
        if (!expanded && !results) {
          setError("");
          void api.list<KeyResult>(`${objectives}/${goal.id}/key-results`).then(setResults, failure => setError(errorText(failure)));
        }
      }}>{expanded ? "−" : "+"}</Button>
      <Button variant="link" className="min-h-11 max-w-full whitespace-normal break-words px-1 text-left xl:min-h-8" onClick={() => open(goal.id)}>{goal.title}</Button>
      <span className="text-sm text-muted-foreground">{t(goal.scope)} · {t(goal.period_kind)}</span>
    </div>
    {expanded && <div className="space-y-2 border-l pl-2 sm:ml-3">
      {error ? <InlineAlert>{error}</InlineAlert> : !results ? <LoadingSkeleton /> : !results.length ? <p>{t("noResults")}</p> :
        results.map(row => <div key={row.id}>
          <Button variant="ghost" className="min-h-11 max-w-full whitespace-normal break-words xl:min-h-9" aria-expanded={branch === row.id} onClick={() => setBranch(branch === row.id ? "" : row.id)}>{row.title}</Button>
          {branch === row.id && <AlignmentTree api={api} open={open} parent={row.id} />}
        </div>)}
    </div>}
  </li>;
}

/** The app shell passes its list renderer in, so this feature does not import app code. */
export type RenderTable = (config: ListConfig<Goal>, refreshKey: number) => ReactNode;
export function GoalsPage({ workspace, permissions, me, renderTable }: { workspace: string; permissions: Set<string>; me: string; renderTable: RenderTable }) {
  const api = useMemo(() => goalsApi(workspace), [workspace]);
  const manage = permissions.has("okr.manage");
  const write = permissions.has("okr.write");
  const [id, setId] = useQueryValue("objective", "");
  const [mode, setMode] = useQueryValue("goals_view", "list");
  const [creating, setCreating] = useState(false);
  const [source, setSource] = useState<Goal>();
  const [editing, setEditing] = useState(false);
  const [teams, setTeams] = useState<Team[]>([]);
  const [people, setPeople] = useState<Person[]>([]);
  const [detail, setDetail] = useState<Detail>();
  const [selectedAction, setSelectedAction] = useState<{ detail: Detail; action: string }>();
  const [error, setError] = useState("");
  const [refresh, setRefresh] = useState(0);
  const refreshLists = useCallback(() => {
    void api.list<Team>(teamsPath).then(setTeams, failure => setError(errorText(failure)));
    if (permissions.has("collaboration.read")) {
      void api.get<{ items: { id: string; name: string; kind: string }[] }>("/work-items-assignees")
        .then(reply => setPeople(reply.items.filter(person => person.kind === "user")), () => setPeople([]));
    }
  }, [api, permissions]);
  useEffect(refreshLists, [refreshLists, refresh]);
  const load = useCallback(async (selected: string) => {
    const [item, results] = await Promise.all([api.get<Goal>(`${objectives}/${selected}`), api.list<KeyResult>(`${objectives}/${selected}/key-results`)]);
    return { item, results };
  }, [api]);
  useEffect(() => {
    setDetail(undefined);
    setError("");
    let live = true;
    if (id) void load(id).then(result => { if (live) setDetail(result); }, failure => { if (live) setError(errorText(failure)); });
    return () => { live = false; };
  }, [id, load, refresh]);
  const changed = () => setRefresh(value => value + 1);
  const close = () => { setCreating(false); setSource(undefined); setEditing(false); setId(""); };
  const view = (selected: string) => { setEditing(false); setId(selected); };
  const clone = (goal: Goal) => { setId(""); setSource(goal); setCreating(true); };
  // A goal is closed and archived, never deleted: results and history hang on it.
  const actions = inPlaceActions<Goal>("okr", { view: goal => view(goal.id), edit: goal => { setEditing(true); setId(goal.id); }, editable: goal => goal.can_edit && ["active", "draft"].includes(goal.state), clone })
    .map(action => action.permission ? { ...action, permission: "okr.write" } : action);
  const owners = people.some(person => person.id === me) ? people : [{ id: me, name: ct("me") }, ...people];
  const current = !creating && !error && detail?.item.id === id ? detail : undefined;
  const action = current && selectedAction?.detail === current ? selectedAction.action : editing ? "edit" : "";
  const editable = !!(current && write && current.item.can_edit && ["active", "draft"].includes(current.item.state));
  const toggleAction = (next: string) => {
    if (current) setSelectedAction({ detail: current, action: next === action ? "" : next });
  };
  const headerActions: RowActionItem[] = [];
  if (current && write) {
    if (editable) {
      headerActions.push({ key: "edit", label: commonText("common.edit"), icon: <Pencil />, pressed: action === "edit", onSelect: () => toggleAction("edit") });
    }
    headerActions.push({ key: "clone", label: commonText("common.clone"), icon: <CopyPlus />, onSelect: () => clone(current.item) });
  }
  return <div className="flex min-h-0 min-w-0 flex-1 flex-col gap-3">
    {!id && error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
    <div className="flex flex-wrap gap-2">
      {["list", "tree", ...(manage ? ["teams"] : [])].map(view => <Button key={view} className="min-h-11 xl:min-h-9" variant={mode === view ? "default" : "outline"} aria-pressed={mode === view} onClick={() => setMode(view)}>{t(view)}</Button>)}
      {write && mode !== "teams" && <Button className="min-h-11 xl:min-h-9" variant="outline" onClick={() => { setSource(undefined); setCreating(true); }}>{t("new")}</Button>}
    </div>
    {mode === "tree" ? <AlignmentTree key={refresh} api={api} open={setId} /> :
      mode === "teams" && manage ? <TeamsView api={api} teams={teams} people={owners} changed={changed} /> :
      renderTable(goalConfig(view, actions, teams, owners), refresh)}
    {(creating || id) && <Panel title={creating ? t("new") : current?.item.title ?? t("title")} close={close}
      actions={current && <RowActions items={headerActions} name={current.item.title} />}>
      {creating ? <GoalFields from={source} api={api} me={me} teams={teams} people={owners} manage={manage} save={async body => {
        const goal = await api.send<Goal>(objectives, "POST", body);
        setCreating(false);
        setId(goal.id);
        changed();
      }} /> : error ? <InlineAlert action={<RetryButton onClick={changed} />}>{error}</InlineAlert> :
        current ? <GoalDetail detail={current} api={api} me={me} teams={teams} people={owners} manage={manage}
          delivery={permissions.has("collaboration.read")} write={write} editable={editable} changed={changed} action={action} toggleAction={toggleAction} /> : <LoadingSkeleton />}
    </Panel>}
  </div>;
}

function GoalDetail({ detail, api, me, teams, people, manage, delivery, write, editable, changed, action, toggleAction }: {
  detail: Detail; api: Api; me: string; teams: Team[]; people: Person[];
  manage: boolean; delivery: boolean; write: boolean; editable: boolean; changed: () => void;
  action: string; toggleAction: (next: string) => void;
}) {
  const { item, results } = detail;
  const path = `${objectives}/${item.id}`;
  const canMeasure = write && item.state === "active" && (item.can_edit || (item.scope === "company" && item.owner_id === me));
  const actions = item.state === "draft" && editable ? ["active"] : item.state === "active" && editable ? ["closed"] :
    item.state === "closed" && manage ? ["archived"] : [];
  const active = results.filter(row => row.state === "active");
  return <div className="space-y-5">
    <div className="space-y-2">
      <p className="break-words text-sm text-muted-foreground">{t(item.scope)} · {t(item.period_kind)} · {item.start_date} – {item.end_date} · {item.timezone}</p>
      {item.description && <p className="whitespace-pre-wrap break-words">{item.description}</p>}
      {item.closure_note && <p className="whitespace-pre-wrap break-words text-sm">{item.closure_note}</p>}
      <div className="flex flex-wrap items-center gap-2">
        <span className="rounded-md bg-muted px-2 py-1 text-sm">{t(item.state)}</span>
        {actions.map(step => <Button key={step} variant="outline" className="min-h-11 xl:min-h-9" disabled={step === "active" && !active.length} onClick={() => toggleAction(step)}>{t(`to.${step}`)}</Button>)}
      </div>
    </div>
    {action === "edit" && editable && <GoalFields goal={item} api={api} me={me} teams={teams} people={people} manage={manage} save={async data => {
      await api.send(path, "PATCH", data);
      changed();
    }} />}
    {actions.includes(action) && <SubmitForm label={t(`to.${action}`)} submit={async data => {
      await api.send(`${path}/transitions`, "POST", { to: action, version: item.version, note: data.note ?? "" });
      changed();
    }}>
      {action !== "active" && <Field name="note" label={t("note")} limit={8000} required={action === "archived"} />}
      {action === "active" && <p className="text-sm">{t("activateHelp")}</p>}
    </SubmitForm>}
    <section className="space-y-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="font-semibold">{t("keyResults")}</h2>
        {editable && <Button variant="outline" className="min-h-11 xl:min-h-9" onClick={() => toggleAction("result")}>{t("newResult")}</Button>}
      </div>
      {!!active.length && <p className="text-sm text-muted-foreground">{t("attained")} {active.filter(row => row.progress?.attained).length}/{active.length} · {t("noData")} {active.filter(row => !row.progress).length}</p>}
      {action === "result" && <ResultFields submit={async data => { await api.send(`${path}/key-results`, "POST", { ...data, goal_version: item.version }); changed(); }} />}
      {results.length ? results.map(result => <ResultCard key={result.id} goal={item} result={result} api={api}
        editable={editable && result.state === "active"} canMeasure={canMeasure && result.state === "active"} delivery={delivery} changed={changed} />) :
        <p className="text-sm text-muted-foreground">{t("noResults")}</p>}
    </section>
  </div>;
}

function ResultFields({ result, submit }: { result?: KeyResult; submit: (data: Record<string, string>) => Promise<unknown> }) {
  return <SubmitForm submit={submit}>
    <Field name="title" label={ct("title")} value={result?.title} limit={200} required />
    <Select name="measure_kind" label={t("measure")} options={measures.map(option)} initial={result?.measure_kind} />
    <Field name="baseline_value" label={t("baseline")} value={result?.baseline_value ?? "0"} limit={20} required />
    <Field name="target_value" label={t("target")} value={result?.target_value ?? "1"} limit={20} required />
    <Field name="unit" label={t("unit")} value={result?.unit} limit={32} required />
    <Field name="definition" label={t("definition")} value={result?.definition} limit={8000} required />
    {result && <Select name="state" label={ct("status")} options={["active", "archived"].map(option)} initial={result.state} />}
  </SubmitForm>;
}

function ResultCard({ goal, result, api, editable, canMeasure, delivery, changed }: {
  goal: Goal; result: KeyResult; api: Api; editable: boolean; canMeasure: boolean; delivery: boolean; changed: () => void;
}) {
  const [show, setShow] = useState("");
  const [history, setHistory] = useState<Observation[]>();
  const [links, setLinks] = useState<DeliveryLink[]>();
  const [correction, setCorrection] = useState<Observation>();
  const [error, setError] = useState("");
  const [deliveryKind, setDeliveryKind] = useState("milestone");
  const [choices, setChoices] = useState<Person[]>([]);
  const [clientId, setClientId] = useState(() => crypto.randomUUID());
  const path = resultPath(result.id);
  const resultEdit = `${objectives}/${goal.id}/key-results/${result.id}`;
  const loadLinks = () => api.list<DeliveryLink>(`${path}/delivery-links`).then(setLinks);
  const pickDelivery = (kind: string) => {
    setDeliveryKind(kind);
    setChoices([]);
    if (kind === "milestone") {
      void api.list<Person>("/milestones").then(setChoices, failure => setError(errorText(failure)));
    } else {
      void api.list<{ id: string; title: string }>("/work-items", { kind: "requirement" })
        .then(rows => setChoices(rows.map(row => ({ id: row.id, name: row.title }))), failure => setError(errorText(failure)));
    }
  };
  const open = (name: string) => {
    setError("");
    setShow(show === name ? "" : name);
    if (show === name) return;
    if (name === "measure") { setCorrection(undefined); setClientId(crypto.randomUUID()); }
    if (name === "history") void api.list<Observation>(`${path}/updates`).then(setHistory, failure => setError(errorText(failure)));
    if (name === "delivery") {
      void loadLinks().catch(failure => setError(errorText(failure)));
      if (editable) pickDelivery("milestone");
    }
  };
  return <article className="min-w-0 space-y-3 rounded-lg border p-3">
    <div className="min-w-0">
      <h3 className="break-words font-medium">{result.title}</h3>
      <p className="break-words text-sm text-muted-foreground">{result.definition}</p>
      <p className="break-words text-sm tabular-nums">{result.baseline_value} → {result.target_value} {result.unit} · {result.current?.actual_value ?? t("noData")}
        {result.progress && <> · {result.progress.percent}% · {result.progress.attained ? t("attained") : t("notAttained")}</>}
        {result.current && <> · {result.current.observation_date}</>}
      </p>
      {result.state === "archived" && <p className="text-sm text-muted-foreground">{t("archived")}</p>}
    </div>
    <div className="flex flex-wrap gap-2">
      {editable && <Button variant="outline" size="sm" className="min-h-11 xl:min-h-8" onClick={() => open("edit")}>{commonText("common.edit")}</Button>}
      {canMeasure && <Button variant="outline" size="sm" className="min-h-11 xl:min-h-8" onClick={() => open("measure")}>{t("observe")}</Button>}
      <Button variant="outline" size="sm" className="min-h-11 xl:min-h-8" onClick={() => open("history")}>{ct("history")}</Button>
      {delivery && <Button variant="outline" size="sm" className="min-h-11 xl:min-h-8" onClick={() => open("delivery")}>{t("delivery")}</Button>}
    </div>
    {error && <InlineAlert>{error}</InlineAlert>}
    {show === "edit" && <ResultFields result={result} submit={async data => {
      await api.send(resultEdit, "PATCH", { ...data, goal_version: goal.version });
      changed();
    }} />}
    {show === "measure" && <SubmitForm key={correction?.id ?? "new"} label={correction ? t("correct") : commonText("common.save")} submit={async data => {
      await api.send(`${path}/updates`, "POST", { ...data, ...(correction ? { corrects_id: correction.id } : {}), client_id: clientId, goal_version: goal.version });
      changed();
    }}>
      <Field name="actual_value" label={t("actual")} value={correction?.actual_value} limit={20} required />
      <Field name="observation_date" label={t("observationDate")} type="date" value={correction?.observation_date ?? today(goal.timezone)} min={goal.start_date} max={goal.end_date} required />
      <Field name="source" label={t("source")} value={correction?.source} limit={300} required />
      <Field name="evidence_url" label={t("evidence")} type="url" value={correction?.evidence_url} limit={2048} />
      <Field name="note" label={t("note")} value={correction?.note} limit={8000} />
    </SubmitForm>}
    {show === "history" && (history ? (history.length ? <ul className="space-y-2">{history.map(entry => <li key={entry.id} className="break-words rounded-md border p-2 text-sm">
      <div className="flex flex-wrap gap-2">
        <span>{entry.observation_date} · {entry.actual_value} {result.unit}</span>
        {entry.corrects_id !== "0" && <span className="text-muted-foreground">{t("corrected")}</span>}
      </div>
      <p>{entry.source}</p>
      {entry.note && <p>{entry.note}</p>}
      {entry.evidence_url && <a className="text-primary underline" target="_blank" rel="noreferrer" href={entry.evidence_url}>{t("evidence")}</a>}
      {canMeasure && !history.some(row => row.corrects_id === entry.id) && <Button variant="ghost" className="min-h-11 xl:min-h-8" onClick={() => {
        setCorrection(entry); setClientId(crypto.randomUUID()); setShow("measure");
      }}>{t("correct")}</Button>}
    </li>)}</ul> : <p className="text-sm">{t("noData")}</p>) : !error && <LoadingSkeleton />)}
    {show === "delivery" && <>
      {links ? (links.length ? <ul className="space-y-1">{links.map(link => <li key={`${link.kind}:${link.id}`} className="flex flex-wrap items-center gap-2 text-sm">
        <span className="min-w-0 break-words">{link.title} · {t(link.kind)} · {link.kind === "milestone" ? ct(`plan.status.${link.state}`) : ct(`status.${link.state}`)}</span>
        {editable && <Button variant="ghost" className="min-h-11 xl:min-h-8" onClick={() => void api.send(`${path}/delivery-links/${link.kind}/${link.id}?goal_version=${goal.version}`, "DELETE")
          .then(changed, failure => setError(errorText(failure)))}>{t("unlink")}</Button>}
      </li>)}</ul> : <p className="text-sm">{t("noDelivery")}</p>) : !error && <LoadingSkeleton />}
      {editable && <SubmitForm label={t("link")} submit={async data => {
        await api.send(`${path}/delivery-links`, "POST", { kind: deliveryKind, id: data.id, goal_version: goal.version });
        changed();
      }}>
        <Select name="kind" label={ct("kind")} options={["milestone", "requirement"].map(option)} value={deliveryKind} onChange={pickDelivery} />
        <Select name="id" label={t("delivery")} options={[{ value: "", label: ct("none") }, ...choices.map(row => ({ value: row.id, label: row.name }))]} required />
      </SubmitForm>}
    </>}
  </article>;
}

function TeamsView({ api, teams, people, changed }: { api: Api; teams: Team[]; people: Person[]; changed: () => void }) {
  const [selected, setSelected] = useState("");
  const [roster, setRoster] = useState<TeamMember[]>();
  const [version, setVersion] = useState(0);
  const [error, setError] = useState("");
  const team = teams.find(row => row.id === selected);
  const edit = (id: string) => {
    setSelected(id);
    setRoster(undefined);
    setError("");
    if (id && id !== "new") void api.get<{ items: TeamMember[]; version: number }>(`${teamsPath}/${id}/members`)
      .then(reply => { setRoster(reply.items); setVersion(reply.version); }, failure => setError(errorText(failure)));
  };
  return <div className="space-y-3">
    <Button className="min-h-11 xl:min-h-9" onClick={() => edit("new")}>{t("newTeam")}</Button>
    {error && <InlineAlert>{error}</InlineAlert>}
    {teams.length ? <ul className="flex flex-wrap gap-2">{teams.map(row => <li key={row.id}>
      <Button variant="outline" className="min-h-11 max-w-full whitespace-normal break-words xl:min-h-9" onClick={() => edit(row.id)}>{row.name} · {t(row.state)}</Button>
    </li>)}</ul> : <p className="text-sm text-muted-foreground">{t("noTeams")}</p>}
    {(selected === "new" || team) && <Panel title={team?.name ?? t("newTeam")} close={() => edit("")}>
      <div className="space-y-5">
        <SubmitForm submit={async data => {
          const saved = await api.send<Team>(team ? `${teamsPath}/${team.id}` : teamsPath, team ? "PATCH" : "POST",
            { name: data.name, ...(team ? { version: team.version, state: data.state } : {}) });
          changed();
          edit(saved.id);
        }}>
          <Field name="name" label={t("teamName")} value={team?.name} limit={120} required />
          {team && <Select name="state" label={ct("status")} options={["active", "archived"].map(option)} initial={team.state} />}
        </SubmitForm>
        {team?.state === "active" && (roster ? <SubmitForm submit={async () => {
          await api.send(`${teamsPath}/${team.id}/members`, "PUT", { members: roster, version });
          changed();
          edit(team.id);
        }}>
          <h3 className="font-medium sm:col-span-2">{t("members")}</h3>
          {people.map(person => <Select key={person.id} name={person.id} label={person.name}
            options={[{ value: "", label: ct("none") }, ...["member", "manager"].map(option)]}
            value={roster.find(member => member.user_id === person.id)?.team_role ?? ""} onChange={role => {
              const others = roster.filter(member => member.user_id !== person.id);
              setRoster(role ? [...others, { user_id: person.id, team_role: role }] : others);
            }} />)}
        </SubmitForm> : !error && <LoadingSkeleton />)}
      </div>
    </Panel>}
  </div>;
}
