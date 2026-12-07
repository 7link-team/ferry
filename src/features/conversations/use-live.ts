import { useEffect, useRef, useState, type MutableRefObject } from "react";
import { ApiError, api, errorText } from "../../shared/api/api";
import { canResumeSession } from "../../shared/api/session";
import { watchPageResume } from "../../shared/api/use-auto-refresh";
import type { LiveEvent, RunNode } from "./run-tree";

/** While something runs, poll twice a second; otherwise every three seconds. */
export const FAST_POLL = 500;
export const IDLE_POLL = 3000;
/** While the change stream is open it signals news, so idle polling only backs it up. */
export const STREAMED_POLL = 20000;
const RUNNING = ["queued", "running", "stopping"];

export interface LiveOptions {
  /** The last event sequence already applied; advanced by this hook. */
  cursor: MutableRefObject<number>;
  /** Re-reads the conversation; on the first poll and whenever the revision changes. */
  load: (signal: AbortSignal) => Promise<void>;
  onEvents: (fresh: LiveEvent[]) => void;
  /** The conversation is gone or no longer visible. */
  onLost: () => void;
}
interface LiveResponse {
  nodes?: RunNode[];
  /** Some nodes did not fit and were left out. */
  truncated?: boolean;
  revision?: string;
  items?: LiveEvent[];
  next: number;
  has_more: boolean;
}

/** Active run nodes and new events from `/live`; details only when they change. */
export function useLive(endpoint: string, options: LiveOptions): { nodes: RunNode[]; connection: string; truncated: boolean } {
  const [nodes, setNodes] = useState<RunNode[]>([]);
  const [truncated, setTruncated] = useState(false);
  const [connection, setConnection] = useState("");
  const latest = useRef(options);
  latest.current = options;
  useEffect(() => {
    let controller = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    let revision: string | undefined | null = null;
    // Pushed "changed" signals; polling stays as the fallback when absent.
    let streamed = false;
    let stream: EventSource | undefined;
    let shown = "[]";
    const take = (items: LiveEvent[], next: number) => {
      const { cursor, onEvents } = latest.current;
      const previous = cursor.current;
      cursor.current = next;
      const fresh = items.filter(event => event.sequence > previous);
      if (fresh.length) onEvents(fresh);
    };
    async function refresh(controller: AbortController) {
      if (document.hidden) return;
      let delay = streamed ? STREAMED_POLL : IDLE_POLL;
      const { signal } = controller;
      try {
        const live = await api<LiveResponse>(`${endpoint}/live?after=${latest.current.cursor.current}`, { signal });
        if (signal.aborted) return;
        const active = live.nodes ?? [];
        // An unchanged answer keeps the same array, so nothing re-renders.
        const shape = JSON.stringify(active);
        if (shape !== shown) {
          shown = shape;
          setNodes(active);
        }
        setTruncated(!!live.truncated);
        if (active.some(node => RUNNING.includes(node.state))) delay = FAST_POLL;
        if (live.revision !== revision) {
          await latest.current.load(signal);
          if (signal.aborted) return;
          revision = live.revision;
        }
        take(live.items ?? [], live.next);
        let more = live.has_more;
        while (more && !signal.aborted) {
          const page = await api<{ items: LiveEvent[]; next: number; has_more: boolean }>(
            `${endpoint}/events?after=${latest.current.cursor.current}`, { signal });
          if (signal.aborted) return;
          take(page.items, page.next);
          more = page.has_more;
        }
        setConnection("");
      } catch (cause) {
        if (signal.aborted) return;
        if (cause instanceof ApiError && [401, 403, 404].includes(cause.status) && !(cause.status === 401 && canResumeSession())) {
          revision = null;
          shown = "[]";
          setNodes([]);
          latest.current.onLost();
        }
        setConnection(errorText(cause));
      } finally {
        if (!signal.aborted && !document.hidden) timer = setTimeout(() => void refresh(controller), delay);
      }
    }
    const resume = () => {
      controller.abort();
      clearTimeout(timer);
      controller = new AbortController();
      void refresh(controller);
    };
    const stop = watchPageResume(resume);
    if (!document.hidden) void refresh(controller);
    if (typeof EventSource !== "undefined") {
      stream = new EventSource(`/api${endpoint}/changes`, { withCredentials: true });
      stream.addEventListener("ready", () => { streamed = true; });
      stream.addEventListener("changed", () => { streamed = true; if (!document.hidden) resume(); });
      // The browser reconnects by itself; poll at the normal pace meanwhile.
      stream.onerror = () => { streamed = false; };
    }
    return () => {
      stream?.close();
      stop();
      controller.abort();
      clearTimeout(timer);
    };
  }, [endpoint]);
  return { nodes, connection, truncated };
}
