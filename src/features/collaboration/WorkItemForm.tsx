import { X } from "lucide-react";
import { Input } from "../../shared/ui/input";
import { MarkdownField } from "./MarkdownField";
import { FormField as Field } from "./FormField";
import { AssigneePicker, assigneeValue, parseAssignee } from "./AssigneePicker";
import type { WorkItemInput } from "./api";
import { ct, hours, KINDS, PRIORITIES, SEVERITIES, type Assignee, type FieldDef, type Iteration, type Kind, type Milestone, type WorkItem, isContainer } from "./types";

export type Draft = Required<Pick<WorkItemInput, "kind" | "parent_id" | "title" | "description" | "priority" | "severity" | "assignee_kind" | "assignee_id" | "start_date" | "due_date" | "estimate_minutes" | "blocked_reason" | "iteration_id" | "milestone_id">> & {
  /** `kind:id` values, sorted as the server keeps them. */
  collaborators: string[];
  /** Custom field values by field key. */
  custom_fields: Record<string, unknown>;
  transition_to?: string | undefined;
};
const sortPeople = (values: string[]) => [...new Set(values)].sort((a, b) => {
  const [ka, ia] = a.split(":"), [kb, ib] = b.split(":");
  return ka! === kb! ? (BigInt(ia!) < BigInt(ib!) ? -1 : BigInt(ia!) > BigInt(ib!) ? 1 : 0) : ka! < kb! ? -1 : 1;
});

export const blankDraft = (kind: Kind = "task", parent_id = "0"): Draft => ({
  kind, parent_id, title: "", description: "", priority: "medium", severity: kind === "defect" ? "major" : "",
  assignee_kind: "", assignee_id: "0", start_date: "", due_date: "", estimate_minutes: 0, blocked_reason: "",
  iteration_id: "0", milestone_id: "0", collaborators: [], custom_fields: {},
});
export const draftOf = (item: WorkItem): Draft => ({
  kind: item.kind, parent_id: item.parent_id, title: item.title, description: item.description, priority: item.priority,
  severity: item.severity, assignee_kind: item.assignee_kind, assignee_id: item.assignee_id, start_date: item.start_date,
  due_date: item.due_date, estimate_minutes: item.estimate_minutes, blocked_reason: item.blocked_reason,
  iteration_id: item.iteration_id ?? "0", milestone_id: item.milestone_id ?? "0",
  collaborators: sortPeople((item.collaborators ?? []).map(c => `${c.kind}:${c.id}`)),
  custom_fields: item.custom_fields ?? {},
});

/** Changing the type clears what the new type does not use (design §10 字段联动). */
export function switchKind(draft: Draft, kind: Kind): Draft {
  const next = { ...draft, kind };
  // Each type has its own custom fields.
  if (kind !== draft.kind) {
    next.custom_fields = {};
    delete next.transition_to;
  }
  if (kind !== "defect") next.severity = "";
  else if (!next.severity) next.severity = "major";
  if (isContainer(kind)) next.iteration_id = "0"; else next.milestone_id = "0";
  if (isContainer(kind)) {
    next.estimate_minutes = 0;
    if (next.assignee_kind === "agent") Object.assign(next, { assignee_kind: "", assignee_id: "0" });
    next.collaborators = next.collaborators.filter(c => !c.startsWith("agent:"));
  }
  return next;
}

/** Only fields that differ, so a PATCH never overwrites someone else's edit. */
export function changes(before: Draft, after: Draft): WorkItemInput & { transition_to?: string } {
  const { collaborators, custom_fields, ...rest } = after;
  const out = Object.fromEntries(Object.entries(rest).filter(([key, value]) => before[key as keyof Draft] !== value)) as WorkItemInput;
  if (collaborators.join() !== before.collaborators.join()) out.collaborators = toPeople(collaborators);
  const fields = fieldChanges(before.custom_fields, custom_fields);
  if (fields) out.custom_fields = fields;
  return out;
}
/** Changed custom field values; a removed one is sent as null. */
function fieldChanges(before: Record<string, unknown>, after: Record<string, unknown>) {
  const out: Record<string, unknown> = {};
  for (const key of new Set([...Object.keys(before), ...Object.keys(after)]))
    if (JSON.stringify(before[key] ?? null) !== JSON.stringify(after[key] ?? null)) out[key] = after[key] ?? null;
  return Object.keys(out).length ? out : undefined;
}
/** The body for a new item. */
export function input(draft: Draft): WorkItemInput {
  const { custom_fields, collaborators, transition_to: _transition, ...rest } = draft;
  const values = Object.fromEntries(Object.entries(custom_fields).filter(([, value]) => !blank(value)));
  return { ...rest, collaborators: toPeople(collaborators), ...(Object.keys(values).length ? { custom_fields: values } : {}) };
}
const blank = (value: unknown) => value === undefined || value === null || (typeof value === "string" && !value.trim()) || (Array.isArray(value) && !value.length);
/** The first required custom field without a value, if any. */
export const missingField = (fields: FieldDef[], draft: Draft) => fields.find(f => f.required && blank(draft.custom_fields[f.key]));
const toPeople = (values: string[]) => values.map(value => { const [kind, id] = value.split(":"); return { kind: kind!, id: id! }; });

const control = "min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm";

export function WorkItemForm({ workspace, draft, parents, milestones = [], iterations = [], assignees, readOnly, docHref, fields = [], status, onChange }: {
  workspace: string;
  draft: Draft;
  /** Custom fields of the draft's type. */
  fields?: FieldDef[] | undefined;
  /** Where a `doc:` link in the description opens. */
  docHref?: ((id: string) => string) | undefined;
  /** Goals and requirements this item may sit under (the item itself excluded by the caller). */
  parents: WorkItem[];
  milestones?: Milestone[] | undefined;
  iterations?: Iteration[] | undefined;
  assignees: Assignee[];
  readOnly: boolean;
  status?: { current: string; options: { key: string; label: string; disabled: boolean }[]; disabled: boolean } | undefined;
  onChange: (draft: Draft) => void;
}) {
  const patch = (values: Partial<Draft>) => onChange({ ...draft, ...values });
  const goal = isContainer(draft.kind);
  // The breakdown tree: goals under goals, requirements under goals or
  // requirements, tasks and defects under anything (sub-items are added from
  // their parent, which is then listed here too).
  const options = parents.filter(p => draft.kind === "goal" ? p.kind === "goal" : draft.kind === "requirement" ? isContainer(p.kind) : true);
  const owner = assigneeValue(draft.assignee_kind, draft.assignee_id);
  const name = (value: string) => assignees.find(a => `${a.kind}:${a.id}` === value)?.name ?? value;
  const addable = assignees.filter(a => !(goal && a.kind === "agent") && `${a.kind}:${a.id}` !== owner && !draft.collaborators.includes(`${a.kind}:${a.id}`));
  return <div className="grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2">
    <Field id="wi-kind" label={ct("kind")}>
      <select id="wi-kind" className={control} value={draft.kind} disabled={readOnly} onChange={event => onChange(switchKind(draft, event.target.value as Kind))}>
        {KINDS.map(kind => <option key={kind} value={kind}>{ct(`kind.${kind}`)}</option>)}
      </select>
    </Field>
    <Field id="wi-parent" label={ct("parent")}>
      <select id="wi-parent" className={control} value={draft.parent_id} disabled={readOnly} onChange={event => patch({ parent_id: event.target.value })}>
        <option value="0">{ct("none")}</option>
        {options.map(g => <option key={g.id} value={g.id}>#{g.number} {ct(`kind.${g.kind}`)} · {g.title}</option>)}
      </select>
    </Field>
    <Field id="wi-title" label={ct("title")} wide required count={{ value: draft.title, max: 200 }}>
      <Input id="wi-title" className="min-h-11 sm:min-h-9" maxLength={200} required value={draft.title} readOnly={readOnly} onChange={event => patch({ title: event.target.value })} />
    </Field>
    <div className="sm:col-span-2">
      <label htmlFor="wi-description" className="mb-1 block text-sm font-medium">{ct("description")}</label>
      <MarkdownField id="wi-description" workspace={workspace} label={ct("description")} value={draft.description} readOnly={readOnly} docHref={docHref} onChange={description => patch({ description })} />
    </div>
    {status && <Field id="wi-status" label={ct("status")}>
      <select id="wi-status" className={control} value={draft.transition_to ?? status.current}
        disabled={readOnly || status.disabled} onChange={event => {
          const key = event.currentTarget.value;
          if (key === status.current) {
            const next = { ...draft };
            delete next.transition_to;
            onChange(next);
          } else {
            patch({ transition_to: key });
          }
        }}>
        {status.options.map(option => <option key={option.key} value={option.key} disabled={option.disabled}>{option.label}</option>)}
      </select>
    </Field>}
    <Field id="wi-priority" label={ct("priority")}>
      <select id="wi-priority" className={control} value={draft.priority} disabled={readOnly} onChange={event => patch({ priority: event.target.value as Draft["priority"] })}>
        {PRIORITIES.map(p => <option key={p} value={p}>{ct(`priority.${p}`)}</option>)}
      </select>
    </Field>
    {draft.kind === "defect" && <Field id="wi-severity" label={ct("severity")}>
      <select id="wi-severity" className={control} value={draft.severity} disabled={readOnly} onChange={event => patch({ severity: event.target.value })}>
        {SEVERITIES.map(s => <option key={s} value={s}>{ct(`severity.${s}`)}</option>)}
      </select>
    </Field>}
    <Field id="wi-assignee" label={goal ? ct("owner") : ct("assignee")}>
      <AssigneePicker id="wi-assignee" label={goal ? ct("owner") : ct("assignee")} value={assigneeValue(draft.assignee_kind, draft.assignee_id)} options={assignees} membersOnly={goal} disabled={readOnly} onChange={value => patch(parseAssignee(value))} />
    </Field>
    <Field id="wi-collaborators" label={ct("collaborators")} wide help={ct("collaboratorsHelp")}>
      <div className="flex min-w-0 flex-col gap-2" data-collaborators>
        {!!draft.collaborators.length && <ul className="flex min-w-0 flex-wrap gap-1.5">
          {draft.collaborators.map(value => <li key={value} className="inline-flex min-h-8 max-w-full items-center gap-1 rounded-full border bg-muted/40 pl-2.5 text-sm">
            <span className="truncate">{name(value)}{value.startsWith("agent:") ? " · Agent" : ""}</span>
            {!readOnly && <button type="button" aria-label={`${ct("removeCollaborator")} ${name(value)}`} className="flex size-8 items-center justify-center rounded-full hover:bg-accent" onClick={() => patch({ collaborators: draft.collaborators.filter(c => c !== value) })}><X className="size-3.5" /></button>}
          </li>)}
        </ul>}
        {!readOnly && !!addable.length && draft.collaborators.length < 20 && <AssigneePicker id="wi-collaborators" label={ct("addCollaborator")} placeholder={ct("addCollaborator")} value="" options={addable} membersOnly={goal} onChange={value => value && patch({ collaborators: sortPeople([...draft.collaborators, value]) })} />}
      </div>
    </Field>
    {goal ? <Field id="wi-milestone" label={ct("plan.milestone")}>
      <select id="wi-milestone" className={control} value={draft.milestone_id} disabled={readOnly} onChange={event => patch({ milestone_id: event.target.value })}>
        <option value="0">{ct("plan.none")}</option>
        {milestones.filter(m => (m.status !== "done" && m.status !== "cancelled") || m.id === draft.milestone_id).map(m => <option key={m.id} value={m.id}>{m.name}{m.due_date ? ` · ${m.due_date}` : ""}</option>)}
      </select>
    </Field> : <Field id="wi-iteration" label={ct("plan.iteration")}>
      <select id="wi-iteration" className={control} value={draft.iteration_id} disabled={readOnly} onChange={event => patch({ iteration_id: event.target.value })}>
        <option value="0">{ct("plan.unplanned")}</option>
        {iterations.filter(i => i.status !== "done" || i.id === draft.iteration_id).map(i => <option key={i.id} value={i.id}>{i.milestone_name ? `${i.milestone_name} / ` : ""}{i.name} · {i.start_date.slice(5)}–{i.due_date.slice(5)}</option>)}
      </select>
    </Field>}
    <Field id="wi-start" label={ct("start")}>
      <Input id="wi-start" type="date" className="min-h-11 sm:min-h-9" value={draft.start_date} max={draft.due_date || undefined} readOnly={readOnly} onChange={event => patch({ start_date: event.target.value })} />
    </Field>
    <Field id="wi-due" label={ct("due")}>
      <Input id="wi-due" type="date" className="min-h-11 sm:min-h-9" value={draft.due_date} min={draft.start_date || undefined} readOnly={readOnly} onChange={event => patch({ due_date: event.target.value })} />
    </Field>
    {!goal && <Field id="wi-estimate" label={ct("estimate")}>
      <Input id="wi-estimate" type="number" min={0} max={1666} step={0.5} inputMode="decimal" className="min-h-11 sm:min-h-9" value={draft.estimate_minutes ? hours(draft.estimate_minutes) : ""} readOnly={readOnly} onChange={event => patch({ estimate_minutes: Math.max(0, Math.round(Number(event.target.value || 0) * 60)) })} />
    </Field>}
    <Field id="wi-blocked" label={ct("blockedReason")} wide help={ct("blockedReasonHelp")} count={{ value: draft.blocked_reason, max: 500 }}>
      <Input id="wi-blocked" className="min-h-11 sm:min-h-9" maxLength={500} value={draft.blocked_reason} readOnly={readOnly} onChange={event => patch({ blocked_reason: event.target.value })} />
    </Field>
    {fields.map(field => <CustomField key={field.key} field={field} value={draft.custom_fields[field.key]} people={assignees.filter(a => a.kind === "user")} readOnly={readOnly}
      onChange={value => patch({ custom_fields: { ...draft.custom_fields, [field.key]: value } })} />)}
  </div>;
}

/** One custom field, edited by its type. */
function CustomField({ field, value, people, readOnly, onChange }: {
  field: FieldDef;
  value: unknown;
  people: Assignee[];
  readOnly: boolean;
  onChange: (value: unknown) => void;
}) {
  const id = `wi-cf-${field.key}`;
  const text = typeof value === "string" ? value : typeof value === "number" ? String(value) : "";
  const common = { id, label: field.name, required: field.required };
  switch (field.type) {
    case "text":
      return <Field {...common} wide={field.max_length > 200} count={{ value: text, max: field.max_length }}>
        <Input id={id} className="min-h-11 sm:min-h-9" maxLength={field.max_length} required={field.required} value={text} readOnly={readOnly} onChange={event => onChange(event.target.value)} />
      </Field>;
    case "number":
      return <Field {...common}>
        <Input id={id} type="number" inputMode="decimal" className="min-h-11 sm:min-h-9" required={field.required} value={text} readOnly={readOnly}
          onChange={event => onChange(event.target.value === "" || !Number.isFinite(Number(event.target.value)) ? null : Number(event.target.value))} />
      </Field>;
    case "date":
      return <Field {...common}>
        <Input id={id} type="date" className="min-h-11 sm:min-h-9" required={field.required} value={text} readOnly={readOnly} onChange={event => onChange(event.target.value || null)} />
      </Field>;
    case "select":
      return <Field {...common}>
        <select id={id} className={control} value={text} disabled={readOnly} onChange={event => onChange(event.target.value || null)}>
          <option value="">{ct("none")}</option>
          {field.options.map(option => <option key={option} value={option}>{option}</option>)}
          {text && !field.options.includes(text) && <option value={text}>{text}</option>}
        </select>
      </Field>;
    case "user":
      return <Field {...common}>
        <select id={id} className={control} value={text} disabled={readOnly} onChange={event => onChange(event.target.value || null)}>
          <option value="">{ct("none")}</option>
          {people.map(person => <option key={person.id} value={person.id}>{person.name}</option>)}
          {text && !people.some(person => person.id === text) && <option value={text}>{text}</option>}
        </select>
      </Field>;
    case "multi_select": {
      const picked = Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : [];
      return <Field {...common} wide>
        <div id={id} role="group" aria-label={field.name} className="flex min-w-0 flex-wrap gap-x-4 gap-y-1">
          {field.options.map(option => <label key={option} className="inline-flex min-h-11 items-center gap-2 text-sm sm:min-h-8">
            <input type="checkbox" className="size-4" checked={picked.includes(option)} disabled={readOnly}
              onChange={event => onChange(event.target.checked ? field.options.filter(o => o === option || picked.includes(o)) : picked.filter(o => o !== option))} />
            {option}
          </label>)}
        </div>
      </Field>;
    }
  }
}
