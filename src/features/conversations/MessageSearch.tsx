import { useEffect, useId, useRef, useState, type RefObject } from "react";
import { X } from "lucide-react";
import { api, errorText } from "../../shared/api/api";
import { i18n } from "../../shared/i18n/i18n";
import { formatDate, useWorkspaceTimezone } from "../../shared/timezone";
import { Button } from "../../shared/ui/button";
import { Input } from "../../shared/ui/input";
import { conversationText as t } from "./resource-config";

export interface SearchHit {
  id: string;
  thread_id?: string;
  role: string;
  sender_name?: string;
  created_at: number;
  snippet: string;
  start: number;
  length: number;
}
interface Page { items: SearchHit[]; complete: boolean; next: string | null }

export function MessageSearch({ endpoint, input, onClose, onChoose, sender }: {
  endpoint: string;
  input: RefObject<HTMLInputElement | null>;
  onClose: () => void;
  onChoose: (hit: SearchHit) => void;
  sender: (hit: SearchHit) => string;
}) {
  const timezone = useWorkspaceTimezone();
  const list = useId();
  const [query, setQuery] = useState("");
  const q = query.trim();
  const [page, setPage] = useState<Page>();
  const [active, setActive] = useState(-1);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  const items = page?.items ?? [];

  async function load(before?: string) {
    request.current?.abort();
    const controller = new AbortController();
    request.current = controller;
    setBusy(true);
    setError("");
    try {
      const params = new URLSearchParams({ q });
      if (before) params.set("before", before);
      const result = await api<Page>(`${endpoint}/message-search?${params}`, { signal: controller.signal });
      if (!controller.signal.aborted) {
        setPage(old => before && old ? { ...result, items: [...old.items, ...result.items] } : result);
      }
    } catch (cause) {
      if (!controller.signal.aborted) setError(errorText(cause));
    } finally {
      if (!controller.signal.aborted) setBusy(false);
    }
  }

  useEffect(() => {
    setPage(undefined);
    setActive(-1);
    setError("");
    setBusy(!!q);
    if (!q) return;
    const timer = window.setTimeout(() => void load(), 300);
    return () => {
      window.clearTimeout(timer);
      request.current?.abort();
    };
  }, [endpoint, q]);

  function move(direction: number) {
    const index = active < 0 ? (direction > 0 ? 0 : items.length - 1)
      : (active + direction + items.length) % items.length;
    setActive(index);
    document.getElementById(`${list}-${index}`)?.scrollIntoView?.({ block: "nearest" });
  }

  return <div className="relative mt-3 min-w-0" onKeyDown={event => {
    if (event.nativeEvent.isComposing) return;
    if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); onClose(); }
  }}>
    <div className="flex min-w-0 items-center gap-2">
      <Input ref={input} autoFocus className="min-h-11 min-w-0 flex-1" role="combobox"
        aria-label={t("searchMessages")} placeholder={t("searchMessages")}
        aria-controls={list} aria-expanded={!!q} aria-describedby={`${list}-help`}
        aria-activedescendant={active >= 0 ? `${list}-${active}` : undefined}
        value={query} onChange={event => setQuery(event.target.value)}
        onKeyDown={event => {
          if (event.nativeEvent.isComposing || !items.length) return;
          if (event.key === "Enter") {
            event.preventDefault();
            onChoose(items[Math.max(active, 0)]!);
          } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
            event.preventDefault();
            move(event.key === "ArrowUp" ? -1 : 1);
          }
        }} />
      <Button variant="ghost" size="icon" className="size-11 shrink-0" aria-label={t("close")} onClick={onClose}><X /></Button>
    </div>
    <span id={`${list}-help`} className="sr-only">{t("searchKeys")}</span>
    {q && <div className="absolute inset-x-0 top-full z-40 mt-1 max-h-[40dvh] overflow-y-auto overscroll-contain rounded-lg border bg-background p-1 text-sm shadow-lg [overflow-wrap:anywhere]">
      <div role="status" className="px-2 text-muted-foreground">
        {busy ? t("loading") : error || (page && !page.complete ? t("searchIncomplete") : page && !items.length ? t("searchEmpty") : "")}
      </div>
      <div role="listbox" id={list} aria-label={t("searchMessages")} aria-busy={busy}>
        {items.map((hit, index) => <button type="button" role="option" key={hit.id} id={`${list}-${index}`}
          aria-selected={index === active} onClick={() => onChoose(hit)}
          className="block min-h-11 w-full rounded-md px-2 py-2 text-left hover:bg-muted focus-visible:outline-2 focus-visible:outline-ring aria-selected:bg-accent">
          <span className="flex flex-wrap justify-between gap-x-2 text-xs text-muted-foreground">
            <span>{sender(hit)}</span>
            <time>{formatDate(hit.created_at, timezone, "datetime", i18n.language)}</time>
          </span>
          {hit.snippet.slice(0, hit.start)}<mark>{hit.snippet.slice(hit.start, hit.start + hit.length)}</mark>{hit.snippet.slice(hit.start + hit.length)}
        </button>)}
      </div>
      {page && !page.complete && page.next && <Button variant="ghost" disabled={busy}
        className="h-auto min-h-11 w-full whitespace-normal" onClick={() => void load(page.next!)}>
        {t("searchOlder")}
      </Button>}
    </div>}
  </div>;
}
