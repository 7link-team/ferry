import { useEffect, useLayoutEffect, useRef, useState, type MutableRefObject } from "react";
import { ApiError, api, errorText } from "../../shared/api/api";
import { canResumeSession } from "../../shared/api/session";
import { watchPageResume } from "../../shared/api/use-auto-refresh";
import type { LiveEvent, RunNode } from "./run-tree";

/** While something runs, poll twice a second; otherwise every three seconds. */
export const FAST_POLL = 500;
export const IDLE_POLL = 3000;
/** Once the first event page arrives, polling only reconciles the snapshot. */
export const STREAMED_POLL = 20000;
/** A read that takes longer is given up, or it would hold back every later change. */
export const READ_LIMIT = 30000;
const RUNNING = ["queued", "running", "stopping"];

export interface LiveOptions {
  /** The last contiguous event sequence received, including text waiting to render. */
  cursor: MutableRefObject<number>;
  /** Re-reads the conversation; on the first poll and whenever the revision changes. */
  load: (signal: AbortSignal) => Promise<void>;
  onEvents: (fresh: LiveEvent[]) => void;
  onReset: () => void;
  /** False while new text arrives out of sight: it is then drawn less often. */
  watching?: (() => boolean) | undefined;
  onDraft?: ((version: number) => void) | undefined;
  /** The conversation is gone or no longer visible. */
  onLost: (status: number) => void;
}
interface EventPage {
  items: LiveEvent[];
  next: number;
  has_more: boolean;
  reset?: boolean;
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

/** Pages are conversation-wide. A finished turn from a complete prefix stays complete. */
export function turnHasMoreEvents(
  turn: { created_at?: number },
  events: readonly LiveEvent[],
  oldest: LiveEvent | undefined,
  paging: boolean,
  alreadyComplete: boolean,
) {
  const missingPrefix = !!oldest && oldest.sequence > 1
    && (turn.created_at == null || oldest.created_at == null || turn.created_at <= oldest.created_at);
  if (missingPrefix) return true;
  if (alreadyComplete || events.some(({ event }) => event.type === "finished")) return false;
  return paging;
}

/** Active run nodes and new events from `/live`; details only when they change. */
export function useLive(endpoint: string, options: LiveOptions): { nodes: RunNode[]; connection: string; truncated: boolean; historyPending: boolean } {
  const [nodes, setNodes] = useState<RunNode[]>([]);
  const [truncated, setTruncated] = useState(false);
  const [connection, setConnection] = useState("");
  const [history, setHistory] = useState({ endpoint, pending: true });
  const latest = useRef(options);
  latest.current = options;
  const rendering = useRef<{ started: number; delay: number }>({ started: 0, delay: 100 });
  useLayoutEffect(() => {
    const batch = rendering.current;
    if (batch.started) {
      const started = batch.started;
      batch.started = 0;
      // Layout effects run before paint. Include the browser's work to show
      // the update when measuring how soon it can afford the next batch.
      let painted: number | undefined;
      let settled: number | undefined;
      const frame = requestAnimationFrame(() => {
        painted = requestAnimationFrame(() => {
          // Include the follow-up layout caused by asynchronous size observers.
          settled = requestAnimationFrame(() => {
            batch.delay = Math.max(100, 3 * (performance.now() - started));
          });
        });
      });
      return () => {
        cancelAnimationFrame(frame);
        if (painted !== undefined) cancelAnimationFrame(painted);
        if (settled !== undefined) cancelAnimationFrame(settled);
      };
    }
  });
  useEffect(() => {
    let historyPending = true;
    setHistory({ endpoint, pending: true });
    const paging = (pending: boolean) => {
      if (historyPending === pending) return;
      historyPending = pending;
      setHistory({ endpoint, pending });
    };
    let controller = new AbortController();
    let stream: EventSource | undefined;
    let poll: ReturnType<typeof setTimeout> | undefined;
    let watchdog: ReturnType<typeof setTimeout> | undefined;
    let reconnect: ReturnType<typeof setTimeout> | undefined;
    let tools: ReturnType<typeof setTimeout> | undefined;
    let backoff = 1000;
    let recovering = false;
    let streamed = false;
    let running = false;
    let reading = false;
    let pending = false;
    let filling = false;
    let fillThrough = 0;
    let revision: string | undefined | null = null;
    let shown = "[]";
    let text: LiveEvent[] = [];
    let renderTimer: ReturnType<typeof setTimeout> | undefined;
    let frame: number | undefined;
    let renderedAt = -Infinity;

    function renderWait() {
      const pause = latest.current.watching?.() === false ? 3 : 1;
      return renderedAt + pause * rendering.current.delay - performance.now();
    }
    function clearRender() {
      clearTimeout(renderTimer);
      if (frame !== undefined) cancelAnimationFrame(frame);
      renderTimer = frame = undefined;
    }
    function renderText() {
      renderTimer = frame = undefined;
      const wait = renderWait();
      if (wait > 0) renderTimer = setTimeout(requestFrame, wait);
      else flush();
    }
    function requestFrame() {
      renderTimer = undefined;
      frame = requestAnimationFrame(renderText);
    }
    function flush() {
      clearRender();
      if (!text.length) return;
      const batch = text;
      text = [];
      rendering.current.started = renderedAt = performance.now();
      latest.current.onEvents(batch);
    }
    function publish(fresh: LiveEvent[], streamText: boolean) {
      if (!fresh.length) return;
      // HTTP reconciliation and state changes (including finished) publish the
      // whole contiguous prefix immediately.
      if (!streamText || fresh.some(item => item.event.type !== "text")) {
        const batch = [...text, ...fresh];
        text = [];
        clearRender();
        latest.current.onEvents(batch);
        return;
      }
      text.push(...fresh);
      if (renderTimer !== undefined || frame !== undefined) return;
      const wait = renderWait();
      if (wait > 0) renderTimer = setTimeout(requestFrame, wait);
      else requestFrame();
    }

    function cancelReads() {
      controller.abort();
      controller = new AbortController();
      reading = pending = filling = false;
      fillThrough = 0;
      clearTimeout(poll);
      clearTimeout(tools);
      tools = undefined;
    }
    function close() {
      stream?.close();
      stream = undefined;
      streamed = false;
      clearTimeout(watchdog);
      clearTimeout(reconnect);
      reconnect = undefined;
      cancelReads();
    }
    function failure(cause: unknown) {
      if (cause instanceof ApiError && [401, 403, 404].includes(cause.status) && !(cause.status === 401 && canResumeSession())) {
        close();
        recovering = true;
        revision = null;
        shown = "[]";
        setNodes([]);
        setTruncated(false);
        clearRender();
        text = [];
        latest.current.onLost(cause.status);
      }
      setConnection(errorText(cause));
    }

    // Only the contiguous prefix counts. A page's next can be stale or beyond a hole.
    function take(items: LiveEvent[], next: number, streamText = false) {
      const { cursor } = latest.current;
      const fresh: LiveEvent[] = [];
      for (const item of items) {
        if (item.sequence <= cursor.current) continue;
        if (item.sequence !== cursor.current + 1) break;
        cursor.current = item.sequence;
        fresh.push(item);
      }
      publish(fresh, streamText);
      if (next > cursor.current) {
        paging(true);
        fillThrough = Math.max(fillThrough, next);
        if (!filling) void fill();
      }
      return fresh;
    }
    async function fill() {
      if (filling) return;
      filling = true;
      paging(true);
      const { signal } = controller;
      try {
        while (true) {
          const after = latest.current.cursor.current;
          const page = await api<EventPage>(`${endpoint}/events?after=${after}`, { signal });
          if (signal.aborted) return;
          take(page.items, page.next);
          const current = latest.current.cursor.current;
          if (!page.has_more && current >= fillThrough) {
            paging(false);
            break;
          }
          if (current === after) break;
        }
      } catch (cause) {
        if (!signal.aborted) failure(cause);
      } finally {
        if (!signal.aborted) filling = false;
      }
    }
    function schedule() {
      clearTimeout(poll);
      poll = setTimeout(refresh, streamed ? STREAMED_POLL : running ? FAST_POLL : IDLE_POLL);
    }
    async function refresh() {
      if (document.hidden) return;
      clearTimeout(tools);
      tools = undefined;
      if (reading) {
        pending = true;
        return;
      }
      reading = true;
      clearTimeout(poll);
      const { signal } = controller;
      const limit = setTimeout(() => {
        if (signal.aborted) return;
        cancelReads();
        void refresh();
      }, READ_LIMIT);
      try {
        const live = await api<LiveResponse>(`${endpoint}/live?after=${latest.current.cursor.current}`, { signal });
        if (signal.aborted) return;
        if (live.has_more) paging(true);
        const active = live.nodes ?? [];
        running = active.some(node => RUNNING.includes(node.state));
        // An unchanged answer keeps the same array, so nothing re-renders.
        const shape = JSON.stringify(active);
        if (shape !== shown) {
          shown = shape;
          setNodes(active);
        }
        setTruncated(!!live.truncated);
        if (live.revision !== revision) {
          flush();
          await latest.current.load(signal);
          if (signal.aborted) return;
          revision = live.revision;
        }
        take(live.items ?? [], live.next);
        if (live.has_more) void fill();
        else if (!filling && latest.current.cursor.current >= live.next) paging(false);
        setConnection("");
        if (!stream && typeof EventSource !== "undefined" && reconnect === undefined) {
          reconnect = setTimeout(connect, backoff);
          backoff = Math.min(30000, backoff * 2);
        }
      } catch (cause) {
        if (!signal.aborted) failure(cause);
      } finally {
        clearTimeout(limit);
        if (!signal.aborted) {
          reading = false;
          if (pending) {
            pending = false;
            void refresh();
          } else schedule();
        }
      }
    }

    function connect() {
      reconnect = undefined;
      if (document.hidden || typeof EventSource === "undefined") return;
      const source = new EventSource(`/api${endpoint}/changes?after=${latest.current.cursor.current}`, { withCredentials: true });
      stream = source;
      recovering = false;
      const dropped = () => {
        if (stream !== source) return;
        flush();
        close();
        recovering = true;
        void refresh();
      };
      const arm = () => {
        clearTimeout(watchdog);
        watchdog = setTimeout(dropped, 25000);
      };
      arm();
      source.onerror = dropped;
      source.addEventListener("ready", event => {
        if (stream !== source) return;
        if (streamed) arm();
        if (event.data !== revision) void refresh();
      });
      source.addEventListener("draft", event => {
        if (stream !== source) return;
        const version = Number(event.data);
        if (Number.isSafeInteger(version) && version >= 0) latest.current.onDraft?.(version);
      });
      source.addEventListener("ping", () => {
        if (stream === source && streamed) arm();
      });
      source.addEventListener("changed", () => {
        if (stream !== source) return;
        if (streamed) arm();
        void refresh();
      });
      source.addEventListener("events", event => {
        if (stream !== source) return;
        const page: EventPage = JSON.parse(event.data);
        arm();
        if (!streamed) {
          streamed = true;
          backoff = 1000;
          if (page.reset) {
            clearRender();
            text = [];
            cancelReads();
            revision = null;
            latest.current.cursor.current = 0;
            paging(true);
            latest.current.onReset();
            void refresh();
            return;
          }
          if (!reading) schedule();
        } else if (page.reset) return;
        if (page.has_more) paging(true);
        const fresh = take(page.items, page.next, true);
        // The stream sends its next page while has_more is true. Only a gap needs an HTTP fill.
        if (!page.has_more && !filling && latest.current.cursor.current >= page.next) paging(false);
        if (tools === undefined && fresh.some(item => item.event.type !== "text")) {
          tools = setTimeout(refresh, 2000);
        }
      });
    }
    const resume = () => {
      // A read suspended by sleep or a lost network may never answer.
      cancelReads();
      if (!stream && !recovering) connect();
      void refresh();
    };
    const hide = () => { if (document.hidden) { flush(); close(); } };
    const stop = watchPageResume(resume);
    document.addEventListener("visibilitychange", hide);
    if (!document.hidden) resume();
    return () => {
      stop();
      document.removeEventListener("visibilitychange", hide);
      clearRender();
      close();
    };
  }, [endpoint]);
  return { nodes, connection, truncated, historyPending: history.endpoint !== endpoint || history.pending };
}
