import { ArrowLeft, BookOpen, CheckCircle2, History, RotateCcw, ChevronDown, ChevronRight, Copy, FilePlus, FileText, Folder, FolderOpen, FolderPlus, Inbox, Lock, Pencil, Search, Settings2, Trash2 } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { cn } from "cn";
import { toast } from "sonner";
import { errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { formatDate, useWorkspaceTimezone } from "../../shared/timezone";
import { Button } from "../../shared/ui/button";
import { DeleteConfirmDialog } from "../../shared/ui/DeleteConfirmDialog";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { usePhone } from "../../shared/ui/use-phone";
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
  /** Workspace members, for restricting a folder or document to some of them. */
  people?: Assignee[] | undefined;
}

/** Folders first, then by title, as the server sorts them. */
const byName = (a: KnowledgeNode, b: KnowledgeNode) => a.kind === b.kind ? a.title.localeCompare(b.title) : a.kind === "folder" ? -1 : 1;

/**
 * The knowledge base: a folder tree of Markdown documents with images,
 * videos and attachments. Work items link documents with `doc:` links;
 * Agents search and read them through their platform tools.
 */
export function KnowledgeView({ workspace, permissions, selected, select, docHref, itemHref, people = [] }: Props) {
  const timezone = useWorkspaceTimezone();
  const phone = usePhone();
  const [nodes, setNodes] = useState<KnowledgeNode[] | null>(null);
  const [error, setError] = useState("");
  const [q, setQ] = useState("");
  const [hits, setHits] = useState<{ mode: "hybrid" | "keyword"; items: SearchHit[] } | null>(null);
  /** Documents Agents proposed from accepted work, waiting for someone to publish them. */
  const [drafts, setDrafts] = useState<KnowledgeNode[]>([]);
  const [showDrafts, setShowDrafts] = useState(false);
  const [showSettings, setShowSettings] = useState(false);
  const [open, setOpen] = useState<Set<string>>(new Set());
  const [doc, setDoc] = useState<KnowledgeDoc | null>(null);
  const [docError, setDocError] = useState("");
  const [editing, setEditing] = useState<{ title: string; body: string; parent_id: string; access: "workspace" | "members"; members: string[] } | null>(null);
  const [naming, setNaming] = useState<{ kind: "folder" | "doc"; title: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [deleting, setDeleting] = useState(false);
  /** The version list while open, and the version being looked at. */
  const [history, setHistory] = useState<KnowledgeVersion[] | null>(null);
  const [viewing, setViewing] = useState<(KnowledgeVersion & { body: string }) | null>(null);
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

  const loadDoc = useCallback(async (id: string) => {
    if (!id) { setDoc(null); return; }
    try { setDoc(await knowledgeApi.get(workspace, id)); setDocError(""); }
    catch (failure) { setDoc(null); setDocError(errorText(failure)); }
  }, [workspace]);
  useEffect(() => { setEditing(null); setHistory(null); setViewing(null); void loadDoc(selected); }, [selected, loadDoc]);
  const openHistory = () => doc && run(async () => {
    if (history) { setHistory(null); setViewing(null); return; }
    setHistory((await knowledgeApi.versions(workspace, doc.id)).items);
  });
  const view = (version: KnowledgeVersion) => doc && run(async () => setViewing(await knowledgeApi.version(workspace, doc.id, version.id)));
  const restore = () => doc && viewing && run(async () => {
    await knowledgeApi.update(workspace, doc.id, { title: viewing.title, body: viewing.body });
    toast.success(ct("knowledge.restored"));
    setViewing(null);
    setHistory((await knowledgeApi.versions(workspace, doc.id)).items);
    await Promise.all([loadTree(), loadDoc(doc.id)]);
  });

  useEffect(() => {
    const text = q.trim();
    if (!text) { setHits(null); return; }
    let active = true;
    const timer = setTimeout(() => {
      knowledgeApi.find(workspace, text).then(result => { if (active) setHits(result); }).catch(failure => { if (active) setError(errorText(failure)); });
    }, 250);
    return () => { active = false; clearTimeout(timer); };
  }, [workspace, q]);

  const children = useMemo(() => {
    const map = new Map<string, KnowledgeNode[]>();
    for (const node of nodes ?? []) map.set(node.parent_id, [...(map.get(node.parent_id) ?? []), node]);
    for (const list of map.values()) list.sort(byName);
    return map;
  }, [nodes]);
  const folders = useMemo(() => (nodes ?? []).filter(n => n.kind === "folder"), [nodes]);

  // Keep the selected node's folders open.
  useEffect(() => {
    if (!doc) return;
    setOpen(current => {
      const next = new Set(current);
      for (const p of doc.path) next.add(p.id);
      if (doc.kind === "folder") next.add(doc.id);
      return next.size === current.size ? current : next;
    });
  }, [doc]);

  /** New nodes go into the open folder, or next to the open document. */
  const target = doc ? doc.kind === "folder" ? doc.id : doc.parent_id : "0";

  const run = async (work: () => Promise<void>) => {
    setBusy(true);
    try { await work(); } catch (failure) { setDocError(errorText(failure)); } finally { setBusy(false); }
  };
  const create = () => naming && naming.title.trim() && run(async () => {
    const created = await knowledgeApi.create(workspace, { kind: naming.kind, parent_id: target, title: naming.title.trim(), body: "" });
    setNaming(null);
    await loadTree();
    select(created.id);
    if (created.kind === "doc") setTimeout(() => setEditing({ title: created.title, body: "", parent_id: created.parent_id, access: "workspace", members: [] }), 0);
  });
  const save = () => doc && editing && run(async () => {
    const saved = await knowledgeApi.update(workspace, doc.id, {
      title: editing.title,
      ...(doc.kind === "doc" ? { body: editing.body } : {}),
      ...(editing.parent_id !== doc.parent_id ? { parent_id: editing.parent_id } : {}),
      ...(doc.can_govern ? { access: editing.access, members: editing.access === "members" ? editing.members : [] } : {}),
    });
    setEditing(null);
    toast.success(ct("saved"));
    await Promise.all([loadTree(), loadDoc(saved.id)]);
  });
  const publish = () => doc && run(async () => {
    await knowledgeApi.update(workspace, doc.id, { status: "published" });
    toast.success(ct("knowledge.published"));
    await Promise.all([loadTree(), loadDoc(doc.id)]);
  });
  const copyReference = async (node: KnowledgeDoc) => {
    try { await navigator.clipboard.writeText(`[${node.title.replace(/[[\]]/g, "")}](${docLink(node.id)})`); toast.success(ct("knowledge.copied")); }
    catch (failure) { setDocError(errorText(failure)); }
  };

  const toggle = (id: string) => setOpen(current => { const next = new Set(current); if (next.has(id)) next.delete(id); else next.add(id); return next; });
  const row = (node: KnowledgeNode, depth: number) => {
    const folder = node.kind === "folder";
    const expanded = open.has(node.id);
    return <li key={node.id}>
      <div className={cn("flex min-w-0 items-center rounded-md", selected === node.id ? "bg-accent text-foreground" : "hover:bg-accent/60")} style={{ paddingLeft: `${depth * 0.75}rem` }}>
        {folder ? <button type="button" aria-label={node.title} aria-expanded={expanded} onClick={() => toggle(node.id)} className="flex size-11 shrink-0 items-center justify-center text-muted-foreground sm:size-7">
          {expanded ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
        </button> : <span className="size-11 shrink-0 sm:size-7" />}
        <button type="button" data-node={node.id} aria-current={selected === node.id ? "page" : undefined} onClick={() => { select(node.id); if (folder && !expanded) toggle(node.id); }}
          className="flex min-h-11 min-w-0 flex-1 items-center gap-1.5 pr-2 text-left text-sm sm:min-h-8">
          {folder ? expanded ? <FolderOpen className="size-4 shrink-0 text-muted-foreground" /> : <Folder className="size-4 shrink-0 text-muted-foreground" /> : <BookOpen className="size-4 shrink-0 text-muted-foreground" />}
          <span className="truncate">{node.title}</span>
          {node.access === "members" && <Lock aria-label={ct("knowledge.restricted")} className="size-3 shrink-0 text-muted-foreground" />}
        </button>
      </div>
      {folder && expanded && !!children.get(node.id)?.length && <ul>{children.get(node.id)!.map(child => row(child, depth + 1))}</ul>}
    </li>;
  };

  const tree = <nav aria-label={ct("knowledge.tree")} className="flex min-h-0 min-w-0 flex-col gap-2">
    <div className="relative">
      <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
      <Input aria-label={ct("knowledge.search")} placeholder={ct("knowledge.search")} className="min-h-11 pl-8 sm:min-h-9" value={q} onChange={event => setQ(event.target.value)} />
    </div>
    {canCreate && <div className="flex gap-2">
      <Button variant="outline" size="sm" className="min-h-11 flex-1 sm:min-h-8" onClick={() => setNaming({ kind: "doc", title: "" })}><FilePlus className="size-4" />{ct("knowledge.newDoc")}</Button>
      <Button variant="outline" size="sm" className="min-h-11 flex-1 sm:min-h-8" onClick={() => setNaming({ kind: "folder", title: "" })}><FolderPlus className="size-4" />{ct("knowledge.newFolder")}</Button>
    </div>}
    {naming && <div role="group" aria-label={naming.kind === "folder" ? ct("knowledge.newFolder") : ct("knowledge.newDoc")} className="flex flex-col gap-2 rounded-md border p-2">
      <Input autoFocus aria-label={naming.kind === "folder" ? ct("knowledge.folderName") : ct("knowledge.title")} placeholder={naming.kind === "folder" ? ct("knowledge.folderName") : ct("knowledge.title")} maxLength={200} className="min-h-11 sm:min-h-8" value={naming.title} onChange={event => setNaming({ ...naming, title: event.target.value })} onKeyDown={event => { if (event.key === "Escape") setNaming(null); if (event.key === "Enter") { event.preventDefault(); void create(); } }} />
      <p className="text-xs text-muted-foreground">{ct("knowledge.location")}: {target === "0" ? ct("knowledge.root") : folders.find(f => f.id === target)?.title}</p>
      <div className="flex justify-end gap-2">
        <Button type="button" variant="ghost" size="sm" className="min-h-11 sm:min-h-8" onClick={() => setNaming(null)}>{commonText("common.cancel")}</Button>
        <Button type="button" size="sm" className="min-h-11 sm:min-h-8" disabled={busy || !naming.title.trim()} onClick={() => void create()}>{commonText("common.create")}</Button>
      </div>
    </div>}
    {error && <InlineAlert action={<RetryButton onClick={() => void loadTree()} />}>{error}</InlineAlert>}
    <div className="min-h-0 flex-1 overflow-y-auto">
      {!nodes ? <LoadingSkeleton /> : hits ? <div data-search-mode={hits.mode}>
        <p className="px-2 pb-1 text-xs text-muted-foreground">{ct(`knowledge.mode.${hits.mode}`)}</p>
        {hits.items.length ? <ul className="flex flex-col gap-1">{hits.items.map(hit => {
          const body = <>
            <span className="flex min-w-0 items-center gap-1.5 text-sm font-medium">{hit.kind === "file" ? <FileText className="size-3.5 shrink-0 text-muted-foreground" /> : <BookOpen className="size-3.5 shrink-0 text-muted-foreground" />}<span className="truncate">{hit.title}</span></span>
            {hit.snippet && <span className="line-clamp-2 text-xs text-muted-foreground">{hit.snippet}</span>}
            <span className="flex gap-1">{hit.matched.map(m => <span key={m} data-matched={m} className="rounded-full border px-1.5 text-[10px] text-muted-foreground">{ct(`knowledge.matched.${m}`)}</span>)}</span>
          </>;
          const style = cn("flex w-full min-w-0 flex-col gap-0.5 rounded-md px-2 py-1.5 text-left hover:bg-accent", hit.kind === "doc" && selected === hit.id && "bg-accent");
          return <li key={`${hit.kind}:${hit.id}`} data-hit={hit.kind}>
            {hit.kind === "file" && hit.url ? <a href={hit.url} target="_blank" rel="noreferrer" className={style}>{body}</a>
              : <button type="button" onClick={() => select(hit.id)} className={style}>{body}</button>}
          </li>;
        })}</ul> : <p className="px-2 py-4 text-sm text-muted-foreground">{ct("knowledge.noResults")}</p>}
      </div> : showDrafts ? <section aria-label={ct("knowledge.drafts")} data-drafts>
        {drafts.length ? <ul className="flex flex-col gap-1">{drafts.map(draft => <li key={draft.id}>
          <button type="button" data-node={draft.id} onClick={() => select(draft.id)} className={cn("flex min-h-11 w-full min-w-0 items-center gap-1.5 rounded-md px-2 text-left text-sm hover:bg-accent sm:min-h-8", selected === draft.id && "bg-accent")}>
            <BookOpen className="size-4 shrink-0 text-muted-foreground" /><span className="truncate">{draft.title}</span>
          </button>
        </li>)}</ul> : <p className="px-2 py-4 text-sm text-muted-foreground">{ct("knowledge.noDrafts")}</p>}
      </section> : nodes.length ? <ul>{(children.get("0") ?? []).map(node => row(node, 0))}</ul> : <p className="px-2 py-4 text-sm text-muted-foreground">{ct("knowledge.empty")}</p>}
    </div>
    <div className="flex flex-wrap gap-1">
      <Button variant={showDrafts ? "secondary" : "ghost"} size="sm" aria-pressed={showDrafts} data-drafts-toggle className="min-h-11 sm:min-h-8" onClick={() => { setShowDrafts(!showDrafts); setQ(""); }}>
        <Inbox className="size-4" />{ct("knowledge.drafts")}{drafts.length > 0 && <span className="rounded-full bg-primary px-1.5 text-[10px] text-primary-foreground tabular-nums">{drafts.length}</span>}
      </Button>
      <Button variant={showSettings ? "secondary" : "ghost"} size="sm" aria-pressed={showSettings} data-settings-toggle className="min-h-11 sm:min-h-8" onClick={() => { setShowSettings(!showSettings); if (phone) select(""); }}>
        <Settings2 className="size-4" />{ct("knowledge.settings")}
      </Button>
    </div>
    <p className="text-xs text-muted-foreground">{ct("knowledge.agentsHelp")}</p>
  </nav>;

  const moveOptions = doc ? folders.filter(f => {
    if (f.id === doc.id) return false;
    // A folder cannot move under itself or its own folders.
    let at: KnowledgeNode | undefined = f;
    while (at && at.parent_id !== "0") { if (at.parent_id === doc.id) return false; at = (nodes ?? []).find(n => n.id === at!.parent_id); }
    return true;
  }) : [];

  const pane = <section aria-label={doc?.title ?? ct("nav.knowledge")} className="min-w-0">
    {phone && selected && <Button variant="ghost" size="sm" className="mb-2 min-h-11" onClick={() => select("")}><ArrowLeft className="size-4" />{ct("knowledge.tree")}</Button>}
    {docError && <InlineAlert className="mb-3" onDismiss={() => setDocError("")}>{docError}</InlineAlert>}
    {showSettings ? <SettingsPanel workspace={workspace} onClose={() => setShowSettings(false)} /> : !selected ? <p className="rounded-lg border border-dashed p-8 text-center text-sm text-muted-foreground">{nodes?.length ? ct("knowledge.pick") : ct("knowledge.empty")}</p>
      : !doc ? !docError && <LoadingSkeleton /> : <article className="flex min-w-0 flex-col gap-3">
        {doc.path.length > 0 && <ol className="flex min-w-0 flex-wrap items-center gap-1 text-xs text-muted-foreground">
          {doc.path.map(p => <li key={p.id} className="flex items-center gap-1"><button type="button" className="hover:underline" onClick={() => select(p.id)}>{p.title}</button><ChevronRight className="size-3" /></li>)}
        </ol>}
        {editing ? <div className="flex min-w-0 flex-col gap-3">
          <div className="grid min-w-0 gap-3 sm:grid-cols-[1fr_14rem]">
            <div><label htmlFor="kb-title" className="mb-1 block text-sm font-medium">{ct("knowledge.title")}</label>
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
          <div className="flex justify-end gap-2">
            <Button type="button" variant="outline" className="min-h-11 sm:min-h-9" disabled={busy} onClick={() => setEditing(null)}>{commonText("common.cancel")}</Button>
            <Button type="button" className="min-h-11 sm:min-h-9" disabled={busy || !editing.title.trim()} onClick={() => void save()}>{commonText("common.save")}</Button>
          </div>
        </div> : <>
          <header className="flex min-w-0 flex-wrap items-start gap-2">
            <div className="min-w-0 flex-1">
              <h2 className="flex items-center gap-2 text-xl font-semibold break-words">{doc.kind === "folder" ? <Folder className="size-5 shrink-0 text-muted-foreground" /> : <BookOpen className="size-5 shrink-0 text-muted-foreground" />}{doc.title}</h2>
              <p className="mt-0.5 flex flex-wrap items-center gap-2 text-xs text-muted-foreground">{ct("knowledge.updated", { time: formatDate(doc.updated_at, timezone) })}
                {doc.access === "members" && <span data-restricted className="inline-flex items-center gap-1 rounded-full border px-2 py-0.5"><Lock className="size-3" />{ct("knowledge.restricted")}</span>}</p>
            </div>
            <div className="flex flex-wrap gap-2">
              {doc.kind === "doc" && <Button variant="outline" size="sm" className="min-h-11 sm:min-h-8" onClick={() => void copyReference(doc)}><Copy className="size-4" />{ct("knowledge.copyLink")}</Button>}
              {doc.kind === "doc" && <Button variant="outline" size="sm" aria-pressed={!!history} className="min-h-11 sm:min-h-8" disabled={busy} onClick={() => void openHistory()}><History className="size-4" />{ct("knowledge.history")}</Button>}
              {canEdit && <Button variant="outline" size="sm" className="min-h-11 sm:min-h-8" onClick={() => setEditing({ title: doc.title, body: doc.body, parent_id: doc.parent_id, access: doc.access === "members" ? "members" : "workspace", members: doc.members ?? [] })}><Pencil className="size-4" />{ct("knowledge.edit")}</Button>}
              {canDelete && <Button variant="outline" size="sm" className="min-h-11 text-destructive sm:min-h-8" onClick={() => setDeleting(true)}><Trash2 className="size-4" />{commonText("common.delete")}</Button>}
            </div>
          </header>
          {doc.status === "draft" && <div role="status" data-draft className="flex flex-wrap items-center gap-2 rounded-md border border-sky-500/40 bg-sky-500/10 px-3 py-2 text-sm">
            <span className="min-w-0 flex-1">{ct("knowledge.draftHelp")}
              {doc.source_item_id && doc.source_item_id !== "0" && <> <a href={itemHref(doc.source_item_id)} className="font-medium underline">{ct("knowledge.draftSource")}</a></>}</span>
            {canEdit && <Button size="sm" className="min-h-11 sm:min-h-8" disabled={busy} onClick={() => void publish()}><CheckCircle2 className="size-4" />{ct("knowledge.publish")}</Button>}
          </div>}
          {history && <section aria-label={ct("knowledge.history")} data-history className="rounded-lg border">
            {!history.length ? <p className="px-3 py-3 text-sm text-muted-foreground">{ct("knowledge.noHistory")}</p>
              : <ul className="flex max-h-56 flex-col divide-y overflow-y-auto">{history.map(version => <li key={version.id}>
                <button type="button" aria-current={viewing?.id === version.id ? "true" : undefined} onClick={() => void view(version)} className={cn("flex min-h-11 w-full min-w-0 items-center gap-2 px-3 text-left text-sm hover:bg-accent sm:min-h-9", viewing?.id === version.id && "bg-accent")}>
                  <span className="min-w-0 flex-1 truncate">{version.title}</span>
                  <span className="shrink-0 text-xs text-muted-foreground">{ct("knowledge.versionBy", { name: version.created_by_name ?? version.created_by, time: formatDate(version.created_at, timezone) })}</span>
                </button>
              </li>)}</ul>}
          </section>}
          {viewing && <div role="status" className="flex flex-wrap items-center gap-2 rounded-md border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-sm">
            <span className="min-w-0 flex-1">{ct("knowledge.viewing", { time: formatDate(viewing.created_at, timezone) })}</span>
            {canEdit && <Button size="sm" className="min-h-11 sm:min-h-8" disabled={busy} onClick={() => void restore()}><RotateCcw className="size-4" />{ct("knowledge.restore")}</Button>}
            <Button variant="outline" size="sm" className="min-h-11 sm:min-h-8" onClick={() => setViewing(null)}>{ct("knowledge.current")}</Button>
          </div>}
          {viewing ? <RichText docHref={docHref}>{viewing.body}</RichText> : doc.kind === "doc" ? doc.body.trim() ? <RichText docHref={docHref}>{doc.body}</RichText> : <p className="text-sm text-muted-foreground">{ct("editor.empty")}</p>
            : doc.children.length ? <ul className="flex flex-col divide-y rounded-lg border">{doc.children.map(child => <li key={child.id}>
              <button type="button" onClick={() => select(child.id)} className="flex min-h-11 w-full min-w-0 items-center gap-2 px-3 text-left text-sm hover:bg-accent">
                {child.kind === "folder" ? <Folder className="size-4 shrink-0 text-muted-foreground" /> : <BookOpen className="size-4 shrink-0 text-muted-foreground" />}
                <span className="min-w-0 flex-1 truncate">{child.title}</span>
                <span className="shrink-0 text-xs text-muted-foreground">{formatDate(child.updated_at, timezone)}</span>
              </button></li>)}</ul> : <p className="text-sm text-muted-foreground">{ct("knowledge.folderEmpty")}</p>}
          {doc.referenced_by.length > 0 && <section aria-label={ct("knowledge.referencedBy")} className="mt-2 border-t pt-3">
            <h3 className="mb-2 text-sm font-semibold">{ct("knowledge.referencedBy")}</h3>
            <ul className="flex flex-col gap-1">{doc.referenced_by.map(item => <li key={item.id}>
              <a href={itemHref(item.id)} className="inline-flex min-h-8 items-center gap-1.5 text-sm hover:underline"><KindIcon kind={item.kind as Kind} className="size-4" />#{item.number} {item.title}</a>
            </li>)}</ul>
          </section>}
        </>}
      </article>}
    {deleting && doc && <DeleteConfirmDialog target={doc.title} onClose={() => setDeleting(false)} onConfirm={async () => { await knowledgeApi.remove(workspace, doc.id); select(doc.parent_id === "0" ? "" : doc.parent_id); await loadTree(); }} />}
  </section>;

  if (phone) return <div className="flex min-w-0 flex-col gap-3 pb-4">{selected ? pane : tree}</div>;
  return <div className="grid min-h-[calc(100dvh-10rem)] min-w-0 grid-cols-[16rem_minmax(0,1fr)] gap-4 pb-4 lg:grid-cols-[18rem_minmax(0,1fr)]">
    <div className="sticky top-0 flex max-h-[calc(100dvh-8rem)] min-h-0 flex-col border-r pr-3">{tree}</div>
    {pane}
  </div>;
}

/**
 * Semantic search: an OpenAI-compatible embedding model indexes published
 * documents and text files so search, and Agents, find them by meaning.
 * Without one, search matches words.
 */
function SettingsPanel({ workspace, onClose }: { workspace: string; onClose: () => void }) {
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
  return <section aria-label={ct("knowledge.settings")} data-search-settings className="flex min-w-0 max-w-xl flex-col gap-3">
    <header className="flex items-center gap-2">
      <h2 className="min-w-0 flex-1 text-lg font-semibold">{ct("knowledge.settings")}</h2>
      <Button variant="outline" size="sm" className="min-h-11 sm:min-h-8" onClick={onClose}>{commonText("common.close")}</Button>
    </header>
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
