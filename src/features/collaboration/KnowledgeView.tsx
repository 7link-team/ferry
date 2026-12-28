import { BookOpen, CheckCircle2, Copy, History, Inbox, Lock, Pencil, RotateCcw, Settings2, SlidersHorizontal, Trash2 } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { cn } from "cn";
import { toast } from "sonner";
import { ApiError, errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { formatDate, useWorkspaceTimezone } from "../../shared/timezone";
import { Button } from "../../shared/ui/button";
import { DeleteConfirmDialog } from "../../shared/ui/DeleteConfirmDialog";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { RowActions, type RowActionItem } from "../../shared/ui/row-actions";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "../files/compat";
import { FileBrowser } from "../files/file-browser";
import {
  fileBrowserViewState,
  materializeDroppedEntries,
  storeFileBrowserView,
  storedFileBrowserView,
  type FileBrowserLocation,
  type FileBrowserNode,
  type FileBrowserRoot,
  type FileBrowserViewState,
} from "../files/file-browser-model";
import { UploadPanel, useUploadQueue } from "../files/upload-panel";
import { reviewApi, rt } from "../result-review/api";
import { docLink, knowledgeApi, type KnowledgeDoc, type KnowledgeNode, type KnowledgeVersion, type SearchHit, type SearchSettings } from "./knowledge-api";
import { MarkdownField } from "./MarkdownField";
import { RichText } from "./RichText";
import { KindIcon } from "./StatusBadge";
import { ct, type Assignee, type Kind } from "./types";

interface Props {
  workspace: string;
  permissions: Set<string>;
  /** The open document or folder (`?doc=`), "" for none. */
  selected: string;
  select: (id: string) => void;
  docHref: (id: string) => string;
  itemHref: (id: string) => string;
  openReview?: ((id: string) => void) | undefined;
  /** Workspace members, for restricting a folder or document to some of them. */
  people?: Assignee[] | undefined;
}

/** The knowledge base and its drafts, shown as the file browser's roots. */
const KB = "kb";
const DRAFTS = "drafts";
/** Files Office, PDF and text imports read; anything else is linked. */
const IMPORTABLE = ".md,.markdown,.txt,.csv,.json,.html,.docx,.pptx,.xlsx,.pdf,image/*";

const iso = (ms: number) => new Date(ms || 0).toISOString();
const asNode = (n: KnowledgeNode): FileBrowserNode => n.kind === "folder"
  ? { id: n.id, name: n.title, kind: "directory", updatedAt: iso(n.updated_at), revision: 1 }
  : { id: n.id, name: n.title, kind: "file", extension: "md", detectedType: "text/markdown", updatedAt: iso(n.updated_at), revision: 1 };

/**
 * The knowledge base, browsed like the file library: folders and Markdown
 * documents with the same toolbar, layouts, menus, drag-and-drop moves and
 * imports. A document opens over the folder to read, edit, see its history
 * and who links it. Work items link documents with `doc:` links; Agents
 * search and read them through their platform tools.
 */
export function KnowledgeView({ workspace, permissions, selected, select, docHref, itemHref, openReview, people = [] }: Props) {
  const [nodes, setNodes] = useState<KnowledgeNode[] | null>(null);
  const [drafts, setDrafts] = useState<KnowledgeNode[]>([]);
  const [error, setError] = useState("");
  const [actionError, setActionError] = useState("");
  const [showDrafts, setShowDrafts] = useState(false);
  const [showSettings, setShowSettings] = useState(false);
  const [busy, setBusy] = useState(false);
  const [view, setView] = useState<FileBrowserViewState>(() => fileBrowserViewState(new URLSearchParams(), storedFileBrowserView()));
  const [hits, setHits] = useState<{ mode: "hybrid" | "keyword"; items: SearchHit[] } | null>(null);
  const [clipboard, setClipboard] = useState<string[]>([]);
  /** A folder whose name, place and readers are being changed. */
  const [settingFolder, setSettingFolder] = useState("");
  const canCreate = permissions.has("collaboration.create");
  const canEdit = permissions.has("collaboration.update");
  const canDelete = permissions.has("collaboration.delete");

  const loadTree = useCallback(async () => {
    try {
      const [tree, pending] = await Promise.all([knowledgeApi.tree(workspace), knowledgeApi.drafts(workspace)]);
      setNodes(tree.items); setDrafts(pending.items); setError("");
    }
    catch (failure) { setError(errorText(failure)); }
  }, [workspace]);
  useEffect(() => { void loadTree(); }, [loadTree]);

  const byId = useMemo(() => new Map([...(nodes ?? []), ...drafts].map(n => [n.id, n])), [nodes, drafts]);
  const open = byId.get(selected);
  /** The folder on screen: the selected folder, or the open document's. */
  const folder = !selected ? "0" : open ? open.kind === "folder" ? open.id : open.parent_id : "0";
  const docOpen = !!selected && open?.kind !== "folder" && (open !== undefined || nodes !== null);

  const query = view.query.trim();
  useEffect(() => {
    if (!query) { setHits(null); return; }
    let active = true;
    const timer = setTimeout(() => {
      knowledgeApi.find(workspace, query).then(result => { if (active) setHits(result); }).catch(failure => { if (active) setActionError(errorText(failure)); });
    }, 250);
    return () => { active = false; clearTimeout(timer); };
  }, [workspace, query]);

  const rootName = ct("nav.knowledge");
  const roots: FileBrowserRoot[] = [
    { id: KB, name: rootName, scope: "knowledge", ownerID: KB, ownerName: ct("knowledge.tree") },
    { id: DRAFTS, name: ct("knowledge.drafts"), scope: "knowledge", ownerID: DRAFTS, ownerName: drafts.length ? `${ct("knowledge.drafts")} (${drafts.length})` : ct("knowledge.drafts") },
  ];
  const path: FileBrowserLocation[] = useMemo(() => {
    if (showDrafts) return [{ id: DRAFTS, name: ct("knowledge.drafts") }];
    const chain: FileBrowserLocation[] = [];
    for (let at = byId.get(folder); at && chain.length < 64; at = byId.get(at.parent_id)) chain.unshift({ id: at.id, name: at.title });
    return [{ id: KB, name: rootName }, ...chain];
  }, [showDrafts, byId, folder, rootName]);
  const searching = !!query && !showDrafts;
  const listed: FileBrowserNode[] = searching
    ? (hits?.items ?? []).map(hit => hit.kind === "doc"
      ? { id: hit.id, name: hit.title, kind: "file", extension: "md", detectedType: "text/markdown", revision: 1 }
      : { id: `file:${hit.id}`, name: hit.title, kind: "file", revision: 1, readonly: true })
    : showDrafts ? drafts.map(asNode)
      : (nodes ?? []).filter(n => n.parent_id === folder).map(asNode);

  const run = async (work: () => Promise<void>) => {
    setBusy(true); setActionError("");
    try { await work(); return true; }
    catch (failure) { setActionError(errorText(failure)); return false; }
    finally { setBusy(false); }
  };
  const navigate = (id: string) => {
    setView(current => ({ ...current, query: "" }));
    if (id === DRAFTS) { setShowDrafts(true); return; }
    setShowDrafts(false);
    select(id === KB ? "" : id);
  };
  const move = (ids: readonly string[], parent: string) => run(async () => {
    for (const id of ids) await knowledgeApi.update(workspace, id, { parent_id: parent });
    await loadTree();
  });
  const copyReference = async (node: { id: string; name: string }) => {
    try { await navigator.clipboard.writeText(`[${node.name.replace(/[[\]]/g, "")}](${docLink(node.id)})`); toast.success(ct("knowledge.copied")); return true; }
    catch (failure) { setActionError(errorText(failure)); return false; }
  };
  const uploads = useUploadQueue(
    (parent, file, onProgress, signal) => knowledgeApi.importFile(workspace, parent, file, onProgress, signal),
    () => void loadTree(),
    errorText,
  );
  const hitURL = (id: string) => hits?.items.find(hit => `file:${hit.id}` === id)?.url;

  return <div className="mb-3 flex min-h-96 min-w-0 flex-col overflow-hidden rounded-md border bg-background" data-knowledge>
    {error && <InlineAlert className="m-2">{error}</InlineAlert>}
    {searching && hits && <p data-search-mode={hits.mode} className="shrink-0 border-b px-3 py-1.5 text-xs text-muted-foreground">{ct(`knowledge.mode.${hits.mode}`)}</p>}
    <div className="flex min-h-0 flex-1 flex-col">
    <FileBrowser
      viewState={view}
      onViewStateChange={next => { storeFileBrowserView(next); setView(next); }}
      roots={roots}
      path={path}
      nodes={listed}
      status={nodes === null ? "loading" : searching && !hits ? "loading" : "ready"}
      busy={busy}
      actionError={actionError}
      messages={{
        title: rootName,
        roots: rootName,
        search: ct("knowledge.search"),
        upload: ct("knowledge.import"),
        empty: searching ? ct("knowledge.noResults") : showDrafts ? ct("knowledge.noDrafts") : ct("knowledge.empty"),
        moveToTrash: commonText("common.delete"),
        confirmTrash: commonText("common.delete"),
        trashDescription: ct("knowledge.deleteOne"),
        trashSelected: ct("knowledge.deleteSelected"),
        trashSelectionDescription: ct("knowledge.deleteMany"),
        copyLink: ct("knowledge.copyLink"),
        file: ct("knowledge.doc"),
        createFileDescription: ct("knowledge.newDocHelp"),
      }}
      withoutRecycleBin
      searchOnServer={searching}
      uploadAccept={IMPORTABLE}
      createFileOption={{ label: ct("knowledge.newDoc"), defaultName: "", extension: "", mimeType: "text/markdown" }}
      sidebarFooter={<div className="flex flex-col gap-1">
        <Button variant={showSettings ? "secondary" : "ghost"} aria-pressed={showSettings} data-settings-toggle className="min-h-11 w-full justify-start" onClick={() => setShowSettings(true)}>
          <Settings2 className="shrink-0" /><span className="truncate">{ct("knowledge.settings")}</span>
        </Button>
        <p className="px-2 text-xs text-muted-foreground">{ct("knowledge.agentsHelp")}</p>
      </div>}
      onNavigate={navigate}
      onBack={() => history.back()}
      onForward={() => history.forward()}
      onRefresh={() => void loadTree()}
      onOpenFile={node => {
        if (node.id.startsWith("file:")) { const url = hitURL(node.id); if (url) window.open(url, "_blank", "noopener"); return; }
        select(node.id);
      }}
      onCreateDirectory={canCreate && !showDrafts && !searching ? name => run(async () => {
        await knowledgeApi.create(workspace, { kind: "folder", parent_id: folder, title: name, body: "" });
        await loadTree();
      }) : undefined}
      onCreateFile={canCreate && !showDrafts && !searching ? name => run(async () => {
        const created = await knowledgeApi.create(workspace, { kind: "doc", parent_id: folder, title: name, body: "" });
        await loadTree();
        select(created.id);
      }) : undefined}
      onUploadEntries={canCreate && !showDrafts && !searching ? entries => run(async () => {
        // Folders are created now; their files import one document each.
        await materializeDroppedEntries(folder, entries,
          async (parent, name) => (await knowledgeApi.create(workspace, { kind: "folder", parent_id: parent, title: name, body: "" })).id,
          async (parent, file) => uploads.enqueue(parent, file));
        await loadTree();
      }) : undefined}
      onRename={canEdit ? (node, name) => run(async () => { await knowledgeApi.update(workspace, node.id, { title: name }); await loadTree(); }) : undefined}
      onTrash={canDelete ? node => run(async () => { await knowledgeApi.remove(workspace, node.id); await loadTree(); }) : undefined}
      onTrashSelected={canDelete ? list => run(async () => { for (const node of list) await knowledgeApi.remove(workspace, node.id); await loadTree(); }) : undefined}
      onCopyLink={node => node.id.startsWith("file:") ? Promise.resolve(false) : copyReference(node)}
      onDownload={async node => {
        if (node.id.startsWith("file:")) { const url = hitURL(node.id); if (url) window.open(`${url}?download=true`, "_blank", "noopener"); return true; }
        return run(async () => {
          const doc = await knowledgeApi.get(workspace, node.id);
          const url = URL.createObjectURL(new Blob([doc.body], { type: "text/markdown" }));
          const a = document.createElement("a"); a.href = url; a.download = `${doc.title}.md`; a.click(); URL.revokeObjectURL(url);
        });
      }}
      clipboard={clipboard.length ? { action: "move", count: clipboard.length } : undefined}
      onCut={canEdit && !searching ? list => setClipboard(list.map(node => node.id)) : undefined}
      onPaste={canEdit && clipboard.length && !showDrafts && !searching ? async () => { const ok = await move(clipboard, folder); if (ok) setClipboard([]); return ok; } : undefined}
      onMoveTo={canEdit && !searching ? (list, target) => move(list.map(node => node.id), target.id) : undefined}
      nodeActions={node => node.kind === "directory" && canEdit ? [{ key: "settings", label: ct("knowledge.folderSettings"), icon: <SlidersHorizontal className="mr-2 size-4" />, onSelect: () => setSettingFolder(node.id) }] : []}
    />
    </div>
    {docOpen && <DocumentDialog key={selected} workspace={workspace} id={selected} permissions={permissions} people={people} folders={(nodes ?? []).filter(n => n.kind === "folder")} docHref={docHref} itemHref={itemHref}
      openReview={openReview} onChanged={loadTree} onClose={() => select(folder === "0" ? "" : folder)} />}
    {settingFolder && <DocumentDialog key={`folder:${settingFolder}`} workspace={workspace} id={settingFolder} permissions={permissions} people={people} folders={(nodes ?? []).filter(n => n.kind === "folder")} docHref={docHref} itemHref={itemHref}
      startEditing onChanged={loadTree} onClose={() => setSettingFolder("")} />}
    {showSettings && <Dialog open onOpenChange={value => { if (!value) setShowSettings(false); }}>
      <DialogContent className="max-h-[90dvh] overflow-y-auto sm:max-w-2xl">
        <DialogHeader className="sr-only"><DialogTitle>{ct("knowledge.settings")}</DialogTitle><DialogDescription>{ct("knowledge.settingsHelp")}</DialogDescription></DialogHeader>
        <SettingsPanel workspace={workspace} />
      </DialogContent>
    </Dialog>}
    <UploadPanel {...uploads.panel} />
  </div>;
}

/** Whether a folder may move under `target` (never under itself or its own folders). */
function placeable(folders: KnowledgeNode[], node: string, target: KnowledgeNode) {
  if (target.id === node) return false;
  for (let at: KnowledgeNode | undefined = target; at && at.parent_id !== "0"; at = folders.find(f => f.id === at!.parent_id))
    if (at.parent_id === node) return false;
  return true;
}

/**
 * A document (or a folder's settings) over the browser: read it, edit its
 * title, folder, readers and text, look through and restore earlier
 * versions, publish a draft, and see the work items that link it.
 */
function DocumentDialog({ workspace, id, permissions, people, folders, docHref, itemHref, openReview, startEditing = false, onChanged, onClose }: {
  workspace: string; id: string; permissions: Set<string>; people: Assignee[]; folders: KnowledgeNode[];
  docHref: (id: string) => string; itemHref: (id: string) => string; startEditing?: boolean;
  openReview?: ((id: string) => void) | undefined;
  onChanged: () => Promise<void>; onClose: () => void;
}) {
  const timezone = useWorkspaceTimezone();
  const [doc, setDoc] = useState<KnowledgeDoc | null>(null);
  const [error, setError] = useState("");
  const [editing, setEditing] = useState<{ title: string; body: string; parent_id: string; access: "workspace" | "members"; members: string[] } | null>(null);
  const [busy, setBusy] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [history, setHistory] = useState<KnowledgeVersion[] | null>(null);
  const [viewing, setViewing] = useState<(KnowledgeVersion & { body: string }) | null>(null);
  const canEdit = permissions.has("collaboration.update");
  const canDelete = permissions.has("collaboration.delete");
  const canCheckReview = !!openReview && doc?.kind === "doc" && permissions.has("collaboration.read");
  const [review, setReview] = useState<{ openId: string | undefined }>();
  const reviewRequest = useRef<AbortController>(null);
  const edit = (d: KnowledgeDoc) => setEditing({ title: d.title, body: d.body, parent_id: d.parent_id, access: d.access === "members" ? "members" : "workspace", members: d.members ?? [] });

  const load = useCallback(async () => {
    try { const loaded = await knowledgeApi.get(workspace, id); setDoc(loaded); setError(""); return loaded; }
    catch (failure) { setError(errorText(failure)); return null; }
  }, [workspace, id]);
  useEffect(() => {
    void load().then(loaded => {
      // A new, empty document opens ready to write.
      if (loaded && canEdit && (startEditing || (loaded.kind === "doc" && !loaded.body.trim() && loaded.status !== "draft"))) edit(loaded);
    });
  }, [load]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    setReview(undefined);
    if (!canCheckReview) return;
    const request = new AbortController();
    reviewRequest.current = request;
    void reviewApi.live(workspace, "knowledge_doc", id, request.signal).then(live => {
      if (!request.signal.aborted) setReview({ openId: live?.id });
    }, failure => {
      if (!request.signal.aborted && !(failure instanceof ApiError && failure.status === 404)) setError(errorText(failure));
    });
    return () => request.abort();
  }, [canCheckReview, workspace, id]);

  const run = async (work: () => Promise<void>) => {
    setBusy(true);
    try { await work(); } catch (failure) { setError(errorText(failure)); } finally { setBusy(false); }
  };
  const startReview = () => {
    const signal = reviewRequest.current?.signal;
    if (!openReview || !review || !signal || signal.aborted) return;
    if (review.openId) { openReview(review.openId); return; }
    if (!canEdit) return;
    setError("");
    void run(async () => {
      try {
        const created = await reviewApi.create(workspace, { subject_kind: "knowledge_doc", subject_id: id }, signal);
        if (!signal.aborted) openReview(created.id);
      } catch (failure) {
        if (signal.aborted) return;
        if (failure instanceof ApiError && failure.status === 404) setReview(undefined);
        else throw failure;
      }
    });
  };
  const save = () => doc && editing && run(async () => {
    await knowledgeApi.update(workspace, doc.id, {
      title: editing.title,
      ...(doc.kind === "doc" ? { body: editing.body } : {}),
      ...(editing.parent_id !== doc.parent_id ? { parent_id: editing.parent_id } : {}),
      ...(doc.can_govern ? { access: editing.access, members: editing.access === "members" ? editing.members : [] } : {}),
    });
    toast.success(ct("saved"));
    await onChanged();
    if (doc.kind === "folder") { onClose(); return; }
    setEditing(null);
    await load();
  });
  const publish = () => doc && run(async () => {
    await knowledgeApi.update(workspace, doc.id, { status: "published" });
    toast.success(ct("knowledge.published"));
    await Promise.all([onChanged(), load()]);
  });
  const openHistory = () => doc && run(async () => {
    if (history) { setHistory(null); setViewing(null); return; }
    setHistory((await knowledgeApi.versions(workspace, doc.id)).items);
  });
  const restore = () => doc && viewing && run(async () => {
    await knowledgeApi.update(workspace, doc.id, { title: viewing.title, body: viewing.body });
    toast.success(ct("knowledge.restored"));
    setViewing(null);
    setHistory((await knowledgeApi.versions(workspace, doc.id)).items);
    await Promise.all([onChanged(), load()]);
  });
  const copyReference = async () => {
    if (!doc) return;
    try { await navigator.clipboard.writeText(`[${doc.title.replace(/[[\]]/g, "")}](${docLink(doc.id)})`); toast.success(ct("knowledge.copied")); }
    catch (failure) { setError(errorText(failure)); }
  };
  const moveOptions = doc ? folders.filter(f => placeable(folders, doc.id, f)) : [];
  const showReview = canCheckReview && review && (review.openId || canEdit);
  const headerActions: RowActionItem[] = [];
  if (doc && !editing) {
    if (doc.kind === "doc") {
      headerActions.push(
        { key: "copy-link", label: ct("knowledge.copyLink"), icon: <Copy />, onSelect: () => void copyReference() },
        { key: "history", label: ct("knowledge.history"), icon: <History />, pressed: !!history, disabled: busy, onSelect: () => void openHistory() },
      );
    }
    if (canEdit) headerActions.push({ key: "edit", label: ct("knowledge.edit"), icon: <Pencil />, onSelect: () => edit(doc) });
  }

  return <Dialog open onOpenChange={value => { if (!value && !busy) onClose(); }}>
    <DialogContent data-doc-dialog className={cn("flex max-h-[92dvh] w-[min(64rem,calc(100vw-1rem))] max-w-none flex-col gap-3 overflow-hidden p-0 sm:w-[min(64rem,calc(100vw-1rem))] sm:max-w-none", doc?.kind === "folder" ? "w-[min(40rem,calc(100vw-1rem))] sm:w-[min(40rem,calc(100vw-1rem))]" : "min-h-[min(36rem,80dvh)]")}>
      <DialogHeader className="border-b px-4 pt-4 pb-3 sm:px-6">
        <div className="flex min-h-11 min-w-0 items-center gap-2 pr-10">
          <DialogTitle className="flex min-w-0 flex-1 items-center gap-2 text-lg">
            <BookOpen className="size-5 shrink-0 text-muted-foreground" />
            <span className="min-w-0 [overflow-wrap:anywhere]">{doc?.title ?? ct("nav.knowledge")}</span>
          </DialogTitle>
          <RowActions items={headerActions} name={doc?.title ?? ct("nav.knowledge")} />
        </div>
        <DialogDescription asChild={!!doc}>
          {doc ? <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted-foreground">
            {doc.path.length > 0 && <span>{doc.path.map(p => p.title).join(" / ")}</span>}
            <span>{ct("knowledge.updated", { time: formatDate(doc.updated_at, timezone) })}</span>
            {doc.access === "members" && <span data-restricted className="inline-flex items-center gap-1 rounded-full border px-2 py-0.5"><Lock className="size-3" />{ct("knowledge.restricted")}</span>}
          </div> : ""}
        </DialogDescription>
        {doc && !editing && (canDelete || showReview) && <div className="flex flex-wrap gap-2 pt-2">
          {showReview &&
            <Button variant="outline" size="sm" className="min-h-11 min-w-11 min-[1200px]:min-h-8" disabled={busy} onClick={startReview}>{rt("title")}</Button>}
          {canDelete && <Button variant="outline" size="sm" className="min-h-11 text-destructive sm:min-h-8" onClick={() => setDeleting(true)}><Trash2 className="size-4" />{commonText("common.delete")}</Button>}
        </div>}
      </DialogHeader>
      <div className="min-h-0 flex-1 overflow-y-auto px-4 pb-4 sm:px-6">
        {error && <InlineAlert className="mb-3" onDismiss={() => setError("")}>{error}</InlineAlert>}
        {!doc ? !error && <LoadingSkeleton /> : <article className="flex min-w-0 flex-col gap-3">
          {editing ? <div className="flex min-w-0 flex-col gap-3">
            <div className="grid min-w-0 gap-3 sm:grid-cols-[1fr_14rem]">
              <div><label htmlFor="kb-title" className="mb-1 block text-sm font-medium">{doc.kind === "folder" ? ct("knowledge.folderName") : ct("knowledge.title")}</label>
                <Input id="kb-title" maxLength={200} required className="min-h-11 sm:min-h-9" value={editing.title} onChange={event => setEditing({ ...editing, title: event.target.value })} /></div>
              <div><label htmlFor="kb-folder" className="mb-1 block text-sm font-medium">{ct("knowledge.location")}</label>
                <select id="kb-folder" className="min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm" value={editing.parent_id} onChange={event => setEditing({ ...editing, parent_id: event.target.value })}>
                  <option value="0">{ct("knowledge.root")}</option>
                  {moveOptions.map(f => <option key={f.id} value={f.id}>{f.title}</option>)}
                </select></div>
            </div>
            {doc.can_govern && <fieldset className="flex min-w-0 flex-col gap-2 rounded-md border p-3" data-access>
              <legend className="px-1 text-sm font-medium">{ct("knowledge.access")}</legend>
              <div className="flex flex-wrap gap-4 text-sm">
                {(["workspace", "members"] as const).map(value => <label key={value} className="flex min-h-11 items-center gap-2 sm:min-h-8">
                  <input type="radio" name="kb-access" value={value} checked={editing.access === value} onChange={() => setEditing({ ...editing, access: value })} />{ct(`knowledge.access.${value}`)}
                </label>)}
              </div>
              {editing.access === "members" && <>
                <p className="text-xs text-muted-foreground">{ct("knowledge.accessHelp")}</p>
                <ul className="grid max-h-48 min-w-0 gap-1 overflow-y-auto sm:grid-cols-2">
                  {people.filter(p => p.kind === "user").map(person => <li key={person.id}><label className="flex min-h-11 min-w-0 items-center gap-2 text-sm sm:min-h-8">
                    <input type="checkbox" checked={editing.members.includes(person.id)} onChange={event => setEditing({ ...editing, members: event.target.checked ? [...editing.members, person.id] : editing.members.filter(m => m !== person.id) })} />
                    <span className="truncate">{person.name}</span>
                  </label></li>)}
                </ul>
              </>}
            </fieldset>}
            {doc.kind === "doc" && <MarkdownField id="kb-body" workspace={workspace} label={doc.title} value={editing.body} readOnly={false} maxLength={200_000} minHeight="min-h-80" docHref={docHref} onChange={body => setEditing(current => current && { ...current, body })} />}
            <div className="sticky bottom-0 flex justify-end gap-2 bg-background py-2">
              <Button type="button" variant="outline" className="min-h-11 sm:min-h-9" disabled={busy} onClick={() => doc.kind === "folder" ? onClose() : setEditing(null)}>{commonText("common.cancel")}</Button>
              <Button type="button" className="min-h-11 sm:min-h-9" disabled={busy || !editing.title.trim()} onClick={() => void save()}>{commonText("common.save")}</Button>
            </div>
          </div> : <>
            {doc.status === "draft" && <div role="status" data-draft className="flex flex-wrap items-center gap-2 rounded-md border border-sky-500/40 bg-sky-500/10 px-3 py-2 text-sm">
              <Inbox className="size-4 shrink-0" />
              <span className="min-w-0 flex-1">{ct("knowledge.draftHelp")}
                {doc.source_item_id && doc.source_item_id !== "0" && <> <a href={itemHref(doc.source_item_id)} className="font-medium underline">{ct("knowledge.draftSource")}</a></>}</span>
              {canEdit && <Button size="sm" className="min-h-11 sm:min-h-8" disabled={busy} onClick={() => void publish()}><CheckCircle2 className="size-4" />{ct("knowledge.publish")}</Button>}
            </div>}
            {history && <section aria-label={ct("knowledge.history")} data-history className="rounded-lg border">
              {history.length < 2 ? <p className="px-3 py-3 text-sm text-muted-foreground">{ct("knowledge.noHistory")}</p>
                : <ul className="flex max-h-56 flex-col divide-y overflow-y-auto">{history.map(version => <li key={version.id}>
                  <button type="button" data-version-current={version.current ? "true" : undefined} aria-current={(version.current ? !viewing : viewing?.id === version.id) ? "true" : undefined}
                    onClick={() => version.current ? setViewing(null) : void run(async () => setViewing(await knowledgeApi.version(workspace, doc.id, version.id)))}
                    className={cn("flex min-h-11 w-full min-w-0 items-center gap-2 px-3 text-left text-sm hover:bg-accent sm:min-h-9", (version.current ? !viewing : viewing?.id === version.id) && "bg-accent")}>
                    <span className="min-w-0 flex-1 truncate">{version.title}{version.current && <span className="ml-2 rounded-full border px-1.5 py-0.5 text-xs text-muted-foreground">{ct("knowledge.currentVersion")}</span>}</span>
                    <span className="shrink-0 text-xs text-muted-foreground">{ct("knowledge.versionBy", { name: version.created_by_name ?? version.created_by, time: formatDate(version.created_at, timezone) })}</span>
                  </button>
                </li>)}</ul>}
            </section>}
            {viewing && <div role="status" className="flex flex-wrap items-center gap-2 rounded-md border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-sm">
              <span className="min-w-0 flex-1">{ct("knowledge.viewing", { time: formatDate(viewing.created_at, timezone) })}</span>
              {canEdit && <Button size="sm" className="min-h-11 sm:min-h-8" disabled={busy} onClick={() => void restore()}><RotateCcw className="size-4" />{ct("knowledge.restore")}</Button>}
              <Button variant="outline" size="sm" className="min-h-11 sm:min-h-8" onClick={() => setViewing(null)}>{ct("knowledge.current")}</Button>
            </div>}
            {viewing ? <RichText docHref={docHref}>{viewing.body}</RichText>
              : doc.body.trim() ? <RichText docHref={docHref}>{doc.body}</RichText> : <p className="text-sm text-muted-foreground">{ct("editor.empty")}</p>}
            {doc.referenced_by.length > 0 && <section aria-label={ct("knowledge.referencedBy")} className="mt-2 border-t pt-3">
              <h3 className="mb-2 text-sm font-semibold">{ct("knowledge.referencedBy")}</h3>
              <ul className="flex flex-col gap-1">{doc.referenced_by.map(item => <li key={item.id}>
                <a href={itemHref(item.id)} className="inline-flex min-h-8 items-center gap-1.5 text-sm hover:underline"><KindIcon kind={item.kind as Kind} className="size-4" />#{item.number} {item.title}</a>
              </li>)}</ul>
            </section>}
          </>}
        </article>}
      </div>
      {deleting && doc && <DeleteConfirmDialog target={doc.title} onClose={() => setDeleting(false)} onConfirm={async () => { await knowledgeApi.remove(workspace, doc.id); await onChanged(); onClose(); }} />}
    </DialogContent>
  </Dialog>;
}

/**
 * Semantic search: an OpenAI-compatible embedding model indexes published
 * documents and text files so search, and Agents, find them by meaning.
 * Without one, search matches words.
 */
function SettingsPanel({ workspace }: { workspace: string }) {
  const [settings, setSettings] = useState<SearchSettings | null>(null);
  const [draft, setDraft] = useState({ provider_id: "", model: "" });
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const load = useCallback(async () => {
    try { const loaded = await knowledgeApi.settings(workspace); setSettings(loaded); setDraft({ provider_id: loaded.provider_id, model: loaded.model }); setError(""); }
    catch (failure) { setError(errorText(failure)); }
  }, [workspace]);
  useEffect(() => { void load(); }, [load]);
  const save = async (body: { provider_id: string; model: string }) => {
    setBusy(true);
    try { const saved = await knowledgeApi.saveSettings(workspace, body); setSettings(saved); setDraft({ provider_id: saved.provider_id, model: saved.model }); setError(""); toast.success(ct("saved")); }
    catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };
  return <section aria-label={ct("knowledge.settings")} data-search-settings className="flex min-w-0 flex-col gap-3">
    <h2 className="pr-10 text-lg font-semibold">{ct("knowledge.settings")}</h2>
    <p className="text-sm text-muted-foreground">{ct("knowledge.settingsHelp")}</p>
    {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
    {!settings ? !error && <LoadingSkeleton /> : <>
      <p data-search-enabled={settings.enabled} className="text-sm font-medium">{settings.enabled ? ct("knowledge.semanticOn") : ct("knowledge.semanticOff")}</p>
      {settings.can_manage ? <div className="flex flex-col gap-3">
        <div><label htmlFor="kb-provider" className="mb-1 block text-sm font-medium">{ct("knowledge.connection")}</label>
          <select id="kb-provider" className="min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm" value={draft.provider_id} onChange={event => setDraft({ ...draft, provider_id: event.target.value })}>
            <option value="">{ct("knowledge.noConnection")}</option>
            {settings.connections.map(c => <option key={c.id} value={c.id}>{c.name}</option>)}
          </select>
          {!settings.connections.length && <p className="mt-1 text-xs text-muted-foreground">{ct("knowledge.noConnections")}</p>}</div>
        <div><label htmlFor="kb-model" className="mb-1 block text-sm font-medium">{ct("knowledge.model")}</label>
          <Input id="kb-model" maxLength={120} placeholder="text-embedding-3-small" className="min-h-11 sm:min-h-9" value={draft.model} onChange={event => setDraft({ ...draft, model: event.target.value })} /></div>
        <div className="flex flex-wrap justify-end gap-2">
          {settings.enabled && <Button type="button" variant="outline" className="min-h-11 sm:min-h-9" disabled={busy} onClick={() => void save({ provider_id: "", model: "" })}>{ct("knowledge.turnOff")}</Button>}
          <Button type="button" className="min-h-11 sm:min-h-9" disabled={busy || !draft.provider_id || !draft.model.trim()} onClick={() => void save({ provider_id: draft.provider_id, model: draft.model.trim() })}>{commonText("common.save")}</Button>
        </div>
      </div> : <p className="text-xs text-muted-foreground">{ct("knowledge.settingsManagers")}</p>}
      {settings.enabled && <dl className="grid grid-cols-2 gap-2 text-sm sm:grid-cols-4" data-index-stats>
        {(["ready", "failed", "unsupported", "chunks"] as const).map(key => <div key={key} className="rounded-md border px-3 py-2">
          <dt className="text-xs text-muted-foreground">{ct(`knowledge.stats.${key}`)}</dt>
          <dd className="text-base font-semibold tabular-nums">{settings.stats[key]}</dd>
        </div>)}
      </dl>}
      {settings.enabled && settings.stats.last_error && <InlineAlert>{settings.stats.last_error}</InlineAlert>}
    </>}
  </section>;
}
