import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react"
import { toast } from "sonner"
import { announce, snapshot, subscribe } from "../../shared/routing/url-state"
import { fileMarkdown, treeFileURL } from "../collaboration/knowledge-api"
import {
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  useTranslations,
} from "./compat"
import { FileBrowser, type FileBrowserProps } from "./file-browser"
import {
  materializeDroppedEntries,
  parentFileBrowserDirectoryID,
  fileBrowserViewState,
  fileBrowserViewParams,
  storeFileBrowserView,
  storedFileBrowserView,
  type FileBrowserLocation,
  type FileBrowserNode,
  type FileBrowserRoot,
} from "./file-browser-model"
import { fileBrowserViewLoader } from "./file-collections"
import { UploadPanel, uploadActive, type UploadTask } from "./upload-panel"
import {
  ApiError,
  businessCode,
  clientErrorMessage,
  filesApi,
  type FileOperationInput,
} from "./api"
import {
  confirmedFileOperation,
  executeFileOperation,
  fileOperationIdentity,
  type PendingFileOperation,
} from "./file-operation"

type BrowserState = {
  requestKey: string
  roots: FileBrowserRoot[]
  path: FileBrowserLocation[]
  nodes: FileBrowserNode[]
  nextAfter: string
  status: FileBrowserProps["status"]
}

type FileClipboard = {
  action: "copy" | "move"
  nodes: FileBrowserNode[]
  sourceParentID: string
  scopeKey: string
}

const emptyState: BrowserState = {
  requestKey: "",
  roots: [],
  path: [],
  nodes: [],
  nextAfter: "",
  status: "loading",
}

function failureStatus(cause: unknown): FileBrowserProps["status"] {
  if (cause instanceof ApiError && cause.status === 403) return "forbidden"
  if (cause instanceof ApiError && cause.status === 503) return "unavailable"
  return "error"
}

function actionMessage(cause: unknown): string {
  if (cause instanceof ApiError) return cause.message
  if (cause instanceof Error && cause.message)
    return clientErrorMessage(cause.message)
  return clientErrorMessage("invalid_response")
}

/** The URL's query, kept in history like a router's search params. */
function useSearchParams() {
  useSyncExternalStore(subscribe, snapshot)
  const params = new URLSearchParams(location.search)
  const set = useCallback(
    (
      next: URLSearchParams | ((current: URLSearchParams) => URLSearchParams),
      options: { replace?: boolean } = {}
    ) => {
      const value =
        typeof next === "function"
          ? next(new URLSearchParams(location.search))
          : next
      const search = value.toString()
      const target = `${location.pathname}${search ? `?${search}` : ""}`
      if (target === snapshot()) return
      if (options.replace) history.replaceState(history.state, "", target)
      else history.pushState(history.state, "", target)
      announce()
    },
    []
  )
  return [params, set] as const
}

/**
 * The workspace file manager: the workspace's folders, the caller's own,
 * and read-only work item attachments and conversation files.
 */
export function FilesPage({
  workspace,
  permissions,
}: {
  workspace: string
  permissions: Set<string>
}) {
  const tf = useTranslations("files")
  const [searchParams, setSearchParams] = useSearchParams()
  const [state, setState] = useState<BrowserState>(emptyState)
  const [recycleBin, setRecycleBin] = useState(false)
  const [locationScope, setLocationScope] = useState(workspace)
  const currentNodeID = useRef<string | null>(null)
  const [recycleReturn, setRecycleReturn] = useState<{
    scope: string
    id: string
  } | null>(null)
  const [pageHistory, setPageHistory] = useState<string[]>([])
  const [directoryBack, setDirectoryBack] = useState<string[]>([])
  const [directoryForward, setDirectoryForward] = useState<string[]>([])
  const [reload, setReload] = useState(0)
  const [busy, setBusy] = useState(false)
  const [clipboard, setClipboard] = useState<FileClipboard | null>(null)
  const [pendingOperation, setPendingOperation] =
    useState<PendingFileOperation | null>(null)
  const [actionError, setActionError] = useState<{
    scope: string
    message: string
  } | null>(null)
  const generation = useRef(0)
  const [loadView] = useState(() => fileBrowserViewLoader(filesApi))
  const api = filesApi(workspace)
  const operationAttempt = useRef<{
    identity: string
    idempotencyKey: string
  } | null>(null)
  const scopeKey = workspace
  const queryID = /^[1-9][0-9]{0,18}$/u
  const requestedDirectoryID = searchParams.get("directory")
  const requestedPreviewID = searchParams.get("preview")
  const selectedNodeID =
    locationScope === scopeKey &&
    requestedDirectoryID &&
    queryID.test(requestedDirectoryID)
      ? requestedDirectoryID
      : null
  const previewID =
    requestedPreviewID && queryID.test(requestedPreviewID)
      ? requestedPreviewID
      : undefined
  const pageAfter =
    locationScope === scopeKey && queryID.test(searchParams.get("after") ?? "")
      ? (searchParams.get("after") ?? "")
      : ""
  const visiblePageHistory = locationScope === scopeKey ? pageHistory : []
  const visibleDirectoryBack = locationScope === scopeKey ? directoryBack : []
  const visibleDirectoryForward =
    locationScope === scopeKey ? directoryForward : []
  const requestKey = [
    scopeKey,
    recycleBin ? "trashed" : "active",
    selectedNodeID ?? "",
    pageAfter,
    reload,
  ].join(":")
  const visibleState: BrowserState =
    state.requestKey === requestKey ? state : emptyState
  const roots = visibleState.roots
  const currentDirectoryID = visibleState.path.at(-1)?.id ?? null
  const directoryBackTarget =
    visibleDirectoryBack.at(-1) ??
    parentFileBrowserDirectoryID(visibleState.path)

  // What the caller may do where they are: their own files are theirs; the
  // workspace's follow their role; attachments and conversation files only
  // open, download and copy out.
  const currentRoot = roots.find((root) => root.id === visibleState.path[0]?.id)
  const may = (root: FileBrowserRoot | undefined, permission: string) =>
    !!root &&
    !root.readonly &&
    (root.scope === "personal" ||
      (root.scope === "workspace" && permissions.has(permission)))
  const canCreate = may(currentRoot, "collaboration.create")
  const canUpdate = may(currentRoot, "collaboration.update")
  const canDelete = may(currentRoot, "collaboration.delete")
  const canRead = permissions.has("collaboration.read")

  useEffect(() => {
    const request = ++generation.current
    let active = true
    void loadView({ workspace, recycleBin, reload }, selectedNodeID, pageAfter)
      .then(({ directoryID, ...view }) => {
        if (!active || request !== generation.current) return
        currentNodeID.current = directoryID
        setState({ requestKey, ...view, status: "ready" })
      })
      .catch((cause: unknown) => {
        if (!active || request !== generation.current) return
        currentNodeID.current = null
        setState({
          ...emptyState,
          requestKey,
          status: failureStatus(cause),
        })
      })
    return () => {
      active = false
    }
  }, [loadView, workspace, selectedNodeID, recycleBin, pageAfter, reload, requestKey])

  const refresh = () => setReload((value) => value + 1)
  // A layout or order in the URL (a shared link, history) becomes this browser's choice too.
  const urlView = ["layout", "sort", "descending"]
    .map((key) => searchParams.get(key) ?? "")
    .join("|")
  useEffect(() => {
    if (urlView !== "||")
      storeFileBrowserView(fileBrowserViewState(searchParams, storedFileBrowserView()))
  }, [urlView]) // eslint-disable-line react-hooks/exhaustive-deps

  // Uploads run in the background, three at a time, listed in the upload panel.
  const [uploads, setUploads] = useState<UploadTask[]>([])
  const [uploadsCollapsed, setUploadsCollapsed] = useState(false)
  const uploadJobs = useRef(
    new Map<string, { file: File; parentID: string; controller?: AbortController }>()
  )
  const patchUpload = (id: string, patch: Partial<UploadTask>) =>
    setUploads((current) =>
      current.map((task) => (task.id === id ? { ...task, ...patch } : task))
    )
  const enqueueUpload = (parentID: string, file: File) => {
    const id = crypto.randomUUID()
    uploadJobs.current.set(id, { file, parentID })
    setUploads((current) => [
      ...current,
      { id, name: file.name, size: file.size, loaded: 0, state: "queued" },
    ])
    setUploadsCollapsed(false)
  }
  const uploading = uploads.some(uploadActive)
  useEffect(() => {
    const running = uploads.filter((task) => task.state === "uploading").length
    const next = uploads
      .filter((task) => task.state === "queued")
      .slice(0, Math.max(0, 3 - running))
    for (const task of next) {
      const job = uploadJobs.current.get(task.id)
      if (!job || job.controller) continue
      const controller = new AbortController()
      job.controller = controller
      patchUpload(task.id, { state: "uploading", loaded: 0, error: undefined })
      let reported = 0
      filesApi(workspace)
        .uploadFileWithProgress(
          job.parentID,
          job.file,
          (loaded) => {
            // Re-render at most every 1% so large uploads stay smooth.
            if (loaded - reported < task.size / 100 && loaded < task.size) return
            reported = loaded
            patchUpload(task.id, { loaded: Math.min(loaded, task.size) })
          },
          controller.signal
        )
        .then(() => {
          patchUpload(task.id, { state: "done", loaded: task.size })
          refresh()
        })
        .catch((cause: unknown) => {
          if (cause instanceof DOMException && cause.name === "AbortError")
            patchUpload(task.id, { state: "cancelled" })
          else patchUpload(task.id, { state: "failed", error: actionMessage(cause) })
        })
    }
  }, [uploads, workspace]) // eslint-disable-line react-hooks/exhaustive-deps
  const cancelUpload = (id: string) => {
    const job = uploadJobs.current.get(id)
    if (job?.controller) job.controller.abort()
    else patchUpload(id, { state: "cancelled" })
  }
  const cancelAllUploads = () =>
    uploads.filter(uploadActive).forEach((task) => cancelUpload(task.id))
  const retryUpload = (id: string) => {
    const job = uploadJobs.current.get(id)
    if (job) delete job.controller
    patchUpload(id, { state: "queued", loaded: 0, error: undefined })
  }
  const closeUploads = () => {
    uploadJobs.current.clear()
    setUploads([])
  }
  // Leaving the page would drop the uploads: ask first, for tab closes and in-app links.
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
  // Unmounting (after confirming to leave) stops whatever is still going.
  useEffect(
    () => () => {
      uploadJobs.current.forEach((job) => job.controller?.abort())
    },
    []
  )
  const setDirectoryLocation = (id: string | null, replace = false) =>
    setSearchParams(
      (current) => {
        const next = new URLSearchParams(current)
        if (id) next.set("directory", id)
        else next.delete("directory")
        next.delete("preview")
        next.delete("after")
        return next
      },
      { replace }
    )
  const setPageLocation = (value: string) =>
    setSearchParams((current) => {
      const next = new URLSearchParams(current)
      if (value) next.set("after", value)
      else next.delete("after")
      next.delete("preview")
      return next
    })
  const navigate = (nextNodeID: string) => {
    const current = currentNodeID.current
    setDirectoryBack((values) =>
      current && current !== nextNodeID
        ? locationScope === scopeKey
          ? [...values, current]
          : [current]
        : locationScope === scopeKey
          ? values
          : []
    )
    setDirectoryForward([])
    setRecycleBin(false)
    setLocationScope(scopeKey)
    setPageHistory([])
    setActionError(null)
    setDirectoryLocation(nextNodeID)
  }
  const run = async (operation: () => Promise<void>): Promise<boolean> => {
    if (busy) return false
    setBusy(true)
    setActionError(null)
    try {
      await operation()
      return true
    } catch (cause) {
      setActionError({ scope: scopeKey, message: actionMessage(cause) })
      return false
    } finally {
      setBusy(false)
    }
  }
  const parentID = () => currentNodeID.current
  const writeParentID = async () => {
    const current = parentID()
    if (current) return current
    throw new Error("invalid_response")
  }
  const setFileClipboard = (
    action: FileClipboard["action"],
    nodes: readonly FileBrowserNode[]
  ) => {
    const sourceParentID = parentID()
    if (!sourceParentID || !nodes.length) return
    setClipboard({ action, nodes: [...nodes], sourceParentID, scopeKey })
  }
  const download = async (node: FileBrowserNode) => {
    const blob = await api.downloadFile(node.id)
    const url = URL.createObjectURL(blob)
    const anchor = document.createElement("a")
    anchor.href = url
    anchor.download = node.name
    anchor.click()
    URL.revokeObjectURL(url)
  }
  const copyLink = async (node: FileBrowserNode) => {
    try {
      await navigator.clipboard.writeText(
        fileMarkdown({
          name: node.name,
          mime: node.detectedType ?? "",
          url: treeFileURL(workspace, node.id),
        })
      )
      toast.success(tf("linkCopied"))
      return true
    } catch {
      toast.error(tf("linkCopyFailed"))
      return false
    }
  }
  const preview = useCallback(
    (node: FileBrowserNode, maxBytes: number, signal: AbortSignal) =>
      filesApi(workspace).previewFile(node.id, maxBytes, signal),
    [workspace]
  )
  const restore = async (
    node: FileBrowserNode,
    name?: string
  ): Promise<"restored" | "name-conflict" | "failed"> => {
    if (busy) return "failed"
    setBusy(true)
    setActionError(null)
    try {
      await api.restoreFileEntry(node.id, node.revision, name)
      refresh()
      return "restored"
    } catch (cause) {
      if (
        cause instanceof ApiError &&
        cause.businessCode === businessCode.fileRestoreNameConflict
      )
        return "name-conflict"
      setActionError({ scope: scopeKey, message: actionMessage(cause) })
      return "failed"
    } finally {
      setBusy(false)
    }
  }

  const performFileOperation = async (
    input: FileOperationInput,
    suppliedIdempotencyKey?: string
  ): Promise<boolean> => {
    if (busy) return false
    const identity = fileOperationIdentity(input)
    const idempotencyKey =
      suppliedIdempotencyKey ??
      (operationAttempt.current?.identity === identity
        ? operationAttempt.current.idempotencyKey
        : crypto.randomUUID())
    operationAttempt.current = { identity, idempotencyKey }
    setBusy(true)
    setActionError(null)
    try {
      const result = await executeFileOperation(
        (request, key) => api.createFileOperation(request, key),
        input,
        idempotencyKey
      )
      if (result.kind === "conflict") {
        setPendingOperation(result.pending)
        return false
      }
      if (result.kind === "error") {
        if (result.definitive) operationAttempt.current = null
        setActionError({
          scope: scopeKey,
          message: actionMessage(result.cause),
        })
        return false
      }
      operationAttempt.current = null
      setPendingOperation(null)
      if (input.action === "move") setClipboard(null)
      refresh()
      return true
    } finally {
      setBusy(false)
    }
  }

  const confirmFileOperation = () => {
    if (!pendingOperation) return
    const input = confirmedFileOperation(pendingOperation)
    if (!input) return
    void performFileOperation(input, pendingOperation.idempotencyKey)
  }
  const moveSourceAllowed =
    clipboard?.action !== "move" ||
    clipboard.nodes.every((node) => !node.readonly)

  return (
    <>
      <FileBrowser
        viewState={fileBrowserViewState(searchParams, storedFileBrowserView())}
        onViewStateChange={(next) => {
          storeFileBrowserView(next)
          setSearchParams((current) => fileBrowserViewParams(current, next), {
            replace: true,
          })
        }}
        roots={roots}
        path={visibleState.path}
        nodes={visibleState.nodes}
        status={visibleState.status}
        busy={busy}
        actionError={actionError?.scope === scopeKey ? actionError.message : ""}
        notice={currentRoot?.readonly && !recycleBin ? tf("readonlyLocation") : undefined}
        clipboard={
          clipboard?.scopeKey === scopeKey
            ? { action: clipboard.action, count: clipboard.nodes.length }
            : undefined
        }
        initialPreviewID={previewID}
        onClosePreview={() =>
          setSearchParams(
            (current) => {
              const next = new URLSearchParams(current)
              next.delete("preview")
              return next
            },
            { replace: true }
          )
        }
        onOpenNewTab={
          canRead
            ? (node) => {
                if (node.kind === "directory") {
                  const target = new URL(window.location.href)
                  target.searchParams.delete("preview")
                  target.searchParams.set("directory", node.id)
                  target.searchParams.delete("after")
                  window.open(target, "_blank", "noopener,noreferrer")
                  return
                }
                window.open(
                  api.fileContentURL(node.id),
                  "_blank",
                  "noopener,noreferrer"
                )
              }
            : undefined
        }
        recycleBin={recycleBin}
        onOpenRecycleBin={
          visibleState.status === "ready"
            ? () => {
                const current = currentNodeID.current
                if (current) setRecycleReturn({ scope: scopeKey, id: current })
                setRecycleBin(true)
                setLocationScope(scopeKey)
                setDirectoryLocation(null)
                setPageHistory([])
                setActionError(null)
              }
            : undefined
        }
        onNavigate={visibleState.status === "ready" ? navigate : undefined}
        onBack={
          recycleBin && recycleReturn?.scope === scopeKey
            ? () => {
                setRecycleBin(false)
                setPageHistory([])
                setDirectoryLocation(recycleReturn.id)
              }
            : directoryBackTarget
              ? () => {
                  const current = currentNodeID.current
                  if (!current) return
                  setDirectoryBack((values) => values.slice(0, -1))
                  setDirectoryForward((values) => [...values, current])
                  setPageHistory([])
                  setActionError(null)
                  setDirectoryLocation(directoryBackTarget)
                }
              : undefined
        }
        onForward={
          visibleDirectoryForward.length
            ? () => {
                const target = visibleDirectoryForward.at(-1)
                const current = currentNodeID.current
                if (!target || !current) return
                setDirectoryForward((values) => values.slice(0, -1))
                setDirectoryBack((values) => [...values, current])
                setPageHistory([])
                setActionError(null)
                setDirectoryLocation(target)
              }
            : undefined
        }
        onRefresh={refresh}
        onCreateDirectory={
          !recycleBin && canCreate
            ? (name) =>
                run(async () => {
                  const id = await writeParentID()
                  await api.createDirectory(id, name)
                  refresh()
                })
            : undefined
        }
        onCreateFile={
          !recycleBin && canCreate
            ? (name, mimeType) =>
                run(async () => {
                  const id = await writeParentID()
                  await api.uploadFile(id, new File([], name, { type: mimeType }))
                  refresh()
                })
            : undefined
        }
        onUploadEntries={
          !recycleBin && canCreate
            ? (entries) =>
                run(async () => {
                  const id = await writeParentID()
                  try {
                    // Folders are created now; their files join the upload queue.
                    await materializeDroppedEntries(
                      id,
                      entries,
                      async (targetID, name) => {
                        const directory = await api.createDirectory(targetID, name)
                        if (!directory.id) throw new Error("invalid_response")
                        return directory.id
                      },
                      async (targetID, file) => enqueueUpload(targetID, file)
                    )
                  } finally {
                    refresh()
                  }
                })
            : undefined
        }
        onDownload={
          !recycleBin && canRead
            ? (node) =>
                run(async () => {
                  await download(node)
                })
            : undefined
        }
        onCopyLink={!recycleBin && canRead ? copyLink : undefined}
        onPreview={!recycleBin && canRead ? preview : undefined}
        onDownloadSelected={
          !recycleBin && canRead
            ? (nodes) =>
                run(async () => {
                  for (const node of nodes) await download(node)
                })
            : undefined
        }
        onRename={
          !recycleBin && canUpdate
            ? (node, name) =>
                run(async () => {
                  await api.renameFileEntry(node.id, node.revision, name)
                  refresh()
                })
            : undefined
        }
        onTrash={
          !recycleBin && canDelete
            ? (node) =>
                run(async () => {
                  await api.trashFileEntry(node.id, node.revision)
                  refresh()
                })
            : undefined
        }
        onTrashSelected={
          !recycleBin && canDelete
            ? (nodes) =>
                run(async () => {
                  try {
                    for (const node of nodes)
                      await api.trashFileEntry(node.id, node.revision)
                  } finally {
                    refresh()
                  }
                })
            : undefined
        }
        onRestore={recycleBin ? restore : undefined}
        onCopy={
          !recycleBin && canRead
            ? (nodes) => setFileClipboard("copy", nodes)
            : undefined
        }
        onCut={
          !recycleBin && canUpdate
            ? (nodes) => setFileClipboard("move", nodes)
            : undefined
        }
        onPaste={
          !recycleBin &&
          canCreate &&
          clipboard?.scopeKey === scopeKey &&
          moveSourceAllowed &&
          !(
            clipboard.action === "move" &&
            clipboard.sourceParentID === currentDirectoryID
          )
            ? () => {
                const destinationID = parentID()
                if (!destinationID || !clipboard.nodes.length)
                  return Promise.resolve(false)
                return performFileOperation({
                  action: clipboard.action,
                  destination_id: destinationID,
                  sources: clipboard.nodes.map((node) => node.id),
                })
              }
            : undefined
        }
        onMoveTo={
          !recycleBin && canUpdate
            ? (nodes, destination) => {
                if (!nodes.length || destination.kind !== "directory")
                  return Promise.resolve(false)
                return performFileOperation({
                  action: "move",
                  destination_id: destination.id,
                  sources: nodes.map((node) => node.id),
                })
              }
            : undefined
        }
        onPreviousPage={
          visiblePageHistory.length
            ? () => {
                const previous = visiblePageHistory.at(-1) ?? ""
                setPageHistory((values) => values.slice(0, -1))
                setPageLocation(previous)
              }
            : undefined
        }
        onNextPage={
          visibleState.nextAfter
            ? () => {
                setLocationScope(scopeKey)
                setPageHistory((values) => [...values, pageAfter])
                setPageLocation(visibleState.nextAfter)
              }
            : undefined
        }
      />
      <Dialog
        open={Boolean(pendingOperation)}
        onOpenChange={(open) => {
          if (!open && !busy) setPendingOperation(null)
        }}
      >
        <DialogContent className="max-h-[85svh] overflow-y-auto sm:max-w-xl">
          <DialogHeader>
            <DialogTitle>{tf("operationConflicts")}</DialogTitle>
            <DialogDescription>
              {tf("operationConflictsDescription")}
            </DialogDescription>
          </DialogHeader>
          <div className="grid gap-4">
            {pendingOperation?.frontier.conflicts.map((conflict, index) => (
              <div
                key={conflict.key}
                className="grid gap-2 border-b pb-4 last:border-b-0 last:pb-0"
              >
                <div className="min-w-0 break-all text-sm font-medium">
                  {tf("conflictItem", {
                    index: index + 1,
                    source: conflict.source.name,
                    target: conflict.target.name,
                  })}
                </div>
                <fieldset className="grid gap-2">
                  <legend className="text-sm text-muted-foreground">
                    {tf("conflictAction")}
                  </legend>
                  <div className="flex flex-wrap gap-2">
                    {conflict.policies.map((policy) => {
                      const selected =
                        pendingOperation.decisions[conflict.key] === policy
                      return (
                        <Button
                          key={policy}
                          type="button"
                          disabled={busy}
                          variant={selected ? "default" : "outline"}
                          className="h-auto min-h-11 whitespace-normal"
                          aria-pressed={selected}
                          onClick={() =>
                            setPendingOperation((current) =>
                              current
                                ? {
                                    ...current,
                                    decisions: {
                                      ...current.decisions,
                                      [conflict.key]: policy,
                                    },
                                  }
                                : current
                            )
                          }
                        >
                          {tf(`conflictPolicy_${policy}`)}
                        </Button>
                      )
                    })}
                  </div>
                </fieldset>
              </div>
            ))}
          </div>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              disabled={busy}
              onClick={() => setPendingOperation(null)}
            >
              {tf("cancel")}
            </Button>
            <Button
              type="button"
              disabled={
                busy ||
                !pendingOperation ||
                pendingOperation.frontier.conflicts.some(
                  (conflict) => !pendingOperation.decisions[conflict.key]
                )
              }
              onClick={confirmFileOperation}
            >
              {tf("continueOperation")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
      <UploadPanel
        tasks={uploads}
        collapsed={uploadsCollapsed}
        onToggle={() => setUploadsCollapsed((value) => !value)}
        onCancel={cancelUpload}
        onRetry={retryUpload}
        onCancelAll={cancelAllUploads}
        onClose={closeUploads}
      />
    </>
  )
}
