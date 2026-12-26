import { Bot, Clock, Pencil, Plus, Trash2 } from "lucide-react";
import { cn } from "cn";
import { useCallback, useEffect, useState } from "react";
import { errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { RowActions } from "../../shared/ui/row-actions";
import { collaborationApi } from "./api";
import { AssigneeChip } from "./StatusBadge";
import { ct, hours, type WorkItem, type Worklog, type WorklogSummary } from "./types";

interface Entry { hours: string; date: string; note: string }
const blank: Entry = { hours: "", date: "", note: "" };

/** "Hours 12.5/20h" for an iteration or milestone; empty while nothing is estimated or logged. */
export const timeText = (stats: { estimate_minutes: number; logged_minutes?: number | undefined } | undefined) =>
  stats && (stats.estimate_minutes || stats.logged_minutes) ? ct("time.plan", { logged: hours(stats.logged_minutes ?? 0), estimate: hours(stats.estimate_minutes) }) : "";

/** Logged time against the estimate; past the estimate the bar turns red. */
export function TimeBar({ logged, estimate }: { logged: number; estimate: number }) {
  const over = estimate > 0 && logged > estimate;
  const value = estimate > 0 ? Math.min(100, Math.round(logged * 100 / estimate)) : 0;
  return <div role="progressbar" aria-label={ct("time.bar")} aria-valuenow={value} aria-valuemin={0} aria-valuemax={100} data-over={over || undefined} className="h-1.5 min-w-0 flex-1 overflow-hidden rounded-full bg-muted">
    <div className={cn("h-full rounded-full", over ? "bg-destructive" : "bg-primary")} style={{ width: `${value}%` }} />
  </div>;
}

function EntryForm({ value, onChange, onSubmit, onCancel, busy }: { value: Entry; onChange: (next: Entry) => void; onSubmit: () => void; onCancel: () => void; busy: boolean }) {
  const amount = Number(value.hours);
  const valid = value.hours.trim() !== "" && amount > 0 && amount <= 24;
  const submit = () => { if (valid && !busy) onSubmit(); };
  // Enter in any field saves, as a form would.
  return <div role="group" data-worklog-form className="flex min-w-0 flex-wrap gap-2 rounded-md border p-2" onKeyDown={event => { if (event.key === "Enter" && !event.nativeEvent.isComposing) { event.preventDefault(); submit(); } }}>
    <Input autoFocus type="number" min={0.1} max={24} step={0.1} inputMode="decimal" aria-label={ct("time.hours")} placeholder={ct("time.hours")} className="min-h-11 w-24 sm:min-h-9" value={value.hours} onChange={event => onChange({ ...value, hours: event.target.value })} />
    <Input type="date" aria-label={ct("time.date")} title={ct("time.date")} className="min-h-11 w-40 sm:min-h-9" value={value.date} onChange={event => onChange({ ...value, date: event.target.value })} />
    <Input aria-label={ct("time.note")} placeholder={ct("time.note")} maxLength={2000} className="min-h-11 min-w-0 flex-1 basis-40 sm:min-h-9" value={value.note} onChange={event => onChange({ ...value, note: event.target.value })} />
    <Button type="button" size="sm" className="min-h-11 sm:min-h-9" disabled={busy || !valid} onClick={submit}>{ct("time.save")}</Button>
    <Button type="button" variant="ghost" size="sm" className="min-h-11 sm:min-h-9" onClick={onCancel}>{ct("time.cancel")}</Button>
  </div>;
}

/**
 * Time logged on an item by people and Agents (an Agent's turn logs itself),
 * against its estimate. Hours are for the record and estimating; progress
 * stays count based.
 */
export function WorkItemTime({ workspace, item, editable, onChanged }: {
  workspace: string;
  item: WorkItem;
  editable: boolean;
  /** After an entry is added, changed or deleted (history changes too). */
  onChanged: () => void;
}) {
  const [data, setData] = useState<WorklogSummary | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  /** "new", an entry id being edited, or null. */
  const [editing, setEditing] = useState<string | null>(null);
  const [entry, setEntry] = useState<Entry>(blank);
  const load = useCallback(async () => {
    try { setData(await collaborationApi.worklogs(workspace, item.id)); }
    catch (failure) { setError(errorText(failure)); }
  }, [workspace, item.id]);
  // The estimate is edited in the form above; follow it.
  useEffect(() => { void load(); }, [load, item.estimate_minutes, item.logged_minutes]);

  const run = async (work: () => Promise<unknown>) => {
    setBusy(true); setError("");
    try { await work(); setEditing(null); setEntry(blank); await load(); onChanged(); }
    catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };
  const submit = () => run(() => {
    const body = { hours: Number(entry.hours), note: entry.note.trim(), ...(entry.date ? { date: entry.date } : {}) };
    return editing === "new" ? collaborationApi.logTime(workspace, item.id, body) : collaborationApi.updateWorklog(workspace, item.id, editing!, body);
  });
  const edit = (log: Worklog) => { setEditing(log.id); setEntry({ hours: hours(log.minutes), date: log.date, note: log.note }); };

  const logged = data?.logged_minutes ?? item.logged_minutes ?? 0;
  const estimate = data?.estimate_minutes ?? item.estimate_minutes;
  const over = estimate > 0 && logged > estimate;
  const loggable = data?.loggable ?? true;
  return <section className="mt-6" aria-label={ct("time.title")} data-worklogs>
    <div className="mb-2 flex min-w-0 flex-wrap items-center gap-2">
      <h2 className="flex items-center gap-1.5 text-sm font-semibold"><Clock className="size-3.5" />{ct("time.title")}</h2>
      {editable && loggable && editing === null && <Button type="button" variant="outline" size="sm" className="ml-auto min-h-11 md:min-h-8" onClick={() => { setEditing("new"); setEntry(blank); }}><Plus className="size-3.5" />{ct("time.add")}</Button>}
    </div>
    {error && <InlineAlert className="mb-2" onDismiss={() => setError("")}>{error}</InlineAlert>}
    {loggable ? <div className="mb-2 flex min-w-0 flex-col gap-1.5" data-time-summary>
      <div className="flex min-w-0 flex-wrap gap-x-3 gap-y-1 text-xs tabular-nums text-muted-foreground">
        <span className="text-foreground">{ct("time.logged", { hours: hours(logged) })}</span>
        <span>{estimate ? ct("time.estimate", { hours: hours(estimate) }) : ct("time.noEstimate")}</span>
        {estimate > 0 && <span>{ct("time.remaining", { hours: hours(Math.max(0, estimate - logged)) })}</span>}
        {over && <span data-over-estimate className="font-medium text-destructive">{ct("time.over", { hours: hours(logged - estimate) })}</span>}
      </div>
      {estimate > 0 && <TimeBar logged={logged} estimate={estimate} />}
    </div> : <p className="text-sm text-muted-foreground">{ct("time.containers")}</p>}
    {editing === "new" && <div className="mb-2"><EntryForm value={entry} onChange={setEntry} onSubmit={() => void submit()} onCancel={() => setEditing(null)} busy={busy} /></div>}
    {loggable && data && (!data.items.length ? editing === null && <p className="text-sm text-muted-foreground">{ct("time.none")}</p> : <ul className="flex min-w-0 flex-col divide-y rounded-md border">
      {data.items.map(log => <li key={log.id} data-worklog={log.id}>
        {editing === log.id ? <div className="p-1"><EntryForm value={entry} onChange={setEntry} onSubmit={() => void submit()} onCancel={() => setEditing(null)} busy={busy} /></div>
          : <div className="flex min-h-11 min-w-0 items-center gap-2 px-3 py-1.5 text-sm sm:min-h-9">
            <AssigneeChip assignee={log.author} compact />
            <span className="w-14 shrink-0 font-medium tabular-nums">{hours(log.minutes)}h</span>
            <span className="shrink-0 text-xs tabular-nums text-muted-foreground">{log.date}</span>
            <span className="min-w-0 flex-1 truncate text-muted-foreground" title={log.note || undefined}>
              {log.turn_id && <span className="mr-1 inline-flex items-center gap-1 text-xs" title={ct("time.auto")}><Bot className="size-3" aria-hidden /><span className="sr-only">{ct("time.auto")}</span></span>}
              {log.note || log.author.name}
            </span>
            {editable && <RowActions name={log.date} items={[
              { key: "edit", label: ct("time.edit"), name: `${ct("time.edit")} · ${log.date}`, icon: <Pencil />, disabled: busy || editing !== null, unavailable: log.editable ? undefined : commonText("unavailable.worklog"), onSelect: () => edit(log) },
              { key: "delete", label: ct("time.remove"), name: `${ct("time.remove")} · ${log.date}`, icon: <Trash2 />, destructive: true, disabled: busy, unavailable: log.editable ? undefined : commonText("unavailable.worklog"),
                onSelect: () => void run(() => collaborationApi.removeWorklog(workspace, item.id, log.id)) },
            ]} />}
          </div>}
      </li>)}
    </ul>)}
  </section>;
}
