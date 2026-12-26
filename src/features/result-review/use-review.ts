import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { ApiError, errorText } from "../../shared/api/api";
import { watchPageResume } from "../../shared/api/use-auto-refresh";
import { reviewApi, type Review } from "./api";

export interface LoadFailure { status: number; message: string }
const asFailure = (cause: unknown): LoadFailure => ({ status: cause instanceof ApiError ? cause.status : 0, message: errorText(cause) });
const same = (a: number[], b: number[]) => a.length === b.length && a.every(value => b.includes(value));

/**
 * The review as last read. Reads may finish out of order: one that started
 * before the newest applied read, or before a change was made, is dropped.
 */
export function useReview(workspace: string, id: string) {
  const [review, setReview] = useState<Review | null>(null);
  const [failure, setFailure] = useState<LoadFailure | null>(null);
  const current = useRef<Review | null>(null);
  const started = useRef(0);
  /** Reads numbered below this are out of date. */
  const floor = useRef(0);
  const alive = useRef(true);
  const apply = (next: Review | null) => { current.current = next; setReview(next); };

  const load = useCallback(async (full = false): Promise<void> => {
    const number = ++started.current;
    const stale = () => !alive.current || number < floor.current;
    try {
      const result = await reviewApi.get(workspace, id, full ? undefined : current.current?.version);
      const now = current.current;
      if (stale() || (now && result.version < now.version)) return;
      floor.current = number;
      setFailure(null);
      if (!("unchanged" in result)) { apply(result); return; }
      if (!now) return;
      if (same(now.hidden_revisions, result.hidden_revisions)) {
        const { turn_state, source_changed } = result;
        if (now.turn_state !== turn_state || now.source_changed !== source_changed) apply({ ...now, turn_state, source_changed });
        return;
      }
      // Text on screen may just have been withdrawn: drop everything, then read again.
      apply(null);
      return await load(true);
    } catch (cause) {
      if (stale()) return;
      const failed = asFailure(cause);
      if (failed.status === 403 || failed.status === 404) {
        // In-flight reads from before access was lost must not restore the review.
        floor.current = number;
        apply(null);
      }
      setFailure(failed);
    }
  }, [workspace, id]);

  /** Runs a change, then re-reads whatever its outcome; the error reaches the caller. */
  const change = useCallback(async <T,>(run: () => Promise<T>): Promise<T> => {
    try { return await run(); }
    finally {
      floor.current = started.current + 1;
      if (alive.current) await load(true);
    }
  }, [load]);

  useEffect(() => {
    alive.current = true;
    void load(true);
    const stop = watchPageResume(() => { void load(); });
    return () => { alive.current = false; stop(); };
  }, [load]);

  return { review, failure, load, change };
}

/** Three columns fit from 1200px on. */
export const useWide = () => useSyncExternalStore(
  notify => {
    if (typeof window.matchMedia !== "function") return () => {};
    const query = window.matchMedia("(min-width: 1200px)");
    query.addEventListener("change", notify);
    return () => query.removeEventListener("change", notify);
  },
  () => typeof window.matchMedia === "function" && window.matchMedia("(min-width: 1200px)").matches,
);
