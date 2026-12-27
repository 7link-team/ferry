import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../shared/ui/button";
import { InlineAlert } from "../shared/ui/inline-alert";
import { FerrySystemMachines } from "./FerrySystemMachines";
import { FerrySystemBackups } from "./FerrySystemBackups";
import { DatabaseProtection, DomainCertificate } from "./FerrySystemOperations";
import { backupsRoute, CommandText, machinesRoute, overviewRoute, statusCommand, SystemLink, SystemLoading, systemText as t, useSystemRecord } from "./FerrySystemControls";
import type { Route } from "./router";

export type VerdictLevel = "green" | "amber" | "red" | "grey";
type Condition = "members" | "database" | "files" | "links" | "entry" | "switch" | "automatic_switch" | "backup" | "backup_place" | "test_restore";
export type MachineHealth = {
  clock_offset_ms: number | null;
  disks: Partial<Record<"docker" | "state" | "database" | "backup", { available: number; total: number }>>;
  clock_skewed?: boolean;
  disk_warning?: boolean;
  disk_blocked?: boolean;
};
type UpgradeStatus = {
  version?: string | null;
  phase?: string | null;
  outcome?: "continued" | "back" | null;
  failed?: boolean;
  next_command?: string | null;
};
export type OverviewData = {
  verdict: { level: VerdictLevel; conditions: Condition[] };
  machines: { id: string; name: string; online: boolean; seconds_since_report?: number | null; verdict: { level: VerdictLevel };
    health?: MachineHealth | null; clock_skewed?: boolean; disk_warning?: boolean }[];
  stopped_apps: { id: string; workspace_id: string; name: string; machine: string }[];
  files_without_copies?: number | null;
  certificate_warning?: boolean;
  switching?: "unavailable" | "manual" | "verified_automatic";
  upgrade?: UpgradeStatus | null;
  restore_isolation?: { active: boolean; release_path?: "/"; release_command?: string | null } | null;
  details: unknown;
};
export const overviewEndpoint = "/platform/ferry-system/overview";
const color: Record<VerdictLevel, string> = {
  green: "border-emerald-500", amber: "border-amber-500", red: "border-red-500", grey: "border-muted-foreground",
};

function UpgradeCard({ upgrade }: { upgrade?: UpgradeStatus | null }) {
  const phases = new Set(["prepare", "freeze", "drain", "backup", "stop", "migrate", "start", "activate", "check", "allow_writes", "open", "release", "restore", "return", "complete", "waiting"]);
  const phase = upgrade?.phase && phases.has(upgrade.phase) ? t(`upgrade.phase.${upgrade.phase}`) : "—";
  return <section data-system-upgrade className="min-w-0 space-y-3 rounded-lg border p-4">
    <h2 className="font-semibold">{t("upgrade.title")}</h2>
    {!upgrade ? <p>{t("upgrade.idle")}</p> : <>
      <dl className="grid gap-2 sm:grid-cols-3">
        <div><dt>{t("version")}</dt><dd>{upgrade.version ?? "—"}</dd></div>
        <div><dt>{t("upgrade.step")}</dt><dd>{phase}</dd></div>
        <div><dt>{t("upgrade.outcome")}</dt><dd>{upgrade.outcome ? t(`upgrade.${upgrade.outcome}`) : t("pending")}</dd></div>
      </dl>
      {upgrade.failed && <InlineAlert>{t("upgrade.failed")}</InlineAlert>}
      {upgrade.next_command && <div className="space-y-1"><p>{t("upgrade.next")}</p><CommandText command={upgrade.next_command} /></div>}
    </>}
  </section>;
}

export function SystemOverview() {
  const [revision, setRevision] = useState(0);
  const [details, setDetails] = useState(false);
  const query = useSystemRecord<OverviewData>(overviewEndpoint, 5000, revision, false);
  if (!query.value) return <SystemLoading error={query.error} retry={() => setRevision(value => value + 1)} />;
  const { verdict, machines, stopped_apps, files_without_copies, details: evidence, upgrade, restore_isolation, certificate_warning, switching } = query.value;
  if (restore_isolation?.active) return <section className="min-w-0 space-y-3 break-words pb-4" data-restore-isolation>
    <h1 role="status" className="rounded-lg border border-s-4 border-amber-500 bg-card p-4 text-lg font-semibold">{t("isolation.active")}</h1>
    {restore_isolation.release_path === "/" && <Button asChild variant="outline" className="min-h-11 whitespace-normal">
      <a href={restore_isolation.release_path}>{t("isolation.open")}</a>
    </Button>}
    {restore_isolation.release_command && <CommandText command={restore_isolation.release_command} />}
  </section>;
  const diskWarnings = machines.filter(machine => machine.disk_warning || machine.health?.disk_warning);
  const clockWarnings = machines.filter(machine => machine.clock_skewed || machine.health?.clock_skewed);
  return <section className="min-w-0 space-y-5 break-words pb-4">
    <h1 role="status" data-verdict={verdict.level} className={`rounded-lg border border-s-4 bg-card p-4 text-lg font-semibold ${color[verdict.level]}`}>
      {t(`level.${verdict.level}`)}
    </h1>
    {(diskWarnings.length > 0 || clockWarnings.length > 0 || certificate_warning) && <ul className="space-y-2 rounded-lg border p-4" data-system-warnings>
      {diskWarnings.map(machine => <li key={`disk/${machine.id}`}>{t("warning.disk", { name: machine.name })}</li>)}
      {clockWarnings.map(machine => <li key={`clock/${machine.id}`}>{t("warning.clock", { name: machine.name })}</li>)}
      {certificate_warning && <li>{t("warning.certificate")}</li>}
    </ul>}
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
    <UpgradeCard upgrade={upgrade} />
    <DatabaseProtection machines={machines} switching={switching} />
    <DomainCertificate />
    <details className="rounded-lg border p-3" open={details} onToggle={event => setDetails(event.currentTarget.open)}>
      <summary className="min-h-11 cursor-pointer py-2 font-medium">{t("details")}</summary>
      <code className="text-sm">{statusCommand}</code>
      <pre className="mt-2 whitespace-pre-wrap break-all rounded-md bg-muted p-3 text-xs">{JSON.stringify(evidence, null, 2)}</pre>
    </details>
  </section>;
}

export function FerrySystem({ route }: { route: Route }) {
  useTranslation("ferry-system");
  return <div className="flex min-h-0 min-w-0 flex-1 flex-col gap-3">
    <nav aria-label={t("title")} className="flex shrink-0 flex-wrap gap-1 border-b pb-2">
      {[[overviewRoute, "overview"], [machinesRoute, "machines"], [backupsRoute, "backups"]].map(([target, key]) =>
        typeof target !== "string" && <SystemLink key={target.item} route={target} current={route.item === target.item}>{t(String(key))}</SystemLink>
      )}
    </nav>
    {route.item === machinesRoute.item ? <FerrySystemMachines key={`${route.mode}/${route.id ?? ""}`} mode={route.mode} machineId={route.id} />
      : route.item === backupsRoute.item ? <FerrySystemBackups editing={route.mode === "edit"} />
      : <SystemOverview />}
  </div>;
}
