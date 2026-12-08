import { useCallback, useEffect, useState } from "react";
import { errorText } from "../../shared/api/api";
import { useAutoRefresh } from "../../shared/api/use-auto-refresh";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { collaborationApi } from "./api";
import { AttentionCard, waitsForPerson } from "./AttentionCard";
import { ct, type WorkItem } from "./types";

const SHOWN = 6;

/**
 * Work that waits for a person - mostly Agents asking for a decision, an
 * approval or someone to take over - with the quick actions to answer it.
 * Requests addressed to me come first. Hidden when nothing waits.
 */
export function WaitingForPeople({ workspace, me, permissions, refreshKey, open, changed, conversationHref }: {
  workspace: string;
  me: string;
  permissions: Set<string>;
  refreshKey: number;
  open: (item: WorkItem) => void;
  changed: () => void;
  conversationHref?: ((id: string) => string) | undefined;
}) {
  const [items, setItems] = useState<WorkItem[] | null>(null);
  const [error, setError] = useState("");
  const [all, setAll] = useState(false);
  const load = useCallback(async () => {
    try {
      const data = await collaborationApi.list(workspace, { attention: "human", sort: "-updated_at", page_size: "100" });
      const mine = (item: WorkItem) => item.assignee_kind === "user" && item.assignee_id === me ? 0 : 1;
      setItems(data.items.filter(waitsForPerson).sort((a, b) => mine(a) - mine(b) || (b.attention_at ?? 0) - (a.attention_at ?? 0)));
      setError("");
    } catch (failure) { setError(errorText(failure)); }
  }, [workspace, me]);
  useEffect(() => { void load(); }, [load, refreshKey]);
  useAutoRefresh(30, load);
  if (error) return <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert>;
  if (!items?.length) return null;
  return <section aria-label={ct("attention.waiting")} data-waiting className="flex min-w-0 flex-col gap-2">
    <header className="flex items-center gap-2">
      <h2 className="text-sm font-semibold">{ct("attention.waiting")}</h2>
      <span className="rounded-full bg-amber-500/15 px-2 py-0.5 text-xs text-amber-700 tabular-nums dark:text-amber-300">{items.length}</span>
      {items.length > SHOWN && <button type="button" className="ml-auto min-h-11 text-xs text-primary hover:underline sm:min-h-6" onClick={() => setAll(!all)}>{all ? ct("attention.fewer") : ct("mine.all")}</button>}
    </header>
    <div className="grid min-w-0 gap-2 lg:grid-cols-2">
      {(all ? items : items.slice(0, SHOWN)).map(item => <AttentionCard key={item.id} showTitle workspace={workspace} item={item} me={me} permissions={permissions} conversationHref={conversationHref} openItem={open} onChanged={() => { void load(); changed(); }} />)}
    </div>
  </section>;
}
