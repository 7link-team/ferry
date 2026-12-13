import { Dialog } from "radix-ui";
import { FileUp, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { FormField as Field } from "./FormField";
import { ESTIMATE_UNITS, IMPORT_FIELDS, IMPORT_SOURCES, importApi, VALUE_FIELDS, type ImportField, type ImportInput, type ImportNote, type ImportResult, type ImportRow, type ValueField } from "./import-api";
import { ct, KINDS, PRIORITIES, SEVERITIES, STATUSES, type Assignee } from "./types";

const control = "min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm";
const choices: Record<Exclude<ValueField, "assignee">, readonly string[]> = { kind: KINDS, status: STATUSES, priority: PRIORITIES, severity: SEVERITIES };
const choiceLabel = (field: ValueField, value: string) => ct(`${field}.${value}`);

/** A note on a row: what was left out or changed, and why. */
export const noteText = (note: ImportNote) => ct(`import.note.${note.code}`, { value: note.value ?? "" });

type Table = { name: string; encoding: string; headers: string[]; rows: string[][] };

/**
 * Imports work items from a Jira or PingCode export: upload, check the
 * guessed columns and values (every change previews again), then confirm.
 * Nothing is written before the confirmation.
 */
export function ImportDialog({ workspace, people, onClose, onImported }: {
  workspace: string;
  /** Members a source name can be mapped to. */
  people: Assignee[];
  onClose: () => void;
  onImported: () => void;
}) {
  const [table, setTable] = useState<Table | null>(null);
  const [input, setInput] = useState<Omit<ImportInput, "headers" | "rows" | "dry_run"> | null>(null);
  const [preview, setPreview] = useState<ImportResult | null>(null);
  const [legacy, setLegacy] = useState(false);
  const [reviewed, setReviewed] = useState<typeof input>(null);
  const [done, setDone] = useState<ImportResult | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const sequence = useRef(0);
  const scopeReady = !!input && (legacy || !!input.source_instance?.trim());
  const members = people.filter(p => p.kind === "user");

  const choose = async (file: File) => {
    setBusy(true); setError(""); setPreview(null); setDone(null); setLegacy(false); setReviewed(null);
    try {
      const result = await importApi.preview(workspace, file);
      setTable({ name: file.name, encoding: result.encoding ?? "", headers: result.headers ?? [], rows: result.rows ?? [] });
      setInput({ source: result.source, source_instance: "", mapping: result.mapping, values: {}, estimate_unit: result.estimate_unit, create_plans: result.create_plans });
      setPreview(result);
    } catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };

  // Every adjustment previews again; only the latest answer counts.
  useEffect(() => {
    const current = ++sequence.current;
    if (!table || !input || done || !scopeReady) return;
    const timer = window.setTimeout(() => {
      importApi.run(workspace, { ...input, source_instance: legacy ? "" : input.source_instance ?? "", headers: table.headers, rows: table.rows, dry_run: true })
        .then(result => { if (current === sequence.current) { setPreview(result); setReviewed(input); setError(""); } })
        .catch(failure => { if (current === sequence.current) setError(errorText(failure)); });
    }, 250);
    return () => window.clearTimeout(timer);
  }, [workspace, table, input, done, legacy, scopeReady]);

  const patch = (values: Partial<NonNullable<typeof input>>) => setInput(current => current && { ...current, ...values });
  const map = (field: ImportField, header: string) => patch({ mapping: { ...input?.mapping, [field]: header } });
  const value = (field: ValueField, raw: string, target: string) =>
    patch({ values: { ...input?.values, [field]: { ...input?.values[field], [raw]: target } } });

  const confirm = async () => {
    if (!table || !input || !scopeReady || reviewed !== input) return;
    setBusy(true); setError("");
    sequence.current++;
    try {
      const result = await importApi.run(workspace, { ...input, source_instance: legacy ? "" : input.source_instance ?? "", headers: table.headers, rows: table.rows, dry_run: false });
      setDone(result);
      onImported();
    } catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };

  const report = (done ?? (scopeReady && reviewed === input ? preview : null))?.report;
  const writes = preview ? preview.report.created + preview.report.updated : 0;

  return <Dialog.Root open onOpenChange={open => { if (!open && !busy) onClose(); }}>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-40 bg-black/40" />
      <Dialog.Content aria-describedby={undefined} data-import-dialog className="fixed inset-0 z-50 flex min-w-0 flex-col bg-background shadow-xl sm:inset-auto sm:top-1/2 sm:left-1/2 sm:max-h-[90dvh] sm:w-[min(64rem,calc(100vw-2rem))] sm:-translate-x-1/2 sm:-translate-y-1/2 sm:rounded-lg sm:border">
        <div className="flex items-center gap-2 border-b px-4 py-3">
          <Dialog.Title className="flex-1 text-base font-semibold">{ct("import.title")}</Dialog.Title>
          <Dialog.Close asChild><Button variant="ghost" size="icon" className="size-11 sm:size-9" aria-label={commonText("common.close")} disabled={busy}><X className="size-4" /></Button></Dialog.Close>
        </div>
        <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-4 py-3">
          {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
          {!done && <section className="flex min-w-0 flex-col gap-2">
            <p className="text-sm text-muted-foreground">{ct("import.intro")}</p>
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              <label className="inline-flex min-h-11 cursor-pointer items-center gap-2 rounded-md border px-3 text-sm font-medium hover:bg-accent sm:min-h-9 has-[:disabled]:cursor-not-allowed has-[:disabled]:opacity-60">
                <FileUp className="size-4" />{table ? ct("import.chooseAnother") : ct("import.chooseFile")}
                <input type="file" data-import-file className="sr-only" accept=".csv,.tsv,.txt,.xlsx,.json,text/csv,application/json" disabled={busy}
                  onChange={event => { const file = event.target.files?.[0]; event.target.value = ""; if (file) void choose(file); }} />
              </label>
              {busy && !table && <span role="status" className="text-sm text-muted-foreground">{ct("import.reading")}</span>}
              {table && <span data-import-summary className="min-w-0 break-words text-sm text-muted-foreground">{ct("import.fileSummary", { name: table.name, rows: table.rows.length, encoding: table.encoding })}</span>}
            </div>
          </section>}

          {table && input && preview && !done && <>
            <section className="grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
              <Field id="import-source" label={ct("import.source")} help={ct("import.sourceHelp")}>
                <select id="import-source" className={control} value={input.source} onChange={event => patch({ source: event.target.value as ImportInput["source"] })}>
                  {IMPORT_SOURCES.map(source => <option key={source} value={source}>{ct(`import.source.${source}`)}</option>)}
                </select>
              </Field>
              <Field id="import-source-instance" label={ct("import.sourceInstance")} help={ct("import.sourceInstanceHelp")} required={!legacy}>
                <input id="import-source-instance" className={control} value={input.source_instance ?? ""} maxLength={128} disabled={legacy}
                  onChange={event => patch({ source_instance: event.target.value })} />
              </Field>
              <label className="flex min-h-11 items-center gap-2">
                <input type="checkbox" className="size-4 shrink-0" checked={legacy} onChange={event => { setReviewed(null); setLegacy(event.target.checked); }} />
                {ct("import.sourceLegacy")}
              </label>
              {input.mapping.estimate && <Field id="import-unit" label={ct("import.estimateUnit")}>
                <select id="import-unit" className={control} value={input.estimate_unit} onChange={event => patch({ estimate_unit: event.target.value })}>
                  {ESTIMATE_UNITS.map(unit => <option key={unit} value={unit}>{ct(`import.unit.${unit}`)}</option>)}
                </select>
              </Field>}
              <label className="flex min-h-11 items-center gap-2 self-end text-sm sm:min-h-9">
                <input type="checkbox" className="size-4" checked={input.create_plans} onChange={event => patch({ create_plans: event.target.checked })} />
                {ct("import.createPlans")}
              </label>
            </section>

            <section aria-labelledby="import-columns" className="flex min-w-0 flex-col gap-2">
              <h3 id="import-columns" className="text-sm font-semibold">{ct("import.columns")}</h3>
              <div className="grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
                {IMPORT_FIELDS.map(field => <Field key={field} id={`import-map-${field}`} label={ct(`import.field.${field}`)} required={field === "title"}>
                  <select id={`import-map-${field}`} data-import-map={field} className={control} value={input.mapping[field] ?? ""} onChange={event => map(field, event.target.value)}>
                    <option value="">{ct("import.notMapped")}</option>
                    {[...new Set(table.headers)].map(header => <option key={header} value={header}>{header}</option>)}
                  </select>
                </Field>)}
              </div>
            </section>

            {VALUE_FIELDS.some(field => preview.values[field]?.length) && <section aria-labelledby="import-values" className="flex min-w-0 flex-col gap-3">
              <h3 id="import-values" className="text-sm font-semibold">{ct("import.values")}</h3>
              <div className="grid min-w-0 grid-cols-1 gap-4 lg:grid-cols-2">
                {VALUE_FIELDS.filter(field => preview.values[field]?.length).map(field => <div key={field} data-import-values={field} className="flex min-w-0 flex-col gap-1.5">
                  <h4 className="text-sm font-medium">{ct(`import.field.${field}`)}</h4>
                  {preview.values[field].map(entry => <div key={entry.value} className="grid min-w-0 grid-cols-1 items-center gap-1 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)] sm:gap-2">
                    <span className="min-w-0 break-words text-sm">
                      {entry.value} <span className="text-xs text-muted-foreground">({ct("import.rowCount", { count: entry.count })})</span>
                      {!entry.known && <span data-import-unknown className="ml-1 text-xs text-amber-700 dark:text-amber-400">{field === "assignee" ? ct("import.noMember") : ct("import.unknown")}</span>}
                    </span>
                    <select aria-label={`${ct(`import.field.${field}`)}: ${entry.value}`} className={control} value={entry.target} onChange={event => value(field, entry.value, event.target.value)}>
                      {field === "assignee"
                        ? <><option value="">{ct("import.unassigned")}</option>{members.map(m => <option key={m.id} value={m.id}>{m.name}</option>)}</>
                        : choices[field].map(choice => <option key={choice} value={choice}>{choiceLabel(field, choice)}</option>)}
                    </select>
                  </div>)}
                </div>)}
              </div>
            </section>}
          </>}

          {report && <section aria-labelledby="import-report" data-import-report={done ? "done" : "preview"} className="flex min-w-0 flex-col gap-2">
            <h3 id="import-report" className="text-sm font-semibold">{done ? ct("import.done") : ct("import.preview")}</h3>
            <p className="flex flex-wrap gap-x-4 gap-y-1 text-sm">
              <span data-count="created">{ct(done ? "import.created" : "import.willCreate", { count: report.created })}</span>
              <span data-count="updated">{ct(done ? "import.updated" : "import.willUpdate", { count: report.updated })}</span>
              <span data-count="skipped">{ct("import.skipped", { count: report.skipped })}</span>
              {report.links > 0 && <span>{ct("import.links", { count: report.links })}</span>}
            </p>
            {report.plans.length > 0 && <ul className="list-disc pl-5 text-sm text-muted-foreground">
              {report.plans.map(plan => <li key={plan.id}>{ct(`import.plan.${plan.kind}`, { name: plan.name })}{plan.dates_assumed ? ` · ${ct("import.datesAssumed", { start: plan.start_date ?? "", due: plan.due_date ?? "" })}` : ""}</li>)}
            </ul>}
            <div role="list" className="max-h-80 min-w-0 overflow-y-auto rounded-md border">
              {report.rows.map(row => <ReportRow key={row.line} row={row} done={!!done} />)}
            </div>
          </section>}
        </div>
        <div className="flex flex-wrap justify-end gap-2 border-t px-4 py-3 pb-[max(.75rem,env(safe-area-inset-bottom))]">
          {done
            ? <Button className="min-h-11 sm:min-h-9" onClick={onClose}>{commonText("common.close")}</Button>
            : <>
              <Button variant="outline" className="min-h-11 sm:min-h-9" disabled={busy} onClick={onClose}>{commonText("common.cancel")}</Button>
              <Button className="min-h-11 sm:min-h-9" data-import-confirm disabled={busy || !scopeReady || reviewed !== input || !preview || writes === 0} onClick={() => void confirm()}>{ct("import.confirm", { count: writes })}</Button>
            </>}
        </div>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

function ReportRow({ row, done }: { row: ImportRow; done: boolean }) {
  const action = row.action === "skip" ? ct("import.action.skip") : ct(`import.action.${row.action}${done ? "d" : ""}`);
  return <div role="listitem" data-import-row={row.action} className="flex min-w-0 flex-col gap-0.5 border-b px-3 py-2 text-sm last:border-b-0">
    <div className="flex min-w-0 flex-wrap items-baseline gap-x-2">
      <span className="shrink-0 text-xs tabular-nums text-muted-foreground">{ct("import.line", { line: row.line })}</span>
      {row.key && <span className="shrink-0 font-mono text-xs">{row.key}</span>}
      <span className="min-w-0 flex-1 truncate" title={row.title}>{row.title || "—"}</span>
      <span className={row.action === "skip" ? "shrink-0 text-xs font-medium text-amber-700 dark:text-amber-400" : "shrink-0 text-xs font-medium"}>
        {action}{done && row.number ? ` #${row.number}` : ""}
      </span>
    </div>
    {row.reason && <p className="text-xs text-amber-700 dark:text-amber-400">{noteText({ code: row.reason })}</p>}
    {row.notes.map((note, index) => <p key={index} className="break-words text-xs text-muted-foreground">{noteText(note)}</p>)}
  </div>;
}
