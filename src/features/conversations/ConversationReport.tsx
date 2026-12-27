import { useEffect, useRef, useState, type ReactNode } from "react";
import { Dialog } from "radix-ui";
import { Download, FileText, X } from "lucide-react";
import { ApiError, localizedFetch, errorText } from "../../shared/api/api";
import { commonText, useCommonTranslation } from "../../shared/i18n/i18n";
import { currentLocale, localizedPath } from "../../shared/i18n/locale";
import { Button } from "../../shared/ui/button";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { conversationText as t } from "./resource-config";
import { reviewApi, rt } from "../result-review/api";

function FileReviewAction({ workspace, id: fileId }: { workspace: string; id: string }) {
  useCommonTranslation();
  const [file, setFile] = useState<Awaited<ReturnType<typeof reviewApi.file>>>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [existing, setExisting] = useState("");
  useEffect(() => {
    const controller = new AbortController();
    void reviewApi.file(workspace, fileId, controller.signal)
      .then(value => { if (!controller.signal.aborted) setFile(value); })
      .catch(() => { if (!controller.signal.aborted) setFile(undefined); });
    return () => controller.abort();
  }, [workspace, fileId]);
  // The shell routes clicks on links, so a review that was just made opens through one too.
  const link = useRef<HTMLAnchorElement | null>(null);
  const reviewHref = (id: string) => localizedPath(`/workspaces/${encodeURIComponent(workspace)}/result-reviews/${encodeURIComponent(id)}`, currentLocale());
  async function start(startNew: boolean) {
    setBusy(true);
    setError("");
    try {
      const { id } = await reviewApi.create(workspace, { subject_kind: "chat_file", subject_id: fileId, ...(startNew ? { start_new: true } : {}) });
      if (!link.current) return;
      link.current.href = reviewHref(id);
      link.current.click();
    } catch (cause) {
      const detail = cause instanceof ApiError ? cause.details as { code?: string; id?: string } | undefined : undefined;
      if (cause instanceof ApiError && cause.status === 404) setFile(undefined);
      else if (cause instanceof ApiError && cause.status === 409 && detail?.code === "same_name" && detail.id) setExisting(detail.id);
      else setError(errorText(cause));
    } finally {
      setBusy(false);
    }
  }
  if (!file || (!file.write && !file.review_id)) return null;
  // Someone who may only read goes straight to the review the file belongs to.
  if (!file.write && file.review_id) return <Button asChild variant="outline" className="h-auto min-h-11 whitespace-normal"><a href={reviewHref(file.review_id)}>{rt("title")}</a></Button>;
  return <Dialog.Root open={!!existing} onOpenChange={open => { if (!open && !busy) { setExisting(""); setError(""); } }}>
    <a ref={link} hidden aria-hidden />
    <Dialog.Trigger asChild>
      <Button type="button" variant="outline" className="h-auto min-h-11 whitespace-normal" disabled={busy}
        onClick={event => { event.preventDefault(); void start(false); }}>{rt("title")}</Button>
    </Dialog.Trigger>
    {!existing && error && <span role="alert" className="basis-full text-sm text-destructive">{error}</span>}
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-50 bg-black/50" />
      <Dialog.Content className="fixed inset-x-3 top-1/2 z-50 mx-auto max-w-md -translate-y-1/2 space-y-4 rounded-xl border bg-card p-4 text-card-foreground shadow-lg">
        <Dialog.Title className="font-semibold">{rt("sameNameTitle")}</Dialog.Title>
        <Dialog.Description className="text-sm">{rt("sameNameHelp")}</Dialog.Description>
        {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
        <div className="flex flex-wrap justify-end gap-2">
          <Dialog.Close asChild><Button variant="ghost" className="min-h-11" disabled={busy}>{commonText("common.cancel")}</Button></Dialog.Close>
          <Button variant="outline" className="h-auto min-h-11 whitespace-normal" disabled={busy} onClick={() => void start(true)}>{rt("startNewReview")}</Button>
          <Button asChild className="h-auto min-h-11 whitespace-normal"><a href={reviewHref(existing)}>{rt("openOther")}</a></Button>
        </div>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

/** Only same-room authenticated Markdown files are upgraded into report cards. */
export function ConversationReport({ href, name, renderContent, agentDelivery = false }: { href: string; name: string; renderContent: (text: string) => ReactNode; agentDelivery?: boolean }) {
  const [open, setOpen] = useState(false);
  const [text, setText] = useState<string>();
  const [error, setError] = useState("");
  const [retry, setRetry] = useState(0);
  const reviewFile = agentDelivery && /\.md$/i.test(name)
    && /^\/api\/workspaces\/([^/]+)\/conversations\/[^/]+\/files\/(\d+)$/.exec(href);
  useEffect(() => {
    if (!open) return;
    const controller = new AbortController(); setError(""); setText(undefined);
    void (async () => {
      try {
        const response = await localizedFetch(href, { signal: controller.signal });
        if (!response.ok) throw new Error(t("reportUnavailable"));
        const reader = response.body!.getReader(); let size = 0; const chunks: Uint8Array[] = [];
        try { for (;;) { const {done,value}=await reader.read(); if(done) break; size+=value.length; if(size>1024*1024) throw new Error(t("reportPreviewLimit")); chunks.push(value); } }
        finally { await reader.cancel(); }
        const all = new Uint8Array(size); let offset=0; for(const chunk of chunks) { all.set(chunk,offset);offset+=chunk.length; }
        if (!controller.signal.aborted) setText(new TextDecoder().decode(all));
      } catch (cause) { if (!controller.signal.aborted) setError(errorText(cause)); }
    })();
    return () => controller.abort();
  }, [open,href,retry]);
  return <Dialog.Root open={open} onOpenChange={setOpen}>
    <span className="my-3 flex min-w-0 flex-wrap items-center gap-3 rounded-xl border border-primary/25 bg-muted/60 p-3 text-foreground" data-report-card>
      <FileText aria-hidden className="size-8 shrink-0 text-primary" /><span className="min-w-0 flex-1"><span className="block text-xs text-muted-foreground">{t("reportFile")}</span><span className="block break-words font-medium">{name}</span></span>
      <span className="flex min-w-0 flex-wrap gap-2"><Dialog.Trigger asChild><Button variant="outline" className="min-h-11">{t("preview")}</Button></Dialog.Trigger><Button asChild className="min-h-11"><a href={`${href}?download=true`} download={name}><Download className="size-4" />{t("download")}</a></Button>
        {reviewFile && <FileReviewAction key={href} workspace={decodeURIComponent(reviewFile[1]!)} id={reviewFile[2]!} />}
      </span>
    </span>
    <Dialog.Portal><Dialog.Overlay className="fixed inset-0 z-50 bg-black/50" /><Dialog.Content aria-describedby={undefined} className="fixed inset-3 z-50 flex min-w-0 flex-col overflow-hidden rounded-xl border bg-card text-card-foreground shadow-lg sm:inset-x-[8vw] sm:inset-y-8">
      <div className="flex shrink-0 items-center gap-3 border-b px-4 py-3"><Dialog.Title className="min-w-0 flex-1 truncate font-semibold">{name}</Dialog.Title><Dialog.Close asChild><Button variant="ghost" size="icon" aria-label={t("close")}><X /></Button></Dialog.Close></div>
      <div className="min-h-0 flex-1 overflow-auto p-4 text-sm leading-relaxed sm:p-6">{error ? <div role="alert" className="space-y-3"><p>{error}</p><Button variant="outline" onClick={() => setRetry(retry+1)}>{t("retryReport")}</Button></div> : text === undefined ? <LoadingSkeleton variant="form" /> : renderContent(text)}</div>
      <div className="flex shrink-0 justify-end border-t p-3 pb-[max(.75rem,env(safe-area-inset-bottom))]"><Button asChild className="min-h-11"><a href={`${href}?download=true`} download={name}><Download className="size-4" />{t("download")}</a></Button></div>
    </Dialog.Content></Dialog.Portal>
  </Dialog.Root>;
}
