import { ExternalLink, Pause, Play, RotateCcw, ScrollText } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { api, errorText } from "../shared/api/api";
import { commonText as t, type TextValues } from "../shared/i18n/i18n";
import type { FormField, ListConfig } from "../shared/resources/types";
import { useQueryValue } from "../shared/routing/url-state";
import { WorkspaceDate } from "../shared/timezone";
import { Button } from "../shared/ui/button";
import { InlineAlert, RetryButton } from "../shared/ui/inline-alert";
import { ResourceTable } from "./resources/ResourceTable";

const text = (key: string, values?: TextValues) => t(`resource-domain:monitor.scheduler.${key}`, values);
const BASE = "/platform/monitor/scheduler";

type Last = { state: string; at: number; node: number; run_id?: string } | null;
export type SchedulerTask = {
  kind: "builtin" | "workspace";
  key?: string; id?: string; name: string;
  task_kind?: "periodic" | "resident";
  workspace_id: string; workspace_name: string; scope?: string;
  schedule_kind: string; schedule: string; timezone: string;
  routing: string; routings?: string[];
  timeout_ms?: number; max_retries?: number; retry_delay_ms?: number; log_success?: boolean;
  enabled: boolean; run_as_name?: string; last: Last; next_at: number; version: number;
};
type Shard = { key: string; index: number; total: number };
type Node = { worker_id: number; boot: string; version: string; hostname?: string; heartbeat_at: number; leader: boolean; counters: Record<string, { ok: number; failed: number; last_ms: number }>; shards: Shard[] };
type Overview = {
  active: boolean; gate: boolean; now: number;
  leader: { node: number; boot: string; expires_at: number } | null;
  nodes: Node[];
  tasks: { total: number; paused: number };
  runs_24h: { total: number; failed: number; lost: number };
  hourly: { hour: number; total: number; failed: number }[];
};
type Run = { id: string; task_kind: string; task_key: string; job_id: string; workspace_id: string; workspace_name: string; trigger: string; node: number; shard: { index: number; total: number } | null; state: string; scheduled_at: number; elapsed_ms: number | null; message: string; ref_id: string };

/** A built-in task's display name, falling back to its key. */
export const taskName = (key: string) => {
  const name = t(`resource-domain:monitor.scheduler.task.${key}`);
  return name.endsWith(key) ? key : name;
};
const routingText = (routing: string) => text(`routing.${routing}`);
const stateText = (state: string) => text(`state.${state}`);
const seconds = (ms: number) => ms % 60_000 === 0 ? text("everyMinutes", { count: ms / 60_000 }) : text("everySeconds", { count: Math.round(ms / 1000) });

function scheduleText(row: SchedulerTask) {
  if (row.task_kind === "resident") return text("continuous");
  if (row.schedule_kind === "interval") return seconds(Number(row.schedule));
  return row.timezone ? `${row.schedule} (${row.timezone})` : row.schedule;
}
function kindText(row: SchedulerTask) {
  if (row.kind === "workspace") return text("workspaceKind", { name: row.workspace_name || row.workspace_id });
  return text(row.task_kind === "resident" ? "resident" : "periodic");
}
const target = (row: SchedulerTask) => row.kind === "builtin" ? `${BASE}/tasks/builtin/${encodeURIComponent(row.key!)}` : `${BASE}/tasks/workspace/${row.id}`;

export const runOnce = (row: SchedulerTask) => api(`${target(row)}/runs`, { method: "POST", body: "{}" }).then(() => undefined);
export const setEnabled = (row: SchedulerTask, enabled: boolean) =>
  api(target(row), { method: "PATCH", body: JSON.stringify({ version: row.version, enabled }) }).then(() => undefined);
/** The console never sends a workspace task's other fields: they stay the workspace's. */
export function saveSchedule(row: SchedulerTask, values: Record<string, unknown>) {
  const pick = (keys: string[]) => Object.fromEntries(keys.filter(key => values[key] !== undefined).map(key => [key, values[key]]));
  const body = row.kind === "workspace"
    ? { version: row.version, ...pick(["enabled", "schedule", "timezone"]) }
    : { version: row.version, ...pick(["enabled", "schedule_kind", "schedule", "timezone", "routing", "timeout_ms", "max_retries", "retry_delay_ms", "log_success"]) };
  for (const key of ["timeout_ms", "max_retries", "retry_delay_ms"]) if (key in body) (body as Record<string, unknown>)[key] = Number((body as Record<string, unknown>)[key]);
  if ("schedule" in body) body.schedule = String(body.schedule).trim();
  return api(target(row), { method: "PATCH", body: JSON.stringify(body) }).then(() => undefined);
}

function scheduleFields(row: SchedulerTask): FormField<Record<string, unknown>>[] {
  const field = (key: string, type: FormField<Record<string, unknown>>["type"], extra: Partial<FormField<Record<string, unknown>>> = {}) =>
    ({ key, type, label: key, labelKey: `resource-domain:monitor.scheduler.field.${key}`, ...extra });
  if (row.kind === "workspace") return [field("enabled", "switch"), field("schedule", "text", { required: true }), field("timezone", "text", { required: true })];
  if (row.task_kind === "resident") return [field("enabled", "switch")];
  return [
    field("enabled", "switch"),
    field("schedule_kind", "select", { options: ["interval", "cron"].map(value => ({ value, label: value, labelKey: `resource-domain:monitor.scheduler.kind.${value}` })) }),
    field("schedule", "text", { required: true, help: "interval: ms", helpKey: "resource-domain:monitor.scheduler.scheduleHelp" }),
    field("timezone", "text", { when: draft => draft.schedule_kind === "cron" }),
    field("routing", "select", { options: (row.routings ?? [row.routing]).map(value => ({ value, label: value, labelKey: `resource-domain:monitor.scheduler.routing.${value}` })) }),
    field("timeout_ms", "number", { min: 1000 }),
    field("max_retries", "number", { min: 0, max: 10 }),
    field("retry_delay_ms", "number", { min: 1000 }),
    field("log_success", "switch"),
  ];
}

function LastCell({ last }: { last: Last }) {
  if (!last) return <>—</>;
  return <div>{stateText(last.state)} · {text("nodeShort", { node: last.node })}<p className="text-xs text-muted-foreground"><WorkspaceDate value={last.at} /></p></div>;
}

export const taskList: ListConfig<SchedulerTask> = {
  resource: "scheduler-tasks", endpoint: `${BASE}/tasks`, queryPrefix: "scheduler_tasks",
  rowKey: row => row.kind === "builtin" ? `b:${row.key}` : `w:${row.id}`,
  toolbar: { create: false, import: false, export: false },
  filters: [
    { key: "kind", label: "Type", labelKey: "resource-domain:monitor.scheduler.type", type: "select", options: ["builtin", "workspace"].map(value => ({ value, label: value, labelKey: `resource-domain:monitor.scheduler.kindFilter.${value}` })) },
    { key: "workspace_id", label: "Workspace", labelKey: "resource-domain:platform.workspaces", type: "select", options: async () => {
      const result = await api<{ items: { id: string; name: string }[] }>("/platform/workspaces?page=1&page_size=200");
      return result.items.map(row => ({ value: row.id, label: row.name }));
    } },
    { key: "state", label: "State", labelKey: "resource-domain:monitor.scheduler.status", type: "select", options: ["enabled", "paused"].map(value => ({ value, label: value, labelKey: `resource-domain:monitor.scheduler.${value}` })) },
  ],
  columns: [
    { key: "name", label: "Name", labelKey: "resource-domain:monitor.scheduler.name", render: row => <div className="min-w-0">{row.kind === "builtin" ? taskName(row.key!) : row.name}<p className="text-xs text-muted-foreground break-all">{row.kind === "builtin" ? row.key : text("runAs", { name: row.run_as_name ?? "" })}</p></div> },
    { key: "kind", label: "Type", labelKey: "resource-domain:monitor.scheduler.type", render: kindText },
    { key: "schedule", label: "Schedule", labelKey: "resource-domain:monitor.scheduler.schedule", render: scheduleText },
    { key: "routing", label: "Routing", labelKey: "resource-domain:monitor.scheduler.routingLabel", render: row => routingText(row.routing) },
    { key: "enabled", label: "State", labelKey: "resource-domain:monitor.scheduler.status", render: row => text(row.enabled ? "enabled" : "paused") },
    { key: "last", label: "Last", labelKey: "resource-domain:monitor.scheduler.last", render: row => <LastCell last={row.last} /> },
    { key: "next_at", label: "Next", labelKey: "resource-domain:monitor.scheduler.next", render: row => row.enabled && row.next_at > 0 ? <WorkspaceDate value={row.next_at} /> : "—" },
  ],
  actions: [
    { label: "Run once", labelKey: "resource-domain:monitor.scheduler.runOnce", icon: <Play />, when: row => row.task_kind !== "resident", disabledReason: () => t("unavailable.resident"), action: runOnce },
    { slot: "enabled", label: "Pause", labelKey: "resource-domain:monitor.scheduler.pause", icon: <Pause />, when: row => row.enabled, action: row => setEnabled(row, false) },
    { slot: "enabled", label: "Resume", labelKey: "resource-domain:monitor.scheduler.resume", icon: <RotateCcw />, when: row => !row.enabled, action: row => setEnabled(row, true) },
    { kind: "edit", label: "Edit schedule", labelKey: "resource-domain:monitor.scheduler.edit", parameters: scheduleFields,
      initialValues: row => ({ enabled: row.enabled, schedule_kind: row.schedule_kind, schedule: row.schedule, timezone: row.timezone, routing: row.routing, timeout_ms: row.timeout_ms, max_retries: row.max_retries, retry_delay_ms: row.retry_delay_ms, log_success: row.log_success }),
      action: (row, values) => saveSchedule(row, values ?? {}) },
    { label: "View runs", labelKey: "resource-domain:monitor.scheduler.viewRuns", icon: <ScrollText />,
      to: () => ({ workspace: "_platform", item: "monitor", id: "scheduler", mode: "view" }),
      query: row => row.kind === "builtin" ? { tab: "runs", "scheduler_runs.task_key": row.key! } : { tab: "runs", "scheduler_runs.job_id": row.id! } },
    { label: "Open in workspace", labelKey: "resource-domain:monitor.scheduler.openWorkspace", icon: <ExternalLink />, newTab: true, when: row => row.kind === "workspace", disabledReason: () => t("unavailable.builtinTask"),
      to: row => ({ workspace: row.workspace_id, ...(row.scope ? { group: row.scope } : {}), item: "cron-jobs", id: row.id!, mode: "edit" }) },
  ],
};

const nodeList: ListConfig<Node> = {
  resource: "scheduler-nodes", endpoint: `${BASE}/nodes`, queryPrefix: "scheduler_nodes", rowKey: node => String(node.worker_id),
  toolbar: { create: false, import: false, export: false }, defaultRefresh: 10,
  columns: [
    { key: "worker_id", label: "Node", labelKey: "resource-domain:monitor.scheduler.node", render: node => <div>{node.hostname || text("nodeShort", { node: node.worker_id })}<p className="text-xs text-muted-foreground">workerId {node.worker_id}{node.leader ? ` · ${text("leader")}` : ""}</p></div> },
    { key: "version", label: "Version", labelKey: "resource-domain:monitor.scheduler.version", render: node => node.version || "—" },
    { key: "heartbeat_at", label: "Heartbeat", labelKey: "resource-domain:monitor.scheduler.heartbeat", render: node => <WorkspaceDate value={node.heartbeat_at} /> },
    { key: "shards", label: "Resident shards", labelKey: "resource-domain:monitor.scheduler.shards", render: node => node.shards.length ? node.shards.map(shard => `${taskName(shard.key)} ${shard.index + 1}/${shard.total}`).join(" · ") : "—" },
    { key: "counters", label: "Executions", labelKey: "resource-domain:monitor.scheduler.counters", render: node => {
      const all = Object.values(node.counters ?? {});
      return all.length ? text("counterSummary", { ok: all.reduce((sum, c) => sum + c.ok, 0), failed: all.reduce((sum, c) => sum + c.failed, 0) }) : "—";
    } },
  ],
};

const runList: ListConfig<Run> = {
  resource: "scheduler-runs", endpoint: `${BASE}/runs`, queryPrefix: "scheduler_runs", rowKey: run => run.id,
  toolbar: { create: false, import: false, export: false },
  filters: [
    { key: "task_kind", label: "Type", labelKey: "resource-domain:monitor.scheduler.type", type: "select", options: ["builtin", "workspace"].map(value => ({ value, label: value, labelKey: `resource-domain:monitor.scheduler.kindFilter.${value}` })) },
    { key: "task_key", label: "Task", labelKey: "resource-domain:monitor.scheduler.task.label", type: "text" },
    { key: "job_id", label: "Workspace task", labelKey: "resource-domain:monitor.scheduler.jobId", type: "text" },
    { key: "node", label: "Node", labelKey: "resource-domain:monitor.scheduler.node", type: "number" },
    { key: "state", label: "State", labelKey: "resource-domain:monitor.scheduler.status", type: "select", options: ["queued", "running", "succeeded", "failed", "timeout", "skipped", "lost", "released"].map(value => ({ value, label: value, labelKey: `resource-domain:monitor.scheduler.state.${value}` })) },
  ],
  columns: [
    { key: "scheduled_at", label: "Time", labelKey: "resource-domain:monitor.scheduler.time", render: run => <WorkspaceDate value={run.scheduled_at} /> },
    { key: "task_key", label: "Task", labelKey: "resource-domain:monitor.scheduler.task.label", render: run => run.task_kind === "builtin" ? taskName(run.task_key) : <div>{run.workspace_name || run.workspace_id}<p className="text-xs text-muted-foreground">{text("jobShort", { id: run.job_id })}</p></div> },
    { key: "trigger", label: "Trigger", labelKey: "resource-domain:monitor.scheduler.trigger", render: run => text(`triggerKind.${run.trigger}`) },
    { key: "node", label: "Node", labelKey: "resource-domain:monitor.scheduler.node", render: run => `${run.node}${run.shard ? ` · ${run.shard.index + 1}/${run.shard.total}` : ""}` },
    { key: "state", label: "State", labelKey: "resource-domain:monitor.scheduler.status", render: run => stateText(run.state) },
    { key: "elapsed_ms", label: "Duration", labelKey: "resource-domain:monitor.scheduler.elapsed", render: run => run.elapsed_ms == null ? "—" : `${(run.elapsed_ms / 1000).toFixed(1)} s` },
    { key: "message", label: "Message", labelKey: "resource-domain:monitor.scheduler.message", render: run => <span className="whitespace-normal break-words">{run.message || "—"}</span> },
  ],
  actions: [
    { label: "Run details", labelKey: "resource-domain:monitor.scheduler.runDetails", icon: <ExternalLink />, newTab: true, when: run => run.task_kind === "workspace" && run.ref_id !== "0",
      disabledReason: run => t(run.task_kind === "workspace" ? "unavailable.noDownstream" : "unavailable.builtinTask"),
      to: run => ({ workspace: run.workspace_id, item: "cron-runs", id: run.ref_id, mode: "view" }) },
  ],
};

function Trend({ hourly }: { hourly: Overview["hourly"] }) {
  const max = Math.max(1, ...hourly.map(h => h.total));
  return <figure className="space-y-2">
    <figcaption className="flex flex-wrap items-center gap-x-4 gap-y-1 text-sm">
      <span className="font-medium">{text("trend")}</span>
      <span className="flex items-center gap-1 text-muted-foreground"><span aria-hidden className="size-2.5 rounded-sm bg-primary/70" />{text("runs24h")}</span>
      <span className="flex items-center gap-1 text-muted-foreground"><span aria-hidden className="size-2.5 rounded-sm bg-destructive" />{text("failed")}</span>
    </figcaption>
    <div className="flex h-32 items-end gap-0.5" role="img" aria-label={text("trend")}>
      {hourly.map(h => <div key={h.hour} className="flex h-full min-w-0 flex-1 flex-col justify-end" title={`${new Date(h.hour).toLocaleString(undefined, { hour: "2-digit", minute: "2-digit", day: "numeric", month: "numeric" })} · ${text("runs24h")} ${h.total} · ${text("failed")} ${h.failed}`}>
        {h.total > h.failed && <div className="rounded-t-sm bg-primary/70" style={{ height: `${((h.total - h.failed) / max) * 100}%` }} />}
        {h.failed > 0 && <div className={`bg-destructive ${h.total === h.failed ? "rounded-t-sm" : "mt-0.5"}`} style={{ height: `${(h.failed / max) * 100}%` }} />}
      </div>)}
    </div>
  </figure>;
}

function Stat({ label, value, hint }: { label: string; value: string | number; hint?: string }) {
  return <div className="rounded-lg border p-4"><p className="text-sm text-muted-foreground">{label}</p><p className="mt-1 text-2xl font-semibold tabular-nums">{value}</p>{hint && <p className="mt-1 text-xs text-muted-foreground">{hint}</p>}</div>;
}

function OverviewTab() {
  const [data, setData] = useState<Overview | null>(null);
  const [error, setError] = useState("");
  const load = useCallback(() => { setError(""); api<Overview>(BASE).then(setData, cause => setError(errorText(cause))); }, []);
  useEffect(() => { load(); const timer = setInterval(load, 10_000); return () => clearInterval(timer); }, [load]);
  if (error) return <InlineAlert action={<RetryButton onClick={load} />}>{error}</InlineAlert>;
  if (!data) return <p className="text-sm text-muted-foreground">{t("common.loading")}</p>;
  const leader = data.leader;
  return <div className="space-y-4">
    {!data.gate && <InlineAlert>{text("gateOff")}</InlineAlert>}
    <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-4">
      <Stat label={text("leader")} value={leader ? (data.nodes.find(n => n.worker_id === leader.node)?.hostname || text("nodeShort", { node: leader.node })) : "—"}
        hint={leader ? text("leaseLeft", { seconds: Math.max(0, Math.round((leader.expires_at - data.now) / 1000)) }) : text("noLeader")} />
      <Stat label={text("executors")} value={data.nodes.length} />
      <Stat label={text("tasks")} value={data.tasks.total} hint={text("pausedCount", { count: data.tasks.paused })} />
      <Stat label={text("runs24h")} value={data.runs_24h.total} hint={text("failedLost", { failed: data.runs_24h.failed, lost: data.runs_24h.lost })} />
    </div>
    <div className="rounded-lg border p-4"><Trend hourly={data.hourly} /></div>
  </div>;
}

const TABS = ["overview", "tasks", "nodes", "runs"] as const;

export function PlatformScheduler() {
  const [tab, setTab] = useQueryValue("tab", "overview");
  const current = (TABS as readonly string[]).includes(tab) ? tab : "overview";
  return <div className="flex min-h-0 flex-1 flex-col gap-3">
    <div role="tablist" aria-label={t("resource-domain:monitor.scheduler")} className="flex shrink-0 gap-1 overflow-x-auto">
      {TABS.map(key => <Button key={key} role="tab" aria-selected={current === key} variant={current === key ? "secondary" : "ghost"} size="sm" className="shrink-0" onClick={() => setTab(key)}>{text(`tab.${key}`)}</Button>)}
    </div>
    <div className="flex min-h-0 flex-1 flex-col">
      {current === "overview" ? <OverviewTab />
        : current === "tasks" ? <ResourceTable key="tasks" config={taskList} workspace="_platform" permissions={new Set()} />
        : current === "nodes" ? <ResourceTable key="nodes" config={nodeList} workspace="_platform" permissions={new Set()} />
        : <ResourceTable key="runs" config={runList} workspace="_platform" permissions={new Set()} />}
    </div>
  </div>;
}
