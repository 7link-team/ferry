import { Dialog } from "radix-ui";
import { X } from "lucide-react";
import { useState } from "react";
import { toast } from "sonner";
import { errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { copyName } from "../../shared/resources/standard-actions";
import { Button } from "../../shared/ui/button";
import { DeleteConfirmDialog } from "../../shared/ui/DeleteConfirmDialog";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { collaborationApi, type PlanInput } from "./api";
import { MarkdownField } from "./MarkdownField";
import { FormField as Field } from "./FormField";
import { ReleaseNotes } from "./ReleaseNotes";
import { ct, ITERATION_STATUSES, MILESTONE_STATUSES, type Iteration, type Milestone } from "./types";

export type PlanKind = "milestones" | "iterations";
/** A milestone or iteration being edited, or defaults for a new one. */
export type PlanValue = Partial<Omit<Milestone, "status" | "stats"> & Omit<Iteration, "status" | "stats">> & { status?: string };

/** A clone starts planned, without the original's release notes. */
export const planCopy = ({ name = "", version = "", description = "", start_date = "", due_date = "", milestone_id }: PlanValue): PlanValue =>
  ({ name: copyName(name), version, description, start_date, due_date, ...(milestone_id ? { milestone_id } : {}) });

const control = "min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm";

/** Creates or edits a milestone or an iteration. */
export function PlanDialog({ workspace, kind, value, milestones, permissions, onClose, onSaved }: {
  workspace: string;
  kind: PlanKind;
  /** An existing row (with id) or defaults for a new one. */
  value: PlanValue;
  milestones: Milestone[];
  permissions: Set<string>;
  onClose: () => void;
  onSaved: () => void;
}) {
  const existing = value.id ?? null;
  const iteration = kind === "iterations";
  const [draft, setDraft] = useState<PlanInput>({
    name: value.name ?? "", version: value.version ?? "", description: value.description ?? "", status: value.status ?? "planned",
    start_date: value.start_date ?? "", due_date: value.due_date ?? "",
    ...(iteration ? { milestone_id: value.milestone_id ?? "0" } : {}),
  });
  const savedNotes = value.release_notes ?? "";
  const [notes, setNotes] = useState(savedNotes);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const editable = permissions.has(existing ? "collaboration.update" : "collaboration.create");
  const patch = (values: PlanInput) => setDraft(current => ({ ...current, ...values }));
  const statuses = iteration ? ITERATION_STATUSES : MILESTONE_STATUSES;
  const title = existing ? ct(iteration ? "plan.editIteration" : "plan.editMilestone") : ct(iteration ? "plan.newIteration" : "plan.newMilestone");
  const valid = !!draft.name?.trim() && (!iteration || (!!draft.start_date && !!draft.due_date)) && (!draft.start_date || !draft.due_date || draft.start_date <= draft.due_date);

  const save = async () => {
    setBusy(true); setError("");
    try {
      await collaborationApi.savePlan(workspace, kind, existing, draft);
      if (!iteration && existing && notes !== savedNotes) await collaborationApi.saveReleaseNotes(workspace, existing, notes);
      toast.success(ct("saved"));
      onSaved(); onClose();
    } catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };

  return <Dialog.Root open onOpenChange={open => { if (!open && !busy) onClose(); }}>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-40 bg-black/40" />
      <Dialog.Content aria-describedby={undefined} data-plan-dialog={kind} className="fixed inset-0 z-50 flex min-w-0 flex-col bg-background shadow-xl sm:inset-auto sm:top-1/2 sm:left-1/2 sm:max-h-[90dvh] sm:w-[min(40rem,calc(100vw-2rem))] sm:-translate-x-1/2 sm:-translate-y-1/2 sm:rounded-lg sm:border">
        <div className="flex items-center gap-2 border-b px-4 py-3">
          <Dialog.Title className="flex-1 text-base font-semibold">{title}</Dialog.Title>
          <Dialog.Close asChild><Button variant="ghost" size="icon" className="size-11 sm:size-9" aria-label={commonText("common.close")}><X className="size-4" /></Button></Dialog.Close>
        </div>
        <div className="grid min-h-0 flex-1 grid-cols-1 gap-3 overflow-y-auto px-4 py-3 sm:grid-cols-2">
          {error && <InlineAlert className="sm:col-span-2" onDismiss={() => setError("")}>{error}</InlineAlert>}
          <Field id="plan-name" label={ct("plan.name")} required count={{ value: draft.name ?? "", max: 200 }}>
            <Input id="plan-name" className="min-h-11 sm:min-h-9" maxLength={200} required readOnly={!editable} value={draft.name ?? ""} onChange={event => patch({ name: event.target.value })} />
          </Field>
          <Field id="plan-version" label={ct("plan.version")} count={{ value: draft.version ?? "", max: 40 }}>
            <Input id="plan-version" className="min-h-11 sm:min-h-9" maxLength={40} placeholder={iteration ? "0.3" : "1.0.0"} readOnly={!editable} value={draft.version ?? ""} onChange={event => patch({ version: event.target.value })} />
          </Field>
          {iteration && <Field id="plan-milestone" label={ct("plan.milestone")}>
            <select id="plan-milestone" className={control} disabled={!editable} value={draft.milestone_id ?? "0"} onChange={event => patch({ milestone_id: event.target.value })}>
              <option value="0">{ct("plan.none")}</option>
              {milestones.map(m => <option key={m.id} value={m.id}>{m.name}{m.due_date ? ` · ${m.due_date}` : ""}</option>)}
            </select>
          </Field>}
          <Field id="plan-status" label={ct("plan.status")}>
            <select id="plan-status" className={control} disabled={!editable} value={draft.status ?? "planned"} onChange={event => patch({ status: event.target.value })}>
              {statuses.map(status => <option key={status} value={status}>{ct(`plan.status.${status}`)}</option>)}
            </select>
          </Field>
          <Field id="plan-start" label={ct("plan.start")} required={iteration}>
            <Input id="plan-start" type="date" className="min-h-11 sm:min-h-9" required={iteration} readOnly={!editable} value={draft.start_date ?? ""} max={draft.due_date || undefined} onChange={event => patch({ start_date: event.target.value })} />
          </Field>
          <Field id="plan-due" label={iteration ? ct("plan.end") : ct("plan.due")} required={iteration}>
            <Input id="plan-due" type="date" className="min-h-11 sm:min-h-9" required={iteration} readOnly={!editable} value={draft.due_date ?? ""} min={draft.start_date || undefined} onChange={event => patch({ due_date: event.target.value })} />
          </Field>
          <div className="sm:col-span-2">
            <label htmlFor="plan-description" className="mb-1 block text-sm font-medium">{iteration ? ct("plan.iterationGoal") : ct("plan.description")}</label>
            <MarkdownField id="plan-description" workspace={workspace} label={iteration ? ct("plan.iterationGoal") : ct("plan.description")} value={draft.description ?? ""} readOnly={!editable} maxLength={20_000} minHeight="min-h-24" onChange={description => patch({ description })} />
          </div>
          {!iteration && existing && <ReleaseNotes workspace={workspace} milestone={existing} value={notes} editable={editable}
            canRun={permissions.has("collaboration.create") && permissions.has("conversations.run")} onChange={setNotes} onError={setError} />}
        </div>
        {editable && <div className="flex flex-wrap justify-end gap-2 border-t px-4 py-3 pb-[max(.75rem,env(safe-area-inset-bottom))]">
          {existing && permissions.has("collaboration.delete") && <Button variant="outline" className="mr-auto min-h-11 text-destructive sm:min-h-9" disabled={busy} onClick={() => setDeleting(true)}>{commonText("common.delete")}</Button>}
          <Button variant="outline" className="min-h-11 sm:min-h-9" disabled={busy} onClick={onClose}>{commonText("common.cancel")}</Button>
          <Button className="min-h-11 sm:min-h-9" disabled={busy || !valid} onClick={() => void save()}>{existing ? commonText("common.save") : commonText("common.create")}</Button>
        </div>}
        {deleting && existing && <DeleteConfirmDialog target={value.name ?? ""} onClose={() => setDeleting(false)} onConfirm={async () => { await collaborationApi.removePlan(workspace, kind, existing); onSaved(); onClose(); }} />}
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

/** "Done 3/5", or "No work items" while nothing is planned in yet. */
export const workText = (stats: { done: number; total: number } | undefined) =>
  stats?.total ? ct("plan.items", { done: stats.done, total: stats.total }) : ct("plan.noWork");

/** Progress bar and done/total for a list row; only the note when there is no work yet. */
export function WorkProgress({ stats, label }: { stats: { done: number; total: number; progress: number } | undefined; label: string }) {
  if (!stats?.total) return <span className="text-xs text-muted-foreground">{ct("plan.noWork")}</span>;
  return <span className="flex min-w-0 items-center gap-2"><ProgressBar value={stats.progress} label={label} className="flex-1" /><span className="w-16 shrink-0 text-xs tabular-nums text-muted-foreground">{workText(stats)}</span></span>;
}

/** A thin progress bar with its percentage for screen readers. */
export function ProgressBar({ value, label, className = "" }: { value: number; label: string; className?: string }) {
  return <div role="progressbar" aria-label={label} aria-valuenow={value} aria-valuemin={0} aria-valuemax={100} className={`h-1.5 min-w-0 overflow-hidden rounded-full bg-muted ${className}`}>
    <div className="h-full rounded-full bg-primary transition-[width]" style={{ width: `${Math.max(0, Math.min(100, value))}%` }} />
  </div>;
}
