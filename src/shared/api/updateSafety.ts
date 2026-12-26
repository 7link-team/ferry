import { activitySnapshot, subscribeActivity } from "./progress";
import { useLayoutEffect, useRef, useSyncExternalStore } from "react";

const guards = new Map<() => boolean, string | undefined>();
const listeners = new Set<() => void>();
function notify() { listeners.forEach(listener => listener()); }

function hasBlockingDialog() {
  return !!document.querySelector('[role="dialog"]:not([data-client-updates]), [role="alertdialog"], dialog[open]');
}

window.addEventListener("client-shell:before-leave", event => {
  try {
    if (activitySnapshot().some(activity => !activity.done) ||
        hasBlockingDialog() ||
        [...guards.keys()].some(blocked => blocked())) event.preventDefault();
  } catch { event.preventDefault(); }
});

export function registerSafety(blocked: () => boolean, coversRoute = false) {
  guards.set(blocked, coversRoute ? location.pathname : undefined);
  notify();
  return () => { guards.delete(blocked); notify(); };
}

/** Only audited screens may opt in. Every other source can only veto a reload. */
export function canReload() {
  try {
    if (activitySnapshot().some(activity => !activity.done)) return false;
    if (history.state && Object.keys(history.state).length) return false;
    if (hasBlockingDialog()) return false;
    let covered = false;
    for (const [blocked, path] of guards) {
      if (blocked()) return false;
      if (path === location.pathname) covered = true;
    }
    return covered;
  } catch { return false; }
}

export function useUpdateGuard(blocked: () => boolean, coversRoute = false) {
  const current = useRef(blocked);
  const path = coversRoute ? location.pathname : undefined;
  useLayoutEffect(() => { current.current = blocked; notify(); });
  useLayoutEffect(() => registerSafety(() => current.current(), coversRoute), [coversRoute, path]);
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  const unsubscribe = subscribeActivity(listener);
  const observer = new MutationObserver(listener);
  observer.observe(document.body, { childList: true, subtree: true });
  document.addEventListener("input", listener, true);
  window.addEventListener("popstate", listener);
  return () => {
    unsubscribe();
    listeners.delete(listener);
    observer.disconnect();
    document.removeEventListener("input", listener, true);
    window.removeEventListener("popstate", listener);
  };
}

export function useCanReload() {
  return useSyncExternalStore(subscribe, canReload);
}
