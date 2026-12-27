import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../../shared/api/api";
import { base } from "../../shared/api/resource";
import { useAutoRefresh } from "../../shared/api/use-auto-refresh";

export type InboxItem = {
  conversation_id: string;
  conversation_title: string;
  turn_id: string;
  request_id: string;
} & (
  | { kind: "approval" | "ended_approval"; tool: string }
  | { kind: "question"; input: { question?: string } | null }
  | { kind: "action_card"; card_id: string; title: string }
  | { kind: "reminder"; reminder_id: string; title: string }
);
export type Inbox = { items: InboxItem[]; truncated: boolean };

/** One conversation inbox per signed-in shell, shared by navigation and the list. */
export function useInbox(workspace: string, me: string | undefined, permissions: Set<string>) {
  const enabled = !!workspace && !!me && permissions.has("conversations.read");
  const scope = useMemo(() => ({ workspace, me, enabled }), [workspace, me, enabled]);
  const [result, setResult] = useState<{ scope: typeof scope; inbox: Inbox }>();
  const request = useRef<AbortController | null>(null);
  const load = useCallback(async () => {
    if (!scope.enabled || request.current || document.hidden) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    try {
      const inbox = await api<Inbox>(base(scope.workspace, "inbox"), { signal });
      if (!signal.aborted) setResult({ scope, inbox });
    } catch {
      // Older servers have no inbox. Never substitute collaboration or room counts.
      if (!signal.aborted) setResult(undefined);
    } finally {
      if (request.current === controller) request.current = null;
    }
  }, [scope]);
  useEffect(() => {
    void load();
    return () => { request.current?.abort(); request.current = null; };
  }, [load]);
  useAutoRefresh(enabled ? 60 : 0, load);
  return enabled && result?.scope === scope ? result.inbox : undefined;
}
