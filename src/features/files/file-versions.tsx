import { Eye, Download, History, RotateCcw } from "lucide-react"
import { useEffect, useState } from "react"
import { toast } from "sonner"
import type { FileVersion, FileVersions } from "./api"
import {
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  useLocale,
  useTranslations,
} from "./compat"
import type { FileBrowserNode } from "./file-browser-model"
import { fileSizeLabel } from "./file-browser-model"
import { FilePreviewDialog } from "./file-preview"

/** What the versions dialog asks of its page. */
export type FileVersionsApi = {
  list: (node: FileBrowserNode) => Promise<FileVersions>
  load: (node: FileBrowserNode, version: string, maxBytes: number, signal: AbortSignal) => Promise<Blob>
  download: (node: FileBrowserNode, version: string) => Promise<unknown>
  restore: (node: FileBrowserNode, version: string, revision: number) => Promise<unknown>
}

/**
 * A file's versions, newest first: look at one, download it, or make it the
 * current version again (which adds a version; none is lost).
 */
export function FileVersionsDialog({
  node,
  api,
  onRestored,
  onClose,
}: {
  node: FileBrowserNode
  api: FileVersionsApi
  onRestored: () => void
  onClose: () => void
}) {
  const tf = useTranslations("files")
  const locale = useLocale()
  const [state, setState] = useState<{ data: FileVersions | null; error: string }>({ data: null, error: "" })
  const [busy, setBusy] = useState(false)
  const [viewing, setViewing] = useState<FileVersion | null>(null)
  const [reload, setReload] = useState(0)

  useEffect(() => {
    let active = true
    api.list(node).then(
      (data) => active && setState({ data, error: "" }),
      (cause: unknown) => active && setState({ data: null, error: cause instanceof Error ? cause.message : String(cause) })
    )
    return () => {
      active = false
    }
  }, [api, node, reload])

  const when = (at: string) => {
    const date = new Date(at)
    return Number.isNaN(date.getTime()) ? "" : date.toLocaleString(locale)
  }
  const restore = async (version: FileVersion) => {
    if (!state.data) return
    setBusy(true)
    try {
      await api.restore(node, version.id, state.data.revision ?? node.revision)
      toast.success(tf("versionRestored", { number: version.number }))
      onRestored()
      setReload((n) => n + 1)
    } catch (cause) {
      toast.error(cause instanceof Error ? cause.message : String(cause))
    } finally {
      setBusy(false)
    }
  }

  return (
    <>
      <Dialog open onOpenChange={(open) => !open && !busy && onClose()}>
        <DialogContent data-file-versions className="flex max-h-[85dvh] flex-col sm:w-[min(40rem,calc(100vw-1rem))] sm:max-w-none">
          <DialogHeader>
            <DialogTitle className="flex min-w-0 items-center gap-2 pr-8">
              <History className="size-5 shrink-0 text-muted-foreground" />
              <span className="min-w-0 truncate">{tf("versionsOf", { name: node.name })}</span>
            </DialogTitle>
            <DialogDescription>
              {state.data && !state.data.restorable ? tf("versionsReadonly") : tf("versionsHelp")}
            </DialogDescription>
          </DialogHeader>
          {state.error ? (
            <p role="alert" className="text-sm text-destructive">{state.error}</p>
          ) : !state.data ? (
            <p className="text-sm text-muted-foreground">{tf("loading")}</p>
          ) : (
            <ul className="-mx-1 min-h-0 flex-1 divide-y overflow-y-auto">
              {state.data.items.map((version) => (
                <li key={version.id} data-version={version.number} data-version-current={version.current ? "true" : undefined} className="flex flex-wrap items-center gap-x-3 gap-y-1 px-1 py-2">
                  <div className="min-w-0 flex-1">
                    <p className="flex items-center gap-2 text-sm font-medium">
                      {tf("versionNumber", { number: version.number })}
                      {version.current && (
                        <span className="rounded-full border px-1.5 py-0.5 text-xs font-normal text-muted-foreground">{tf("versionCurrent")}</span>
                      )}
                    </p>
                    <p className="truncate text-xs text-muted-foreground">
                      {[version.created_by_name, when(version.created_at), fileSizeLabel(version.size, locale)].filter(Boolean).join(" · ")}
                    </p>
                  </div>
                  <div className="flex shrink-0 gap-1">
                    <Button type="button" variant="ghost" size="icon" className="size-11 sm:size-9" aria-label={tf("open")} title={tf("open")} onClick={() => setViewing(version)}>
                      <Eye />
                    </Button>
                    <Button type="button" variant="ghost" size="icon" className="size-11 sm:size-9" aria-label={tf("download")} title={tf("download")} onClick={() => void api.download(node, version.id)}>
                      <Download />
                    </Button>
                    {state.data?.restorable && !version.current && (
                      <Button type="button" variant="outline" size="sm" className="min-h-11 sm:min-h-9" disabled={busy} onClick={() => void restore(version)}>
                        <RotateCcw className="size-4" />
                        {tf("versionRestore")}
                      </Button>
                    )}
                  </div>
                </li>
              ))}
            </ul>
          )}
        </DialogContent>
      </Dialog>
      {viewing && (
        <FilePreviewDialog
          node={{ ...node, size: viewing.size, name: node.name }}
          loadFile={(_, maxBytes, signal) => api.load(node, viewing.id, maxBytes, signal)}
          onDownload={() => api.download(node, viewing.id)}
          onClose={() => setViewing(null)}
        />
      )}
    </>
  )
}
