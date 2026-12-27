import { useEffect, useState } from "react";
import { flushSync } from "react-dom";

export type ExecutionOpenRecord = readonly [turn: string, node: string, row: string, open: boolean];
export type ExecutionRowKey = readonly [turn: string, node: string, row: string];

export const executionOpenKey = (viewer: string, conversation: string) =>
  "execution-open:" + JSON.stringify([viewer, conversation]);

function valid(value: unknown): value is ExecutionOpenRecord {
  return Array.isArray(value) && value.length === 4 && typeof value[0] === "string"
    && typeof value[1] === "string" && typeof value[2] === "string" && typeof value[3] === "boolean";
}

function capped(records: readonly ExecutionOpenRecord[]): ExecutionOpenRecord[] {
  const unique = new Map<string, ExecutionOpenRecord>();
  for (const record of records) {
    const key = JSON.stringify(record.slice(0, 3));
    unique.delete(key);
    unique.set(key, record);
  }
  return [...unique.values()].slice(-200);
}

export function readExecutionOpen(key: string, storage?: Storage): ExecutionOpenRecord[] {
  try {
    const data: unknown = JSON.parse((storage ?? window.sessionStorage).getItem(key) ?? "[]");
    return Array.isArray(data) ? capped(data.filter(valid)) : [];
  } catch {
    return [];
  }
}

export function writeExecutionOpen(key: string, records: readonly ExecutionOpenRecord[], storage?: Storage) {
  try {
    (storage ?? window.sessionStorage).setItem(key, JSON.stringify(capped(records)));
  } catch {
    // The current view can still be used when sessionStorage is unavailable.
  }
}

export interface ExecutionOpen {
  get: (key: ExecutionRowKey) => boolean | undefined;
  set: (key: ExecutionRowKey, open: boolean) => void;
}

export function useExecutionOpen(scope: string | undefined): ExecutionOpen {
  const [saved, setSaved] = useState(() => ({ scope, records: scope ? readExecutionOpen(scope) : [] }));
  const records = scope === saved.scope ? saved.records : scope ? readExecutionOpen(scope) : [];
  useEffect(() => {
    if (saved.scope && saved.scope === scope) writeExecutionOpen(scope, saved.records);
  }, [saved, scope]);
  return {
    get: ([turn, node, row]) => records.find(r => r[0] === turn && r[1] === node && r[2] === row)?.[3],
    set: (key, open) => {
      setSaved(previous => ({
        scope,
        records: capped([...(previous.scope === scope ? previous.records : records), [...key, open]]),
      }));
    },
  };
}

export function toggleAt(anchor: HTMLElement, change: () => void, stopFollowing?: () => void) {
  const scroll = anchor.closest<HTMLElement>("[data-thread-body], .conversation-feed");
  if (scroll?.matches(".conversation-feed")) {
    stopFollowing?.();
    change();
    return;
  }
  const before = anchor.getBoundingClientRect().top;
  stopFollowing?.();
  flushSync(change);
  if (scroll && anchor.isConnected) scroll.scrollTop += anchor.getBoundingClientRect().top - before;
}
