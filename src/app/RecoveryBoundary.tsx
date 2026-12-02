import { Component, type ReactNode } from "react";
import { commonText } from "../shared/i18n/i18n";

const RELOAD_KEY = "ferry.staleReloadAt";

/**
 * Reloads once when this page's build no longer exists on the server (a new
 * version was deployed while the tab stayed open). A second failure within a
 * minute is left to the error screen so a broken deployment cannot loop.
 */
export function reloadForNewBuild(): boolean {
  let last = 0;
  try { last = Number(sessionStorage.getItem(RELOAD_KEY)) || 0; } catch { /* storage blocked */ }
  if (Date.now() - last < 60_000) return false;
  try { sessionStorage.setItem(RELOAD_KEY, String(Date.now())); } catch { /* storage blocked */ }
  location.reload();
  return true;
}

export function watchStaleBuild() {
  // Vite reports chunks it can no longer load; a reload fetches the current shell.
  window.addEventListener("vite:preloadError", event => {
    if (reloadForNewBuild()) event.preventDefault();
  });
}

const staleChunk = (error: unknown) =>
  error instanceof Error && /dynamically imported module|Importing a module script failed|error loading dynamically imported/i.test(error.message);

/** Shows a reload screen instead of a blank page when rendering fails. */
export class RecoveryBoundary extends Component<{ children: ReactNode }, { failed: boolean }> {
  override state = { failed: false };
  static getDerivedStateFromError() { return { failed: true }; }
  override componentDidCatch(error: unknown) {
    console.error(error);
    if (staleChunk(error)) reloadForNewBuild();
  }
  override render() {
    if (!this.state.failed) return this.props.children;
    return (
      <div role="alert" className="flex min-h-dvh flex-col items-center justify-center gap-4 bg-background p-6 text-center text-foreground">
        <p className="text-base">{commonText("app.crashed")}</p>
        <button type="button" className="min-h-11 rounded-md border px-5 text-sm font-medium hover:bg-muted" onClick={() => location.reload()}>
          {commonText("app.reload")}
        </button>
      </div>
    );
  }
}
