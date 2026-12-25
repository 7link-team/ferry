import { ArrowLeft, Bug, Check, ClipboardList, ListChecks, CopyPlus, Pencil, Plus, Trash2, X } from "lucide-react";
import { Dialog } from "radix-ui";
import { cn } from "cn";
import { useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import { toast } from "sonner";
import { errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { useQueryValue } from "../../shared/routing/url-state";
import { formatDate, useWorkspaceTimezone } from "../../shared/timezone";
import { copyName } from "../../shared/resources/standard-actions";
import { Button } from "../../shared/ui/button";
import { DeleteConfirmDialog } from "../../shared/ui/DeleteConfirmDialog";
import { EmptyState } from "../../shared/ui/EmptyState";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { collaborationApi, listAllWorkItems } from "./api";
import { FormField } from "./FormField";
import { AssigneeChip } from "./StatusBadge";
import { defectDraft, LIMITS, RESULTS, testingApi, type Progress, type TestCase, type TestCaseInput, type TestPlan, type TestResultKind, type TestStep } from "./testing-api";
import { ct, PRIORITIES, type Iteration, type Milestone, type Priority, type WorkItem } from "./types";

export const tt = (key: string, values?: Record<string, string | number>) => ct(`testing.${key}`, values);
const control = "min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm";
const area = "min-h-20 w-full min-w-0 rounded-md border bg-background px-3 py-2 text-base sm:text-sm";
const tone: Record<TestResultKind | "untested", string> = {
  passed: "border-emerald-600 text-emerald-700 dark:text-emerald-400",
  failed: "border-destructive text-destructive",
  blocked: "border-amber-600 text-amber-700 dark:text-amber-400",
  skipped: "text-muted-foreground",
  untested: "border-dashed text-muted-foreground",
};
const bar: Record<TestResultKind, string> = { passed: "bg-emerald-600", failed: "bg-destructive", blocked: "bg-amber-500", skipped: "bg-muted-foreground/50" };

export function ResultBadge({ result }: { result: TestResultKind | null | undefined }) {
  const key = result ?? "untested";
  return <span data-result={key} className={cn("inline-flex shrink-0 items-center rounded-full border px-2 py-0.5 text-xs font-medium whitespace-nowrap", tone[key])}>{tt(`result.${key}`)}</span>;
}

/** Counts by latest result as one stacked bar, with the numbers beside it. */
export function ProgressBar({ progress }: { progress: Progress }) {
  return <div className="flex min-w-0 flex-col gap-1" data-test-progress>
    <div role="progressbar" aria-label={tt("progress")} aria-valuenow={progress.percent} aria-valuemin={0} aria-valuemax={100} className="flex h-2 min-w-0 overflow-hidden rounded-full bg-muted">
      {progress.total > 0 && RESULTS.map(r => progress[r] > 0 && <div key={r} className={bar[r]} style={{ width: `${progress[r] * 100 / progress.total}%` }} />)}
    </div>
    <div className="flex min-w-0 flex-wrap gap-x-3 gap-y-0.5 text-xs tabular-nums text-muted-foreground">
      <span className="text-foreground">{tt("executed", { done: progress.executed, total: progress.total, percent: progress.percent })}</span>
      {RESULTS.map(r => progress[r] > 0 && <span key={r}>{tt(`result.${r}`)} {progress[r]}</span>)}
      {progress.untested > 0 && <span>{tt("result.untested")} {progress.untested}</span>}
      {progress.executed > 0 && <span>{tt("passRate", { percent: progress.pass_rate })}</span>}
    </div>
  </div>;
}

function Modal({ title, busy, onClose, children, footer, data }: { title: string; busy: boolean; onClose: () => void; children: ReactNode; footer: ReactNode; data: string }) {
  return <Dialog.Root open onOpenChange={open => { if (!open && !busy) onClose(); }}>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-40 bg-black/40" />
      <Dialog.Content aria-describedby={undefined} {...{ [`data-${data}`]: "" }} className="fixed left-1/2 top-1/2 z-50 flex max-h-[calc(100dvh-2rem)] w-[min(44rem,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 flex-col rounded-md border bg-background shadow-lg">
        <div className="flex items-center justify-between gap-2 border-b p-4">
          <Dialog.Title className="min-w-0 break-words text-base font-semibold">{title}</Dialog.Title>
          <Dialog.Close asChild><Button type="button" variant="ghost" size="icon" className="size-11 shrink-0 sm:size-8" aria-label={commonText("common.close")} disabled={busy}><X className="size-4" /></Button></Dialog.Close>
        </div>
        <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-4">{children}</div>
        <div className="flex flex-wrap items-center justify-end gap-2 border-t p-4">{footer}</div>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

const length = (value: string) => [...value].length;
export const caseValid = (value: Required<TestCaseInput>) => {
  const title = value.title.trim();
  return title.length > 0 && length(title) <= LIMITS.title && length(value.module.trim()) <= LIMITS.module && length(value.preconditions) <= LIMITS.preconditions
    && value.steps.length <= LIMITS.steps && value.steps.every(s => s.step.trim() && length(s.step) <= LIMITS.step && length(s.expected) <= LIMITS.step)
    && value.tags.length <= LIMITS.tags && value.tags.every(t => length(t) <= LIMITS.tag);
};
const splitTags = (text: string) => text.split(/[,，]/).map(t => t.trim()).filter(Boolean);

function CaseEditor({ initial, requirements, modules, onClose, onSave }: {
  initial: Required<TestCaseInput>;
  requirements: WorkItem[];
  modules: string[];
  onClose: () => void;
  onSave: (value: Required<TestCaseInput>) => Promise<void>;
}) {
  const [value, setValue] = useState(initial);
  const [tags, setTags] = useState(initial.tags.join(", "));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const set = (patch: Partial<TestCaseInput>) => setValue(current => ({ ...current, ...patch }));
  const setStep = (index: number, patch: Partial<TestStep>) => set({ steps: value.steps.map((s, i) => i === index ? { ...s, ...patch } : s) });
  const next = { ...value, tags: splitTags(tags) };
  const valid = caseValid(next);
  const save = async () => {
    setBusy(true); setError("");
    try { await onSave({ ...next, title: next.title.trim(), module: next.module.trim() }); onClose(); }
    catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };
  return <Modal data="case-editor" title={tt("caseEditor")} busy={busy} onClose={onClose} footer={<>
    {!valid && <p className="mr-auto text-xs text-muted-foreground">{tt("incomplete")}</p>}
    <Button type="button" variant="outline" className="min-h-11 sm:min-h-9" disabled={busy} onClick={onClose}>{commonText("common.cancel")}</Button>
    <Button type="button" data-case-save className="min-h-11 sm:min-h-9" disabled={busy || !valid} onClick={() => void save()}>{commonText("common.save")}</Button>
  </>}>
    {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
    <div className="grid min-w-0 gap-3 sm:grid-cols-2">
      <FormField id="case-title" label={tt("title")} required wide count={{ value: value.title, max: LIMITS.title }}>
        <Input id="case-title" className="min-h-11 sm:min-h-9" maxLength={LIMITS.title} value={value.title} onChange={event => set({ title: event.target.value })} />
      </FormField>
      <FormField id="case-module" label={tt("module")} help={tt("moduleHelp")} count={{ value: value.module, max: LIMITS.module }}>
        <Input id="case-module" list="case-modules" className="min-h-11 sm:min-h-9" maxLength={LIMITS.module} value={value.module} onChange={event => set({ module: event.target.value })} />
        <datalist id="case-modules">{modules.filter(Boolean).map(m => <option key={m} value={m} />)}</datalist>
      </FormField>
      <FormField id="case-priority" label={ct("priority")}>
        <select id="case-priority" className={control} value={value.priority} onChange={event => set({ priority: event.target.value as Priority })}>
          {PRIORITIES.map(p => <option key={p} value={p}>{ct(`priority.${p}`)}</option>)}
        </select>
      </FormField>
      <FormField id="case-requirement" label={tt("requirement")} wide>
        <select id="case-requirement" className={control} value={value.requirement_id} onChange={event => set({ requirement_id: event.target.value })}>
          <option value="0">{ct("plan.none")}</option>
          {requirements.map(r => <option key={r.id} value={r.id}>#{r.number} {r.title}</option>)}
        </select>
      </FormField>
      <FormField id="case-preconditions" label={tt("preconditions")} wide count={{ value: value.preconditions, max: LIMITS.preconditions }}>
        <textarea id="case-preconditions" className={area} maxLength={LIMITS.preconditions} value={value.preconditions} onChange={event => set({ preconditions: event.target.value })} />
      </FormField>
    </div>
    <section aria-label={tt("steps")} className="flex min-w-0 flex-col gap-2">
      <h3 className="text-sm font-semibold">{tt("steps")}</h3>
      {value.steps.length === 0 && <p className="text-sm text-muted-foreground">{tt("noSteps")}</p>}
      <ol className="flex min-w-0 flex-col gap-2">
        {value.steps.map((s, index) => <li key={index} data-case-step className="grid min-w-0 gap-2 rounded-md border p-3 sm:grid-cols-[auto_1fr_1fr_auto] sm:items-start">
          <span className="text-sm tabular-nums text-muted-foreground sm:pt-2">{index + 1}.</span>
          <FormField id={`case-step-${index}`} label={tt("step")} required count={{ value: s.step, max: LIMITS.step }}>
            <textarea id={`case-step-${index}`} className={area} maxLength={LIMITS.step} value={s.step} onChange={event => setStep(index, { step: event.target.value })} />
          </FormField>
          <FormField id={`case-expected-${index}`} label={tt("expected")} count={{ value: s.expected, max: LIMITS.step }}>
            <textarea id={`case-expected-${index}`} className={area} maxLength={LIMITS.step} value={s.expected} onChange={event => setStep(index, { expected: event.target.value })} />
          </FormField>
          <Button type="button" variant="ghost" size="icon" className="size-11 justify-self-end sm:size-9" aria-label={tt("removeStep", { n: index + 1 })} onClick={() => set({ steps: value.steps.filter((_, i) => i !== index) })}><Trash2 className="size-4" /></Button>
        </li>)}
      </ol>
      {value.steps.length < LIMITS.steps && <div><Button type="button" variant="outline" size="sm" className="min-h-11 sm:min-h-8" onClick={() => set({ steps: [...value.steps, { step: "", expected: "" }] })}><Plus className="size-4" />{tt("addStep")}</Button></div>}
    </section>
    <FormField id="case-tags" label={tt("tags")} help={tt("tagsHelp", { max: LIMITS.tags, length: LIMITS.tag })}>
      <Input id="case-tags" className="min-h-11 sm:min-h-9" value={tags} onChange={event => setTags(event.target.value)} />
    </FormField>
  </Modal>;
}

export const blankCase = (requirement = "0"): Required<TestCaseInput> => ({ title: "", module: "", preconditions: "", steps: [{ step: "", expected: "" }], priority: "medium", requirement_id: requirement, tags: [] });
const inputOf = (c: TestCase): Required<TestCaseInput> => ({ title: c.title, module: c.module, preconditions: c.preconditions, steps: c.steps, priority: c.priority, requirement_id: c.requirement_id, tags: c.tags });

function PlanEditor({ initial, plan, cases, iterations, milestones, onClose, onSave }: {
  initial: { name: string; iteration_id: string; milestone_id: string; case_ids: string[] };
  plan: string | null;
  cases: TestCase[];
  iterations: Iteration[];
  milestones: Milestone[];
  onClose: () => void;
  onSave: (value: { name: string; iteration_id: string; milestone_id: string; case_ids: string[] }) => Promise<void>;
}) {
  const [value, setValue] = useState(initial);
  const [target, setTarget] = useState<"iteration" | "milestone">(initial.milestone_id !== "0" && initial.milestone_id ? "milestone" : "iteration");
  const [filter, setFilter] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const chosen = target === "iteration" ? value.iteration_id : value.milestone_id;
  const valid = value.name.trim().length > 0 && length(value.name.trim()) <= LIMITS.planName && !!chosen && chosen !== "0";
  const selected = new Set(value.case_ids);
  const needle = filter.trim().toLowerCase();
  const shown = cases.filter(c => !needle || c.title.toLowerCase().includes(needle) || c.module.toLowerCase().includes(needle));
  const modules = [...new Set(shown.map(c => c.module))];
  const toggle = (ids: string[], on: boolean) => setValue(v => ({ ...v, case_ids: on ? [...new Set([...v.case_ids, ...ids])] : v.case_ids.filter(id => !ids.includes(id)) }));
  const save = async () => {
    setBusy(true); setError("");
    try {
      await onSave({ name: value.name.trim(), iteration_id: target === "iteration" ? value.iteration_id : "0", milestone_id: target === "milestone" ? value.milestone_id : "0", case_ids: value.case_ids });
      onClose();
    } catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };
  return <Modal data="plan-editor" title={plan ? tt("editPlan") : tt("newPlan")} busy={busy} onClose={onClose} footer={<>
    <p className="mr-auto text-xs text-muted-foreground">{tt("selected", { count: value.case_ids.length })}</p>
    <Button type="button" variant="outline" className="min-h-11 sm:min-h-9" disabled={busy} onClick={onClose}>{commonText("common.cancel")}</Button>
    <Button type="button" data-plan-save className="min-h-11 sm:min-h-9" disabled={busy || !valid} onClick={() => void save()}>{commonText("common.save")}</Button>
  </>}>
    {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
    <div className="grid min-w-0 gap-3 sm:grid-cols-2">
      <FormField id="test-plan-name" label={tt("planName")} required wide count={{ value: value.name, max: LIMITS.planName }}>
        <Input id="test-plan-name" className="min-h-11 sm:min-h-9" maxLength={LIMITS.planName} value={value.name} onChange={event => setValue(v => ({ ...v, name: event.target.value }))} />
      </FormField>
      <FormField id="test-plan-target" label={tt("target")} required>
        <select id="test-plan-target" className={control} value={target} onChange={event => setTarget(event.target.value as "iteration" | "milestone")}>
          <option value="iteration">{ct("plan.iteration")}</option>
          <option value="milestone">{ct("plan.milestone")}</option>
        </select>
      </FormField>
      <FormField id="test-plan-for" label={target === "iteration" ? ct("plan.iteration") : ct("plan.milestone")} required>
        <select id="test-plan-for" className={control} value={chosen === "0" ? "" : chosen} onChange={event => setValue(v => ({ ...v, [target === "iteration" ? "iteration_id" : "milestone_id"]: event.target.value }))}>
          <option value="">{tt("choose")}</option>
          {(target === "iteration" ? iterations : milestones).map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
        </select>
      </FormField>
    </div>
    <section aria-label={tt("pickCases")} className="flex min-w-0 flex-col gap-2">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h3 className="mr-auto text-sm font-semibold">{tt("pickCases")}</h3>
        <Input aria-label={tt("search")} placeholder={tt("search")} className="min-h-11 w-full sm:min-h-8 sm:w-56" value={filter} onChange={event => setFilter(event.target.value)} />
      </div>
      {cases.length === 0 ? <p className="text-sm text-muted-foreground">{tt("noCases")}</p> : <div className="flex min-w-0 flex-col gap-2">
        {modules.map(module => {
          const ids = shown.filter(c => c.module === module).map(c => c.id);
          const all = ids.every(id => selected.has(id));
          return <fieldset key={module} className="min-w-0 rounded-md border">
            <legend className="sr-only">{module || tt("noModule")}</legend>
            <label className="flex min-h-11 items-center gap-2 border-b bg-muted/40 px-3 text-sm font-medium sm:min-h-9">
              <input type="checkbox" className="size-4" checked={all} onChange={event => toggle(ids, event.target.checked)} />{module || tt("noModule")} <span className="text-xs text-muted-foreground">({ids.length})</span>
            </label>
            <ul className="divide-y">
              {shown.filter(c => c.module === module).map(c => <li key={c.id}>
                <label className="flex min-h-11 min-w-0 items-center gap-2 px-3 text-sm sm:min-h-9" data-pick-case={c.id}>
                  <input type="checkbox" className="size-4 shrink-0" checked={selected.has(c.id)} onChange={event => toggle([c.id], event.target.checked)} />
                  <span className="min-w-0 flex-1 truncate">{c.title}</span>
                  {c.requirement && <span className="shrink-0 text-xs text-muted-foreground">#{c.requirement.number}</span>}
                </label>
              </li>)}
            </ul>
          </fieldset>;
        })}
      </div>}
    </section>
  </Modal>;
}

/** Records a non-passing result; a failure can raise a prefilled defect. */
function ResultDialog({ workspace, result, testCase, plan, canRaise, onClose, onDone }: {
  workspace: string;
  /** May create work items (the defect). */
  canRaise: boolean;
  result: Exclude<TestResultKind, "passed">;
  testCase: TestCase;
  plan: TestPlan;
  onClose: () => void;
  onDone: (defect: WorkItem | null) => void;
}) {
  const [note, setNote] = useState("");
  const [raise, setRaise] = useState(result === "failed" && canRaise);
  const [title, setTitle] = useState(testCase.title.slice(0, 200));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [recorded, setRecorded] = useState<string | null>(null);
  const save = async () => {
    setBusy(true); setError("");
    try {
      const id = recorded ?? (await testingApi.record(workspace, plan.id, { case_id: testCase.id, result, note: note.trim() })).id;
      setRecorded(id);
      let defect: WorkItem | null = null;
      if (raise) {
        defect = await collaborationApi.create(workspace, { ...defectDraft(testCase, plan, note, key => tt(key)), title: title.trim() });
        await testingApi.linkDefect(workspace, plan.id, id, defect.id);
      }
      onDone(defect);
      onClose();
    } catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };
  const canSave = length(note) <= LIMITS.note && (!raise || (title.trim().length > 0 && length(title) <= 200));
  return <Modal data="result-dialog" title={`${tt(`result.${result}`)} · ${testCase.title}`} busy={busy} onClose={onClose} footer={<>
    <Button type="button" variant="outline" className="min-h-11 sm:min-h-9" disabled={busy} onClick={onClose}>{commonText("common.cancel")}</Button>
    <Button type="button" data-result-save className="min-h-11 sm:min-h-9" disabled={busy || !canSave} onClick={() => void save()}>{raise ? tt("recordAndRaise") : tt("record")}</Button>
  </>}>
    {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
    {!!testCase.steps.length && <ol className="list-decimal space-y-1 pl-5 text-sm">
      {testCase.steps.map((s, i) => <li key={i}>{s.step}{s.expected && <span className="text-muted-foreground"> → {s.expected}</span>}</li>)}
    </ol>}
    <FormField id="result-note" label={result === "failed" ? tt("actual") : tt("note")} count={{ value: note, max: LIMITS.note }}>
      <textarea id="result-note" className={area} maxLength={LIMITS.note} value={note} onChange={event => setNote(event.target.value)} />
    </FormField>
    {result === "failed" && canRaise && <div className="flex min-w-0 flex-col gap-2 rounded-md border p-3" data-raise-defect>
      <label className="flex min-h-11 items-center gap-2 text-sm font-medium sm:min-h-8">
        <input type="checkbox" className="size-4" checked={raise} onChange={event => setRaise(event.target.checked)} /><Bug className="size-4 text-destructive" />{tt("raiseDefect")}
      </label>
      {raise && <>
        <FormField id="defect-title" label={ct("title")} required count={{ value: title, max: 200 }}>
          <Input id="defect-title" className="min-h-11 sm:min-h-9" maxLength={200} value={title} onChange={event => setTitle(event.target.value)} />
        </FormField>
        <p className="text-xs text-muted-foreground">{tt("raiseHelp")}</p>
      </>}
    </div>}
  </Modal>;
}

function PlanDetail({ workspace, id, permissions, iterations, milestones, cases, back, openItem, onEdit, onClone }: {
  workspace: string;
  id: string;
  permissions: Set<string>;
  iterations: Iteration[];
  milestones: Milestone[];
  cases: TestCase[];
  back: () => void;
  openItem: (id: string) => void;
  onEdit: (plan: TestPlan) => void;
  onClone: (plan: TestPlan) => void;
}) {
  const timezone = useWorkspaceTimezone();
  const canRun = permissions.has("collaboration.update");
  const canRaise = permissions.has("collaboration.create");
  const [plan, setPlan] = useState<TestPlan | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [dialog, setDialog] = useState<{ testCase: TestCase; result: Exclude<TestResultKind, "passed"> } | null>(null);
  const load = useCallback(async () => {
    try { setPlan(await testingApi.plan(workspace, id)); setError(""); } catch (failure) { setError(errorText(failure)); }
  }, [workspace, id]);
  useEffect(() => { void load(); }, [load, cases]);
  const pass = async (testCase: TestCase) => {
    setBusy(true);
    try { await testingApi.record(workspace, id, { case_id: testCase.id, result: "passed" }); await load(); }
    catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };
  const target = plan && (plan.iteration_id !== "0" ? iterations.find(i => i.id === plan.iteration_id)?.name : milestones.find(m => m.id === plan.milestone_id)?.name);
  return <div data-test-plan={id} className="flex min-w-0 flex-col gap-3">
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      <Button type="button" variant="ghost" size="sm" className="min-h-11 sm:min-h-8" onClick={back}><ArrowLeft className="size-4" />{tt("plans")}</Button>
      {plan && <h2 className="min-w-0 break-words text-base font-semibold">{plan.name}</h2>}
      {target && <span className="rounded-full border px-2 text-xs text-muted-foreground">{target}</span>}
      {plan && canRun && <Button type="button" variant="outline" size="sm" className="ml-auto min-h-11 sm:min-h-8" onClick={() => onEdit(plan)}><Pencil className="size-4" />{tt("editPlan")}</Button>}
      {plan && permissions.has("collaboration.create") && <Button type="button" variant="outline" size="sm" className="min-h-11 sm:min-h-8" onClick={() => onClone(plan)}><CopyPlus className="size-4" />{commonText("common.clone")}</Button>}
    </div>
    {error && <InlineAlert action={<RetryButton onClick={() => void load()} />} onDismiss={() => setError("")}>{error}</InlineAlert>}
    {plan && <ProgressBar progress={plan.progress} />}
    {plan && !plan.cases?.length && <div className="rounded-md border p-6"><EmptyState>{tt("planEmpty")}</EmptyState></div>}
    {plan && !!plan.cases?.length && <ul className="flex min-w-0 flex-col divide-y rounded-md border">
      {plan.cases.map(c => <li key={c.id} data-plan-case={c.id} className="flex min-w-0 flex-col gap-2 p-3 lg:flex-row lg:items-center">
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <ResultBadge result={c.latest?.result} />
            <span className="min-w-0 break-words font-medium">{c.title}</span>
            {c.module && <span className="text-xs text-muted-foreground">{c.module}</span>}
            {c.requirement && <button type="button" className="text-xs text-primary hover:underline" onClick={() => openItem(c.requirement!.id)}>#{c.requirement.number}</button>}
          </div>
          {c.latest && <div className="flex min-w-0 flex-wrap items-center gap-2 text-xs text-muted-foreground">
            <AssigneeChip assignee={c.latest.executor} compact />
            <time>{formatDate(c.latest.executed_at, timezone)}</time>
            {c.latest.note && <span className="min-w-0 break-words">{c.latest.note}</span>}
            {c.latest.defect_id !== "0" && <button type="button" data-defect-link className="inline-flex items-center gap-1 text-destructive hover:underline" onClick={() => openItem(c.latest!.defect_id)}><Bug className="size-3" />{tt("defect.open")}</button>}
          </div>}
        </div>
        {canRun && <div role="group" aria-label={tt("recordFor", { title: c.title })} className="flex shrink-0 flex-wrap gap-1">
          <Button type="button" size="sm" variant="outline" className="min-h-11 sm:min-h-8" disabled={busy} data-run="passed" onClick={() => void pass(c)}><Check className="size-4" />{tt("result.passed")}</Button>
          {(["failed", "blocked", "skipped"] as const).map(r => <Button key={r} type="button" size="sm" variant="outline" className="min-h-11 sm:min-h-8" disabled={busy} data-run={r} onClick={() => setDialog({ testCase: c, result: r })}>{tt(`result.${r}`)}</Button>)}
        </div>}
      </li>)}
    </ul>}
    {dialog && plan && <ResultDialog workspace={workspace} result={dialog.result} testCase={dialog.testCase} plan={plan} canRaise={canRaise} onClose={() => setDialog(null)} onDone={defect => {
      if (defect) toast.success(tt("defect.raised", { number: defect.number }));
      void load();
    }} />}
  </div>;
}

/**
 * 测试: a library of test cases filed by module and linked to requirements,
 * and test plans for an iteration or milestone that record each case's
 * result. A failed case raises a prefilled defect.
 */
export function TestingView({ workspace, permissions, iterations, milestones, openItem }: {
  workspace: string;
  permissions: Set<string>;
  iterations: Iteration[];
  milestones: Milestone[];
  /** Opens a work item (requirement or defect) in the drawer. */
  openItem: (id: string) => void;
}) {
  const [tab, setTab] = useQueryValue("tab", "cases");
  const [planId, setPlanId] = useQueryValue("plan", "");
  const [module, setModule] = useQueryValue("module", "");
  const [search, setSearch] = useState("");
  const [cases, setCases] = useState<TestCase[] | null>(null);
  const [modules, setModules] = useState<{ name: string; count: number }[]>([]);
  const [plans, setPlans] = useState<TestPlan[] | null>(null);
  const [requirements, setRequirements] = useState<WorkItem[]>([]);
  const [error, setError] = useState("");
  const [editingCase, setEditingCase] = useState<{ id: string | null; value: Required<TestCaseInput> } | null>(null);
  const [editingPlan, setEditingPlan] = useState<{ id: string | null; value: { name: string; iteration_id: string; milestone_id: string; case_ids: string[] } } | null>(null);
  const [deleting, setDeleting] = useState<{ kind: "case" | "plan"; id: string; name: string } | null>(null);
  const canCreate = permissions.has("collaboration.create");
  const canUpdate = permissions.has("collaboration.update");
  const canDelete = permissions.has("collaboration.delete");

  const load = useCallback(async () => {
    try {
      const [library, planned, reqs] = await Promise.all([
        testingApi.cases(workspace),
        testingApi.plans(workspace),
        listAllWorkItems(workspace, { kind: "requirement", sort: "number" }),
      ]);
      setCases(library.items); setModules(library.modules); setPlans(planned.items); setRequirements(reqs); setError("");
    } catch (failure) { setError(errorText(failure)); }
  }, [workspace]);
  useEffect(() => { void load(); }, [load]);

  const needle = search.trim().toLowerCase();
  const shown = useMemo(() => (cases ?? []).filter(c => (!module || c.module === module) && (!needle || c.title.toLowerCase().includes(needle) || c.tags.some(t => t.toLowerCase().includes(needle)))), [cases, module, needle]);
  const planTarget = (p: TestPlan) => p.iteration_id !== "0" ? `${ct("plan.iteration")}: ${iterations.find(i => i.id === p.iteration_id)?.name ?? p.iteration_id}` : `${ct("plan.milestone")}: ${milestones.find(m => m.id === p.milestone_id)?.name ?? p.milestone_id}`;
  /** Clones carry the cases, not their results. */
  const editPlan = async (plan: TestPlan, clone = false) => {
    try {
      const full = plan.cases ? plan : await testingApi.plan(workspace, plan.id);
      setEditingPlan({ id: clone ? null : plan.id, value: { name: clone ? copyName(plan.name) : plan.name, iteration_id: plan.iteration_id, milestone_id: plan.milestone_id, case_ids: (full.cases ?? []).map(c => c.id) } });
    } catch (failure) { setError(errorText(failure)); }
  };

  const editors = <>
    {editingCase && <CaseEditor initial={editingCase.value} requirements={requirements} modules={modules.map(m => m.name)} onClose={() => setEditingCase(null)} onSave={async value => {
      if (editingCase.id) await testingApi.updateCase(workspace, editingCase.id, value); else await testingApi.createCase(workspace, value);
      toast.success(ct("saved"));
      await load();
    }} />}
    {editingPlan && <PlanEditor initial={editingPlan.value} plan={editingPlan.id} cases={cases ?? []} iterations={iterations} milestones={milestones} onClose={() => setEditingPlan(null)} onSave={async value => {
      if (editingPlan.id) {
        await testingApi.updatePlan(workspace, editingPlan.id, { name: value.name, iteration_id: value.iteration_id, milestone_id: value.milestone_id });
        await testingApi.setCases(workspace, editingPlan.id, value.case_ids);
      } else {
        const created = await testingApi.createPlan(workspace, value);
        setPlanId(created.id);
      }
      toast.success(ct("saved"));
      await load();
    }} />}
    {deleting && <DeleteConfirmDialog target={deleting.name} onClose={() => setDeleting(null)} onConfirm={async () => {
      if (deleting.kind === "case") await testingApi.removeCase(workspace, deleting.id); else { await testingApi.removePlan(workspace, deleting.id); setPlanId(""); }
      await load();
    }} />}
  </>;

  const tabs = <div role="tablist" aria-label={ct("nav.testing")} className="flex min-w-0 gap-1 border-b">
    {(["cases", "plans"] as const).map(key => <button key={key} type="button" role="tab" aria-selected={tab === key} data-testing-tab={key} onClick={() => { setTab(key); setPlanId(""); }}
      className={cn("inline-flex min-h-11 items-center gap-1.5 border-b-2 px-3 text-sm sm:min-h-9", tab === key ? "border-primary font-medium text-foreground" : "border-transparent text-muted-foreground hover:text-foreground")}>
      {key === "cases" ? <ListChecks className="size-4" /> : <ClipboardList className="size-4" />}{tt(key)}
    </button>)}
  </div>;

  if (tab === "plans" && planId) return <div data-testing className="flex min-w-0 flex-col gap-3 pb-4">
    {tabs}
    <PlanDetail workspace={workspace} id={planId} permissions={permissions} iterations={iterations} milestones={milestones} cases={cases ?? []} back={() => setPlanId("")} openItem={openItem} onEdit={plan => void editPlan(plan)} onClone={plan => void editPlan(plan, true)} />
    {editors}
  </div>;

  return <div data-testing className="flex min-w-0 flex-col gap-3 pb-4">
    {tabs}
    <p className="text-sm text-muted-foreground">{tt(tab === "plans" ? "plansIntro" : "casesIntro")}</p>
    {error && <InlineAlert action={<RetryButton onClick={() => void load()} />} onDismiss={() => setError("")}>{error}</InlineAlert>}
    {tab === "plans" ? <section aria-label={tt("plans")} className="flex min-w-0 flex-col gap-2">
      {canCreate && <div><Button type="button" size="sm" data-new-plan className="min-h-11 sm:min-h-8" onClick={() => setEditingPlan({ id: null, value: { name: "", iteration_id: iterations[0]?.id ?? "", milestone_id: "0", case_ids: [] } })}><Plus className="size-4" />{tt("newPlan")}</Button></div>}
      {plans && plans.length === 0 && <div className="rounded-md border p-6"><EmptyState>{tt("noPlans")}</EmptyState></div>}
      <ul className="flex min-w-0 flex-col gap-2">
        {(plans ?? []).map(p => <li key={p.id} data-plan-row={p.id} className="flex min-w-0 flex-col gap-2 rounded-md border p-3 sm:flex-row sm:items-center">
          <button type="button" className="flex min-w-0 flex-1 flex-col gap-1.5 text-left" onClick={() => setPlanId(p.id)}>
            <span className="flex min-w-0 flex-wrap items-center gap-2"><span className="min-w-0 break-words font-medium">{p.name}</span><span className="text-xs text-muted-foreground">{planTarget(p)}</span></span>
            <ProgressBar progress={p.progress} />
          </button>
          <div className="flex shrink-0 items-center gap-1">
            {canUpdate && <Button type="button" variant="ghost" size="icon" className="size-11 sm:size-9" aria-label={`${p.name} · ${commonText("common.edit")}`} onClick={() => void editPlan(p)}><Pencil className="size-4" /></Button>}
            {canCreate && <Button type="button" variant="ghost" size="icon" className="size-11 sm:size-9" aria-label={`${p.name} · ${commonText("common.clone")}`} title={commonText("common.clone")} onClick={() => void editPlan(p, true)}><CopyPlus className="size-4" /></Button>}
            {canDelete && <Button type="button" variant="ghost" size="icon" className="size-11 text-destructive sm:size-9" aria-label={`${p.name} · ${commonText("common.delete")}`} onClick={() => setDeleting({ kind: "plan", id: p.id, name: p.name })}><Trash2 className="size-4" /></Button>}
          </div>
        </li>)}
      </ul>
    </section> : <section aria-label={tt("cases")} className="flex min-w-0 flex-col gap-2">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <select aria-label={tt("module")} className={`${control} sm:w-56`} value={module} onChange={event => setModule(event.target.value)}>
          <option value="">{tt("allModules", { count: cases?.length ?? 0 })}</option>
          {modules.map(m => <option key={m.name || "-"} value={m.name}>{m.name || tt("noModule")} ({m.count})</option>)}
        </select>
        <Input aria-label={tt("search")} placeholder={tt("search")} className="min-h-11 min-w-0 flex-1 basis-48 sm:min-h-9" value={search} onChange={event => setSearch(event.target.value)} />
        {canCreate && <Button type="button" data-new-case className="min-h-11 sm:min-h-9" onClick={() => setEditingCase({ id: null, value: { ...blankCase(), module } })}><Plus className="size-4" />{tt("newCase")}</Button>}
      </div>
      {cases && shown.length === 0 && <div className="rounded-md border p-6"><EmptyState>{cases.length ? tt("noMatch") : tt("noCases")}</EmptyState></div>}
      <ul className="flex min-w-0 flex-col divide-y rounded-md border empty:hidden">
        {shown.map(c => <li key={c.id} data-case-row={c.id} className="flex min-w-0 flex-col gap-1 p-3 sm:flex-row sm:items-center sm:gap-3">
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              <ResultBadge result={c.latest?.result} />
              {canUpdate ? <button type="button" className="min-w-0 break-words text-left font-medium hover:underline" onClick={() => setEditingCase({ id: c.id, value: inputOf(c) })}>{c.title}</button> : <span className="min-w-0 break-words font-medium">{c.title}</span>}
            </div>
            <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground">
              {c.module && <span>{c.module}</span>}
              <span>{ct(`priority.${c.priority}`)}</span>
              <span>{tt("stepCount", { count: c.steps.length })}</span>
              {c.requirement && <button type="button" className="text-primary hover:underline" onClick={() => openItem(c.requirement!.id)}>#{c.requirement.number} {c.requirement.title}</button>}
              {c.tags.map(t => <span key={t} className="rounded-full border px-1.5">{t}</span>)}
              {c.latest && <span>{c.latest.plan_name}</span>}
            </div>
          </div>
          {(canUpdate || canCreate || canDelete) && <div className="flex shrink-0 items-center gap-1">
            {canUpdate && <Button type="button" variant="ghost" size="icon" className="size-11 sm:size-9" aria-label={`${c.title} · ${commonText("common.edit")}`} onClick={() => setEditingCase({ id: c.id, value: inputOf(c) })}><Pencil className="size-4" /></Button>}
            {canCreate && <Button type="button" variant="ghost" size="icon" className="size-11 sm:size-9" aria-label={`${c.title} · ${commonText("common.clone")}`} title={commonText("common.clone")} onClick={() => setEditingCase({ id: null, value: { ...inputOf(c), title: copyName(c.title) } })}><CopyPlus className="size-4" /></Button>}
            {canDelete && <Button type="button" variant="ghost" size="icon" className="size-11 text-destructive sm:size-9" aria-label={`${c.title} · ${commonText("common.delete")}`} onClick={() => setDeleting({ kind: "case", id: c.id, name: c.title })}><Trash2 className="size-4" /></Button>}
          </div>}
        </li>)}
      </ul>
    </section>}
    {editors}
  </div>;
}
