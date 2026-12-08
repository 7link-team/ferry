import { useCallback, useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { useAutoRefresh } from "../../shared/api/use-auto-refresh";
import { collaborationApi } from "./api";
import { waitsForPerson } from "./AttentionCard";
import { ct, type WorkItem } from "./types";

/** A request for a person that this user should see: addressed to them, or to no one in particular. */
export const forMe = (item: WorkItem, me: string) =>
  waitsForPerson(item) && (item.assignee_kind !== "user" || item.assignee_id === me);

/**
 * How many work items wait for the signed-in user, for the navigation badge,
 * and a toast when a new one arrives while they are using the app (not for
 * those already waiting when the page opened).
 */
export function useWaiting(workspace: string, me: string | undefined, permissions: Set<string>, open: (item: WorkItem) => void) {
  const [count, setCount] = useState(0);
  const seen = useRef<Set<string> | null>(null);
  const enabled = !!workspace && !!me && permissions.has("collaboration.read");
  const openRef = useRef(open);
  openRef.current = open;
  const load = useCallback(async () => {
    if (!enabled || !me) return;
    try {
      const data = await collaborationApi.list(workspace, { attention: "human", sort: "-updated_at", page_size: "100" });
      const mine = data.items.filter(item => forMe(item, me));
      setCount(mine.length);
      const fresh = seen.current ? mine.filter(item => !seen.current!.has(item.id)) : [];
      seen.current = new Set(mine.map(item => item.id));
      for (const item of fresh.slice(0, 3)) {
        toast(ct("attention.arrived", { title: `#${item.number} ${item.title}` }), {
          description: item.attention_note || undefined,
          action: { label: ct("attention.handle"), onClick: () => openRef.current(item) },
        });
      }
    } catch { /* The badge is a hint; the overview shows the full list. */ }
  }, [workspace, me, enabled]);
  useEffect(() => { seen.current = null; setCount(0); void load(); }, [load]);
  useAutoRefresh(enabled ? 60 : 0, load);
  return enabled ? count : 0;
}
