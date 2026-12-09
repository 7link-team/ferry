import { Link2, Plus, Sparkles, X } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { errorText } from "../../shared/api/api";
import { Button } from "../../shared/ui/button";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { collaborationApi } from "./api";
import { KindIcon, StatusBadge } from "./StatusBadge";
import { ct, type LinkedItem, type LinkKind, type WorkItem, type WorkItemLink } from "./types";

/** How a link reads from this item's side, in the order they are listed. */
export const RELATIONS = [
  { key: "blocks", kind: "blocks", incoming: false },
  { key: "blockedBy", kind: "blocks", incoming: true },
  { key: "relates", kind: "relates", incoming: false },
  { key: "duplicates", kind: "duplicates", incoming: false },
  { key: "duplicatedBy", kind: "duplicates", incoming: true },
] as const satisfies readonly { key: string; kind: LinkKind; incoming: boolean }[];
type Relation = typeof RELATIONS[number]["key"];

export const relationOf = (link: Pick<WorkItemLink, "kind" | "direction">): Relation =>
  RELATIONS.find(r => r.kind === link.kind && (r.kind === "relates" || r.incoming === (link.direction === "incoming")))!.key;

function ItemRow({ item, open, children }: { item: LinkedItem; open?: ((id: string) => void) | undefined; children?: React.ReactNode }) {
  return <div className="flex min-w-0 items-center gap-1">
    <button type="button" data-linked-item={item.id} disabled={!open} onClick={() => open?.(item.id)} className="flex min-h-11 min-w-0 flex-1 items-center gap-2 px-3 py-1.5 text-left text-sm hover:bg-accent/60 sm:min-h-9">
      <KindIcon kind={item.kind} className="size-3.5 shrink-0" />
      <span className="shrink-0 text-xs text-muted-foreground">#{item.number}</span>
      <span className="min-w-0 flex-1 truncate">{item.title}</span>
      <StatusBadge item={item} />
    </button>
    {children}
  </div>;
}

/**
 * Open items whose titles look like `title`: likely duplicates to check
 * before creating or while editing. Empty until the title is long enough.
 */
export function useSimilar(workspace: string, title: string, exclude?: string) {
  const [items, setItems] = useState<LinkedItem[]>([]);
  useEffect(() => {
    const q = title.trim();
    if (q.length < 2) { setItems([]); return; }
    const controller = new AbortController();
    const timer = setTimeout(() => {
      collaborationApi.similar(workspace, q, exclude, controller.signal)
        .then(result => setItems(result.items))
        .catch(() => { /* a hint only: stay quiet on failure */ });
    }, 300);
    return () => { clearTimeout(timer); controller.abort(); };
  }, [workspace, title, exclude]);
  return items;
}

/** Shown while creating: open items with a similar title. */
export function DuplicateHint({ workspace, title, open }: { workspace: string; title: string; open?: ((id: string) => void) | undefined }) {
  const similar = useSimilar(workspace, title);
  if (!similar.length) return null;
  return <section data-duplicate-hint aria-label={ct("links.similar")} className="mb-3 rounded-md border border-amber-500/40 bg-amber-500/5">
    <h2 className="flex items-center gap-1.5 px-3 pt-2 text-sm font-semibold"><Sparkles className="size-3.5 text-amber-600" />{ct("links.similar")}</h2>
    <p className="px-3 pb-1 text-xs text-muted-foreground">{ct("links.similarHelp")}</p>
    <div className="divide-y">{similar.map(item => <ItemRow key={item.id} item={item} open={open} />)}</div>
  </section>;
}

/**
 * An item's links: what it blocks and what blocks it, related items and
 * duplicates, with a search to add one. Open items with a similar title are
 * suggested as possible duplicates.
 */
export function WorkItemLinks({ workspace, item, editable, open, onChanged }: {
  workspace: string;
  item: WorkItem;
  editable: boolean;
  open?: ((id: string) => void) | undefined;
  /** After a link is added or removed (history changes too). */
  onChanged: () => void;
}) {
  const [links, setLinks] = useState<WorkItemLink[]>([]);
  const [error, setError] = useState("");
  const [adding, setAdding] = useState(false);
  const [relation, setRelation] = useState<Relation>("blocks");
  const [q, setQ] = useState("");
  const [results, setResults] = useState<WorkItem[]>([]);
  const load = useCallback(async () => {
    try { setLinks((await collaborationApi.links(workspace, item.id)).items); }
    catch (failure) { setError(errorText(failure)); }
  }, [workspace, item.id]);
  useEffect(() => { void load(); }, [load]);
  const linked = new Set(links.map(l => l.item.id));
  const similar = useSimilar(workspace, item.title, item.id).filter(s => !linked.has(s.id));

  useEffect(() => {
    const text = q.trim();
    if (!adding || !text) { setResults([]); return; }
    const controller = new AbortController();
    const timer = setTimeout(() => {
      const number = /^#?(\d+)$/.exec(text)?.[1];
      collaborationApi.list(workspace, { ...(number ? { number } : { q: text }), page_size: "8", sort: "-updated_at" })
        .then(result => { if (!controller.signal.aborted) setResults(result.items.filter(i => i.id !== item.id)); })
        .catch(() => {});
    }, 250);
    return () => { clearTimeout(timer); controller.abort(); };
  }, [workspace, q, adding, item.id]);

  const add = async (target: string, as: Relation = relation) => {
    const r = RELATIONS.find(x => x.key === as)!;
    setError("");
    try {
      await collaborationApi.link(workspace, item.id, r.kind, target, r.incoming);
      setQ(""); setResults([]); setAdding(false);
      await load(); onChanged();
    } catch (failure) { setError(errorText(failure)); }
  };
  const remove = async (link: WorkItemLink) => {
    setError("");
    try { await collaborationApi.unlink(workspace, item.id, link.id); await load(); onChanged(); }
    catch (failure) { setError(errorText(failure)); }
  };
  const groups = RELATIONS.map(r => ({ ...r, links: links.filter(l => relationOf(l) === r.key) })).filter(g => g.links.length);
  const openBlockers = links.filter(l => relationOf(l) === "blockedBy" && !["done", "closed"].includes(l.item.status)).length;

  return <section className="mt-6" aria-label={ct("links.title")} data-links>
    <div className="mb-2 flex min-w-0 flex-wrap items-center gap-2">
      <h2 className="flex items-center gap-1.5 text-sm font-semibold"><Link2 className="size-3.5" />{ct("links.title")}</h2>
      {openBlockers > 0 && <span data-open-blockers className="rounded-full border border-destructive/40 px-2 py-0.5 text-xs text-destructive">{ct("links.openBlockers", { count: openBlockers })}</span>}
      {editable && !adding && <Button type="button" variant="outline" size="sm" className="ml-auto min-h-11 md:min-h-8" onClick={() => setAdding(true)}><Plus className="size-3.5" />{ct("links.add")}</Button>}
    </div>
    {error && <InlineAlert className="mb-2" onDismiss={() => setError("")}>{error}</InlineAlert>}
    {adding && <div className="mb-2 rounded-md border p-2" data-link-form>
      <div className="flex min-w-0 flex-wrap gap-2">
        <select aria-label={ct("links.relation")} className="min-h-11 min-w-0 rounded-md border bg-background px-2 text-sm sm:min-h-9" value={relation} onChange={event => setRelation(event.target.value as Relation)}>
          {RELATIONS.map(r => <option key={r.key} value={r.key}>{ct(`links.${r.key}`)}</option>)}
        </select>
        <Input autoFocus aria-label={ct("links.search")} placeholder={ct("links.search")} className="min-h-11 min-w-0 flex-1 sm:min-h-9" value={q} onChange={event => setQ(event.target.value)} />
        <Button type="button" variant="ghost" size="sm" className="min-h-11 sm:min-h-9" onClick={() => { setAdding(false); setQ(""); }}>{ct("links.cancel")}</Button>
      </div>
      {results.length > 0 && <div className="mt-2 divide-y rounded-md border" data-link-results>
        {results.map(r => <ItemRow key={r.id} item={r} open={target => void add(target)} />)}
      </div>}
    </div>}
    {!groups.length && !adding && !similar.length ? <p className="text-sm text-muted-foreground">{ct("links.none")}</p> : <div className="flex flex-col gap-2">
      {groups.map(g => <div key={g.key} data-relation={g.key}>
        <h3 className="mb-1 text-xs font-medium text-muted-foreground">{ct(`links.${g.key}`)}</h3>
        <div className="divide-y rounded-md border">{g.links.map(l => <ItemRow key={l.id} item={l.item} open={open}>
          {editable && <Button type="button" variant="ghost" size="icon" className="size-11 shrink-0 sm:size-8" aria-label={`${ct("links.remove")} · #${l.item.number}`} onClick={() => void remove(l)}><X className="size-3.5" /></Button>}
        </ItemRow>)}</div>
      </div>)}
      {similar.length > 0 && <div data-similar>
        <h3 className="mb-1 flex items-center gap-1 text-xs font-medium text-amber-700 dark:text-amber-400"><Sparkles className="size-3" />{ct("links.similar")}</h3>
        <div className="divide-y rounded-md border border-amber-500/40">{similar.map(s => <ItemRow key={s.id} item={s} open={open}>
          {editable && <Button type="button" variant="ghost" size="sm" className="min-h-11 shrink-0 sm:min-h-8" onClick={() => void add(s.id, "duplicates")}>{ct("links.markDuplicate")}</Button>}
        </ItemRow>)}</div>
      </div>}
    </div>}
  </section>;
}
