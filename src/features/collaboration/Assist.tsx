import { Bot, Check, ClipboardCopy, ExternalLink, FileText, ListTree, Plus, Send, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { toast } from "sonner";
import { errorText } from "../../shared/api/api";
import { Button } from "../../shared/ui/button";
import { Checkbox } from "../../shared/ui/checkbox";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { AgentWritingPopover } from "./AgentWritingPopover";
import { AssigneePicker } from "./AssigneePicker";
import { collaborationApi, type WorkItemInput } from "./api";
import { assistApi, BREAKDOWN_MAX, TITLE_MAX, type GroupConversation, type HandedOver, type Proposal, type StandupCounts, type TriageRow } from "./assist-api";
import { FormField } from "./FormField";
import { AssigneeChip, KindIcon } from "./StatusBadge";
import { ct, currentIteration, type Assignee, type Iteration, type WorkItem } from "./types";

const selectClass = "min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm";

/** May hand work to an Agent: it becomes a task that runs in a conversation. */
export const canHandOver = (permissions: Set<string>) =>
  ["collaboration.create", "collaboration.update", "conversations.run"].every(p => permissions.has(p));

/** Picks an Agent and hands it the work; then says which task it became. */
export function HandToAgent({ id, agents, label, hand, conversationHref, openItem }: {
  id: string;
  agents: Assignee[];
  label: string;
  hand: (agentId: string) => Promise<HandedOver>;
  conversationHref?: ((id: string) => string) | undefined;
  openItem?: ((id: string) => void) | undefined;
}) {
  const [agent, setAgent] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [handed, setHanded] = useState<HandedOver | null>(null);
  if (!agents.length) return null;
  const go = async () => {
    const agentId = agent.split(":")[1];
    if (!agentId) return;
    setBusy(true); setError("");
    try { setHanded(await hand(agentId)); setAgent(""); }
    catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };
  const room = handed?.run.conversation_id;
  return <div className="ml-auto shrink-0" data-hand-to-agent={id}><AgentWritingPopover label={label}>
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      <div className="min-w-0 flex-1 basis-48"><AssigneePicker id={id} label={ct("report.pickAgent")} placeholder={ct("report.pickAgent")} value={agent} options={agents} onChange={setAgent} /></div>
      <Button type="button" variant="outline" className="min-h-11 sm:min-h-9" disabled={busy || !agent} onClick={() => void go()}><Bot className="size-4" />{label}</Button>
    </div>
    {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
    {handed && <p role="status" className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-sm">
      <span>{ct("report.handed", { number: handed.item.number })}</span>
      {conversationHref && room && room !== "0" && <a href={conversationHref(room)} className="inline-flex min-h-11 items-center gap-1 text-primary underline-offset-2 hover:underline sm:min-h-8"><ExternalLink className="size-3.5" />{ct("report.openConversation")}</a>}
      {openItem && <button type="button" onClick={() => openItem(handed.item.id)} className="min-h-11 text-primary underline-offset-2 hover:underline sm:min-h-8">{ct("report.openItem")}</button>}
    </p>}
  </AgentWritingPopover></div>;
}

type Row = Proposal & { pick: boolean };

/**
 * Breaks a goal into requirements or a requirement into tasks: rows proposed
 * from the description's lists and headings, ticked and edited, then created
 * together; or an Agent does the breakdown itself.
 */
export function Breakdown({ workspace, item, assignees, canRun, conversationHref, openItem, onCreated }: {
  workspace: string;
  item: WorkItem;
  assignees: Assignee[];
  canRun: boolean;
  conversationHref?: ((id: string) => string) | undefined;
  openItem?: ((id: string) => void) | undefined;
  onCreated: () => void;
}) {
  const [rows, setRows] = useState<Row[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const agents = useMemo(() => assignees.filter(a => a.kind === "agent"), [assignees]);
  const child = item.kind === "goal" ? "requirement" : "task";
  const start = async () => {
    setBusy(true); setError("");
    try { setRows((await assistApi.breakdownDraft(workspace, item.id)).items.map(p => ({ ...p, pick: !p.exists }))); }
    catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };
  const change = (index: number, values: Partial<Row>) => setRows(list => list && list.map((row, i) => i === index ? { ...row, ...values } : row));
  const picked = rows?.filter(r => r.pick) ?? [];
  const valid = picked.length > 0 && picked.every(r => { const n = [...r.title.trim()].length; return n > 0 && n <= TITLE_MAX; });
  const create = async () => {
    setBusy(true); setError("");
    try {
      const made = await assistApi.breakDown(workspace, item.id, picked.map(r => ({ title: r.title.trim(), description: r.description })));
      toast.success(ct("assist.breakdown.created", { count: made.items.length }));
      setRows(null);
      onCreated();
    } catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };

  if (!rows) return <div className="flex min-w-0 flex-col gap-2">
    <Button type="button" variant="outline" size="sm" className="min-h-11 self-start md:min-h-8" disabled={busy} onClick={() => void start()} data-breakdown>
      <ListTree className="size-4" />{ct("assist.breakdown.open")}
    </Button>
    {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
  </div>;
  return <section aria-label={ct("assist.breakdown.title", { kind: ct(`kind.${child}`) })} data-breakdown-panel className="flex min-w-0 flex-col gap-3 rounded-md border p-3">
    <header className="flex min-w-0 items-start gap-2">
      <div className="min-w-0 flex-1">
        <h3 className="text-sm font-semibold">{ct("assist.breakdown.title", { kind: ct(`kind.${child}`) })}</h3>
        <p className="text-xs text-muted-foreground">{ct("assist.breakdown.help")}</p>
      </div>
      {canRun && <HandToAgent id={`breakdown-agent-${item.id}`} agents={agents} label={ct("assist.breakdown.agent")} hand={agent => assistApi.breakdownByAgent(workspace, item.id, agent)} conversationHref={conversationHref} openItem={openItem} />}
      <Button type="button" variant="ghost" size="icon" className="size-11 shrink-0 md:size-8" aria-label={ct("assist.close")} disabled={busy} onClick={() => setRows(null)}><X className="size-4" /></Button>
    </header>
    {!rows.length && <p className="text-sm text-muted-foreground" data-breakdown-empty>{ct("assist.breakdown.none")}</p>}
    {!!rows.length && <ul className="flex min-w-0 flex-col gap-3">
      {rows.map((row, index) => <li key={index} data-proposal={index} className="flex min-w-0 items-start gap-3">
        <Checkbox className="mt-8" checked={row.pick} aria-label={ct("assist.breakdown.pick", { title: row.title || "-" })} onCheckedChange={value => change(index, { pick: value === true })} />
        <div className="min-w-0 flex-1">
          <FormField id={`breakdown-${item.id}-${index}`} label={ct("title")} required={row.pick} count={{ value: row.title, max: TITLE_MAX }}>
            <Input id={`breakdown-${item.id}-${index}`} className="min-h-11 sm:min-h-9" value={row.title} maxLength={TITLE_MAX} onChange={event => change(index, { title: event.target.value })} />
          </FormField>
          {row.description && <p className="mt-1 text-xs whitespace-pre-line break-words text-muted-foreground">{row.description}</p>}
          {row.exists && <p className="mt-1 text-xs text-amber-700 dark:text-amber-400" data-exists>{ct("assist.breakdown.exists")}</p>}
        </div>
      </li>)}
    </ul>}
    {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      {rows.length < BREAKDOWN_MAX && <Button type="button" variant="outline" size="sm" className="min-h-11 md:min-h-8" disabled={busy} onClick={() => setRows([...rows, { title: "", description: "", pick: true }])}><Plus className="size-4" />{ct("assist.breakdown.add")}</Button>}
      <Button type="button" size="sm" className="ml-auto min-h-11 md:min-h-8" disabled={busy || !valid} onClick={() => void create()} data-breakdown-create>
        <Check className="size-4" />{ct("assist.breakdown.create", { count: picked.length })}
      </Button>
    </div>
  </section>;
}

/** The fields accepting a row's suggestion changes; empty when it changes nothing. */
export function triageChange(row: TriageRow): WorkItemInput {
  const { item, suggestion } = row;
  const body: WorkItemInput = {};
  if (suggestion.severity !== item.severity) body.severity = suggestion.severity;
  if (suggestion.priority !== item.priority) body.priority = suggestion.priority;
  if (suggestion.assignee && (!item.assignee_kind || item.assignee_id === "0")) {
    body.assignee_kind = suggestion.assignee.kind;
    body.assignee_id = suggestion.assignee.id;
  }
  return body;
}

const SHOWN = 5;

/**
 * Open defects nobody has triaged, each with a suggested severity, priority,
 * assignee and likely duplicate to accept one by one or all at once, or to
 * hand to an Agent. Hidden when the queue is empty.
 */
export function DefectTriage({ workspace, permissions, refreshKey, open, changed, conversationHref }: {
  workspace: string;
  permissions: Set<string>;
  refreshKey: number;
  open: (item: WorkItem) => void;
  changed: () => void;
  conversationHref?: ((id: string) => string) | undefined;
}) {
  const [rows, setRows] = useState<TriageRow[] | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [all, setAll] = useState(false);
  const [agents, setAgents] = useState<Assignee[]>([]);
  const canRun = canHandOver(permissions);
  const load = useCallback(async () => {
    try { setRows((await assistApi.triage(workspace)).items ?? []); setError(""); }
    catch (failure) { setError(errorText(failure)); }
  }, [workspace]);
  useEffect(() => { void load(); }, [load, refreshKey]);
  const waiting = !!rows?.length;
  useEffect(() => {
    if (!canRun || !waiting) return;
    let live = true;
    collaborationApi.assignees(workspace).then(result => { if (live) setAgents(result.items.filter(a => a.kind === "agent")); }).catch(() => {});
    return () => { live = false; };
  }, [workspace, canRun, waiting]);

  const run = async (work: () => Promise<unknown>, done: string) => {
    setBusy(true); setError("");
    try { await work(); toast.success(done); }
    catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); void load(); changed(); }
  };
  const accept = (row: TriageRow) => run(() => collaborationApi.update(workspace, row.item.id, triageChange(row)), ct("assist.triage.accepted", { count: 1 }));
  const acceptable = (rows ?? []).filter(r => Object.keys(triageChange(r)).length);
  const acceptAll = () => run(async () => {
    for (const row of acceptable) await collaborationApi.update(workspace, row.item.id, triageChange(row));
  }, ct("assist.triage.accepted", { count: acceptable.length }));
  const duplicate = (row: TriageRow) => row.suggestion.duplicate && run(() => collaborationApi.link(workspace, row.item.id, "duplicates", row.suggestion.duplicate!.id), ct("assist.triage.linked"));

  if (error && !rows) return <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert>;
  if (!rows?.length) return null;
  const editable = permissions.has("collaboration.update");
  return <section aria-label={ct("assist.triage.title")} data-defect-triage className="flex min-w-0 flex-col gap-2 rounded-lg border bg-card p-3">
    <header className="flex min-w-0 flex-wrap items-center gap-2">
      <h2 className="text-sm font-semibold">{ct("assist.triage.title")}</h2>
      <span className="rounded-full bg-destructive/10 px-2 py-0.5 text-xs text-destructive tabular-nums">{rows.length}</span>
      {editable && acceptable.length > 1 && <Button type="button" size="sm" variant="outline" className="ml-auto min-h-11 sm:min-h-8" disabled={busy} onClick={() => void acceptAll()} data-triage-accept-all><Check className="size-4" />{ct("assist.triage.acceptAll", { count: acceptable.length })}</Button>}
      {canRun && <HandToAgent id="triage-agent" agents={agents} label={ct("assist.triage.agent")} hand={agent => assistApi.triageByAgent(workspace, agent)} conversationHref={conversationHref} openItem={id => { const row = rows.find(r => r.item.id === id); if (row) open(row.item); }} />}
    </header>
    <p className="text-xs text-muted-foreground">{ct("assist.triage.help")}</p>
    {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
    <ul className="flex min-w-0 flex-col divide-y rounded-md border">
      {(all ? rows : rows.slice(0, SHOWN)).map(row => {
        const s = row.suggestion;
        const changes = triageChange(row);
        return <li key={row.item.id} data-triage-row={row.item.id} className="flex min-w-0 flex-col gap-1.5 px-3 py-2 sm:flex-row sm:items-center">
          <button type="button" onClick={() => open(row.item)} className="flex min-h-11 min-w-0 flex-1 items-center gap-2 text-left text-sm hover:underline sm:min-h-8">
            <KindIcon kind="defect" className="size-3.5" />
            <span className="shrink-0 text-xs text-muted-foreground">#{row.item.number}</span>
            <span className="min-w-0 truncate">{row.item.title}</span>
          </button>
          <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-xs">
            <span data-suggest-severity={s.severity}>{ct("severity")}: <b className={s.severity === "critical" ? "text-destructive" : undefined}>{ct(`severity.${s.severity}`)}</b></span>
            <span data-suggest-priority={s.priority}>{ct("priority")}: <b>{ct(`priority.${s.priority}`)}</b></span>
            <span className="inline-flex min-w-0 items-center gap-1" title={s.assignee_reason ? ct(`assist.triage.why.${s.assignee_reason}`) : undefined}>{ct("assignee")}: <AssigneeChip assignee={row.item.assignee ?? s.assignee} compact /></span>
            {s.duplicate && <span className="inline-flex min-w-0 items-center gap-1" data-suggest-duplicate={s.duplicate.id}>
              {ct("assist.triage.duplicate", { number: s.duplicate.number })}
              {editable && <button type="button" className="min-h-11 text-primary hover:underline sm:min-h-6" disabled={busy} onClick={() => void duplicate(row)}>{ct("assist.triage.link")}</button>}
            </span>}
          </div>
          {editable && <Button type="button" size="sm" variant="outline" className="min-h-11 shrink-0 sm:min-h-8" disabled={busy || !Object.keys(changes).length} onClick={() => void accept(row)} data-triage-accept>
            <Check className="size-4" />{ct("assist.triage.accept")}
          </Button>}
        </li>;
      })}
    </ul>
    {rows.length > SHOWN && <button type="button" className="min-h-11 self-start text-xs text-primary hover:underline sm:min-h-6" onClick={() => setAll(!all)}>{all ? ct("attention.fewer") : ct("mine.all")}</button>}
  </section>;
}

const DAYS = ["1", "3", "7"] as const;
const STALE = ["2", "3", "5", "7"] as const;

/**
 * The standup digest of one iteration (or all work): done since yesterday,
 * in progress, stale, blocked and overdue, as editable text to copy or post
 * into a group conversation; or an Agent writes it as a narrative.
 */
export function Standup({ workspace, permissions, iterations, today, assignees, conversationHref, openItem }: {
  workspace: string;
  permissions: Set<string>;
  iterations: Iteration[];
  today: string;
  assignees: Assignee[];
  conversationHref: (id: string) => string;
  openItem: (id: string) => void;
}) {
  const [iteration, setIteration] = useState(() => currentIteration(iterations.filter(i => i.start_date <= today && today <= i.due_date), today)?.id ?? "");
  const [days, setDays] = useState<string>("1");
  const [stale, setStale] = useState<string>("3");
  const [text, setText] = useState("");
  const [counts, setCounts] = useState<StandupCounts | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [rooms, setRooms] = useState<GroupConversation[] | null>(null);
  const [room, setRoom] = useState("");
  const agents = useMemo(() => assignees.filter(a => a.kind === "agent"), [assignees]);
  const canPost = permissions.has("conversations.read") && permissions.has("conversations.run");
  const values = { iteration_id: iteration || undefined, days, stale_days: stale };
  const drafted = !!counts;
  useEffect(() => {
    if (!canPost || !drafted || rooms) return;
    let live = true;
    assistApi.groupConversations(workspace).then(list => { if (live) setRooms(list); }).catch(() => { if (live) setRooms([]); });
    return () => { live = false; };
  }, [workspace, canPost, drafted, rooms]);

  const draft = async () => {
    setBusy(true); setError("");
    try { const result = await assistApi.standup(workspace, values); setText(result.markdown); setCounts(result.counts); }
    catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };
  const copy = async () => {
    try { await navigator.clipboard.writeText(text); toast.success(ct("assist.standup.copied")); }
    catch { setError(ct("assist.standup.copyFailed")); }
  };
  const post = async () => {
    if (!room) return;
    setBusy(true); setError("");
    try { await assistApi.postToConversation(workspace, room, text); toast.success(ct("assist.standup.posted")); }
    catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };

  return <section aria-label={ct("assist.standup.title")} data-standup className="flex min-w-0 flex-col gap-2 rounded-lg border bg-card p-3">
    <header className="flex min-w-0 items-start gap-2">
      <div className="min-w-0 flex-1">
        <h2 className="text-sm font-semibold">{ct("assist.standup.title")}</h2>
        <p className="text-xs text-muted-foreground">{ct("assist.standup.help")}</p>
      </div>
      {canHandOver(permissions) && <HandToAgent id="standup-agent" agents={agents} label={ct("assist.standup.agent")} hand={agent => assistApi.standupByAgent(workspace, agent, values)} conversationHref={conversationHref} openItem={openItem} />}
    </header>
    <div className="grid min-w-0 grid-cols-2 gap-2 sm:grid-cols-4">
      <select aria-label={ct("plan.iteration")} className={selectClass} value={iteration} onChange={event => setIteration(event.target.value)}>
        <option value="">{ct("assist.standup.allWork")}</option>
        {iterations.map(i => <option key={i.id} value={i.id}>{i.name}</option>)}
      </select>
      <select aria-label={ct("assist.standup.since")} className={selectClass} value={days} onChange={event => setDays(event.target.value)}>
        {DAYS.map(d => <option key={d} value={d}>{ct("assist.standup.sinceDays", { count: Number(d) })}</option>)}
      </select>
      <select aria-label={ct("assist.standup.staleAfter")} className={selectClass} value={stale} onChange={event => setStale(event.target.value)}>
        {STALE.map(d => <option key={d} value={d}>{ct("assist.standup.staleDays", { count: Number(d) })}</option>)}
      </select>
      <Button type="button" variant="outline" className="min-h-11 sm:min-h-9" disabled={busy} onClick={() => void draft()} data-standup-draft><FileText className="size-4" />{ct("assist.standup.draft")}</Button>
    </div>
    {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
    {counts && <>
      <p className="text-xs text-muted-foreground" data-standup-counts>{ct("assist.standup.counts", { ...counts })}</p>
      <textarea aria-label={ct("assist.standup.title")} className="min-h-48 w-full min-w-0 rounded-md border bg-background px-3 py-2 font-mono text-sm" value={text} onChange={event => setText(event.target.value)} data-standup-text />
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <Button type="button" variant="outline" size="sm" className="min-h-11 sm:min-h-8" disabled={!text.trim()} onClick={() => void copy()}><ClipboardCopy className="size-4" />{ct("assist.standup.copy")}</Button>
        {canPost && !!rooms?.length && <>
          <select aria-label={ct("assist.standup.room")} className={`${selectClass} max-w-64 flex-1`} value={room} onChange={event => setRoom(event.target.value)}>
            <option value="">{ct("assist.standup.room")}</option>
            {rooms.map(r => <option key={r.id} value={r.id}>{r.title}</option>)}
          </select>
          <Button type="button" variant="outline" size="sm" className="min-h-11 sm:min-h-8" disabled={busy || !room || !text.trim()} onClick={() => void post()} data-standup-post><Send className="size-4" />{ct("assist.standup.post")}</Button>
        </>}
      </div>
    </>}
  </section>;
}
