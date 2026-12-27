export type VerdictLevel = "green" | "amber" | "red" | "grey";
type Condition = "members" | "database" | "files" | "links" | "entry" | "switch" | "automatic_switch" | "backup" | "backup_place" | "test_restore";
export type MachineHealth = {
  clock_offset_ms: number | null;
  disks: Partial<Record<"docker" | "state" | "database" | "backup", { available: number; total: number }>>;
  clock_skewed?: boolean;
  disk_warning?: boolean;
  disk_blocked?: boolean;
};
export type UpgradeStatus = {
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
