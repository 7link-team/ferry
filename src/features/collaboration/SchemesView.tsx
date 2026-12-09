import { ArrowDown, ArrowUp, Plus, Sparkles, Trash2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";
import { cn } from "cn";
import { errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { collaborationApi } from "./api";
import { FormField as Field } from "./FormField";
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
 * Custom fields and status workflows per work item type. A sentence drafts
 * either one; the draft fills the editor, and nothing is stored until Save.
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

  return <div className="flex min-w-0 flex-col gap-4 pb-4" data-schemes>
    <p className="max-w-3xl text-sm text-muted-foreground">{ct("schemes.help")}</p>
    <div role="tablist" aria-label={ct("kind")} className="flex min-w-0 flex-wrap gap-1">
      {KINDS.map(k => <button key={k} type="button" role="tab" aria-selected={kind === k} data-kind-tab={k} onClick={() => switchKind(k)}
        className={cn("inline-flex min-h-11 items-center gap-1.5 rounded-md border px-3 text-sm sm:min-h-9", kind === k ? "border-primary bg-primary text-primary-foreground" : "bg-background hover:bg-accent")}>
        <KindIcon kind={k} className={cn("size-4", kind === k && "text-primary-foreground")} />{ct(`kind.${k}`)}
      </button>)}
    </div>
    {!canManage && <p role="status" className="text-sm text-muted-foreground">{ct("schemes.readOnly")}</p>}
    {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
    {drafted && <p role="status" data-drafted className="rounded-md border border-primary/30 bg-primary/5 px-3 py-2 text-sm">{ct("schemes.drafted")}</p>}

    <section aria-labelledby="schemes-fields" className="flex min-w-0 flex-col gap-3 rounded-lg border p-3">
      <h2 id="schemes-fields" className="text-sm font-semibold">{ct("schemes.fields")}</h2>
      {canManage && <DraftBox id="draft-fields" placeholder={ct("schemes.fieldsExample")} busy={busy} onDraft={text => draft("fields", text)} />}
      {!fields.length && <p className="text-sm text-muted-foreground">{ct("schemes.noFields")}</p>}
      <ol className="flex min-w-0 flex-col gap-3">
        {fields.map((field, i) => <FieldEditor key={i} index={i} field={field} count={fields.length} readOnly={readOnly}
          onChange={next => setFields(rows => rows.map((r, j) => j === i ? next : r))}
          onMove={step => setFields(rows => { const out = [...rows]; [out[i], out[i + step]] = [out[i + step]!, out[i]!]; return out; })}
          onRemove={() => setFields(rows => rows.filter((_, j) => j !== i))} />)}
      </ol>
      {canManage && fields.length < 30 && <div><Button type="button" variant="outline" size="sm" className="min-h-11 sm:min-h-8" disabled={readOnly}
        onClick={() => setFields(rows => [...rows, { key: "", name: "", type: "text", required: false, max_length: DEFAULT_TEXT, options: [], optionsText: "" }])}>
        <Plus className="size-4" />{ct("schemes.addField")}
      </Button></div>}
    </section>

    <section aria-labelledby="schemes-workflow" className="flex min-w-0 flex-col gap-3 rounded-lg border p-3">
      <h2 id="schemes-workflow" className="text-sm font-semibold">{ct("schemes.workflow")}</h2>
      {canManage && <DraftBox id="draft-workflow" placeholder={ct("schemes.workflowExample")} busy={busy} onDraft={text => draft("workflow", text)} />}
      <label className="inline-flex min-h-11 items-center gap-2 text-sm sm:min-h-8">
        <input type="checkbox" className="size-4" data-custom-workflow checked={!!workflow} disabled={readOnly} onChange={event => setWorkflow(event.target.checked ? builtInWorkflow(kind) : null)} />
        {ct("schemes.useWorkflow")}
      </label>
      {!workflow ? <p className="text-sm text-muted-foreground">{ct("schemes.builtIn")}</p> : <WorkflowEditor workflow={workflow} readOnly={readOnly} onChange={setWorkflow} />}
    </section>

    {canManage && <div className="flex flex-wrap justify-end gap-2">
      <Button type="button" variant="outline" className="min-h-11 sm:min-h-9" disabled={busy || !dirty} onClick={reset}>{ct("schemes.discardButton")}</Button>
      <Button type="button" className="min-h-11 sm:min-h-9" data-save-scheme disabled={busy || !dirty} onClick={() => void save()}>{commonText("common.save")}</Button>
    </div>}
  </div>;
}

/** One sentence in, a draft out (not saved). */
function DraftBox({ id, placeholder, busy, onDraft }: { id: string; placeholder: string; busy: boolean; onDraft: (text: string) => Promise<boolean> }) {
  const [text, setText] = useState("");
  const run = async () => { if (text.trim() && await onDraft(text.trim())) setText(""); };
  return <Field id={id} label={ct("schemes.describe")} help={ct("schemes.describeHelp")} count={{ value: text, max: 2000 }}>
    <div className="flex min-w-0 flex-col gap-2 sm:flex-row">
      <Input id={id} className="min-h-11 sm:min-h-9" maxLength={2000} placeholder={placeholder} value={text} onChange={event => setText(event.target.value)}
        onKeyDown={event => { if (event.key === "Enter" && !event.nativeEvent.isComposing) { event.preventDefault(); void run(); } }} />
      <Button type="button" variant="outline" className="min-h-11 shrink-0 sm:min-h-9" data-draft={id} disabled={busy || !text.trim()} onClick={() => void run()}><Sparkles className="size-4" />{ct("schemes.draft")}</Button>
    </div>
  </Field>;
}

function RowButtons({ index, count, readOnly, label, onMove, onRemove }: { index: number; count: number; readOnly: boolean; label: string; onMove: (step: number) => void; onRemove: () => void }) {
  const icon = "size-11 sm:size-8";
  return <div className="flex shrink-0 items-center gap-1">
    <Button type="button" variant="ghost" size="icon" className={icon} aria-label={`${ct("schemes.up")} ${label}`} disabled={readOnly || index === 0} onClick={() => onMove(-1)}><ArrowUp className="size-4" /></Button>
    <Button type="button" variant="ghost" size="icon" className={icon} aria-label={`${ct("schemes.down")} ${label}`} disabled={readOnly || index === count - 1} onClick={() => onMove(1)}><ArrowDown className="size-4" /></Button>
    <Button type="button" variant="ghost" size="icon" className={cn(icon, "text-destructive")} aria-label={`${commonText("common.delete")} ${label}`} disabled={readOnly} onClick={onRemove}><Trash2 className="size-4" /></Button>
  </div>;
}

function FieldEditor({ index, field, count, readOnly, onChange, onMove, onRemove }: {
  index: number; field: FieldRow; count: number; readOnly: boolean;
  onChange: (field: FieldRow) => void; onMove: (step: number) => void; onRemove: () => void;
}) {
  const id = (part: string) => `scheme-field-${index}-${part}`;
  const patch = (values: Partial<FieldRow>) => onChange({ ...field, ...values });
  return <li data-field-row={index} className="grid min-w-0 grid-cols-1 gap-2 rounded-md border bg-muted/20 p-2 sm:grid-cols-[minmax(0,2fr)_minmax(0,1fr)_auto] sm:items-end">
    <Field id={id("name")} label={ct("schemes.fieldName")} required count={{ value: field.name, max: 60 }}>
      <Input id={id("name")} className="min-h-11 sm:min-h-9" maxLength={60} value={field.name} readOnly={readOnly} onChange={event => patch({ name: event.target.value })} />
    </Field>
    <Field id={id("type")} label={ct("schemes.fieldType")} required>
      <select id={id("type")} className={control} value={field.type} disabled={readOnly} onChange={event => patch({ type: event.target.value as FieldType })}>
        {FIELD_TYPES.map(type => <option key={type} value={type}>{ct(`schemes.type.${type}`)}</option>)}
      </select>
    </Field>
    <RowButtons index={index} count={count} readOnly={readOnly} label={field.name} onMove={onMove} onRemove={onRemove} />
    <div className="flex min-w-0 flex-wrap items-end gap-3 sm:col-span-3">
      <label className="inline-flex min-h-11 items-center gap-2 text-sm sm:min-h-9">
        <input type="checkbox" className="size-4" checked={field.required} disabled={readOnly} onChange={event => patch({ required: event.target.checked })} />{ct("schemes.required")}
      </label>
      {field.type === "text" && <div className="w-40"><Field id={id("max")} label={ct("schemes.maxLength")} help={`1–${MAX_TEXT}`}>
        <Input id={id("max")} type="number" min={1} max={MAX_TEXT} className="min-h-11 sm:min-h-9" value={field.max_length || ""} readOnly={readOnly}
          onChange={event => patch({ max_length: Math.min(MAX_TEXT, Math.max(0, Math.round(Number(event.target.value) || 0))) })} />
      </Field></div>}
      {isChoice(field.type) && <div className="min-w-0 flex-1"><Field id={id("options")} label={ct("schemes.options")} required help={ct("schemes.optionsHelp")}>
        <Input id={id("options")} className="min-h-11 sm:min-h-9" value={field.optionsText} readOnly={readOnly} onChange={event => patch({ optionsText: event.target.value })} />
      </Field></div>}
      {field.key && <span className="ml-auto self-center font-mono text-xs text-muted-foreground" title={ct("schemes.key")}>{field.key}</span>}
    </div>
  </li>;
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
      {workflow.statuses.map((stage, i) => <li key={refs[i]} data-status-row={i} className="grid min-w-0 grid-cols-1 gap-2 rounded-md border bg-muted/20 p-2 sm:grid-cols-[minmax(0,2fr)_minmax(0,1fr)_auto] sm:items-end">
        <Field id={`scheme-status-${i}-name`} label={i === 0 ? `${ct("schemes.statusName")} · ${ct("schemes.initial")}` : ct("schemes.statusName")} required count={{ value: stage.name, max: 40 }}>
          <Input id={`scheme-status-${i}-name`} className="min-h-11 sm:min-h-9" maxLength={40} value={stage.name} readOnly={readOnly} onChange={event => setStatuses(workflow.statuses.map((s, j) => j === i ? { ...s, name: event.target.value } : s))} />
        </Field>
        <Field id={`scheme-status-${i}-category`} label={ct("schemes.category")} required>
          <select id={`scheme-status-${i}-category`} className={control} value={stage.category} disabled={readOnly} onChange={event => setStatuses(workflow.statuses.map((s, j) => j === i ? { ...s, category: event.target.value as Status } : s))}>
            {STATUSES.map(status => <option key={status} value={status}>{ct(`status.${status}`)}</option>)}
          </select>
        </Field>
        <RowButtons index={i} count={workflow.statuses.length} readOnly={readOnly || workflow.statuses.length <= 2} label={stage.name} onMove={step => move(i, step)} onRemove={() => remove(i)} />
      </li>)}
    </ol>
    {workflow.statuses[0] && workflow.statuses[0].category !== "todo" && <p role="status" className="text-sm text-destructive">{ct("schemes.initialTodo")}</p>}
    {workflow.statuses.length < 20 && <div><Button type="button" variant="outline" size="sm" className="min-h-11 sm:min-h-8" disabled={readOnly}
      onClick={() => setStatuses([...workflow.statuses, { key: "", name: "", category: "in_progress" }])}><Plus className="size-4" />{ct("schemes.addStatus")}</Button></div>}
    <div className="min-w-0">
      <h3 className="mb-1 text-sm font-medium">{ct("schemes.moves")}</h3>
      <p className="mb-2 text-xs text-muted-foreground">{ct("schemes.movesHelp")}</p>
      <div className="max-w-full overflow-x-auto rounded-md border" data-moves>
        {/* A from × to grid of checkboxes (rows: from; columns: to). */}
        <div role="table" aria-label={ct("schemes.moves")} className="grid w-max text-sm" style={{ gridTemplateColumns: `minmax(6rem, 9rem) repeat(${workflow.statuses.length}, minmax(4.5rem, 7rem))` }}>
          <div role="row" className="contents">
            <span role="columnheader" className="sticky left-0 bg-background px-2 py-1 text-xs text-muted-foreground">{ct("schemes.from")} \ {ct("schemes.to")}</span>
            {workflow.statuses.map((s, j) => <span key={refs[j]} role="columnheader" className="truncate px-2 py-1 text-center text-xs font-medium" title={s.name}>{s.name || "—"}</span>)}
          </div>
          {workflow.statuses.map((from, i) => <div key={refs[i]} role="row" className="contents">
            <span role="rowheader" className="sticky left-0 truncate border-t bg-background px-2 py-1 text-xs font-medium" title={from.name}>{from.name || "—"}</span>
            {workflow.statuses.map((to, j) => <span key={refs[j]} role="cell" className="flex min-h-11 items-center justify-center border-t px-2 sm:min-h-8">
              {i === j ? <span aria-hidden className="text-muted-foreground">·</span> : <input type="checkbox" className="size-4" aria-label={`${from.name} → ${to.name}`} data-move-cell={`${i}-${j}`}
                checked={allowed(refs[i]!, refs[j]!)} disabled={readOnly} onChange={() => toggle(refs[i]!, refs[j]!)} />}
            </span>)}
          </div>)}
        </div>
      </div>
    </div>
  </div>;
}
