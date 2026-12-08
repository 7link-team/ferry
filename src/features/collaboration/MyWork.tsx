import { useCallback, useEffect, useState } from "react";
import { cn } from "cn";
import { errorText } from "../../shared/api/api";
import { useAutoRefresh } from "../../shared/api/use-auto-refresh";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { collaborationApi } from "./api";
import { addDays } from "./dates";
import { AttentionBadge, KindIcon } from "./StatusBadge";
import { ct, statusLabel, type WorkItem } from "./types";

const SHOWN = 8;
const SOON_DAYS = 3;

const daysBetween = (from: string, to: string) => Math.round((Date.parse(`${to}T00:00:00Z`) - Date.parse(`${from}T00:00:00Z`)) / 86_400_000);

/** Overdue first, then by due date; items without a due date last. */
export function byUrgency(a: WorkItem, b: WorkItem) {
  if (!a.due_date !== !b.due_date) return a.due_date ? -1 : 1;
  return a.due_date === b.due_date ? a.number - b.number : a.due_date < b.due_date ? -1 : 1;
}

export function dueText(due: string, today: string) {
  if (!due) return { text: ct("mine.noDue"), tone: "muted" as const };
  const days = daysBetween(today, due);
  if (days < 0) return { text: ct("mine.overdue", { count: -days }), tone: "late" as const };
  if (days === 0) return { text: ct("mine.dueToday"), tone: "soon" as const };
  return { text: ct("mine.dueIn", { count: days }), tone: days <= SOON_DAYS ? "soon" as const : "muted" as const };
}

/**
 * The signed-in person's unfinished items, most urgent first: what is late,
 * due today or due within a few days stands out.
 */
export function MyWork({ workspace, me, today, refreshKey, open, showAll }: { workspace: string; me: string; today: string; refreshKey: number; open: (item: WorkItem) => void; showAll: () => void }) {
  const [items, setItems] = useState<WorkItem[] | null>(null);
  const [error, setError] = useState("");
  const load = useCallback(async () => {
    try {
      const data = await collaborationApi.list(workspace, { assignee_kind: "user", assignee_id: me, sort: "due_date", page_size: "200" });
      setItems(data.items.filter(item => !["done", "closed"].includes(item.status)).sort(byUrgency)); setError("");
    } catch (failure) { setError(errorText(failure)); }
  }, [workspace, me]);
  useEffect(() => { void load(); }, [load, refreshKey]);
  useAutoRefresh(30, load);
  const soon = addDays(today, SOON_DAYS);
  const urgent = (items ?? []).filter(item => item.due_date && item.due_date <= soon).length;
  return <section aria-label={ct("mine.title")} data-my-work className="min-w-0 rounded-lg border">
    <header className="flex min-w-0 items-center gap-2 border-b px-3 py-2">
      <h2 className="text-sm font-semibold">{ct("mine.title")}</h2>
      {items && <span className="text-xs text-muted-foreground">{ct("mine.count", { count: items.length })}</span>}
      {urgent > 0 && <span className="rounded-full bg-destructive/10 px-2 py-0.5 text-xs text-destructive">{ct("mine.urgent", { count: urgent })}</span>}
      {items && items.length > SHOWN && <button type="button" onClick={showAll} className="ml-auto min-h-11 text-xs text-primary hover:underline sm:min-h-6">{ct("mine.all")}</button>}
    </header>
    {error ? <InlineAlert className="m-2" action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert>
      : !items ? <div className="h-16 animate-pulse bg-muted/40 motion-reduce:animate-none" />
      : !items.length ? <p className="px-3 py-4 text-sm text-muted-foreground">{ct("mine.empty")}</p>
      : <ul className="flex min-w-0 flex-col divide-y">{items.slice(0, SHOWN).map(item => {
        const due = dueText(item.due_date, today);
        return <li key={item.id}>
          <button type="button" data-item={item.id} onClick={() => open(item)} className="flex min-h-11 w-full min-w-0 items-center gap-2 px-3 py-1.5 text-left text-sm hover:bg-accent">
            <KindIcon kind={item.kind} className="size-4 shrink-0" />
            <span className="min-w-0 flex-1 truncate">#{item.number} {item.title}</span>
            <AttentionBadge item={item} />
            <span className="hidden shrink-0 text-xs text-muted-foreground sm:inline">{statusLabel(item)}</span>
            <span className={cn("shrink-0 text-xs", due.tone === "late" ? "font-medium text-destructive" : due.tone === "soon" ? "font-medium text-amber-600 dark:text-amber-400" : "text-muted-foreground")}>{due.text}</span>
          </button>
        </li>;
      })}</ul>}
  </section>;
}
