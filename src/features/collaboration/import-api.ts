import { api } from "../../shared/api/api";
import type { Kind } from "./types";

/** Importable fields, in the order the mapping shows them. */
export const IMPORT_FIELDS = [
  "title", "key", "kind", "status", "priority", "severity", "assignee", "parent", "external_id",
  "iteration", "milestone", "start_date", "due_date", "estimate", "description",
  "blocks", "blocked_by", "relates", "duplicates",
] as const;
export type ImportField = typeof IMPORT_FIELDS[number];
export const IMPORT_SOURCES = ["jira", "pingcode", "csv"] as const;
export type ImportSource = typeof IMPORT_SOURCES[number];
export const ESTIMATE_UNITS = ["seconds", "minutes", "hours", "days"] as const;
/** Fields whose source values are mapped to ours one by one. */
export const VALUE_FIELDS = ["kind", "status", "priority", "severity", "assignee"] as const;
export type ValueField = typeof VALUE_FIELDS[number];

export interface ImportValue {
  /** The value in the file. */
  value: string;
  count: number;
  /** Ours: a kind/status/priority/severity, or a member's user id ("" unassigned). */
  target: string;
  /** Whether the guess recognised it. */
  known: boolean;
  name?: string | null;
}
export interface ImportNote { code: string; value?: string }
export interface ImportRow {
  line: number;
  key: string;
  title: string;
  action: "create" | "update" | "skip";
  reason: string | null;
  id: string | null;
  number: number | null;
  kind: Kind | null;
  notes: ImportNote[];
}
export interface ImportResult {
  source: ImportSource;
  mapping: Partial<Record<ImportField, string>>;
  estimate_unit: string;
  create_plans: boolean;
  dry_run: boolean;
  values: Record<ValueField, ImportValue[]>;
  report: {
    created: number;
    updated: number;
    skipped: number;
    links: number;
    plans: { kind: "iteration" | "milestone"; id: string; name: string; start_date?: string; due_date?: string; dates_assumed?: boolean }[];
    rows: ImportRow[];
  };
  /** Preview only: the parsed file. */
  encoding?: string;
  headers?: string[];
  rows?: string[][];
}
export interface ImportInput {
  source: ImportSource;
  source_instance?: string;
  headers: string[];
  rows: string[][];
  mapping: Partial<Record<ImportField, string>>;
  values: Partial<Record<ValueField, Record<string, string>>>;
  estimate_unit: string;
  create_plans: boolean;
  dry_run: boolean;
}

const base = (workspace: string) => `/workspaces/${encodeURIComponent(workspace)}/work-items-import`;

export const importApi = {
  /** Reads an export and previews importing it with the guessed mapping. */
  preview: (workspace: string, file: File) => {
    const body = new FormData();
    body.append("file", file);
    return api<ImportResult>(`${base(workspace)}/preview`, { method: "POST", body });
  },
  /** Imports (or with `dry_run`, previews again) with the adjusted mapping. */
  run: (workspace: string, body: ImportInput) =>
    api<ImportResult>(base(workspace), { method: "POST", body: JSON.stringify(body) }),
};
