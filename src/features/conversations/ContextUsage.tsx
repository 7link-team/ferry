import { commonText, i18n } from "../../shared/i18n/i18n";
import type { TokenUsage } from "./TurnActivity";

interface MeasuredTurn { state: string; purpose?: string | undefined; usage: TokenUsage | null }

/** How full the context was after the newest reply. Nothing is shown when that reply reported no figure:
 * an older one would describe a context that may be gone. */
export function contextUsage(turns: MeasuredTurn[]) {
  const usage = turns.filter(turn => turn.purpose !== "introduction" && !["queued", "held", "waiting", "running", "stopping"].includes(turn.state)).at(-1)?.usage;
  if (!usage?.context_tokens || !usage.context_window) return null;
  return { used: usage.context_tokens, window: usage.context_window, percent: Math.round((usage.context_tokens / usage.context_window) * 100) };
}

export function ContextUsage({ turns }: { turns: MeasuredTurn[] }) {
  const usage = contextUsage(turns);
  if (!usage) return null;
  const detail = commonText("conversations:contextUsedDetail", { used: usage.used.toLocaleString(i18n.language), window: usage.window.toLocaleString(i18n.language) });
  return (
    <p data-context-usage={usage.percent} title={detail}
      className={`mb-1 px-1 text-right text-xs ${usage.percent >= 80 ? "text-amber-700 dark:text-amber-400" : "text-muted-foreground"}`}>
      {commonText("conversations:contextUsed", { percent: usage.percent })}
      <span className="sr-only">. {detail}</span>
    </p>
  );
}
