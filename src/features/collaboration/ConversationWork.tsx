import { ChevronDown, ChevronRight, ListChecks } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { useAutoRefresh } from "../../shared/api/use-auto-refresh";
import { currentLocale } from "../../shared/i18n/locale";
import { collaborationApi } from "./api";
import { AttentionCard, waitsForPerson } from "./AttentionCard";
import { AttentionBadge, KindIcon, StatusBadge } from "./StatusBadge";
import { ct, type WorkItem } from "./types";

/** Where a work item opens: its type's list with the item's drawer. */
export const workItemHref = (workspace: string, item: Pick<WorkItem, "id" | "kind">) =>
  `/${currentLocale()}/workspaces/${encodeURIComponent(workspace)}/work-items?view=${item.kind === "goal" ? "overview" : item.kind === "requirement" ? "requirements" : item.kind === "defect" ? "defects" : "tasks"}&item=${encodeURIComponent(item.id)}`;

/**
 * The work items an Agent tracks for this conversation, above the composer:
 * what is being done and its status, and - when the Agent needs a person -
 * the same request card with quick actions as on the item and in My work.
 */
export function ConversationWork({ workspace, conversation, me, permissions, refreshKey }: {
  workspace: string;
  conversation: string;
  me: string;
  permissions: Set<string>;
  /** Changes when the conversation moves on (a turn ends), to refresh at once. */
  refreshKey: string;
}) {
  const [items, setItems] = useState<WorkItem[]>([]);
  const [open, setOpen] = useState(false);
  const readable = permissions.has("collaboration.read");
  const load = useCallback(async () => {
    if (!readable) return;
    try { setItems((await collaborationApi.list(workspace, { origin_conversation_id: conversation, sort: "-number", page_size: "20" })).items); }
    catch { /* The conversation stays usable without its work items. */ }
  }, [workspace, conversation, readable]);
  useEffect(() => { void load(); }, [load, refreshKey]);
  useAutoRefresh(readable ? 15 : 0, load);
  if (!items.length) return null;
  const waiting = items.filter(waitsForPerson);
  const replace = (next: WorkItem) => setItems(current => current.map(item => item.id === next.id ? next : item));
  return <section aria-label={ct("conversationWork.title")} data-conversation-work className="mb-2 flex min-w-0 flex-col items-start gap-2">
    {waiting.map(item => <AttentionCard key={item.id} className="w-fit max-w-full sm:max-w-xl" showTitle workspace={workspace} item={item} me={me} permissions={permissions} openItem={target => { window.location.assign(workItemHref(workspace, target)); }} onChanged={next => { replace(next); void load(); }} />)}
    <div className="w-fit min-w-0 max-w-full rounded-md border bg-muted/30 text-sm sm:max-w-lg">
      <button type="button" aria-expanded={open} data-conversation-work-toggle onClick={() => setOpen(!open)} className="flex min-h-11 w-full min-w-0 items-center gap-2 px-3 text-left sm:min-h-8">
        {open ? <ChevronDown className="size-3.5 shrink-0" /> : <ChevronRight className="size-3.5 shrink-0" />}
        <ListChecks className="size-4 shrink-0 text-muted-foreground" />
        <span className="shrink-0 font-medium">{ct("conversationWork.title")}</span>
        {!open && <span className="flex min-w-0 flex-1 items-center gap-2 truncate text-muted-foreground"><span className="truncate">#{items[0]!.number} {items[0]!.title}</span><StatusBadge item={items[0]!} /></span>}
        {items.length > 1 && <span className="ml-auto shrink-0 text-xs text-muted-foreground tabular-nums">{items.length}</span>}
      </button>
      {open && <ul className="flex min-w-0 flex-col divide-y border-t">{items.map(item => <li key={item.id}>
        <a href={workItemHref(workspace, item)} data-conversation-item={item.id} className="flex min-h-11 min-w-0 items-center gap-2 px-3 py-1 hover:bg-accent sm:min-h-9">
          <KindIcon kind={item.kind} className="size-4" />
          <span className="min-w-0 flex-1 truncate">#{item.number} {item.title}</span>
          <AttentionBadge item={item} />
          <StatusBadge item={item} />
          {item.assignee && <span className="hidden max-w-28 shrink-0 truncate text-xs text-muted-foreground sm:inline">{item.assignee.name}</span>}
        </a>
      </li>)}</ul>}
    </div>
  </section>;
}
