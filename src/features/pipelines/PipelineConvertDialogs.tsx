import { Copy, Download, FileUp } from "lucide-react";
import { Dialog } from "radix-ui";
import { useDeferredValue, useId, useMemo, useRef, useState, type ReactNode } from "react";
import { toast } from "sonner";
import { CodeEditor } from "../../shared/editor/CodeEditor";
import { commonText, pipelineConvertText as text, useCommonTranslation } from "../../shared/i18n/i18n";
import { Badge } from "../../shared/ui/badge";
import { Button } from "../../shared/ui/button";
import { DeleteConfirmDialog } from "../../shared/ui/DeleteConfirmDialog";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { detectFormat, exportPipeline, FILE_NAMES, importPipeline, MAX_SOURCE, SOURCE_FORMATS, TARGET_FORMATS, type ConvertResult, type Note, type SourceFormat, type TargetFormat } from "./convert";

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

function Notes({ notes }: { notes: Note[] }) {
  return <section aria-label={text("notes", { count: notes.length })} className="min-w-0 space-y-2">
    <h3 className="text-sm font-medium">{text("notes", { count: notes.length })}</h3>
    {notes.length ? <ul className="divide-y rounded-md border">{notes.map((note, index) => <li key={index} className="flex min-w-0 flex-wrap items-start gap-x-2 gap-y-1 p-3 text-sm">
      <Badge variant={badge[note.level]}>{text(`level.${note.level}`)}</Badge>
      <div className="min-w-0 flex-1 basis-56 space-y-1">
        {note.name && <p className="break-all font-mono text-xs">{note.name}</p>}
        <p className="break-words">{text(`note.${note.code}`)}</p>
        {note.snippet && <pre className="whitespace-pre-wrap break-all rounded bg-muted/50 p-2 font-mono text-xs text-muted-foreground">{note.snippet}</pre>}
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
export function PipelineImportDialog({ onApply, onClose }: { onApply: (definition: string) => void; onClose: () => void }) {
  useCommonTranslation();
  const id = useId(), input = useRef<HTMLInputElement>(null);
  const [source, setSource] = useState(""), [fileName, setFileName] = useState(""), [chosen, setChosen] = useState<SourceFormat | "auto">("auto"), [tooLarge, setTooLarge] = useState(false), [confirming, setConfirming] = useState(false);
  const deferred = useDeferredValue(source);
  const detected = useMemo(() => detectFormat(deferred, fileName), [deferred, fileName]), format = chosen === "auto" ? detected : chosen;
  const result = useMemo<ConvertResult | undefined>(() => tooLarge ? { text: "", notes: [{ level: "error", code: "tooLarge", name: fileName }] } : deferred.trim() && format ? importPipeline(deferred, format) : undefined, [deferred, format, tooLarge, fileName]);
  const load = async (file: File) => {
    setFileName(file.name);
    // Checked before reading, so a wrong choice cannot freeze the page.
    if (file.size > MAX_SOURCE) { setTooLarge(true); setSource(""); return; }
    setTooLarge(false); setSource(await file.text());
  };
  return <>
    <Shell title={text("import")} description={text("importHelp")} onClose={onClose} footer={<>
      <Button type="button" variant="outline" className="min-h-11" onClick={onClose}>{commonText("common.cancel")}</Button>
      <Button type="button" className="min-h-11" disabled={!result?.text || deferred !== source} onClick={() => setConfirming(true)}>{text("apply")}</Button>
    </>}>
      <div className="grid min-w-0 gap-4 lg:grid-cols-2">
        <div className="min-w-0 space-y-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <label htmlFor={`${id}-source`} className="text-sm font-medium">{text("source")}</label>
            <Button type="button" variant="outline" className="min-h-11" onClick={() => input.current?.click()}><FileUp aria-hidden="true" />{text("chooseFile")}</Button>
            <input ref={input} type="file" className="hidden" aria-label={text("chooseFile")} onChange={event => { const file = event.target.files?.[0]; event.target.value = ""; if (file) void load(file); }} />
          </div>
          <textarea id={`${id}-source`} aria-describedby={`${id}-hint`} spellCheck={false} autoCapitalize="off" autoCorrect="off" value={source} placeholder={text("sourcePlaceholder")}
            onChange={event => { setSource(event.target.value); setFileName(""); setTooLarge(false); }} className={`${field} h-56 resize-y py-2 font-mono text-xs lg:h-64`} />
          <p id={`${id}-hint`} className="text-xs text-muted-foreground">{text("sourceHint")}</p>
          <label htmlFor={`${id}-format`} className="block text-sm font-medium">{text("format")}</label>
          <select id={`${id}-format`} className={field} value={chosen} onChange={event => setChosen(event.target.value as SourceFormat | "auto")}>
            <option value="auto">{text("auto")}</option>{SOURCE_FORMATS.map(item => <option key={item} value={item}>{text(`format.${item}`)}</option>)}
          </select>
          {chosen === "auto" && source.trim() && <p role="status" className="text-xs text-muted-foreground">{detected ? text("detected", { format: text(`format.${detected}`) }) : text("undetected")}</p>}
        </div>
        <Preview result={result} format="actions" />
      </div>
      {result && <div className="mt-4"><Notes notes={result.notes} /></div>}
    </Shell>
    {confirming && result?.text && <DeleteConfirmDialog action={text("apply")} target={text("applyTarget")} description={text("applyHelp", { errors: result.notes.filter(note => note.level === "error").length })} onClose={() => setConfirming(false)} onConfirm={() => { onApply(result.text); onClose(); }} />}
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
