import { Copy, Download, FileText, MessageSquare, Search, Trash2, Upload } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { formatDate, useWorkspaceTimezone } from "../../shared/timezone";
import { Button } from "../../shared/ui/button";
import { DeleteConfirmDialog } from "../../shared/ui/DeleteConfirmDialog";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { fileMarkdown, knowledgeApi, type LibraryFile } from "./knowledge-api";
import { ct } from "./types";

const SOURCES = ["", "library", "item", "conversation"] as const;

export function size(bytes: number) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

/**
 * The workspace file library: everything uploaded, wherever it went —
 * straight here (kept until deleted), into a description or document, or
 * into a conversation the reader is in. Text files become searchable by
 * meaning once semantic search is on.
 */
export function LibraryView({ workspace, permissions, conversationHref }: {
  workspace: string;
  permissions: Set<string>;
  conversationHref: (id: string) => string;
}) {
  const timezone = useWorkspaceTimezone();
  const [q, setQ] = useState("");
  const [source, setSource] = useState<(typeof SOURCES)[number]>("");
  const [page, setPage] = useState(1);
  const [data, setData] = useState<{ items: LibraryFile[]; total: number } | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [deleting, setDeleting] = useState<LibraryFile | null>(null);
  const input = useRef<HTMLInputElement>(null);
  const canUpload = permissions.has("collaboration.create") || permissions.has("collaboration.update");
  const canDelete = permissions.has("collaboration.delete");

  const load = useCallback(async () => {
    try { setData(await knowledgeApi.files(workspace, { q: q.trim(), source, page })); setError(""); }
    catch (failure) { setError(errorText(failure)); }
  }, [workspace, q, source, page]);
  useEffect(() => { const timer = setTimeout(() => void load(), 200); return () => clearTimeout(timer); }, [load]);

  const upload = async (files: FileList | null) => {
    if (!files?.length) return;
    setBusy(true);
    try {
      for (const file of Array.from(files)) await knowledgeApi.upload(workspace, file, true);
      toast.success(ct("library.uploaded", { count: files.length }));
      setPage(1);
      await load();
    } catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); if (input.current) input.current.value = ""; }
  };
  const copy = async (file: LibraryFile) => {
    try { await navigator.clipboard.writeText(fileMarkdown(file)); toast.success(ct("knowledge.copied")); }
    catch { toast.error(ct("library.copyFailed")); }
  };
  const pages = data ? Math.max(1, Math.ceil(data.total / 50)) : 1;

  return <section aria-label={ct("nav.files")} data-library className="flex min-w-0 flex-col gap-3 pb-4">
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      <div className="relative min-w-0 basis-full sm:max-w-72 sm:flex-1 sm:basis-auto">
        <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
        <Input aria-label={ct("library.search")} placeholder={ct("library.search")} className="min-h-11 pl-8 sm:min-h-9" value={q} onChange={event => { setQ(event.target.value); setPage(1); }} />
      </div>
      <select aria-label={ct("library.source")} className="min-h-11 min-w-0 flex-1 rounded-md sm:flex-none border bg-background px-2 text-base sm:min-h-9 sm:text-sm" value={source} onChange={event => { setSource(event.target.value as typeof source); setPage(1); }}>
        {SOURCES.map(value => <option key={value} value={value}>{ct(`library.source.${value || "all"}`)}</option>)}
      </select>
      {canUpload && <>
        <input ref={input} type="file" multiple hidden data-library-input onChange={event => void upload(event.target.files)} />
        <Button type="button" className="min-h-11 sm:ml-auto sm:min-h-9" disabled={busy} onClick={() => input.current?.click()}><Upload className="size-4" />{ct("library.upload")}</Button>
      </>}
    </div>
    <p className="text-xs text-muted-foreground">{ct("library.help")}</p>
    {error && <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert>}
    {!data ? <LoadingSkeleton /> : !data.items.length ? <p className="rounded-lg border border-dashed p-8 text-center text-sm text-muted-foreground">{ct("library.empty")}</p> : <ul className="flex min-w-0 flex-col divide-y rounded-lg border">
      {data.items.map(file => <li key={`${file.source}:${file.id}`} data-file={file.id} className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 px-3 py-2">
        <FileText className="size-4 shrink-0 text-muted-foreground" />
        <div className="flex min-w-0 flex-1 flex-col">
          <a href={file.url} target="_blank" rel="noreferrer" className="truncate text-sm font-medium hover:underline">{file.name}</a>
          <span className="flex min-w-0 flex-wrap gap-x-2 text-xs text-muted-foreground">
            <span>{ct(`library.source.${file.source}`)}</span>
            <span className="tabular-nums">{size(file.size)}</span>
            {file.owner_name && <span>{file.owner_name}</span>}
            <time>{formatDate(file.created_at, timezone)}</time>
            {file.index_state && <span data-index-state={file.index_state}>{ct(`library.index.${file.index_state}`)}</span>}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {file.source === "conversation" && <Button asChild variant="ghost" size="sm" className="min-h-11 sm:min-h-8"><a href={conversationHref(file.conversation_id)} title={file.conversation_title ?? ""}><MessageSquare className="size-4" /><span className="max-w-32 truncate">{file.conversation_title}</span></a></Button>}
          {file.source !== "conversation" && <Button variant="ghost" size="icon" className="size-11 sm:size-8" aria-label={`${ct("library.copy")} ${file.name}`} title={ct("library.copy")} onClick={() => void copy(file)}><Copy className="size-4" /></Button>}
          <Button asChild variant="ghost" size="icon" className="size-11 sm:size-8"><a href={file.source === "conversation" ? file.url : `${file.url}?download=true`} download={file.name} aria-label={`${ct("library.download")} ${file.name}`}><Download className="size-4" /></a></Button>
          {canDelete && file.source !== "conversation" && <Button variant="ghost" size="icon" className="size-11 text-destructive sm:size-8" aria-label={`${commonText("common.delete")} ${file.name}`} onClick={() => setDeleting(file)}><Trash2 className="size-4" /></Button>}
        </div>
      </li>)}
    </ul>}
    {data && pages > 1 && <div className="flex items-center justify-end gap-2 text-sm">
      <Button variant="outline" size="sm" className="min-h-11 sm:min-h-8" disabled={page <= 1} onClick={() => setPage(page - 1)}>{ct("library.previous")}</Button>
      <span className="tabular-nums">{page} / {pages}</span>
      <Button variant="outline" size="sm" className="min-h-11 sm:min-h-8" disabled={page >= pages} onClick={() => setPage(page + 1)}>{ct("library.next")}</Button>
    </div>}
    {deleting && <DeleteConfirmDialog target={deleting.name} onClose={() => setDeleting(null)} onConfirm={async () => { await knowledgeApi.removeFile(workspace, deleting.id); setDeleting(null); await load(); }} />}
  </section>;
}
