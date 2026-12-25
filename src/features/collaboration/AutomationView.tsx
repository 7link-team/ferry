import { Bot, CopyPlus, Pencil, Plus, Sparkles, Trash2, X } from "lucide-react";
import { Dialog } from "radix-ui";
import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";
import { errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { formatDate, useWorkspaceTimezone } from "../../shared/timezone";
import { copyName } from "../../shared/resources/standard-actions";
import { Button } from "../../shared/ui/button";
import { DeleteConfirmDialog } from "../../shared/ui/DeleteConfirmDialog";
import { EmptyState } from "../../shared/ui/EmptyState";
import { useAutoRefresh } from "../../shared/api/use-auto-refresh";
import { RefreshControl } from "../../shared/ui/refresh-control";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { Switch } from "../../shared/ui/switch";
import { AssigneePicker } from "./AssigneePicker";
import { ACTIONS, actionComplete, automationApi, blankAction, blankTrigger, TRIGGERS, type Action, type ActionType, type Conditions, type Rule, type RuleDraft, type RuleInput, type RuleRun, type Trigger, type TriggerType } from "./automation-api";
import { ct, KINDS, PRIORITIES, STATUSES, type Assignee, type Iteration, type Milestone } from "./types";

const select = "min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm";
const chip = "inline-flex min-h-11 items-center rounded-full border px-3 text-sm sm:min-h-8";
const at = (key: string, values?: Record<string, string | number>) => ct(`automation.${key}`, values);

interface Names { assignees: Assignee[]; iterations: Iteration[]; milestones: Milestone[]; channels: { id: string; name: string }[] }

function personName(value: string | undefined, names: Names) {
  if (!value) return at("nobody");
  if (value === "none") return at("nobody");
  const [kind, id] = value.split(":");
  return names.assignees.find(a => a.kind === kind && a.id === id)?.name ?? value;
}

function triggerText(trigger: Trigger) {
  if (trigger.type === "status_changed") {
    const from = trigger.from ? ct(`status.${trigger.from}`) : at("any");
    const to = trigger.to ? ct(`status.${trigger.to}`) : at("any");
    return `${at("trigger.status_changed")} (${from} → ${to})`;
  }
  if (trigger.type === "due") return at(`due.${trigger.when}`);
  return at(`trigger.${trigger.type}`);
}

function conditionTexts(c: Conditions, names: Names) {
  const list = (value: string | undefined, prefix: string) => (value ?? "").split(",").filter(Boolean).map(v => ct(`${prefix}.${v}`)).join(" / ");
  const out: string[] = [];
  if (c.kind) out.push(list(c.kind, "kind"));
  if (c.status) out.push(list(c.status, "status"));
  if (c.priority) out.push(list(c.priority, "priority"));
  if (c.assignee) out.push(`${ct("assignee")}: ${personName(c.assignee, names)}`);
  if (c.iteration_id) out.push(`${ct("plan.iteration")}: ${names.iterations.find(i => i.id === c.iteration_id)?.name ?? c.iteration_id}`);
  if (c.milestone_id) out.push(`${ct("plan.milestone")}: ${names.milestones.find(m => m.id === c.milestone_id)?.name ?? c.milestone_id}`);
  if (c.title) out.push(at("titleContains", { text: c.title }));
  return out;
}

function actionText(a: Action, names: Names) {
  const label = at(`action.${a.type}`);
  switch (a.type) {
    case "set_status": return `${label}: ${ct(`status.${a.status}`)}`;
    case "set_assignee": return `${label}: ${personName(a.assignee, names)}`;
    case "set_priority": return `${label}: ${ct(`priority.${a.priority}`)}`;
    case "set_iteration": return `${label}: ${a.iteration_id === "0" ? ct("plan.none") : names.iterations.find(i => i.id === a.iteration_id)?.name ?? a.iteration_id}`;
    case "note": return `${label}: “${a.text}”`;
    case "create_child": return `${label}: ${ct(`kind.${a.kind}`)} “${a.title}”`;
    case "close_parent": return `${label}: ${ct(`status.${a.status}`)}`;
    case "notify": return `${label}: ${names.channels.find(c => c.id === a.channel_id)?.name ?? a.channel_id}`;
    case "hand_to_agent": return `${label}: ${personName(`agent:${a.agent_id}`, names)}`;
  }
}

/** Toggles one value in a comma list. */
function toggle(list: string | undefined, value: string, order: readonly string[]) {
  const have = new Set((list ?? "").split(",").filter(Boolean));
  if (have.has(value)) have.delete(value); else have.add(value);
  return order.filter(v => have.has(v)).join(",");
}

function Choices({ label, value, options, prefix, onChange }: { label: string; value: string | undefined; options: readonly string[]; prefix: string; onChange: (value: string) => void }) {
  const chosen = new Set((value ?? "").split(",").filter(Boolean));
  return <fieldset className="flex min-w-0 flex-col gap-1.5">
    <legend className="mb-1.5 text-sm font-medium">{label}</legend>
    <div className="flex min-w-0 flex-wrap gap-1.5">
      {options.map(option => <button key={option} type="button" aria-pressed={chosen.has(option)} onClick={() => onChange(toggle(value, option, options))} className={`${chip} ${chosen.has(option) ? "border-primary bg-primary/10 text-primary" : "hover:bg-accent"}`}>{ct(`${prefix}.${option}`)}</button>)}
    </div>
  </fieldset>;
}

function PersonSelect({ id, label, value, names, agentsOnly, allowNone, onChange }: { id: string; label: string; value: string; names: Names; agentsOnly?: boolean; allowNone?: string; onChange: (value: string) => void }) {
  const people = names.assignees.filter(a => !agentsOnly || a.kind === "agent");
  return <div className="flex min-w-0 flex-col gap-1.5">
    <label htmlFor={id} className="text-sm font-medium">{label}</label>
    <select id={id} className={select} value={value} onChange={event => onChange(event.target.value)}>
      {allowNone !== undefined && <option value={allowNone}>{allowNone === "" && agentsOnly ? at("chooseAgent") : at("nobody")}</option>}
      {people.map(p => <option key={`${p.kind}:${p.id}`} value={agentsOnly ? p.id : `${p.kind}:${p.id}`}>{p.kind === "agent" ? "🤖 " : ""}{p.name}</option>)}
    </select>
  </div>;
}

function ActionFields({ action, index, names, onChange }: { action: Action; index: number; names: Names; onChange: (action: Action) => void }) {
  const id = (field: string) => `rule-action-${index}-${field}`;
  const text = (field: string, label: string, value: string, set: (v: string) => void, max = 2000) => <div className="flex min-w-0 flex-col gap-1.5">
    <label htmlFor={id(field)} className="text-sm font-medium">{label}</label>
    <Input id={id(field)} className="min-h-11 sm:min-h-9" maxLength={max} value={value} onChange={event => set(event.target.value)} />
  </div>;
  const pick = (field: string, label: string, value: string, options: { value: string; label: string }[], set: (v: string) => void) => <div className="flex min-w-0 flex-col gap-1.5">
    <label htmlFor={id(field)} className="text-sm font-medium">{label}</label>
    <select id={id(field)} className={select} value={value} onChange={event => set(event.target.value)}>
      {options.map(o => <option key={o.value} value={o.value}>{o.label}</option>)}
    </select>
  </div>;
  const statuses = STATUSES.map(s => ({ value: s, label: ct(`status.${s}`) }));
  switch (action.type) {
    case "set_status": return pick("status", ct("status"), action.status, statuses, v => onChange({ ...action, status: v as typeof action.status }));
    case "set_priority": return pick("priority", ct("priority"), action.priority, PRIORITIES.map(p => ({ value: p, label: ct(`priority.${p}`) })), v => onChange({ ...action, priority: v as typeof action.priority }));
    case "set_assignee": return <PersonSelect id={id("assignee")} label={ct("assignee")} value={action.assignee} names={names} allowNone="" onChange={v => onChange({ ...action, assignee: v })} />;
    case "set_iteration": return pick("iteration", ct("plan.iteration"), action.iteration_id, [{ value: "0", label: ct("plan.none") }, ...names.iterations.map(i => ({ value: i.id, label: i.name }))], v => onChange({ ...action, iteration_id: v }));
    case "note": return text("text", at("noteText"), action.text, v => onChange({ ...action, text: v }));
    case "create_child": return <div className="grid min-w-0 gap-2 sm:grid-cols-2">
      {pick("kind", ct("kind"), action.kind, KINDS.map(k => ({ value: k, label: ct(`kind.${k}`) })), v => onChange({ ...action, kind: v as typeof action.kind }))}
      {text("title", at("childTitle"), action.title, v => onChange({ ...action, title: v }), 200)}
      <PersonSelect id={id("assignee")} label={ct("assignee")} value={action.assignee ?? ""} names={names} allowNone="" onChange={v => onChange({ ...action, assignee: v })} />
      <p className="self-end text-xs text-muted-foreground sm:col-span-2">{at("childTitleHelp")}</p>
    </div>;
    case "close_parent": return pick("status", ct("status"), action.status, (["done", "closed"] as const).map(s => ({ value: s, label: ct(`status.${s}`) })), v => onChange({ ...action, status: v as "done" | "closed" }));
    case "notify": return <div className="grid min-w-0 gap-2 sm:grid-cols-2">
      {pick("channel", at("channel"), action.channel_id, [{ value: "", label: at("chooseChannel") }, ...names.channels.map(c => ({ value: c.id, label: c.name }))], v => onChange({ ...action, channel_id: v }))}
      {text("message", at("message"), action.message ?? "", v => onChange({ ...action, message: v }))}
    </div>;
    case "hand_to_agent": return <div className="grid min-w-0 gap-2 sm:grid-cols-2">
      <PersonSelect id={id("agent")} label={at("agent")} value={action.agent_id} names={names} agentsOnly allowNone="" onChange={v => onChange({ ...action, agent_id: v })} />
      {text("note", at("instruction"), action.note ?? "", v => onChange({ ...action, note: v }))}
    </div>;
  }
}

/** Edits one rule; a draft from a sentence opens here for checking. */
function RuleEditor({ initial, draft, names, onClose, onSave }: {
  initial: RuleInput;
  draft: RuleDraft | null;
  names: Names;
  onClose: () => void;
  onSave: (value: RuleInput) => Promise<void>;
}) {
  const [value, setValue] = useState<RuleInput>(initial);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const set = (patch: Partial<RuleInput>) => setValue(current => ({ ...current, ...patch }));
  const setCondition = (patch: Partial<Conditions>) => set({ conditions: { ...value.conditions, ...patch } });
  const setAction = (index: number, action: Action) => set({ actions: value.actions.map((a, i) => i === index ? action : a) });
  const name = value.name.trim();
  const valid = name.length > 0 && name.length <= 64 && value.actions.length > 0 && value.actions.length <= 10 && value.actions.every(actionComplete);
  const save = async () => {
    setBusy(true); setError("");
    try { await onSave({ ...value, name }); onClose(); } catch (failure) { setError(errorText(failure)); } finally { setBusy(false); }
  };
  const trigger = value.trigger;
  const statusOptions = <>{<option value="">{at("any")}</option>}{STATUSES.map(s => <option key={s} value={s}>{ct(`status.${s}`)}</option>)}</>;
  return <Dialog.Root open onOpenChange={open => { if (!open && !busy) onClose(); }}>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-40 bg-black/40" />
      <Dialog.Content aria-describedby={undefined} data-rule-editor className="fixed left-1/2 top-1/2 z-50 flex max-h-[calc(100dvh-2rem)] w-[min(44rem,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 flex-col rounded-md border bg-background shadow-lg">
        <div className="flex items-center justify-between gap-2 border-b p-4">
          <Dialog.Title className="text-base font-semibold">{at("editor")}</Dialog.Title>
          <Dialog.Close asChild><Button type="button" variant="ghost" size="icon" className="size-11 sm:size-8" aria-label={commonText("common.close")} disabled={busy}><X className="size-4" /></Button></Dialog.Close>
        </div>
        <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-4">
          {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
          {draft && <div data-draft-terms className="rounded-md border bg-muted/40 p-3 text-sm">
            {draft.terms.length > 0 && <p>{at("understood")}: {draft.terms.map(t => `“${t.text}”`).join(" · ")}</p>}
            {draft.remainder && <p data-draft-remainder className="mt-1 text-amber-700 dark:text-amber-400">{at("notUnderstood", { text: draft.remainder })}</p>}
          </div>}
          <div className="flex min-w-0 flex-col gap-1.5">
            <label htmlFor="rule-name" className="text-sm font-medium">{at("name")}</label>
            <Input id="rule-name" className="min-h-11 sm:min-h-9" maxLength={64} value={value.name} onChange={event => set({ name: event.target.value })} />
          </div>
          <section aria-label={at("when")} className="flex min-w-0 flex-col gap-2">
            <h3 className="text-sm font-semibold">{at("when")}</h3>
            <div className="grid min-w-0 gap-2 sm:grid-cols-3">
              <select aria-label={at("when")} className={select} value={trigger.type} onChange={event => set({ trigger: blankTrigger(event.target.value as TriggerType) })}>
                {TRIGGERS.map(t => <option key={t} value={t}>{at(`trigger.${t}`)}</option>)}
              </select>
              {trigger.type === "status_changed" && <>
                <select aria-label={at("from")} className={select} value={trigger.from ?? ""} onChange={event => set({ trigger: { ...trigger, from: event.target.value } })}>{statusOptions}</select>
                <select aria-label={at("to")} className={select} value={trigger.to ?? ""} onChange={event => set({ trigger: { ...trigger, to: event.target.value } })}>{statusOptions}</select>
              </>}
              {trigger.type === "due" && <select aria-label={at("trigger.due")} className={select} value={trigger.when} onChange={event => set({ trigger: { type: "due", when: event.target.value as "today" | "overdue" } })}>
                {(["today", "overdue"] as const).map(w => <option key={w} value={w}>{at(`due.${w}`)}</option>)}
              </select>}
            </div>
            <p className="text-xs text-muted-foreground">{at(`triggerHelp.${trigger.type}`)}</p>
          </section>
          <section aria-label={at("if")} className="flex min-w-0 flex-col gap-3">
            <h3 className="text-sm font-semibold">{at("if")}</h3>
            <Choices label={ct("kind")} value={value.conditions.kind} options={KINDS} prefix="kind" onChange={kind => setCondition({ kind })} />
            <Choices label={ct("status")} value={value.conditions.status} options={STATUSES} prefix="status" onChange={status => setCondition({ status })} />
            <Choices label={ct("priority")} value={value.conditions.priority} options={PRIORITIES} prefix="priority" onChange={priority => setCondition({ priority })} />
            <div className="grid min-w-0 gap-2 sm:grid-cols-2">
              <div className="flex min-w-0 flex-col gap-1.5">
                <label htmlFor="rule-if-assignee" className="text-sm font-medium">{ct("assignee")}</label>
                <select id="rule-if-assignee" className={select} value={value.conditions.assignee ?? ""} onChange={event => setCondition({ assignee: event.target.value })}>
                  <option value="">{at("any")}</option>
                  <option value="none">{at("nobody")}</option>
                  {names.assignees.map(p => <option key={`${p.kind}:${p.id}`} value={`${p.kind}:${p.id}`}>{p.kind === "agent" ? "🤖 " : ""}{p.name}</option>)}
                </select>
              </div>
              <div className="flex min-w-0 flex-col gap-1.5">
                <label htmlFor="rule-if-title" className="text-sm font-medium">{at("titleIncludes")}</label>
                <Input id="rule-if-title" className="min-h-11 sm:min-h-9" maxLength={200} value={value.conditions.title ?? ""} onChange={event => setCondition({ title: event.target.value })} />
              </div>
              <div className="flex min-w-0 flex-col gap-1.5">
                <label htmlFor="rule-if-iteration" className="text-sm font-medium">{ct("plan.iteration")}</label>
                <select id="rule-if-iteration" className={select} value={value.conditions.iteration_id ?? ""} onChange={event => setCondition({ iteration_id: event.target.value })}>
                  <option value="">{at("any")}</option>
                  {names.iterations.map(i => <option key={i.id} value={i.id}>{i.name}</option>)}
                </select>
              </div>
              <div className="flex min-w-0 flex-col gap-1.5">
                <label htmlFor="rule-if-milestone" className="text-sm font-medium">{ct("plan.milestone")}</label>
                <select id="rule-if-milestone" className={select} value={value.conditions.milestone_id ?? ""} onChange={event => setCondition({ milestone_id: event.target.value })}>
                  <option value="">{at("any")}</option>
                  {names.milestones.map(m => <option key={m.id} value={m.id}>{m.name}</option>)}
                </select>
              </div>
            </div>
          </section>
          <section aria-label={at("then")} className="flex min-w-0 flex-col gap-2">
            <h3 className="text-sm font-semibold">{at("then")}</h3>
            {value.actions.length === 0 && <p className="text-sm text-muted-foreground">{at("noActions")}</p>}
            <ol className="flex min-w-0 flex-col gap-2">
              {value.actions.map((action, index) => <li key={index} data-rule-action={action.type} className="flex min-w-0 flex-col gap-2 rounded-md border p-3">
                <div className="flex min-w-0 items-center gap-2">
                  <span className="text-sm text-muted-foreground">{index + 1}.</span>
                  <select aria-label={at("actionType")} className={select} value={action.type} onChange={event => setAction(index, blankAction(event.target.value as ActionType))}>
                    {ACTIONS.map(a => <option key={a} value={a}>{at(`action.${a}`)}</option>)}
                  </select>
                  <Button type="button" variant="ghost" size="icon" className="size-11 shrink-0 sm:size-9" aria-label={at("removeAction")} onClick={() => set({ actions: value.actions.filter((_, i) => i !== index) })}><Trash2 className="size-4" /></Button>
                </div>
                <ActionFields action={action} index={index} names={names} onChange={next => setAction(index, next)} />
              </li>)}
            </ol>
            {value.actions.length < 10 && <div><Button type="button" variant="outline" size="sm" className="min-h-11 sm:min-h-8" onClick={() => set({ actions: [...value.actions, blankAction("set_status")] })}><Plus className="size-4" />{at("addAction")}</Button></div>}
          </section>
          <label className="flex min-h-11 items-center gap-2 text-sm"><Switch checked={value.enabled} onCheckedChange={enabled => set({ enabled })} />{at("enabled")}</label>
        </div>
        <div className="flex flex-wrap items-center justify-end gap-2 border-t p-4">
          {!valid && <p className="mr-auto text-xs text-muted-foreground">{at("incomplete")}</p>}
          <Button type="button" variant="outline" className="min-h-11 sm:min-h-9" disabled={busy} onClick={onClose}>{commonText("common.cancel")}</Button>
          <Button type="button" data-rule-save className="min-h-11 sm:min-h-9" disabled={busy || !valid} onClick={() => void save()}>{commonText("common.save")}</Button>
        </div>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

const blank = (): RuleInput => ({ name: "", enabled: true, trigger: { type: "created" }, conditions: {}, actions: [], source_text: "" });

/**
 * 自动化: rules that act on work items by themselves (when → if → then),
 * written by hand or drafted from one sentence, and the log of every run.
 */
export function AutomationView({ workspace, permissions, assignees, iterations, milestones, itemHref }: {
  workspace: string;
  permissions: Set<string>;
  assignees: Assignee[];
  iterations: Iteration[];
  milestones: Milestone[];
  itemHref: (id: string) => string;
}) {
  const timezone = useWorkspaceTimezone();
  const canEdit = permissions.has("collaboration.update");
  const canAskAgent = canEdit && permissions.has("collaboration.create") && permissions.has("conversations.run");
  const agents = assignees.filter(a => a.kind === "agent");
  const [agent, setAgent] = useState("");
  const [asking, setAsking] = useState(false);
  const [rules, setRules] = useState<Rule[] | null>(null);
  const [runs, setRuns] = useState<RuleRun[]>([]);
  const [runFilter, setRunFilter] = useState("");
  const [channels, setChannels] = useState<{ id: string; name: string }[]>([]);
  const [error, setError] = useState("");
  const [sentence, setSentence] = useState("");
  const [drafting, setDrafting] = useState(false);
  const [editing, setEditing] = useState<{ id: string | null; value: RuleInput; draft: RuleDraft | null } | null>(null);
  const [deleting, setDeleting] = useState<Rule | null>(null);
  const names: Names = { assignees, iterations, milestones, channels };

  const load = useCallback(async () => {
    try {
      const [list, log] = await Promise.all([automationApi.list(workspace), automationApi.runs(workspace, runFilter)]);
      setRules(list.items); setRuns(log.items); setError("");
    } catch (failure) { setError(errorText(failure)); }
  }, [workspace, runFilter]);
  useEffect(() => { void load(); }, [load]);
  const [interval, setIntervalSeconds] = useState(30);
  const [loading, setLoading] = useState(false);
  const refresh = useCallback(async () => { setLoading(true); try { await load(); } finally { setLoading(false); } }, [load]);
  const remaining = useAutoRefresh(interval, refresh);
  useEffect(() => {
    if (!permissions.has("notifications.read")) return;
    automationApi.channels(workspace).then(result => setChannels(result.items)).catch(() => setChannels([]));
  }, [workspace, permissions]);

  const draft = async () => {
    const text = sentence.trim();
    if (!text) return;
    setDrafting(true); setError("");
    try {
      const result = await automationApi.draft(workspace, text);
      setEditing({ id: null, draft: result, value: { name: result.name, enabled: true, trigger: result.trigger ?? { type: "created" }, conditions: result.conditions, actions: result.actions, source_text: text } });
    } catch (failure) { setError(errorText(failure)); } finally { setDrafting(false); }
  };
  const askAgent = async () => {
    const text = sentence.trim(), id = agent.split(":")[1];
    if (!text || !id) return;
    setAsking(true); setError("");
    try {
      await automationApi.draftByAgent(workspace, id, text);
      toast.success(at("agentStarted", { name: agents.find(a => a.id === id)?.name ?? "" }));
      setSentence("");
    } catch (failure) { setError(errorText(failure)); } finally { setAsking(false); }
  };
  const enable = async (rule: Rule, enabled: boolean) => {
    try { await automationApi.update(workspace, rule.id, { enabled }); await load(); } catch (failure) { setError(errorText(failure)); }
  };

  return <div data-automation className="flex min-w-0 flex-col gap-4 pb-4">
    <p className="text-sm text-muted-foreground">{at("intro")}</p>
    {error && <InlineAlert action={<RetryButton onClick={() => void load()} />} onDismiss={() => setError("")}>{error}</InlineAlert>}
    {canEdit && <section aria-label={at("describe")} className="flex min-w-0 flex-col gap-2 rounded-md border p-3">
      <label htmlFor="rule-sentence" className="text-sm font-medium">{at("describe")}</label>
      <div className="flex min-w-0 flex-wrap gap-2">
        <Input id="rule-sentence" placeholder={at("describePlaceholder")} className="min-h-11 min-w-0 flex-1 basis-64 sm:min-h-9" maxLength={2000} value={sentence} onChange={event => setSentence(event.target.value)} onKeyDown={event => { if (event.key === "Enter" && !event.nativeEvent.isComposing) { event.preventDefault(); void draft(); } }} />
        <Button type="button" data-rule-draft className="min-h-11 sm:min-h-9" disabled={drafting || !sentence.trim()} onClick={() => void draft()}><Sparkles className="size-4" />{at("draft")}</Button>
        <Button type="button" variant="outline" className="min-h-11 sm:min-h-9" onClick={() => setEditing({ id: null, draft: null, value: blank() })}><Plus className="size-4" />{at("new")}</Button>
      </div>
      <p className="text-xs text-muted-foreground">{at("describeHelp")}</p>
      {canAskAgent && agents.length > 0 && <div data-rule-agent className="flex min-w-0 flex-wrap items-end gap-2 border-t pt-2">
        <div className="min-w-0 flex-1 basis-48"><AssigneePicker id="rule-agent" label={at("agentPick")} placeholder={at("agentPick")} value={agent} options={agents} onChange={setAgent} /></div>
        <Button type="button" variant="outline" className="min-h-11 sm:min-h-9" disabled={asking || !agent || !sentence.trim()} onClick={() => void askAgent()}><Bot className="size-4" />{at("agentDraft")}</Button>
        <p className="basis-full text-xs text-muted-foreground">{at("agentHelp")}</p>
      </div>}
      {canAskAgent && agents.length === 0 && <p data-rule-agent-none className="border-t pt-2 text-xs text-muted-foreground">{at("agentNone")}</p>}
    </section>}

    <section aria-label={at("rules")} className="flex min-w-0 flex-col gap-2">
      <h2 className="text-base font-semibold">{at("rules")}</h2>
      {rules && rules.length === 0 && <div className="rounded-md border p-6"><EmptyState>{at("empty")}</EmptyState></div>}
      <ul className="flex min-w-0 flex-col gap-2">
        {(rules ?? []).map(rule => <li key={rule.id} data-rule={rule.id} className="flex min-w-0 flex-col gap-2 rounded-md border p-3 sm:flex-row sm:items-start">
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              <span className="min-w-0 break-words font-medium">{rule.name}</span>
              {rule.proposed ? <span data-rule-proposed className="rounded-full border border-amber-500/70 px-2 text-xs text-amber-700 dark:text-amber-400">{at("proposed")}</span>
                : !rule.enabled && <span className="rounded-full border px-2 text-xs text-muted-foreground">{at("disabled")}</span>}
              {rule.actions.some(a => a.type === "hand_to_agent") && <Bot className="size-4 text-primary" aria-label={at("action.hand_to_agent")} />}
            </div>
            <p className="min-w-0 break-words text-sm"><span className="font-medium">{at("when")}</span> {triggerText(rule.trigger)}
              {conditionTexts(rule.conditions, names).length > 0 && <> · <span className="font-medium">{at("if")}</span> {conditionTexts(rule.conditions, names).join(", ")}</>}
              {" · "}<span className="font-medium">{at("then")}</span> {rule.actions.map(a => actionText(a, names)).join(" → ")}</p>
            <p className="text-xs text-muted-foreground">{at("runsAs", { name: rule.runs_as_name ?? rule.runs_as })}</p>
          </div>
          {canEdit && <div className="flex shrink-0 items-center gap-1">
            <Switch aria-label={at("enabled")} checked={rule.enabled} onCheckedChange={enabled => void enable(rule, enabled)} />
            <Button type="button" variant="ghost" size="icon" className="size-11 sm:size-9" aria-label={`${rule.name} · ${commonText("common.edit")}`} onClick={() => setEditing({ id: rule.id, draft: null, value: { name: rule.name, enabled: rule.enabled, trigger: rule.trigger, conditions: rule.conditions, actions: rule.actions, source_text: rule.source_text } })}><Pencil className="size-4" /></Button>
            <Button type="button" variant="ghost" size="icon" className="size-11 sm:size-9" aria-label={`${rule.name} · ${commonText("common.clone")}`} title={commonText("common.clone")} onClick={() => setEditing({ id: null, draft: null, value: { name: copyName(rule.name), enabled: false, trigger: rule.trigger, conditions: rule.conditions, actions: rule.actions, source_text: "" } })}><CopyPlus className="size-4" /></Button>
            <Button type="button" variant="ghost" size="icon" className="size-11 text-destructive sm:size-9" aria-label={`${rule.name} · ${commonText("common.delete")}`} onClick={() => setDeleting(rule)}><Trash2 className="size-4" /></Button>
          </div>}
        </li>)}
      </ul>
    </section>

    <section aria-label={at("log")} data-rule-log className="flex min-w-0 flex-col gap-2">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h2 className="mr-auto text-base font-semibold">{at("log")}</h2>
        <select aria-label={at("rules")} className={`${select} sm:w-56`} value={runFilter} onChange={event => setRunFilter(event.target.value)}>
          <option value="">{at("allRules")}</option>
          {(rules ?? []).map(rule => <option key={rule.id} value={rule.id}>{rule.name}</option>)}
        </select>
        <RefreshControl loading={loading} interval={interval} remaining={remaining} onRefresh={() => void refresh()} onIntervalChange={setIntervalSeconds} />
      </div>
      {runs.length === 0 ? <p className="text-sm text-muted-foreground">{at("logEmpty")}</p> : <ul className="flex min-w-0 flex-col divide-y rounded-md border">
        {runs.map(run => <li key={run.id} data-run={run.result} className="flex min-w-0 flex-col gap-1 p-3 text-sm sm:flex-row sm:flex-wrap sm:items-center sm:gap-3">
          <time className="shrink-0 text-muted-foreground">{formatDate(run.created_at, timezone)}</time>
          <span className={`shrink-0 rounded-full border px-2 text-xs ${run.result === "failed" ? "border-destructive text-destructive" : run.result === "skipped" ? "text-muted-foreground" : "border-emerald-600 text-emerald-700 dark:text-emerald-400"}`}>{at(`result.${run.result}`)}</span>
          <span className="min-w-0 break-words font-medium">{run.rule_name}</span>
          <a href={itemHref(run.work_item_id)} className="shrink-0 text-primary hover:underline">#{run.work_item_number}</a>
          <span className="min-w-0 text-muted-foreground">{at(`trigger.${run.trigger}`)}{run.depth > 0 ? ` · ${at("chained", { depth: run.depth })}` : ""}</span>
          {run.error && <span className="min-w-0 basis-full break-words text-destructive">{run.error}</span>}
        </li>)}
      </ul>}
    </section>

    {editing && <RuleEditor
      initial={editing.value}
      draft={editing.draft}
      names={names}
      onClose={() => setEditing(null)}
      onSave={async value => {
        // Saving an existing rule leaves whether it runs to the switch, so a
        // proposal stays one until it is switched on.
        if (editing.id) { const { enabled: _enabled, ...rest } = value; await automationApi.update(workspace, editing.id, rest); }
        else await automationApi.create(workspace, value);
        toast.success(ct("saved"));
        setSentence("");
        await load();
      }}
    />}
    {deleting && <DeleteConfirmDialog target={deleting.name} onClose={() => setDeleting(null)} onConfirm={async () => {
      await automationApi.remove(workspace, deleting.id);
      await load();
    }} />}
  </div>;
}
