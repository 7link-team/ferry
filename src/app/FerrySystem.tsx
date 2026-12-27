import { useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../shared/ui/button";
import { FerrySystemMachines } from "./FerrySystemMachines";
import { FerrySystemBackups } from "./FerrySystemBackups";
import { backupsRoute, machinesRoute, overviewRoute, statusCommand, SystemLink, SystemLoading, systemText as t, useSystemRecord } from "./FerrySystemControls";
import type { Route } from "./router";

export type VerdictLevel = "green" | "amber" | "red" | "grey";
type Condition = "members" | "database" | "files" | "links" | "entry" | "switch" | "automatic_switch" | "backup" | "backup_place" | "test_restore";
export type OverviewData = {
  verdict: { level: VerdictLevel; conditions: Condition[] };
  machines: { id: string; name: string; online: boolean; seconds_since_report?: number | null; verdict: { level: VerdictLevel } }[];
  stopped_apps: { id: string; workspace_id: string; name: string; machine: string }[];
  files_without_copies?: number | null;
  details: unknown;
};
export const overviewEndpoint = "/platform/ferry-system/overview";
const color: Record<VerdictLevel, string> = {
  green: "border-emerald-500", amber: "border-amber-500", red: "border-red-500", grey: "border-muted-foreground",
};

export function SystemOverview({ upgrade }: { upgrade?: ReactNode }) {
  const [revision, setRevision] = useState(0);
  const [details, setDetails] = useState(false);
  const query = useSystemRecord<OverviewData>(overviewEndpoint, 5000, revision, false);
  if (!query.value) return <SystemLoading error={query.error} retry={() => setRevision(value => value + 1)} />;
  const { verdict, machines, stopped_apps, files_without_copies, details: evidence } = query.value;
  return <section className="min-w-0 space-y-5 break-words pb-4">
    <h1 role="status" data-verdict={verdict.level} className={`rounded-lg border border-s-4 bg-card p-4 text-lg font-semibold ${color[verdict.level]}`}>
      {t(`level.${verdict.level}`)}
    </h1>
    <ul className="divide-y">
      {verdict.conditions.map(condition => {
        const backup = ["backup", "backup_place", "test_restore"].includes(condition);
        const machine = ["members", "files"].includes(condition);
        return <li key={condition} className="flex flex-wrap items-center justify-between gap-2 py-2">
          <div className="min-w-0 flex-1 basis-52">
            <p>{t(`condition.${condition}`)}</p>
            {condition === "members" && machines.filter(row => !row.online).map(row => <p key={row.id} className="text-sm text-muted-foreground">
              {row.seconds_since_report == null ? row.name : t("sinceReport", { name: row.name, count: row.seconds_since_report })}
            </p>)}
            {condition === "files" && files_without_copies != null && <p className="text-sm text-muted-foreground">{t("filesCount", { count: files_without_copies })}</p>}
          </div>
          {backup || machine ? <SystemLink route={backup ? backupsRoute : machinesRoute}>{t(backup ? "backups" : "machines")}</SystemLink>
            : <Button className="min-h-11" variant="outline" onClick={() => setDetails(true)}>{t("details")}</Button>}
        </li>;
      })}
    </ul>
    {stopped_apps.length > 0 && <section className="space-y-1" aria-label={t("stopped")}>
      <h2 className="font-medium">{t("stopped")}</h2>
      <ul>{stopped_apps.map(app => <li key={app.id}>
        <SystemLink route={{ workspace: app.workspace_id, group: "deploy", item: "apps", id: app.id, mode: "view" }}>{app.name} · {app.machine}</SystemLink>
      </li>)}</ul>
    </section>}
    {upgrade}
    <details className="rounded-lg border p-3" open={details} onToggle={event => setDetails(event.currentTarget.open)}>
      <summary className="min-h-11 cursor-pointer py-2 font-medium">{t("details")}</summary>
      <code className="text-sm">{statusCommand}</code>
      <pre className="mt-2 whitespace-pre-wrap break-all rounded-md bg-muted p-3 text-xs">{JSON.stringify(evidence, null, 2)}</pre>
    </details>
  </section>;
}

export function FerrySystem({ route, upgrade }: { route: Route; upgrade?: ReactNode }) {
  useTranslation("ferry-system");
  return <div className="flex min-h-0 min-w-0 flex-1 flex-col gap-3">
    <nav aria-label={t("title")} className="flex shrink-0 flex-wrap gap-1 border-b pb-2">
      {[[overviewRoute, "overview"], [machinesRoute, "machines"], [backupsRoute, "backups"]].map(([target, key]) =>
        typeof target !== "string" && <SystemLink key={target.item} route={target} current={route.item === target.item}>{t(String(key))}</SystemLink>
      )}
    </nav>
    {route.item === machinesRoute.item ? <FerrySystemMachines key={`${route.mode}/${route.id ?? ""}`} mode={route.mode} machineId={route.id} />
      : route.item === backupsRoute.item ? <FerrySystemBackups editing={route.mode === "edit"} />
      : <SystemOverview upgrade={upgrade} />}
  </div>;
}
