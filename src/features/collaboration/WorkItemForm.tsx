import { X } from "lucide-react";
import type { ReactNode } from "react";
import { Input } from "../../shared/ui/input";
import { MarkdownField } from "./MarkdownField";
import { AssigneePicker, assigneeValue, parseAssignee } from "./AssigneePicker";
import type { WorkItemInput } from "./api";
import { ct, hours, KINDS, PRIORITIES, SEVERITIES, type Assignee, type Iteration, type Kind, type Milestone, type WorkItem, isContainer } from "./types";

export type Draft = Required<Pick<WorkItemInput, "kind" | "parent_id" | "title" | "description" | "priority" | "severity" | "assignee_kind" | "assignee_id" | "start_date" | "due_date" | "estimate_minutes" | "blocked_reason" | "iteration_id" | "milestone_id">> & {
  /** `kind:id` values, sorted as the server keeps them. */
  collaborators: string[];
};
const sortPeople = (values: string[]) => [...new Set(values)].sort((a, b) => {
  const [ka, ia] = a.split(":"), [kb, ib] = b.split(":");
  return ka! === kb! ? (BigInt(ia!) < BigInt(ib!) ? -1 : BigInt(ia!) > BigInt(ib!) ? 1 : 0) : ka! < kb! ? -1 : 1;
});

export const blankDraft = (kind: Kind = "task", parent_id = "0"): Draft => ({
  kind, parent_id, title: "", description: "", priority: "medium", severity: kind === "defect" ? "major" : "",
  assignee_kind: "", assignee_id: "0", start_date: "", due_date: "", estimate_minutes: 0, blocked_reason: "",
  iteration_id: "0", milestone_id: "0", collaborators: [],
});
export const draftOf = (item: WorkItem): Draft => ({
  kind: item.kind, parent_id: item.parent_id, title: item.title, description: item.description, priority: item.priority,
  severity: item.severity, assignee_kind: item.assignee_kind, assignee_id: item.assignee_id, start_date: item.start_date,
  due_date: item.due_date, estimate_minutes: item.estimate_minutes, blocked_reason: item.blocked_reason,
  iteration_id: item.iteration_id ?? "0", milestone_id: item.milestone_id ?? "0",
  collaborators: sortPeople((item.collaborators ?? []).map(c => `${c.kind}:${c.id}`)),
});

/** Changing the type clears what the new type does not use (design §10 字段联动). */
export function switchKind(draft: Draft, kind: Kind): Draft {
  const next = { ...draft, kind };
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
export function changes(before: Draft, after: Draft): WorkItemInput {
  const { collaborators, ...rest } = after;
  const out = Object.fromEntries(Object.entries(rest).filter(([key, value]) => before[key as keyof Draft] !== value)) as WorkItemInput;
  if (collaborators.join() !== before.collaborators.join()) out.collaborators = toPeople(collaborators);
  return out;
}
/** The body for a new item. */
export function input(draft: Draft): WorkItemInput {
  return { ...draft, collaborators: toPeople(draft.collaborators) };
}
const toPeople = (values: string[]) => values.map(value => { const [kind, id] = value.split(":"); return { kind: kind!, id: id! }; });

function Field({ id, label, children, wide = false, help }: { id: string; label: string; children: ReactNode; wide?: boolean; help?: string }) {
  return <div className={wide ? "sm:col-span-2" : undefined}>
    <label htmlFor={id} className="mb-1 block text-sm font-medium">{label}</label>
    {children}
    {help && <p className="mt-1 text-xs text-muted-foreground">{help}</p>}
  </div>;
}
const control = "min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm";

export function WorkItemForm({ workspace, draft, parents, milestones = [], iterations = [], assignees, readOnly, docHref, onChange }: {
  workspace: string;
  draft: Draft;
  /** Where a `doc:` link in the description opens. */
  docHref?: ((id: string) => string) | undefined;
  /** Goals and requirements this item may sit under (the item itself excluded by the caller). */
  parents: WorkItem[];
  milestones?: Milestone[] | undefined;
  iterations?: Iteration[] | undefined;
  assignees: Assignee[];
  readOnly: boolean;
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
    <Field id="wi-title" label={ct("title")} wide>
      <Input id="wi-title" className="min-h-11 sm:min-h-9" maxLength={200} required value={draft.title} readOnly={readOnly} onChange={event => patch({ title: event.target.value })} />
    </Field>
    <div className="sm:col-span-2">
      <label htmlFor="wi-description" className="mb-1 block text-sm font-medium">{ct("description")}</label>
      <MarkdownField id="wi-description" workspace={workspace} label={ct("description")} value={draft.description} readOnly={readOnly} docHref={docHref} onChange={description => patch({ description })} />
    </div>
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
    <Field id="wi-blocked" label={ct("blockedReason")} wide help={ct("blockedReasonHelp")}>
      <Input id="wi-blocked" className="min-h-11 sm:min-h-9" maxLength={500} value={draft.blocked_reason} readOnly={readOnly} onChange={event => patch({ blocked_reason: event.target.value })} />
    </Field>
  </div>;
}
