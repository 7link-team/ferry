import { Copy, Download, FileUp } from "lucide-react";
import { Dialog } from "radix-ui";
import { useDeferredValue, useEffect, useId, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { toast } from "sonner";
import { CodeEditor } from "../../shared/editor/CodeEditor";
import { commonText, pipelineConvertText as text, useCommonTranslation } from "../../shared/i18n/i18n";
import { Badge } from "../../shared/ui/badge";
import { Button } from "../../shared/ui/button";
import { DeleteConfirmDialog } from "../../shared/ui/DeleteConfirmDialog";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { choicesFor, detectFormat, exportPipeline, FILE_NAMES, importPipeline, MAX_SOURCE, resolveImport, SOURCE_FORMATS, suggest, TARGET_FORMATS, type Choice, type ConvertResult, type Note, type Resolution, type Resolutions, type SourceFormat, type TargetFormat } from "./convert";

const field = "min-h-11 w-full min-w-0 rounded-md border border-input bg-background px-3 text-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring";
const badge = { error: "destructive", warning: "secondary", info: "outline" } as const;

function Shell({ title, description, footer, children, onClose }: { title: string; description: string; footer: ReactNode; children: ReactNode; onClose: () => void }) {
  return <Dialog.Root open onOpenChange={open => { if (!open) onClose(); }}><Dialog.Portal>
    <Dialog.Overlay className="fixed inset-0 z-50 bg-black/50" />
    <Dialog.Content className="dialog-shell fixed left-1/2 top-1/2 z-50 w-[min(72rem,calc(100vw-1rem))] -translate-x-1/2 -translate-y-1/2 rounded-md border bg-background p-4 shadow-lg sm:p-5">
      <Dialog.Title className="text-base font-semibold">{title}</Dialog.Title>
      <Dialog.Description className="mt-1 text-sm text-muted-foreground">{description}</Dialog.Description>
      <div className="dialog-body mt-4">{children}</div>
      <div className="dialog-footer mt-4">{footer}</div>
    </Dialog.Content>
  </Dialog.Portal></Dialog.Root>;
}

type RenderNotification = (inputs: Record<string, unknown>, change: (inputs: Record<string, string>) => void) => ReactNode;
interface Guide { format: SourceFormat; resolutions: Resolutions; handled: Set<string>; invalid: Set<string>; decide: (id: string, value: Resolution | undefined) => void; onInclude: (name: string, content: string) => void; onChooseFile: () => void; renderNotification: RenderNotification | undefined }

/** One note's decision: leave it open, or pick a way and fill in what that way needs. */
function Decision({ note, guide }: { note: Note; guide: Guide }) {
  const id = useId(), choices = choicesFor(note, guide.format), answer = guide.resolutions[note.id];
  if (note.code === "scriptExternal") return <Button type="button" variant="outline" className="min-h-11" onClick={guide.onChooseFile}><FileUp aria-hidden="true" />{text("chooseFile")}</Button>;
  if (!choices.length) return null;
  const invalid = guide.invalid.has(note.id), value = answer?.value ?? "", set = (next: Partial<Resolution>) => guide.decide(note.id, { ...answer!, ...next });
  const long = answer?.choice === "script" || answer?.choice === "include", typed = answer && !["accept", "remove", "always", "notify"].includes(answer.choice);
  const describe = { "aria-describedby": `${id}-help`, "aria-invalid": invalid && !!value };
  return <div className="space-y-2">
    <select data-note-choice={guide.handled.has(note.id) ? "done" : "open"} aria-label={text("choice.label", { name: note.name || text(`note.${note.code}`) })} className={`${field} sm:max-w-sm`} value={answer?.choice ?? ""}
      onChange={event => { const choice = event.target.value as Choice | ""; guide.decide(note.id, choice ? { choice, value: suggest(note, choice), ...(choice === "notify" ? { inputs: { "channel-id": "", body: "" } } : {}) } : undefined); }}>
      <option value="">{text("choice.open")}</option>
      {choices.map(choice => <option key={choice} value={choice}>{text(choice === "accept" && note.code === "conditionClosed" ? "choice.keepClosed" : `choice.${choice}`)}</option>)}
    </select>
    {answer && <div className="space-y-2">
      {long ? <textarea {...describe} aria-label={text(`choice.${answer.choice}`)} spellCheck={false} autoCapitalize="off" value={value} onChange={event => set({ value: event.target.value })} className={`${field} h-32 resize-y py-2 font-mono text-xs`} />
        : typed ? <input {...describe} aria-label={text(`choice.${answer.choice}`)} spellCheck={false} autoCapitalize="off" value={value} placeholder={answer.choice === "condition" ? "github.ref_name == 'main'" : undefined} onChange={event => set({ value: event.target.value })} className={`${field} font-mono`} /> : null}
      {answer.choice === "include" && <Button type="button" variant="outline" className="min-h-11" disabled={!value.trim()} onClick={() => { guide.onInclude(note.name, value); guide.decide(note.id, undefined); }}>{text("mergeInclude")}</Button>}
      {answer.choice === "notify" && guide.renderNotification?.(answer.inputs ?? {}, inputs => set({ inputs }))}
      <p id={`${id}-help`} className="text-xs text-muted-foreground">{text(answer.choice === "accept" && note.code === "conditionClosed" ? "choiceHelp.keepClosed" : `choiceHelp.${answer.choice}`)}</p>
      {invalid && answer.choice !== "include" && <p role="status" className="text-xs text-destructive">{text("incomplete")}</p>}
    </div>}
  </div>;
}

function Progress({ notes, guide }: { notes: Note[]; guide: Guide }) {
  const root = useRef<HTMLDivElement>(null);
  const items = notes.filter(note => choicesFor(note, guide.format).length), open = items.filter(note => !guide.handled.has(note.id));
  // Only items whose best answer is to accept them; a lost notification or tool deserves its own look.
  const simple = open.filter(note => note.level === "warning" && !guide.resolutions[note.id] && choicesFor(note, guide.format)[0] === "accept");
  if (!items.length) return null;
  const next = () => { const target = root.current?.closest("section")?.querySelector<HTMLElement>("[data-note-choice=open]"); target?.scrollIntoView({ block: "center" }); target?.focus({ preventScroll: true }); };
  return <div ref={root} className="space-y-2">
    <p className="text-sm text-muted-foreground">{text("guideHelp")}</p>
    <div className="flex flex-wrap items-center gap-2">
      <span role="status" className="mr-auto text-sm tabular-nums">{text("progress", { done: items.length - open.length, total: items.length })}</span>
      {simple.length > 0 && <Button type="button" variant="ghost" className="min-h-11" onClick={() => simple.forEach(note => guide.decide(note.id, { choice: "accept" }))}>{text("acceptRest", { count: simple.length })}</Button>}
      {open.length > 0 && <Button type="button" variant="outline" className="min-h-11" onClick={next}>{text("nextOpen")}</Button>}
    </div>
  </div>;
}

function Notes({ notes, guide }: { notes: Note[]; guide?: Guide }) {
  return <section aria-label={text("notes", { count: notes.length })} className="min-w-0 space-y-2">
    <h3 className="text-sm font-medium">{text("notes", { count: notes.length })}</h3>
    {guide && <Progress notes={notes} guide={guide} />}
    {notes.length ? <ul className="divide-y rounded-md border">{notes.map(note => <li key={note.id} className="flex min-w-0 flex-wrap items-start gap-x-2 gap-y-1 p-3 text-sm">
      <Badge variant={badge[note.level]}>{text(`level.${note.level}`)}</Badge>
      <div className="min-w-0 flex-1 basis-56 space-y-1">
        {note.name && <p className="break-all font-mono text-xs">{note.name}</p>}
        <p className="break-words">{text(`note.${note.code}`)}</p>
        {note.snippet && <pre className="whitespace-pre-wrap break-all rounded bg-muted/50 p-2 font-mono text-xs text-muted-foreground">{note.snippet}</pre>}
        {!!guide && (note.targets?.length ?? 0) > 1 && <p className="text-xs text-muted-foreground">{text("appliesTo", { count: note.targets!.length })}</p>}
        {guide && <Decision note={note} guide={guide} />}
      </div>
      {note.line !== undefined && <span className="shrink-0 text-xs text-muted-foreground">{text("line", { line: note.line })}</span>}
    </li>)}</ul> : <p className="text-sm text-muted-foreground">{text("noNotes")}</p>}
  </section>;
}

function Preview({ result, format }: { result: ConvertResult | undefined; format: SourceFormat }) {
  const label = text("preview");
  return <div className="min-w-0 space-y-2">
    <p className="text-sm font-medium">{label}</p>
    {result?.text ? <div className="h-72 overflow-hidden rounded-md border border-input lg:h-96"><CodeEditor key={format} path={`file:///convert/${FILE_NAMES[format]}`} language={format === "jenkinsfile" ? "plaintext" : "yaml"} label={label} value={result.text} readOnly onChange={() => {}} /></div>
      : result ? <InlineAlert>{text("failed")}</InlineAlert>
      : <p className="grid h-24 place-items-center rounded-md border border-dashed px-4 text-center text-sm text-muted-foreground lg:h-96">{text("previewEmpty")}</p>}
  </div>;
}

/** Convert a file of another platform; the editor changes only after a confirmation. */
export function PipelineImportDialog({ onApply, onClose, renderNotification, forCreation = false, presentation = "dialog", wizardFooter }: { forCreation?: boolean; presentation?: "dialog" | "embedded"; wizardFooter?: HTMLElement | null; renderNotification?: RenderNotification | undefined; onApply: (definition: string) => void; onClose: () => void }) {
  useCommonTranslation();
  const id = useId(), input = useRef<HTMLInputElement>(null);
  const [source, setSource] = useState(""), [fileName, setFileName] = useState(""), [chosen, setChosen] = useState<SourceFormat | "auto">("auto"), [tooLarge, setTooLarge] = useState(false), [confirming, setConfirming] = useState(false);
  const [resolutions, setResolutions] = useState<Resolutions>({}), [includes, setIncludes] = useState<Record<string, string>>({});
  const deferred = useDeferredValue(source);
  const detected = useMemo(() => detectFormat(deferred, fileName), [deferred, fileName]), format = chosen === "auto" ? detected : chosen;
  const result = useMemo<ConvertResult | undefined>(() => tooLarge ? { text: "", notes: [{ id: "tooLarge", level: "error", code: "tooLarge", name: fileName }] } : deferred.trim() && format ? importPipeline(deferred, format, includes) : undefined, [deferred, format, tooLarge, fileName, includes]);
  const resolved = useMemo(() => result && format ? resolveImport(result, format, resolutions) : undefined, [result, format, resolutions]);
  const guide: Guide | undefined = result && format && resolved ? {
    format, resolutions, handled: resolved.handled, invalid: resolved.invalid, renderNotification, onChooseFile: () => input.current?.click(),
    decide: (note, value) => setResolutions(current => { const { [note]: _old, ...rest } = current; return value ? { ...rest, [note]: value } : rest; }),
    onInclude: (name, content) => setIncludes(current => ({ ...current, [name]: content })),
  } : undefined;
  const remaining = result?.notes.filter(note => note.level === "error" && !resolved?.handled.has(note.id)).length ?? 0;
  // Decisions belong to one source text; line numbers of another would match by accident.
  const restart = () => { setResolutions({}); setIncludes({}); };
  const load = async (file: File) => {
    setFileName(file.name); restart();
    // Checked before reading, so a wrong choice cannot freeze the page.
    if (file.size > MAX_SOURCE) { setTooLarge(true); setSource(""); return; }
    setTooLarge(false); setSource(await file.text());
  };
  const embedded = presentation === "embedded";
  const confirmationHeading = useRef<HTMLHeadingElement>(null);
  const review = useRef<HTMLButtonElement>(null);
  const restoreReviewFocus = useRef(false);
  useEffect(() => {
    if (!embedded) return;
    if (confirming) confirmationHeading.current?.focus();
    else if (restoreReviewFocus.current) { review.current?.focus(); restoreReviewFocus.current = false; }
  }, [embedded, confirming]);
  const applyLabel = text(forCreation ? "applyNew" : "apply");
  const target = text(forCreation ? "applyTargetNew" : "applyTarget");
  const description = text(forCreation ? "applyHelpNew" : "applyHelp", { errors: remaining });
  const apply = () => { if (result?.text && deferred === source) { onApply(resolved?.text ?? result.text); onClose(); } };
  const footer = <>
    <Button type="button" variant="outline" className="min-h-11" onClick={onClose}>{commonText(embedded ? "account.back" : "common.cancel")}</Button>
    <Button ref={review} type="button" className="min-h-11" disabled={!result?.text || deferred !== source} onClick={() => setConfirming(true)}>{applyLabel}</Button>
  </>;
  const content = <>
      <div className="grid min-w-0 gap-4 lg:grid-cols-2">
        <div className="min-w-0 space-y-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <label htmlFor={`${id}-source`} className="text-sm font-medium">{text("source")}</label>
            <Button type="button" variant="outline" className="min-h-11" onClick={() => input.current?.click()}><FileUp aria-hidden="true" />{text("chooseFile")}</Button>
            <input ref={input} type="file" className="hidden" aria-label={text("chooseFile")} onChange={event => { const file = event.target.files?.[0]; event.target.value = ""; if (file) void load(file); }} />
          </div>
          <textarea id={`${id}-source`} aria-describedby={`${id}-hint`} spellCheck={false} autoCapitalize="off" autoCorrect="off" value={source} placeholder={text("sourcePlaceholder")}
            onChange={event => { setSource(event.target.value); setFileName(""); setTooLarge(false); restart(); }} className={`${field} h-56 resize-y py-2 font-mono text-xs lg:h-64`} />
          <p id={`${id}-hint`} className="text-xs text-muted-foreground">{text("sourceHint")}</p>
          <label htmlFor={`${id}-format`} className="block text-sm font-medium">{text("format")}</label>
          <select id={`${id}-format`} className={field} value={chosen} onChange={event => { setChosen(event.target.value as SourceFormat | "auto"); restart(); }}>
            <option value="auto">{text("auto")}</option>{SOURCE_FORMATS.map(item => <option key={item} value={item}>{text(`format.${item}`)}</option>)}
          </select>
          {chosen === "auto" && source.trim() && <p role="status" className="text-xs text-muted-foreground">{detected ? text("detected", { format: text(`format.${detected}`) }) : text("undetected")}</p>}
        </div>
        <Preview result={result && { ...result, text: resolved?.text ?? result.text }} format="actions" />
      </div>
      {Object.keys(includes).length > 0 && <ul aria-label={text("includes")} className="mt-4 space-y-2">{Object.keys(includes).map(name => <li key={name} className="flex flex-wrap items-center gap-2 text-sm"><span className="min-w-0 flex-1 break-all">{text("included", { name })}</span><Button type="button" variant="ghost" className="min-h-11" onClick={() => setIncludes(({ [name]: _old, ...rest }) => rest)}>{text("removeInclude")}</Button></li>)}</ul>}
      {result && <div className="mt-4"><Notes notes={result.notes} {...(guide ? { guide } : {})} /></div>}
  </>;
  if (wizardFooter !== undefined) return <div data-platform-import-panel className="min-w-0 space-y-4">
    <h3 className="text-base font-semibold">{text("import")}</h3>
    <p className="text-sm text-muted-foreground">{text("importHelp")}</p>
    {content}
    {result?.text && <p className="text-sm text-muted-foreground">{description}</p>}
    {wizardFooter && createPortal(<>
      <Button type="button" variant="outline" className="min-h-11" onClick={onClose}>{commonText("form.createPrevious")}</Button>
      <Button type="button" className="min-h-11" disabled={!result?.text || deferred !== source} onClick={() => { if (result?.text && deferred === source) onApply(resolved?.text ?? result.text); }}>{commonText("form.createNext")}</Button>
    </>, wizardFooter)}
  </div>;
  if (embedded) return <div data-platform-import-panel className="min-w-0 space-y-4">
    {confirming ? <>
      <h2 ref={confirmationHeading} tabIndex={-1} className="text-lg font-semibold">{target}</h2>
      <p className="text-sm text-muted-foreground">{description}</p>
      <div className="dialog-footer pb-[env(safe-area-inset-bottom)]">
        <Button type="button" variant="outline" className="min-h-11" onClick={() => { restoreReviewFocus.current = true; setConfirming(false); }}>{commonText("account.back")}</Button>
        <Button type="button" className="min-h-11" onClick={apply}>{commonText("common.confirm")}</Button>
      </div>
    </> : <>
      <h2 className="text-lg font-semibold">{text("import")}</h2>
      <p className="text-sm text-muted-foreground">{text("importHelp")}</p>
      {content}
      <div className="dialog-footer pb-[env(safe-area-inset-bottom)]">{footer}</div>
    </>}
  </div>;
  return <>
    <Shell title={text("import")} description={text("importHelp")} onClose={onClose} footer={footer}>{content}</Shell>
    {confirming && result?.text && <DeleteConfirmDialog action={applyLabel} target={target} description={description} onClose={() => setConfirming(false)} onConfirm={apply} />}
  </>;
}

export function PipelineExportDialog({ definition, onClose }: { definition: string; onClose: () => void }) {
  useCommonTranslation();
  const id = useId(), [format, setFormat] = useState<TargetFormat>("jenkinsfile");
  const result = useMemo(() => exportPipeline(definition, format), [definition, format]);
  const download = () => {
    // A text type makes the browser add ".txt" to a name without an extension.
    const url = URL.createObjectURL(new Blob([result.text], { type: "application/octet-stream" })), link = document.createElement("a");
    link.href = url; link.download = FILE_NAMES[format]; link.click(); URL.revokeObjectURL(url);
  };
  return <Shell title={text("export")} description={text("exportHelp")} onClose={onClose} footer={<>
    <Button type="button" variant="outline" className="min-h-11" onClick={onClose}>{commonText("common.close")}</Button>
    <Button type="button" variant="outline" className="min-h-11" disabled={!result.text} onClick={() => void Promise.resolve().then(() => navigator.clipboard.writeText(result.text)).then(() => toast.success(text("copied"))).catch(() => toast.error(text("copyFailed")))}><Copy aria-hidden="true" />{text("copy")}</Button>
    <Button type="button" className="min-h-11" disabled={!result.text} onClick={download}><Download aria-hidden="true" />{text("download")}</Button>
  </>}>
    <div className="space-y-4">
      <div className="space-y-2"><label htmlFor={`${id}-target`} className="block text-sm font-medium">{text("target")}</label>
        <select id={`${id}-target`} className={`${field} sm:max-w-sm`} value={format} onChange={event => setFormat(event.target.value as TargetFormat)}>{TARGET_FORMATS.map(item => <option key={item} value={item}>{text(`format.${item}`)}</option>)}</select></div>
      <Preview result={result} format={format} />
      <Notes notes={result.notes} />
    </div>
  </Shell>;
}
