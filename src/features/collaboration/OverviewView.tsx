import { useCallback, useEffect, useState } from "react";
import { errorText } from "../../shared/api/api";
import { useAutoRefresh } from "../../shared/api/use-auto-refresh";
import { InlineAlert, RetryButton } from "../../shared/ui/inline-alert";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { usePhone } from "../../shared/ui/use-phone";
import { collaborationApi } from "./api";
import { StatTiles, type StatKey } from "./StatTiles";
import { GoalCards, Timeline } from "./Timeline";
import { ct, parseAssignee, type Overview, type ViewProps } from "./types";
import { Workload } from "./Workload";
import { MyWork } from "./MyWork";
import { WaitingForPeople } from "./WaitingForPeople";
import { DefectTriage } from "./Assist";

/** Where each key number leads: a type's list narrowed to exactly the items it counts. */
export const statTarget: Record<StatKey, Record<string, string>> = {
  done: { focus: "done" },
  in_progress: { focus: "in_progress" },
  blocked: { focus: "blocked" },
  overdue: { focus: "overdue" },
  due_this_week: { focus: "due_this_week" },
  total: { focus: "total" },
};

export function OverviewView({ workspace, permissions, filters, range, today, refreshKey, open, showList, changed, me, conversationHref }: ViewProps) {
  const phone = usePhone();
  const [data, setData] = useState<Overview | null>(null);
  const [error, setError] = useState("");
  const load = useCallback(async () => {
    try {
      const assignee = parseAssignee(filters.assignee);
      setData(await collaborationApi.overview(workspace, {
        from: range.from, to: range.to, goal: filters.goal,
        ...(assignee.assignee_kind ? assignee : {}),
      }));
      setError("");
    } catch (failure) { setError(errorText(failure)); }
  }, [workspace, range.from, range.to, filters.goal, filters.assignee]);
  useEffect(() => { void load(); }, [load, refreshKey]);
  useAutoRefresh(30, load);

  if (!data) return error ? <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert> : <LoadingSkeleton />;
  const empty = !data.stats.total && !data.timeline.some(g => g.goal);
  return <div className="flex min-w-0 flex-col gap-4">
    {error && <InlineAlert action={<RetryButton onClick={() => void load()} />}>{error}</InlineAlert>}
    <StatTiles stats={data.stats} onPick={(kind, key) => showList({ kind, ...statTarget[key] })} />
    {me && <WaitingForPeople workspace={workspace} me={me} permissions={permissions} refreshKey={refreshKey} open={open} changed={changed} conversationHref={conversationHref} />}
    {permissions.has("collaboration.update") && <DefectTriage workspace={workspace} permissions={permissions} refreshKey={refreshKey} open={open} changed={changed} conversationHref={conversationHref} />}
    {me && <MyWork workspace={workspace} me={me} today={today} refreshKey={refreshKey} open={open} showAll={() => showList({ kind: "task", assignee: `user:${me}` })} />}
    {empty ? <div className="rounded-lg border border-dashed p-6 text-center">
      <p className="font-medium">{ct("empty")}</p>
      <p className="mt-1 text-sm text-muted-foreground">{ct("emptyHelp")}</p>
    </div> : <>
      {phone ? <GoalCards overview={data} open={open} /> : <Timeline overview={data} today={today} open={open} />}
      <Workload workload={data.workload} today={today} phone={phone} />
    </>}
  </div>;
}
