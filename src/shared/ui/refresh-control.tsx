import { ChevronDown, RefreshCw } from "lucide-react";
import { REFRESH_INTERVALS } from "../api/resource";
import { commonText } from "../i18n/i18n";
import { Button } from "./button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "./dropdown-menu";

export function RefreshControl({ loading, interval, remaining, onRefresh, onIntervalChange, compact = false }: {
  loading: boolean; interval: number; remaining: number; onRefresh: () => void; onIntervalChange: (seconds: number) => void;
  compact?: boolean;
}) {
  return <div data-slot="refresh-control" className="inline-flex shrink-0 items-center overflow-hidden whitespace-nowrap rounded-full border bg-background shadow-xs">
    <Button size="sm" variant="ghost" aria-label={commonText("common.refresh")} className={`max-lg:min-h-11 rounded-none! border-0! shadow-none! ring-inset ${compact ? "max-[75rem]:min-h-11 max-[75rem]:min-w-11 pointer-coarse:min-h-11 pointer-coarse:min-w-11" : ""}`} onClick={onRefresh} disabled={loading}>
      <RefreshCw className={loading ? "animate-spin" : ""} />{compact ? <span className="max-[75rem]:hidden">{commonText("common.refresh")}</span> : commonText("common.refresh")}
    </Button>
    <span aria-hidden="true" className="h-4 w-px shrink-0 bg-border" />
    <DropdownMenu><DropdownMenuTrigger asChild>
      <Button size="sm" variant="ghost" className={`max-lg:min-h-11 max-lg:min-w-11 min-w-10 rounded-none! border-0! px-2 shadow-none! ring-inset tabular-nums ${compact ? "max-[75rem]:min-h-11 max-[75rem]:min-w-11 pointer-coarse:min-h-11 pointer-coarse:min-w-11" : ""}`} aria-label={commonText("table.autoRefresh")}>
        {interval ? <span role="timer" aria-live="off" aria-busy={loading}>{loading ? "0s" : `${remaining}s`}</span> : <ChevronDown aria-hidden="true" className="size-3.5" />}
      </Button>
    </DropdownMenuTrigger><DropdownMenuContent align="start">
      {REFRESH_INTERVALS.map(seconds => <DropdownMenuItem key={seconds} onClick={() => onIntervalChange(seconds)}>{seconds ? commonText("table.refreshEvery", {seconds}) : commonText("table.disableRefresh")}</DropdownMenuItem>)}
    </DropdownMenuContent></DropdownMenu>
  </div>;
}
