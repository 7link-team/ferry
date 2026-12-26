import { useUpdateGuard } from "../../shared/api/updateSafety";
import {
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Clock3,
  LoaderCircle,
  RotateCw,
  X,
  XCircle,
} from "lucide-react"
import { useEffect, useRef, useState } from "react"
import { fileSizeLabel } from "./file-browser-model"
import { useLocale, useTranslations } from "./compat"

export type UploadState = "queued" | "uploading" | "done" | "failed" | "cancelled"

export type UploadTask = {
  id: string
  name: string
  size: number
  loaded: number
  state: UploadState
  error?: string | undefined
}

export const uploadActive = (task: UploadTask) =>
  task.state === "queued" || task.state === "uploading"

type Upload = (
  parentID: string,
  file: File,
  onProgress: (loaded: number) => void,
  signal: AbortSignal
) => Promise<unknown>

/**
 * Background uploads, three at a time, for the upload panel: each file's
 * progress and outcome, cancel and retry. While any is going, leaving the
 * page (closing the tab or following an in-app link) asks first; leaving
 * anyway stops them.
 */
export function useUploadQueue(
  upload: Upload,
  onUploaded: () => void,
  errorMessage: (cause: unknown) => string
) {
  const tf = useTranslations("files")
  const [tasks, setTasks] = useState<UploadTask[]>([])
  const [collapsed, setCollapsed] = useState(false)
  const jobs = useRef(
    new Map<string, { file: File; parentID: string; controller?: AbortController }>()
  )
  const latest = useRef({ upload, onUploaded, errorMessage })
  latest.current = { upload, onUploaded, errorMessage }
  const patch = (id: string, change: Partial<UploadTask>) =>
    setTasks((current) =>
      current.map((task) => (task.id === id ? { ...task, ...change } : task))
    )
  const enqueue = (parentID: string, file: File) => {
    const id = crypto.randomUUID()
    jobs.current.set(id, { file, parentID })
    setTasks((current) => [
      ...current,
      { id, name: file.name, size: file.size, loaded: 0, state: "queued" },
    ])
    setCollapsed(false)
  }
  useEffect(() => {
    const running = tasks.filter((task) => task.state === "uploading").length
    const next = tasks
      .filter((task) => task.state === "queued")
      .slice(0, Math.max(0, 3 - running))
    for (const task of next) {
      const job = jobs.current.get(task.id)
      if (!job || job.controller) continue
      const controller = new AbortController()
      job.controller = controller
      patch(task.id, { state: "uploading", loaded: 0, error: undefined })
      let reported = 0
      latest.current
        .upload(
          job.parentID,
          job.file,
          (loaded) => {
            // Re-render at most every 1% so large uploads stay smooth.
            if (loaded - reported < task.size / 100 && loaded < task.size) return
            reported = loaded
            patch(task.id, { loaded: Math.min(loaded, task.size) })
          },
          controller.signal
        )
        .then(() => {
          patch(task.id, { state: "done", loaded: task.size })
          latest.current.onUploaded()
        })
        .catch((cause: unknown) => {
          if (cause instanceof DOMException && cause.name === "AbortError")
            patch(task.id, { state: "cancelled" })
          else patch(task.id, { state: "failed", error: latest.current.errorMessage(cause) })
        })
    }
  }, [tasks])
  const cancel = (id: string) => {
    const job = jobs.current.get(id)
    if (job?.controller) job.controller.abort()
    else patch(id, { state: "cancelled" })
  }
  const retry = (id: string) => {
    const job = jobs.current.get(id)
    if (job) delete job.controller
    patch(id, { state: "queued", loaded: 0, error: undefined })
  }
  const uploading = tasks.some(uploadActive)
  useUpdateGuard(() => uploading || tasks.some(task => task.state === "failed"))
  useEffect(() => {
    if (!uploading) return
    const unload = (event: BeforeUnloadEvent) => {
      event.preventDefault()
      event.returnValue = ""
    }
    const click = (event: MouseEvent) => {
      if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
      const anchor =
        event.target instanceof Element
          ? event.target.closest<HTMLAnchorElement>("a[href]")
          : null
      if (!anchor || anchor.hasAttribute("download") || (anchor.target && anchor.target !== "_self")) return
      const url = new URL(anchor.href, location.href)
      if (url.origin !== location.origin) return
      const stays =
        url.pathname === location.pathname &&
        new URLSearchParams(url.search).get("view") ===
          new URLSearchParams(location.search).get("view")
      if (stays) return
      if (window.confirm(tf("leaveWhileUploading"))) return
      event.preventDefault()
      event.stopImmediatePropagation()
    }
    window.addEventListener("beforeunload", unload)
    document.addEventListener("click", click, true)
    return () => {
      window.removeEventListener("beforeunload", unload)
      document.removeEventListener("click", click, true)
    }
  }, [uploading, tf])
  useEffect(
    () => () => {
      jobs.current.forEach((job) => job.controller?.abort())
    },
    []
  )
  return {
    enqueue,
    uploading,
    panel: {
      tasks,
      collapsed,
      onToggle: () => setCollapsed((value) => !value),
      onCancel: cancel,
      onRetry: retry,
      onCancelAll: () => tasks.filter(uploadActive).forEach((task) => cancel(task.id)),
      onClose: () => {
        jobs.current.clear()
        setTasks([])
      },
    },
  }
}

/** Every file being uploaded, in the bottom-right corner, with its progress and outcome. */
export function UploadPanel({
  tasks,
  collapsed,
  onToggle,
  onCancel,
  onRetry,
  onCancelAll,
  onClose,
}: {
  tasks: readonly UploadTask[]
  collapsed: boolean
  onToggle: () => void
  onCancel: (id: string) => void
  onRetry: (id: string) => void
  onCancelAll: () => void
  onClose: () => void
}) {
  const tf = useTranslations("files")
  const locale = useLocale()
  if (!tasks.length) return null
  const active = tasks.filter(uploadActive).length
  const done = tasks.filter((task) => task.state === "done").length
  const failed = tasks.filter((task) => task.state === "failed").length
  const total = tasks.reduce((sum, task) => sum + task.size, 0)
  const sent = tasks.reduce(
    (sum, task) => sum + (task.state === "done" ? task.size : task.loaded),
    0
  )
  const title = active
    ? tf("uploadsActive", { done, total: tasks.length })
    : failed
      ? tf("uploadsFailed", { done, failed })
      : tf("uploadsDone", { done })
  return (
    <section
      aria-label={tf("uploadPanel")}
      data-upload-panel
      className="fixed end-4 bottom-4 z-50 flex max-h-[min(28rem,70dvh)] w-[min(24rem,calc(100vw-2rem))] flex-col overflow-hidden rounded-lg border bg-background shadow-lg"
    >
      <header className="flex items-center gap-2 border-b px-3 py-2">
        {active ? (
          <LoaderCircle className="size-4 shrink-0 animate-spin text-primary" />
        ) : failed ? (
          <XCircle className="size-4 shrink-0 text-destructive" />
        ) : (
          <CheckCircle2 className="size-4 shrink-0 text-emerald-600" />
        )}
        <h2 className="min-w-0 flex-1 truncate text-sm font-medium" aria-live="polite">
          {title}
        </h2>
        {active > 0 && (
          <button
            type="button"
            className="min-h-9 rounded-md px-2 text-xs text-muted-foreground hover:bg-accent"
            onClick={onCancelAll}
          >
            {tf("cancelAllUploads")}
          </button>
        )}
        <button
          type="button"
          aria-label={collapsed ? tf("expandUploads") : tf("collapseUploads")}
          aria-expanded={!collapsed}
          className="flex size-9 items-center justify-center rounded-md hover:bg-accent"
          onClick={onToggle}
        >
          {collapsed ? <ChevronUp className="size-4" /> : <ChevronDown className="size-4" />}
        </button>
        {!active && (
          <button
            type="button"
            aria-label={tf("closeUploads")}
            className="flex size-9 items-center justify-center rounded-md hover:bg-accent"
            onClick={onClose}
          >
            <X className="size-4" />
          </button>
        )}
      </header>
      {active > 0 && (
        <div
          role="progressbar"
          aria-label={tf("uploadPanel")}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={total ? Math.round((sent / total) * 100) : 0}
          className="h-1 bg-muted"
        >
          <div
            className="h-full bg-primary transition-[width]"
            style={{ width: `${total ? (sent / total) * 100 : 0}%` }}
          />
        </div>
      )}
      {!collapsed && (
        <ul className="min-h-0 flex-1 divide-y overflow-y-auto">
          {tasks.map((task) => {
            const percent = task.size
              ? Math.min(100, Math.round((task.loaded / task.size) * 100))
              : task.state === "done"
                ? 100
                : 0
            return (
              <li
                key={task.id}
                data-upload={task.state}
                className="flex min-w-0 items-center gap-2 px-3 py-2"
              >
                <span className="shrink-0" aria-hidden>
                  {task.state === "uploading" ? (
                    <LoaderCircle className="size-4 animate-spin text-primary" />
                  ) : task.state === "done" ? (
                    <CheckCircle2 className="size-4 text-emerald-600" />
                  ) : task.state === "failed" ? (
                    <XCircle className="size-4 text-destructive" />
                  ) : task.state === "cancelled" ? (
                    <X className="size-4 text-muted-foreground" />
                  ) : (
                    <Clock3 className="size-4 text-muted-foreground" />
                  )}
                </span>
                <div className="min-w-0 flex-1">
                  <p className="truncate text-sm" title={task.name}>
                    {task.name}
                  </p>
                  {task.state === "uploading" && (
                    <div className="mt-1 h-1 overflow-hidden rounded-full bg-muted">
                      <div
                        className="h-full bg-primary transition-[width]"
                        style={{ width: `${percent}%` }}
                      />
                    </div>
                  )}
                  <p
                    className={`truncate text-xs ${task.state === "failed" ? "text-destructive" : "text-muted-foreground"}`}
                    title={task.error}
                  >
                    {task.state === "uploading"
                      ? `${fileSizeLabel(task.loaded, locale)} / ${fileSizeLabel(task.size, locale)} · ${percent}%`
                      : task.state === "failed"
                        ? task.error || tf("uploadFailed")
                        : task.state === "done"
                          ? `${fileSizeLabel(task.size, locale)} · ${tf("uploadDone")}`
                          : task.state === "cancelled"
                            ? tf("uploadCancelled")
                            : `${fileSizeLabel(task.size, locale)} · ${tf("uploadQueued")}`}
                  </p>
                </div>
                {uploadActive(task) ? (
                  <button
                    type="button"
                    aria-label={tf("cancelUploadNamed", { name: task.name })}
                    title={tf("cancelUpload")}
                    className="flex size-9 shrink-0 items-center justify-center rounded-md hover:bg-accent"
                    onClick={() => onCancel(task.id)}
                  >
                    <X className="size-4" />
                  </button>
                ) : task.state === "failed" || task.state === "cancelled" ? (
                  <button
                    type="button"
                    aria-label={tf("retryUploadNamed", { name: task.name })}
                    title={tf("retryUpload")}
                    className="flex size-9 shrink-0 items-center justify-center rounded-md hover:bg-accent"
                    onClick={() => onRetry(task.id)}
                  >
                    <RotateCw className="size-4" />
                  </button>
                ) : null}
              </li>
            )
          })}
        </ul>
      )}
    </section>
  )
}
