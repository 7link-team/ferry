import { useEffect, useSyncExternalStore } from "react";
import { finishRecovery, isRecovering, subscribeRecovery } from "../shared/api/availability";
import { commonText, useCommonTranslation } from "../shared/i18n/i18n";

const CHECK_INTERVAL = 5000;

/** The notice is a layout row so mounted screens and their drafts stay in place. */
export function RecoveryNotice() {
  useCommonTranslation();
  const recovering = useSyncExternalStore(subscribeRecovery, isRecovering);
  useEffect(() => {
    if (!recovering) return;
    let timer = window.setTimeout(probe, CHECK_INTERVAL);
    let active: AbortController | undefined;
    let disposed = false;

    async function probe() {
      const controller = new AbortController();
      active = controller;
      const deadline = window.setTimeout(() => controller.abort(), CHECK_INTERVAL);
      try {
        const response = await fetch("/api/ready", { cache: "no-store", redirect: "error", signal: controller.signal });
        if (response.ok && (await response.json())?.ready === true && !disposed) {
          finishRecovery();
          return;
        }
      } catch { /* The next readiness check can reconnect. */ }
      finally { window.clearTimeout(deadline); }
      if (!disposed) timer = window.setTimeout(probe, CHECK_INTERVAL);
    }

    return () => { disposed = true; window.clearTimeout(timer); active?.abort(); };
  }, [recovering]);

  return <div role="status" className={recovering ? "shrink-0 break-words border-b bg-muted px-4 py-2 text-sm text-muted-foreground" : "sr-only"}>
    {recovering && commonText("app.reconnecting")}
  </div>;
}
