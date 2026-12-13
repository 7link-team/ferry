import { api } from "../../../shared/api/api";

export const scopes = ["company", "team", "personal"] as const;
export const periods = ["year", "quarter", "month", "week"] as const;
export const states = ["draft", "active", "closed", "archived"] as const;
export const measures = ["increase", "decrease", "binary"] as const;
export type Team = { id: string; name: string; state: string; version: number };
export type TeamMember = { user_id: string; team_role: string };
export type Goal = {
  id: string; title: string; description: string; timezone: string; owner_id: string; team_id: string;
  parent_kr_id: string; parent_version: number | null; scope: typeof scopes[number]; period_kind: typeof periods[number]; start_date: string;
  end_date: string; state: typeof states[number]; visibility: string; version: number; can_edit: boolean; closure_note: string;
};
export type Observation = { id: string; observation_date: string; actual_value: string; source: string; evidence_url: string; note: string; corrects_id: string };
export type KeyResult = {
  id: string; title: string; measure_kind: typeof measures[number]; unit: string; definition: string;
  baseline_value: string; target_value: string; state: string; current: Observation | null;
  progress: { percent: string; attained: boolean } | null;
};
export type DeliveryLink = { id: string; title: string; kind: string; state: string };

export function goalsApi(workspace: string) {
  const root = `/workspaces/${encodeURIComponent(workspace)}`;
  async function list<T>(path: string, filters: Record<string, string> = {}): Promise<T[]> {
    const items: T[] = [];
    for (let page = 1; ; page++) {
      const query = new URLSearchParams({ ...filters, page: String(page), page_size: "100" });
      const result = await api<{ items: T[]; total: number }>(`${root}${path}?${query}`);
      items.push(...result.items);
      if (items.length >= result.total || result.items.length === 0) return items;
    }
  }
  return {
    list,
    get: <T>(path: string) => api<T>(root + path),
    send: <T>(path: string, method: "POST" | "PATCH" | "PUT" | "DELETE", body?: unknown) =>
      api<T>(root + path, { method, ...(body === undefined ? {} : { body: JSON.stringify(body) }) }),
  };
}
