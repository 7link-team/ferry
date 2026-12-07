import { Dialog } from "radix-ui";
import { BookOpen, Search, X } from "lucide-react";
import { useEffect, useState } from "react";
import { errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { knowledgeApi, type KnowledgeNode } from "./knowledge-api";
import { ct } from "./types";

/** Finds a knowledge base document to link from a description or document. */
export function DocPicker({ workspace, exclude, onPick, onClose }: { workspace: string; exclude?: string; onPick: (doc: KnowledgeNode) => void; onClose: () => void }) {
  const [q, setQ] = useState("");
  const [items, setItems] = useState<KnowledgeNode[] | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    let active = true;
    const timer = setTimeout(() => {
      const request = q.trim() ? knowledgeApi.search(workspace, q.trim()) : knowledgeApi.tree(workspace);
      request.then(result => { if (active) { setItems(result.items.filter(d => d.kind === "doc" && d.id !== exclude)); setError(""); } })
        .catch(failure => { if (active) setError(errorText(failure)); });
    }, q ? 250 : 0);
    return () => { active = false; clearTimeout(timer); };
  }, [workspace, q, exclude]);
  return <Dialog.Root open onOpenChange={open => { if (!open) onClose(); }}>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-[60] bg-black/40" />
      <Dialog.Content aria-describedby={undefined} className="fixed top-[10vh] left-1/2 z-[60] flex max-h-[80vh] w-[min(32rem,calc(100vw-2rem))] -translate-x-1/2 flex-col rounded-lg border bg-background shadow-xl">
        <div className="flex items-center gap-2 border-b px-4 py-3">
          <Dialog.Title className="flex-1 text-base font-semibold">{ct("knowledge.pickDoc")}</Dialog.Title>
          <Dialog.Close asChild><Button variant="ghost" size="icon" className="size-11 sm:size-8" aria-label={commonText("common.close")}><X className="size-4" /></Button></Dialog.Close>
        </div>
        <div className="relative px-4 pt-3">
          <Search className="pointer-events-none absolute top-1/2 left-6.5 mt-1.5 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input autoFocus aria-label={ct("knowledge.search")} placeholder={ct("knowledge.search")} className="min-h-11 pl-8 sm:min-h-9" value={q} onChange={event => setQ(event.target.value)} />
        </div>
        {error && <InlineAlert className="mx-4 mt-3">{error}</InlineAlert>}
        <ul className="min-h-0 flex-1 overflow-y-auto p-2">
          {items?.length === 0 && <li className="px-2 py-6 text-center text-sm text-muted-foreground">{q ? ct("knowledge.noResults") : ct("knowledge.empty")}</li>}
          {items?.map(doc => <li key={doc.id}>
            <button type="button" onClick={() => onPick(doc)} className="flex min-h-11 w-full min-w-0 items-start gap-2 rounded-md px-2 py-2 text-left hover:bg-accent">
              <BookOpen className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
              <span className="min-w-0"><span className="block truncate text-sm font-medium">{doc.title}</span>
                {doc.snippet && <span className="line-clamp-2 block text-xs text-muted-foreground">{doc.snippet}</span>}</span>
            </button>
          </li>)}
        </ul>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}
