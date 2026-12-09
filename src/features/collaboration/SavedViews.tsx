import { Bookmark, MoreHorizontal, Plus, Sparkles, Star, Users, X } from "lucide-react";
import { Dialog } from "radix-ui";
import { useCallback, useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { Checkbox } from "../../shared/ui/checkbox";
import { DeleteConfirmDialog } from "../../shared/ui/DeleteConfirmDialog";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "../../shared/ui/dropdown-menu";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { chipLabel, sameFilters, VIEW_FIELDS, viewsApi, type ChipNames, type FilterTerm, type SavedView, type ViewFilters } from "./saved-views";
import { ct } from "./types";

const chip = "inline-flex min-h-11 max-w-full items-center gap-1.5 rounded-full border px-3 text-sm sm:min-h-8";

/** Name (and sharing) of a new view, or a new name for one. */
function NameDialog({ title, initial, canShare, onClose, onSave }: {
  title: string;
  initial: string;
  /** Offer "share with the workspace" (creating, with collaboration.update). */
  canShare: boolean;
  onClose: () => void;
  onSave: (name: string, shared: boolean) => Promise<void>;
}) {
  const [name, setName] = useState(initial);
  const [shared, setShared] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const valid = name.trim().length > 0 && name.trim().length <= 64;
  const save = async () => {
    setBusy(true); setError("");
    try { await onSave(name.trim(), shared); onClose(); } catch (failure) { setError(errorText(failure)); } finally { setBusy(false); }
  };
  return <Dialog.Root open onOpenChange={open => { if (!open && !busy) onClose(); }}>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-40 bg-black/40" />
      <Dialog.Content aria-describedby={undefined} data-view-dialog className="fixed left-1/2 top-1/2 z-50 w-[min(28rem,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 rounded-md border bg-background p-5 shadow-lg">
        <Dialog.Title className="text-base font-semibold">{title}</Dialog.Title>
        <div className="mt-3 flex flex-col gap-3">
          {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
          <label htmlFor="view-name" className="text-sm font-medium">{ct("views.name")}</label>
          <Input id="view-name" autoFocus className="min-h-11 sm:min-h-9" maxLength={64} value={name} onChange={event => setName(event.target.value)} onKeyDown={event => { if (event.key === "Enter" && valid && !busy) { event.preventDefault(); void save(); } }} />
          {canShare && <label className="flex min-h-11 items-center gap-2 text-sm sm:min-h-8">
            <Checkbox checked={shared} onCheckedChange={value => setShared(value === true)} />{ct("views.shareWithWorkspace")}
          </label>}
          <div className="flex flex-wrap justify-end gap-2">
            <Button type="button" variant="outline" className="min-h-11 sm:min-h-9" disabled={busy} onClick={onClose}>{commonText("common.cancel")}</Button>
            <Button type="button" className="min-h-11 sm:min-h-9" disabled={busy || !valid} onClick={() => void save()}>{commonText("common.save")}</Button>
          </div>
        </div>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

/**
 * Above a type's list: saved views as chips (selecting one applies its
 * filters), a plain-language filter box, and the active filters as
 * removable chips. `apply` writes the filters to the URL (and may switch
 * to the list of the view's type).
 */
export function SavedViews({ workspace, permissions, filters, saved, names, apply, applyDefault }: {
  workspace: string;
  permissions: Set<string>;
  /** The filters in the URL now. */
  filters: ViewFilters;
  /** The id of the view the filters came from, "" for none. */
  saved: string;
  names: ChipNames;
  apply: (filters: ViewFilters, saved: string) => void;
  /**
   * Whether the page starts from the member's default view (nothing chosen
   * yet), and only if it suits this list (a defects view does not take over tasks).
   */
  applyDefault: boolean | ((filters: ViewFilters) => boolean);
}) {
  const [views, setViews] = useState<SavedView[]>([]);
  const [error, setError] = useState("");
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [understood, setUnderstood] = useState<FilterTerm[] | null>(null);
  const [naming, setNaming] = useState<{ mode: "create" } | { mode: "rename"; view: SavedView } | null>(null);
  const [deleting, setDeleting] = useState<SavedView | null>(null);
  const canShare = permissions.has("collaboration.update");
  const defaulted = useRef(!applyDefault);

  const load = useCallback(async () => {
    try {
      const result = await viewsApi.list(workspace);
      setViews(result.items); setError("");
      const fallback = result.items.find(v => v.default);
      if (!defaulted.current && fallback && (applyDefault === true || (typeof applyDefault === "function" && applyDefault(fallback.filters)))) apply(fallback.filters, fallback.id);
      defaulted.current = true;
    } catch (failure) { setError(errorText(failure)); }
  }, [workspace]); // eslint-disable-line react-hooks/exhaustive-deps -- apply only once, on the first load
  useEffect(() => { void load(); }, [load]);

  const active = views.find(v => v.id === saved);
  /** The active view, still showing its own filters. */
  const current = active && sameFilters(active.filters, filters) ? active : undefined;
  const hasFilters = VIEW_FIELDS.some(field => filters[field]);
  const run = async (work: () => Promise<unknown>, done?: string) => {
    try { await work(); if (done) toast.success(done); await load(); } catch (failure) { setError(errorText(failure)); }
  };
  const ask = async () => {
    const sentence = text.trim();
    if (!sentence) return;
    setBusy(true); setError("");
    try {
      const parsed = await viewsApi.interpret(workspace, sentence);
      setUnderstood(parsed.terms);
      apply(parsed.filters, "");
    } catch (failure) { setError(errorText(failure)); } finally { setBusy(false); }
  };

  return <section aria-label={ct("views.title")} data-saved-views className="flex min-w-0 flex-col gap-2">
    {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
    <div role="tablist" aria-label={ct("views.title")} className="flex min-w-0 flex-wrap items-center gap-2">
      <button type="button" role="tab" aria-selected={!saved && !hasFilters} data-view="" onClick={() => { setUnderstood(null); apply({}, ""); }} className={`${chip} ${!saved && !hasFilters ? "border-primary bg-primary/10 text-primary" : "hover:bg-accent"}`}>{ct("views.all")}</button>
      {views.map(v => <span key={v.id} className={`${chip} pr-1 ${v.id === saved ? (current ? "border-primary bg-primary/10 text-primary" : "border-primary/50 border-dashed") : ""}`}>
        <button type="button" role="tab" aria-selected={v.id === saved} data-view={v.id} title={v.name} onClick={() => { setUnderstood(null); apply(v.filters, v.id); }} className="flex min-w-0 items-center gap-1.5">
          {v.shared ? <Users className="size-3.5 shrink-0" aria-label={ct("views.shared")} /> : <Bookmark className="size-3.5 shrink-0" aria-hidden />}
          <span className="min-w-0 max-w-48 truncate">{v.name}</span>
          {v.default && <Star className="size-3.5 shrink-0 fill-current" aria-label={ct("views.default")} />}
        </button>
        <DropdownMenu>
          <DropdownMenuTrigger asChild><Button type="button" variant="ghost" size="icon" className="size-9 rounded-full sm:size-6" aria-label={`${v.name} · ${ct("views.manage")}`}><MoreHorizontal className="size-3.5" /></Button></DropdownMenuTrigger>
          <DropdownMenuContent align="start">
            {v.default
              ? <DropdownMenuItem className="min-h-11 sm:min-h-8" onSelect={() => void run(() => viewsApi.setDefault(workspace, null))}>{ct("views.clearDefault")}</DropdownMenuItem>
              : <DropdownMenuItem className="min-h-11 sm:min-h-8" onSelect={() => void run(() => viewsApi.setDefault(workspace, v.id), ct("views.defaultSet"))}>{ct("views.setDefault")}</DropdownMenuItem>}
            {v.editable && <>
              <DropdownMenuItem className="min-h-11 sm:min-h-8" onSelect={() => setNaming({ mode: "rename", view: v })}>{ct("views.rename")}</DropdownMenuItem>
              {v.id === saved && !current && <DropdownMenuItem className="min-h-11 sm:min-h-8" onSelect={() => void run(() => viewsApi.update(workspace, v.id, { filters }), ct("saved"))}>{ct("views.updateFilters")}</DropdownMenuItem>}
              <DropdownMenuItem className="min-h-11 text-destructive sm:min-h-8" onSelect={() => setDeleting(v)}>{commonText("common.delete")}</DropdownMenuItem>
            </>}
          </DropdownMenuContent>
        </DropdownMenu>
      </span>)}
      {hasFilters && !current && <Button type="button" variant="outline" size="sm" className="min-h-11 rounded-full sm:min-h-8" onClick={() => setNaming({ mode: "create" })}><Plus className="size-4" />{ct("views.save")}</Button>}
    </div>
    <div role="search" className="flex min-w-0 flex-wrap gap-2">
      <Input aria-label={ct("views.ask")} placeholder={ct("views.askPlaceholder")} className="min-h-11 min-w-0 flex-1 basis-64 sm:min-h-9" maxLength={400} value={text} onChange={event => setText(event.target.value)} onKeyDown={event => { if (event.key === "Enter" && !event.nativeEvent.isComposing) { event.preventDefault(); void ask(); } }} />
      <Button type="button" data-ask variant="outline" className="min-h-11 sm:min-h-9" disabled={busy || !text.trim()} onClick={() => void ask()}><Sparkles className="size-4" />{ct("views.apply")}</Button>
    </div>
    {understood && understood.length > 0 && <p data-understood className="text-xs text-muted-foreground">
      {ct("views.understood")}: {understood.map(term => `“${term.text}” → ${chipLabel(term.field, term.value, names, term.label)}`).join(" · ")}
    </p>}
    {hasFilters && <div data-active-filters className="flex min-w-0 flex-wrap items-center gap-2">
      {VIEW_FIELDS.filter(field => filters[field]).map(field => {
        const label = chipLabel(field, filters[field]!, names);
        return <button key={field} type="button" data-filter-chip={field} aria-label={`${label} · ${commonText("common.delete")}`} onClick={() => apply({ ...filters, [field]: undefined }, "")} className={`${chip} bg-accent`}>
          <span className="min-w-0 truncate">{label}</span><X className="size-3.5 shrink-0" />
        </button>;
      })}
      <Button type="button" variant="ghost" size="sm" className="min-h-11 sm:min-h-8" onClick={() => { setUnderstood(null); apply({}, ""); }}>{ct("views.clear")}</Button>
    </div>}
    {naming && <NameDialog
      title={naming.mode === "create" ? ct("views.save") : ct("views.rename")}
      initial={naming.mode === "rename" ? naming.view.name : ""}
      canShare={naming.mode === "create" && canShare}
      onClose={() => setNaming(null)}
      onSave={async (name, shared) => {
        if (naming.mode === "rename") { await viewsApi.update(workspace, naming.view.id, { name }); await load(); return; }
        const created = await viewsApi.create(workspace, { name, shared, filters });
        toast.success(ct("saved"));
        await load();
        apply(filters, created.id);
      }}
    />}
    {deleting && <DeleteConfirmDialog target={deleting.name} onClose={() => setDeleting(null)} onConfirm={async () => {
      await viewsApi.remove(workspace, deleting.id);
      if (deleting.id === saved) apply(filters, "");
      await load();
    }} />}
  </section>;
}
