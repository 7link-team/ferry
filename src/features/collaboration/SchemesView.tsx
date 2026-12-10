import { ArrowDown, ArrowRight, ArrowUp, Plus, Sparkles, Trash2, X } from "lucide-react";
import { useCallback, useEffect, useState, type ReactNode } from "react";
import { toast } from "sonner";
import { cn } from "cn";
import { errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { collaborationApi } from "./api";
import { KindIcon } from "./StatusBadge";
import { ct, DEFAULT_TEXT, FIELD_TYPES, KINDS, MAX_TEXT, nextStatuses, statusLabel, STATUSES, type FieldDef, type FieldType, type Kind, type Scheme, type Stage, type Status, type Workflow } from "./types";

const control = "min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm";
const isChoice = (type: FieldType) => type === "select" || type === "multi_select";

/** A field while it is edited: its options as typed. */
type FieldRow = FieldDef & { optionsText: string };
const toRow = (field: FieldDef): FieldRow => ({ ...field, optionsText: field.options.join(" / ") });
const splitOptions = (text: string) => [...new Set(text.split(/[/|,，、\n]/).map(o => o.trim()).filter(Boolean))];

/** A stable key from a name: ascii words joined by `_`, else `{fallback}_{n}`, never one already taken. */
export function keyFor(name: string, fallback: string, n: number, taken: Set<string>): string {
  let key = name.toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_+|_+$/g, "").slice(0, 32);
  if (!/^[a-z]/.test(key)) key = `${fallback}_${n}`;
  let candidate = key;
  for (let i = 2; taken.has(candidate); i++) candidate = `${key}_${i}`;
  taken.add(candidate);
  return candidate;
}

/** Fields as the server takes them: new ones get keys, options come from their text. */
export function fieldsOf(rows: FieldRow[]): FieldDef[] {
  const taken = new Set(rows.map(r => r.key).filter(Boolean));
  return rows.map(({ optionsText, ...field }, i) => ({
    ...field,
    key: field.key || keyFor(field.name, "field", i + 1, taken),
    name: field.name.trim(),
    max_length: field.type === "text" ? field.max_length || DEFAULT_TEXT : 0,
    options: isChoice(field.type) ? splitOptions(optionsText) : [],
  }));
}

/** The built-in flow written as a workflow: where a custom one starts from. */
export function builtInWorkflow(kind: Kind): Workflow {
  return {
    statuses: STATUSES.map(status => ({ key: status, name: statusLabel({ status, kind }), category: status })),
    transitions: STATUSES.flatMap(from => nextStatuses(from).map(to => ({ from, to }))),
  };
}

/** Statuses as the server takes them: new ones get keys, and moves follow. */
function workflowOf(workflow: Workflow): Workflow {
  const taken = new Set(workflow.statuses.map(s => s.key).filter(Boolean));
  const statuses = workflow.statuses.map((s, i) => ({ ...s, name: s.name.trim(), key: s.key || keyFor(s.name, "status", i + 1, taken) }));
  // Moves reference rows by position while keys are blank.
  const keyOf = (ref: string) => statuses[Number(ref.slice(1))]?.key ?? ref;
  return { statuses, transitions: workflow.transitions.map(t => ({ from: t.from.startsWith("#") ? keyOf(t.from) : t.from, to: t.to.startsWith("#") ? keyOf(t.to) : t.to })) };
}

/** A status row's reference in the move grid: its key, or `#index` while it has none. */
const refOf = (stage: Stage, index: number) => stage.key || `#${index}`;

/**
 * Custom fields and status workflows per work item type. The page answers, in
 * order: which type am I changing, what extra inputs its form gets, which
 * statuses it moves through. AI drafting is a helper behind a button; nothing
 * is stored until Save.
 */
export function SchemesView({ workspace }: { workspace: string }) {
  const [schemes, setSchemes] = useState<Scheme[] | null>(null);
  const [canManage, setCanManage] = useState(false);
  const [kind, setKind] = useState<Kind>("task");
  const [fields, setFields] = useState<FieldRow[]>([]);
  const [workflow, setWorkflow] = useState<Workflow | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [drafted, setDrafted] = useState(false);

  const load = useCallback(async () => {
    try {
      const data = await collaborationApi.schemes(workspace);
      setSchemes(data.items); setCanManage(data.can_manage); setError("");
    } catch (failure) { setError(errorText(failure)); }
  }, [workspace]);
  useEffect(() => { void load(); }, [load]);
  const saved = schemes?.find(s => s.kind === kind);
  const reset = useCallback(() => {
    setFields((saved?.fields ?? []).map(toRow)); setWorkflow(saved?.workflow ?? null); setDrafted(false);
  }, [saved]);
  useEffect(() => { reset(); }, [reset]);

  if (!schemes) return error ? <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert> : <LoadingSkeleton />;
  const readOnly = !canManage || busy;
  const dirty = JSON.stringify(fieldsOf(fields)) !== JSON.stringify(saved?.fields ?? []) || JSON.stringify(workflow && workflowOf(workflow)) !== JSON.stringify(saved?.workflow ?? null);
  const kindName = ct(`kind.${kind}`);

  const save = async () => {
    setBusy(true); setError("");
    try {
      const next = await collaborationApi.saveScheme(workspace, kind, { fields: fieldsOf(fields), workflow: workflow && workflowOf(workflow) });
      setSchemes(current => (current ?? []).map(s => s.kind === kind ? next : s));
      toast.success(ct("saved"));
    } catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };
  const draft = async (target: "fields" | "workflow", text: string) => {
    setBusy(true); setError("");
    try {
      const result = await collaborationApi.draftScheme(workspace, target, text);
      if (result.fields) setFields(result.fields.map(toRow));
      if (result.workflow) setWorkflow(result.workflow);
      setDrafted(true);
      return true;
    } catch (failure) { setError(errorText(failure)); return false; }
    finally { setBusy(false); }
  };
  const switchKind = (next: Kind) => {
    if (next === kind) return;
    if (dirty && !window.confirm(ct("schemes.discard"))) return;
    setKind(next);
  };
  const addField = () => setFields(rows => [...rows, { key: "", name: "", type: "text", required: false, max_length: DEFAULT_TEXT, options: [], optionsText: "" }]);

  return <div className="flex min-w-0 max-w-5xl flex-col gap-4 pb-4" data-schemes>
    <p className="max-w-3xl text-sm text-muted-foreground">{ct("schemes.help")}</p>
    <div role="tablist" aria-label={ct("schemes.editing")} className="flex min-w-0 gap-1 overflow-x-auto border-b">
      {KINDS.map(k => <button key={k} type="button" role="tab" id={`schemes-tab-${k}`} aria-controls="schemes-panel" aria-selected={kind === k} data-kind-tab={k} onClick={() => switchKind(k)}
        className={cn("relative inline-flex min-h-11 shrink-0 items-center gap-1.5 rounded-t-md px-3 text-sm font-medium transition-colors sm:min-h-10",
          "after:absolute after:inset-x-2 after:-bottom-px after:h-[3px] after:rounded-full after:transition-colors",
          kind === k ? "text-foreground after:bg-primary" : "text-muted-foreground after:bg-transparent hover:bg-accent/60 hover:text-foreground")}>
        <KindIcon kind={k} className={cn("size-4", kind !== k && "opacity-70")} />{ct(`kind.${k}`)}
      </button>)}
    </div>
    <div role="tabpanel" id="schemes-panel" aria-labelledby={`schemes-tab-${kind}`} className="flex min-w-0 flex-col gap-4">
    {!canManage && <p role="status" className="text-sm text-muted-foreground">{ct("schemes.readOnly")}</p>}
    {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
    {drafted && <p role="status" data-drafted className="rounded-md border border-primary/30 bg-primary/5 px-3 py-2 text-sm">{ct("schemes.drafted")}</p>}

    <section aria-labelledby="schemes-fields" className="flex min-w-0 flex-col gap-3 rounded-lg border p-4">
      <SectionHeading id="schemes-fields" step={1} title={ct("schemes.fields")} help={ct("schemes.fieldsHelp", { kind: kindName })}
        ai={canManage ? <DraftBox id="draft-fields" placeholder={ct("schemes.fieldsExample")} busy={busy} onDraft={text => draft("fields", text)} /> : null} />
      {fields.length ? <div className="flex min-w-0 flex-col gap-2">
        <div aria-hidden className="hidden grid-cols-[minmax(0,2fr)_minmax(0,1fr)_5rem_minmax(0,2fr)_auto] gap-2 px-2 text-xs text-muted-foreground sm:grid">
          <span>{ct("schemes.fieldName")}</span><span>{ct("schemes.fieldType")}</span><span>{ct("schemes.required")}</span><span>{ct("schemes.fieldDetail")}</span><span className="w-[6.5rem]" />
        </div>
        <ol className="flex min-w-0 flex-col gap-2">
          {fields.map((field, i) => <FieldEditor key={i} index={i} field={field} count={fields.length} readOnly={readOnly}
            onChange={next => setFields(rows => rows.map((r, j) => j === i ? next : r))}
            onMove={step => setFields(rows => { const out = [...rows]; [out[i], out[i + step]] = [out[i + step]!, out[i]!]; return out; })}
            onRemove={() => setFields(rows => rows.filter((_, j) => j !== i))} />)}
        </ol>
      </div> : <p className="rounded-md border border-dashed px-3 py-4 text-sm text-muted-foreground">{ct("schemes.noFields")}</p>}
      {canManage && fields.length < 30 && <div><Button type="button" variant="outline" size="sm" className="min-h-11 sm:min-h-8" disabled={readOnly} onClick={addField}>
        <Plus className="size-4" />{ct("schemes.addField")}
      </Button></div>}
    </section>

    <section aria-labelledby="schemes-workflow" className="flex min-w-0 flex-col gap-3 rounded-lg border p-4">
      <SectionHeading id="schemes-workflow" step={2} title={ct("schemes.workflow")} help={ct("schemes.workflowIntro", { kind: kindName })}
        ai={canManage ? <DraftBox id="draft-workflow" placeholder={ct("schemes.workflowExample")} busy={busy} onDraft={text => draft("workflow", text)} /> : null} />
      <div role="radiogroup" aria-labelledby="schemes-workflow" className="grid min-w-0 gap-2 sm:grid-cols-2">
        {(["builtin", "custom"] as const).map(mode => {
          const active = mode === "custom" ? !!workflow : !workflow;
          return <label key={mode} className={cn("flex min-h-11 cursor-pointer items-start gap-2 rounded-md border p-3 text-sm", active && "border-primary bg-primary/5", readOnly && "cursor-default")}>
            <input type="radio" name="schemes-workflow-mode" className="mt-0.5 size-4" data-workflow-mode={mode} checked={active} disabled={readOnly}
              onChange={() => setWorkflow(mode === "custom" ? builtInWorkflow(kind) : null)} />
            <span className="flex min-w-0 flex-col gap-0.5"><span className="font-medium">{ct(mode === "custom" ? "schemes.customMode" : "schemes.builtInMode")}</span>
              <span className="text-xs text-muted-foreground">{ct(mode === "custom" ? "schemes.customModeHelp" : "schemes.builtInModeHelp")}</span></span>
          </label>;
        })}
      </div>
      {workflow ? <WorkflowEditor workflow={workflow} readOnly={readOnly} onChange={setWorkflow} /> : <FlowPreview workflow={builtInWorkflow(kind)} />}
    </section>

    </div>

    {canManage && <div className="sticky bottom-0 z-10 -mx-1 flex items-center justify-end gap-2 border-t bg-background/95 px-1 py-2 backdrop-blur">
      {dirty && <span className="mr-auto hidden text-sm text-muted-foreground sm:inline" data-unsaved>{ct("schemes.unsaved", { kind: kindName })}</span>}
      <Button type="button" variant="outline" className="min-h-11 sm:min-h-9" disabled={busy || !dirty} onClick={reset}>{ct("schemes.discardButton")}</Button>
      <Button type="button" className="min-h-11 sm:min-h-9" data-save-scheme disabled={busy || !dirty} onClick={() => void save()}>{ct("schemes.saveKind", { kind: kindName })}</Button>
    </div>}
  </div>;
}

function SectionHeading({ id, step, title, help, ai }: { id: string; step: number; title: string; help: string; ai: ReactNode }) {
  return <div className="flex min-w-0 flex-col gap-2">
    <div className="flex min-w-0 flex-wrap items-start gap-2">
      <span aria-hidden className="flex size-6 shrink-0 items-center justify-center rounded-full bg-muted text-xs font-semibold">{step}</span>
      <div className="min-w-0 flex-1">
        <h2 id={id} className="text-sm font-semibold">{title}</h2>
        <p className="text-sm text-muted-foreground">{help}</p>
      </div>
    </div>
    {ai}
  </div>;
}

/** AI help, folded behind a button: one sentence in, a draft out (not saved). */
function DraftBox({ id, placeholder, busy, onDraft }: { id: string; placeholder: string; busy: boolean; onDraft: (text: string) => Promise<boolean> }) {
  const [open, setOpen] = useState(false);
  const [text, setText] = useState("");
  const run = async () => { if (text.trim() && await onDraft(text.trim())) { setText(""); setOpen(false); } };
  if (!open) return <div><Button type="button" variant="ghost" size="sm" className="min-h-11 text-primary sm:min-h-8" data-open-draft={id} onClick={() => setOpen(true)}><Sparkles className="size-4" />{ct("schemes.aiOpen")}</Button></div>;
  return <div className="flex min-w-0 flex-col gap-2 rounded-md border border-primary/30 bg-primary/5 p-3">
    <div className="flex items-start gap-2">
      <label htmlFor={id} className="min-w-0 flex-1 text-sm">{ct("schemes.aiPrompt")}</label>
      <Button type="button" variant="ghost" size="icon" className="size-11 shrink-0 sm:size-7" aria-label={commonText("common.close")} onClick={() => setOpen(false)}><X className="size-4" /></Button>
    </div>
    <div className="flex min-w-0 flex-col gap-2 sm:flex-row">
      <Input id={id} autoFocus className="min-h-11 bg-background sm:min-h-9" maxLength={2000} placeholder={placeholder} value={text} onChange={event => setText(event.target.value)}
        onKeyDown={event => { if (event.key === "Enter" && !event.nativeEvent.isComposing) { event.preventDefault(); void run(); } }} />
      <Button type="button" className="min-h-11 shrink-0 sm:min-h-9" data-draft={id} disabled={busy || !text.trim()} onClick={() => void run()}><Sparkles className="size-4" />{ct("schemes.draft")}</Button>
    </div>
  </div>;
}

function RowButtons({ index, count, readOnly, label, onMove, onRemove }: { index: number; count: number; readOnly: boolean; label: string; onMove: (step: number) => void; onRemove: () => void }) {
  const icon = "size-11 sm:size-8";
  return <div className="flex shrink-0 items-center gap-0.5">
    <Button type="button" variant="ghost" size="icon" className={icon} aria-label={`${ct("schemes.up")} ${label}`} disabled={readOnly || index === 0} onClick={() => onMove(-1)}><ArrowUp className="size-4" /></Button>
    <Button type="button" variant="ghost" size="icon" className={icon} aria-label={`${ct("schemes.down")} ${label}`} disabled={readOnly || index === count - 1} onClick={() => onMove(1)}><ArrowDown className="size-4" /></Button>
    <Button type="button" variant="ghost" size="icon" className={cn(icon, "text-destructive")} aria-label={`${commonText("common.delete")} ${label}`} disabled={readOnly} onClick={onRemove}><Trash2 className="size-4" /></Button>
  </div>;
}

/** One compact row per field: name, type, required, then what the type needs. */
function FieldEditor({ index, field, count, readOnly, onChange, onMove, onRemove }: {
  index: number; field: FieldRow; count: number; readOnly: boolean;
  onChange: (field: FieldRow) => void; onMove: (step: number) => void; onRemove: () => void;
}) {
  const id = (part: string) => `scheme-field-${index}-${part}`;
  const patch = (values: Partial<FieldRow>) => onChange({ ...field, ...values });
  const name = field.name || ct("schemes.fieldName");
  return <li data-field-row={index} className="grid min-w-0 grid-cols-1 items-center gap-2 rounded-md border bg-muted/20 p-2 sm:grid-cols-[minmax(0,2fr)_minmax(0,1fr)_5rem_minmax(0,2fr)_auto]">
    <Input id={id("name")} aria-label={ct("schemes.fieldName")} placeholder={ct("schemes.fieldNamePlaceholder")} className="min-h-11 bg-background sm:min-h-9" maxLength={60} value={field.name} readOnly={readOnly} onChange={event => patch({ name: event.target.value })} />
    <select id={id("type")} aria-label={ct("schemes.fieldType")} className={control} value={field.type} disabled={readOnly} onChange={event => patch({ type: event.target.value as FieldType })}>
      {FIELD_TYPES.map(type => <option key={type} value={type}>{ct(`schemes.type.${type}`)}</option>)}
    </select>
    <label className="inline-flex min-h-11 items-center gap-2 text-sm sm:min-h-9">
      <input type="checkbox" className="size-4" checked={field.required} disabled={readOnly} onChange={event => patch({ required: event.target.checked })} />{ct("schemes.required")}
    </label>
    <div className="min-w-0">
      {field.type === "text" ? <Input id={id("max")} type="number" min={1} max={MAX_TEXT} aria-label={`${ct("schemes.maxLength")} (1–${MAX_TEXT})`} title={ct("schemes.maxLength")} className="min-h-11 bg-background sm:min-h-9"
          value={field.max_length || ""} readOnly={readOnly} onChange={event => patch({ max_length: Math.min(MAX_TEXT, Math.max(0, Math.round(Number(event.target.value) || 0))) })} />
        : isChoice(field.type) ? <Input id={id("options")} aria-label={ct("schemes.options")} placeholder={ct("schemes.optionsPlaceholder")} className="min-h-11 bg-background sm:min-h-9" value={field.optionsText} readOnly={readOnly} onChange={event => patch({ optionsText: event.target.value })} />
        : <span className="text-xs text-muted-foreground">—</span>}
    </div>
    <RowButtons index={index} count={count} readOnly={readOnly} label={name} onMove={onMove} onRemove={onRemove} />
  </li>;
}

/** The statuses in order, each with where it may go next. */
function FlowPreview({ workflow }: { workflow: Workflow }) {
  return <div className="flex min-w-0 flex-col gap-2" data-flow-preview>
    <ol className="flex min-w-0 flex-wrap items-center gap-1.5">
      {workflow.statuses.map((stage, i) => <li key={stage.key} className="inline-flex items-center gap-1.5">
        {i > 0 && <ArrowRight aria-hidden className="size-3.5 text-muted-foreground" />}
        <span className="rounded-full border bg-background px-2.5 py-0.5 text-sm">{stage.name}</span>
      </li>)}
    </ol>
    <ul className="flex min-w-0 flex-col gap-1 text-xs text-muted-foreground">
      {workflow.statuses.map(stage => {
        const next = workflow.transitions.filter(t => t.from === stage.key).map(t => workflow.statuses.find(s => s.key === t.to)?.name ?? t.to);
        return <li key={stage.key}>{ct("schemes.movesLine", { from: stage.name, to: next.join(" / ") || "—" })}</li>;
      })}
    </ul>
  </div>;
}

function WorkflowEditor({ workflow, readOnly, onChange }: { workflow: Workflow; readOnly: boolean; onChange: (workflow: Workflow) => void }) {
  const refs = workflow.statuses.map(refOf);
  const setStatuses = (statuses: Stage[], rename?: (ref: string) => string | null) => {
    const transitions = rename ? workflow.transitions.flatMap(t => { const from = rename(t.from), to = rename(t.to); return from && to ? [{ from, to }] : []; }) : workflow.transitions;
    onChange({ statuses, transitions });
  };
  // Unsaved rows are referenced by position; moving or removing one renumbers them.
  const reindex = (order: number[]) => {
    const map = new Map(order.map((old, i) => [refs[old]!, refOf(workflow.statuses[old]!, i)]));
    return (ref: string) => map.get(ref) ?? null;
  };
  const move = (i: number, step: number) => {
    const order = workflow.statuses.map((_, j) => j);
    [order[i], order[i + step]] = [order[i + step]!, order[i]!];
    setStatuses(order.map(j => workflow.statuses[j]!), reindex(order));
  };
  const remove = (i: number) => {
    const order = workflow.statuses.map((_, j) => j).filter(j => j !== i);
    setStatuses(order.map(j => workflow.statuses[j]!), reindex(order));
  };
  const allowed = (from: string, to: string) => workflow.transitions.some(t => t.from === from && t.to === to);
  const toggle = (from: string, to: string) => onChange({ ...workflow, transitions: allowed(from, to) ? workflow.transitions.filter(t => !(t.from === from && t.to === to)) : [...workflow.transitions, { from, to }] });
  return <div className="flex min-w-0 flex-col gap-3">
    <p className="text-xs text-muted-foreground">{ct("schemes.workflowHelp")}</p>
    <ol className="flex min-w-0 flex-col gap-2">
      {workflow.statuses.map((stage, i) => <li key={refs[i]} data-status-row={i} className="flex min-w-0 flex-col gap-2 rounded-md border bg-muted/20 p-2">
        <div className="grid min-w-0 grid-cols-1 items-center gap-2 sm:grid-cols-[1.5rem_minmax(0,2fr)_minmax(0,1fr)_auto]">
          <span aria-hidden className="hidden text-center text-xs text-muted-foreground sm:block">{i + 1}</span>
          <Input id={`scheme-status-${i}-name`} aria-label={i === 0 ? `${ct("schemes.statusName")} · ${ct("schemes.initial")}` : ct("schemes.statusName")} placeholder={ct("schemes.statusName")}
            className="min-h-11 bg-background sm:min-h-9" maxLength={40} value={stage.name} readOnly={readOnly} onChange={event => setStatuses(workflow.statuses.map((s, j) => j === i ? { ...s, name: event.target.value } : s))} />
          <label className="flex min-w-0 items-center gap-2 text-xs text-muted-foreground">
            <span className="shrink-0">{ct("schemes.category")}</span>
            <select id={`scheme-status-${i}-category`} className={control} value={stage.category} disabled={readOnly} onChange={event => setStatuses(workflow.statuses.map((s, j) => j === i ? { ...s, category: event.target.value as Status } : s))}>
              {STATUSES.map(status => <option key={status} value={status}>{ct(`status.${status}`)}</option>)}
            </select>
          </label>
          <RowButtons index={i} count={workflow.statuses.length} readOnly={readOnly || workflow.statuses.length <= 2} label={stage.name} onMove={step => move(i, step)} onRemove={() => remove(i)} />
        </div>
        <div className="flex min-w-0 flex-wrap items-center gap-1.5 sm:pl-8" role="group" aria-label={ct("schemes.movesFrom", { from: stage.name || "—" })}>
          <span className="text-xs text-muted-foreground">{i === 0 ? `${ct("schemes.initial")} · ` : ""}{ct("schemes.canMoveTo")}</span>
          {workflow.statuses.map((to, j) => i === j ? null : <button key={refs[j]} type="button" data-move-cell={`${i}-${j}`} aria-pressed={allowed(refs[i]!, refs[j]!)} disabled={readOnly}
            aria-label={`${stage.name} → ${to.name}`} onClick={() => toggle(refs[i]!, refs[j]!)}
            className={cn("min-h-11 rounded-full border px-2.5 text-xs sm:min-h-7", allowed(refs[i]!, refs[j]!) ? "border-primary bg-primary text-primary-foreground" : "bg-background text-muted-foreground hover:bg-accent")}>
            {to.name || "—"}
          </button>)}
        </div>
      </li>)}
    </ol>
    {workflow.statuses[0] && workflow.statuses[0].category !== "todo" && <p role="status" className="text-sm text-destructive">{ct("schemes.initialTodo")}</p>}
    {workflow.statuses.length < 20 && <div><Button type="button" variant="outline" size="sm" className="min-h-11 sm:min-h-8" disabled={readOnly}
      onClick={() => setStatuses([...workflow.statuses, { key: "", name: "", category: "in_progress" }])}><Plus className="size-4" />{ct("schemes.addStatus")}</Button></div>}
  </div>;
}
