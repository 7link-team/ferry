import { api } from "../../shared/api/api";
import type { Assignee, Kind, Priority, SEVERITIES, WorkItem } from "./types";

type Severity = typeof SEVERITIES[number];

const base = (workspace: string) => `/workspaces/${encodeURIComponent(workspace)}`;
const item = (workspace: string, id: string) => `${base(workspace)}/work-items/${encodeURIComponent(id)}`;
const post = (body: unknown): RequestInit => ({ method: "POST", body: JSON.stringify(body) });
const query = (values: Record<string, string | undefined>) => {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(values)) if (value) params.set(key, value);
  const text = params.toString();
  return text ? `?${text}` : "";
};

/** Server limits a breakdown is checked against. */
export const BREAKDOWN_MAX = 50;
export const TITLE_MAX = 200;
export const NOTE_MAX = 2000;

export interface Proposal { title: string; description: string; /** A sub-item with this title exists already. */ exists?: boolean }
export interface TriageRow {
  item: WorkItem;
  suggestion: {
    severity: Severity;
    priority: Priority;
    assignee: Assignee | null;
    /** `similar`: fixed the most similar defects; `parent`: owns the requirement above. */
    assignee_reason: "similar" | "parent" | null;
    duplicate: { id: string; number: number; kind: Kind; title: string; status: string; score: number } | null;
  };
}
export interface StandupCounts { done: number; in_progress: number; stale: number; blocked: number; overdue: number }
export interface StandupQuery { iteration_id?: string | undefined; days?: string | undefined; stale_days?: string | undefined }
/** A task handed to an Agent and the item as its run started. */
export interface HandedOver { item: WorkItem; run: WorkItem }
export interface GroupConversation { id: string; title: string; kind: "group" | "private"; state: string }

export const assistApi = {
  breakdownDraft: (workspace: string, id: string) =>
    api<{ kind: Kind; items: Proposal[] }>(`${item(workspace, id)}/breakdown`),
  breakDown: (workspace: string, id: string, items: Proposal[]) =>
    api<{ items: WorkItem[] }>(`${item(workspace, id)}/breakdown`, post({ items: items.map(({ title, description }) => ({ title, description })) })),
  breakdownByAgent: (workspace: string, id: string, agent_id: string, note = "") =>
    api<HandedOver>(`${item(workspace, id)}/breakdown/agent`, post({ agent_id, note })),
  triage: (workspace: string) => api<{ items: TriageRow[] }>(`${base(workspace)}/defect-triage`),
  triageByAgent: (workspace: string, agent_id: string, note = "") =>
    api<HandedOver>(`${base(workspace)}/defect-triage/agent`, post({ agent_id, note })),
  standup: (workspace: string, values: StandupQuery) =>
    api<{ markdown: string; counts: StandupCounts }>(`${base(workspace)}/work-items-standup${query({ ...values })}`),
  standupByAgent: (workspace: string, agent_id: string, values: StandupQuery, note = "") =>
    api<HandedOver>(`${base(workspace)}/work-items-standup/agent`, post({
      agent_id, note,
      ...(values.iteration_id ? { iteration_id: values.iteration_id } : {}),
      ...(values.days ? { days: Number(values.days) } : {}),
      ...(values.stale_days ? { stale_days: Number(values.stale_days) } : {}),
    })),
  /** Active group conversations the digest can be posted into. */
  groupConversations: async (workspace: string) =>
    (await api<{ items: GroupConversation[] }>(`${base(workspace)}/conversations?state=active&page_size=100`)).items.filter(c => c.kind === "group"),
  /** Posts a message into a group conversation as the signed-in member. */
  postToConversation: (workspace: string, conversation: string, text: string) =>
    api<{ id: string }>(`${base(workspace)}/conversations/${encodeURIComponent(conversation)}/messages`, post({ prompt: text, client_id: crypto.randomUUID() })),
};
