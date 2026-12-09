import { useCallback, useEffect, useState, useSyncExternalStore, type DragEvent } from "react";
import { cn } from "cn";
import { errorText } from "../../shared/api/api";
import { useAutoRefresh } from "../../shared/api/use-auto-refresh";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { usePhone } from "../../shared/ui/use-phone";
import { collaborationApi } from "./api";
import { dayLabel } from "./dates";
import { AssigneeChip, AttentionBadge, BlockedBadge, KindIcon } from "./StatusBadge";
import { ct, listConditions, movesOf, STATUSES, type Status, type ViewProps, type WorkItem } from "./types";

const COARSE = "(pointer: coarse)";
/** Touch screens cannot drag cards (no HTML drag events), so they get the move menu. */
function useCoarsePointer(): boolean {
  return useSyncExternalStore(
    notify => {
      if (typeof window.matchMedia !== "function") return () => {};
      const query = window.matchMedia(COARSE);
      query.addEventListener("change", notify);
      return () => query.removeEventListener("change", notify);
    },
    () => typeof window.matchMedia === "function" && window.matchMedia(COARSE).matches,
  );
}

/** Kinds a board shows: goals never sit on it, whatever the type filter says. */
export const BOARD_KINDS = "requirement,task,defect";
export function boardKind(kind: string | undefined): string {
  const wanted = (kind ?? "").split(",").filter(k => BOARD_KINDS.split(",").includes(k));
  return wanted.length ? wanted.join(",") : BOARD_KINDS;
}

function Card({ item, onOpen, draggable, onDragStart, onDragEnd, onDragOver, onDrop, move, keyboardOnly }: {
  item: WorkItem;
  onOpen: () => void;
  draggable: boolean;
  onDragStart?: () => void;
  onDragEnd?: () => void;
  onDragOver?: (event: DragEvent) => void;
  onDrop?: (event: DragEvent) => void;
  /** A workflow status key or built-in status. */
  move?: (to: string) => void;
  /** Mouse boards drag; the menu then appears only when reached by keyboard. */
  keyboardOnly?: boolean;
}) {
  return <li data-card={item.id} draggable={draggable} onDragStart={event => { event.dataTransfer?.setData("text/plain", item.id); onDragStart?.(); }} onDragEnd={onDragEnd} onDragOver={onDragOver} onDrop={onDrop}
    className={cn("relative min-w-0 rounded-md border bg-card p-2.5 shadow-xs", item.blocked && "border-destructive/50", draggable && "cursor-grab active:cursor-grabbing")}>
    <button type="button" onClick={onOpen} className="block w-full min-w-0 text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
      <span className="flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground"><KindIcon kind={item.kind} className="size-3.5" />#{item.number}</span>
      <span className="mt-1 line-clamp-2 text-sm font-medium break-words" title={item.title}>{item.title}</span>
    </button>
    <div className="mt-2 flex min-w-0 flex-wrap items-center gap-2">
      <AssigneeChip assignee={item.assignee} compact />
      {item.due_date && <span className={cn("text-xs", item.overdue ? "font-medium text-destructive" : "text-muted-foreground")}>{dayLabel(item.due_date)}</span>}
      <BlockedBadge blocked={item.blocked} />
      <AttentionBadge item={item} />
    </div>
    {item.stage && <span className="mt-1 block truncate text-xs text-muted-foreground" data-stage>{item.stage.name}</span>}
    {move && !!movesOf(item).length && <select aria-label={ct("moveTo")} className={cn("rounded-md border bg-background px-2", keyboardOnly ? "sr-only focus:not-sr-only focus:mt-2 focus:block focus:h-8 focus:w-full focus:text-sm" : "mt-2 min-h-11 w-full text-base")} value="" onChange={event => event.target.value && move(event.target.value)}>
      <option value="">{ct("moveTo")}</option>
      {movesOf(item).map(to => <option key={to.key} value={to.key}>{to.label}</option>)}
    </select>}
  </li>;
}

export function BoardView({ workspace, permissions, filters, refreshKey, open, changed }: ViewProps) {
  const phone = usePhone();
  const coarse = useCoarsePointer();
  const [items, setItems] = useState<WorkItem[] | null>(null);
  const [error, setError] = useState("");
  const [dragging, setDragging] = useState<WorkItem | null>(null);
  const [over, setOver] = useState<{ status: Status; before?: string } | null>(null);
  const [tab, setTab] = useState<Status>("todo");
  const editable = permissions.has("collaboration.update");

  const load = useCallback(async () => {
    try {
      const conditions = listConditions(filters);
      const data = await collaborationApi.list(workspace, { ...conditions, kind: boardKind(conditions.kind), sort: "rank", page_size: "200" });
      setItems(data.items); setError("");
    } catch (failure) { setError(errorText(failure)); }
  }, [workspace, filters.goal, filters.assignee, filters.kind, filters.priority, filters.iteration]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { void load(); }, [load, refreshKey]);
  useAutoRefresh(30, load);

  const cardsIn = (status: Status) => (items ?? []).filter(i => i.status === status);
  /** Columns are built-in statuses; a card may enter one holding a status it may move to. */
  const target = (item: WorkItem, column: Status) => movesOf(item).find(m => m.category === column);
  const allowed = (status: Status) => !dragging || dragging.status === status || !!target(dragging, status);

  /** Move into `column` (as status `key`, else its first allowed one), then place before `beforeId` there. */
  const place = async (item: WorkItem, column: Status, beforeId?: string, key?: string) => {
    const move = key ? movesOf(item).find(m => m.key === key) : column === item.status ? undefined : target(item, column);
    if (!move && column !== item.status) return;
    setError("");
    try {
      if (move) await collaborationApi.transition(workspace, item.id, move.key);
      const others = cardsIn(column).filter(i => i.id !== item.id);
      const index = beforeId ? others.findIndex(i => i.id === beforeId) : -1;
      if (index >= 0) await collaborationApi.rank(workspace, item.id, others[index - 1]?.id, others[index]!.id);
      else if (column === item.status && !move && others.length) await collaborationApi.rank(workspace, item.id, others[others.length - 1]!.id);
      changed();
    } catch (failure) { setError(errorText(failure)); }
    await load();
  };

  const drop = (status: Status, beforeId?: string) => (event: DragEvent) => {
    event.preventDefault();
    event.stopPropagation();
    const item = dragging;
    setDragging(null); setOver(null);
    if (item && allowed(status) && !(status === item.status && beforeId === item.id)) void place(item, status, beforeId);
  };
  const dragOver = (status: Status, before?: string) => (event: DragEvent) => {
    if (!allowed(status)) return; // Not preventing default refuses the drop.
    event.preventDefault();
    event.stopPropagation();
    if (over?.status !== status || over.before !== before) setOver({ status, ...(before ? { before } : {}) });
  };

  if (!items) return error ? <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert> : <LoadingSkeleton />;
  const statuses = phone ? [tab] : STATUSES;
  return <div className="flex min-w-0 flex-col gap-2">
    {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
    {phone && <div role="tablist" aria-label={ct("status")} className="flex min-w-0 gap-1 overflow-x-auto">
      {STATUSES.map(status => <button key={status} type="button" role="tab" aria-selected={tab === status} onClick={() => setTab(status)} className={cn("min-h-11 shrink-0 rounded-md border px-3 text-sm", tab === status ? "border-primary bg-primary text-primary-foreground" : "bg-background")}>
        {ct(`status.${status}`)} <span className="tabular-nums">{cardsIn(status).length}</span>
      </button>)}
    </div>}
    <div className={cn("min-w-0", !phone && "overflow-x-auto pb-2")}>
      <div className={cn(!phone && "grid min-w-[60rem] grid-cols-5 gap-3")}>
        {statuses.map(status => {
          const cards = cardsIn(status);
          const refused = !!dragging && !allowed(status);
          return <section key={status} aria-label={ct(`status.${status}`)} data-column={status} aria-disabled={refused || undefined}
            onDragOver={dragOver(status)} onDrop={drop(status)}
            className={cn("flex min-h-40 min-w-0 flex-col rounded-lg bg-muted/40 p-2 transition-opacity", refused && "opacity-40", over?.status === status && !over.before && "ring-2 ring-primary/50")}>
            {!phone && <h2 className="mb-2 flex items-center justify-between px-1 text-sm font-semibold">{ct(`status.${status}`)}<span className="text-xs font-normal tabular-nums text-muted-foreground">{cards.length}</span></h2>}
            {refused && <p className="mb-2 px-1 text-xs text-muted-foreground">{ct("notAllowed")}</p>}
            <ol className="flex min-w-0 flex-col gap-2">
              {cards.map(item => <Card key={item.id} item={item} onOpen={() => open(item)}
                draggable={editable && !phone && !coarse}
                onDragStart={() => setDragging(item)}
                onDragEnd={() => { setDragging(null); setOver(null); }}
                onDragOver={dragOver(status, item.id)}
                onDrop={drop(status, item.id)}
                keyboardOnly={!phone && !coarse}
                {...(editable ? { move: (to: string) => { const m = movesOf(item).find(x => x.key === to); if (m) void place(item, m.category, undefined, m.key); } } : {})} />)}
            </ol>
          </section>;
        })}
      </div>
    </div>
  </div>;
}
