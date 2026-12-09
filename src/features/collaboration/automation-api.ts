import { api } from "../../shared/api/api";
import type { Kind, Priority, Status } from "./types";

/**
 * Automation rules of work items: when a trigger fires, if the item matches
 * the conditions, the actions run as the member who last saved the rule.
 * The server stays the authority on what is valid.
 */
export const TRIGGERS = ["created", "status_changed", "assignee_changed", "children_done", "blocker_done", "due", "not_needed"] as const;
export type TriggerType = typeof TRIGGERS[number];
export type Trigger =
  | { type: "status_changed"; from?: string; to?: string }
  | { type: "due"; when: "today" | "overdue" }
  | { type: Exclude<TriggerType, "status_changed" | "due"> };

/** Empty fields match anything; lists are comma-separated. */
export interface Conditions {
  kind?: string;
  status?: string;
  priority?: string;
  /** `none`, `user:{id}` or `agent:{id}`. */
  assignee?: string;
  iteration_id?: string;
  milestone_id?: string;
  /** Part of the title, any case. */
  title?: string;
}

export const ACTIONS = ["set_status", "set_assignee", "set_priority", "set_iteration", "note", "create_child", "close_parent", "notify", "hand_to_agent"] as const;
export type ActionType = typeof ACTIONS[number];
export type Action =
  | { type: "set_status"; status: Status }
  | { type: "set_assignee"; assignee: string }
  | { type: "set_priority"; priority: Priority }
  | { type: "set_iteration"; iteration_id: string }
  | { type: "note"; text: string }
  | { type: "create_child"; kind: Kind; title: string; description?: string; assignee?: string }
  | { type: "close_parent"; status: "done" | "closed" }
  | { type: "notify"; channel_id: string; message?: string }
  | { type: "hand_to_agent"; agent_id: string; note?: string };

export interface Rule {
  id: string;
  name: string;
  enabled: boolean;
  /** Written or last changed by an Agent: never runs until a member enables it. */
  proposed?: boolean;
  trigger: Trigger;
  conditions: Conditions;
  actions: Action[];
  /** The sentence it was drafted from. */
  source_text: string;
  /** The member its actions run as: whoever saved it last. */
  runs_as: string;
  runs_as_name: string | null;
  updated_at: number;
}
export type RuleInput = Pick<Rule, "name" | "enabled" | "trigger" | "conditions" | "actions" | "source_text">;

export interface RuleRun {
  id: string;
  rule_id: string;
  rule_name: string;
  work_item_id: string;
  work_item_number: number;
  trigger: TriggerType;
  /** Rule runs that led to this one (0: started by a person or Agent). */
  depth: number;
  result: "succeeded" | "failed" | "skipped";
  error: string;
  detail: { type: ActionType; changed: boolean }[];
  created_at: number;
  runs_as_name: string | null;
}

export interface DraftTerm { field: string; value: string; label: string; text: string }
/** A rule drafted from one sentence, for the member to check and save. */
export interface RuleDraft {
  name: string;
  trigger: Trigger | null;
  conditions: Conditions;
  actions: Action[];
  terms: DraftTerm[];
  /** What the sentence said that was not understood. */
  remainder: string;
}

const base = (workspace: string) => `/workspaces/${encodeURIComponent(workspace)}`;
const one = (workspace: string, id: string) => `${base(workspace)}/work-item-rules/${encodeURIComponent(id)}`;

export const automationApi = {
  list: (workspace: string) => api<{ items: Rule[] }>(`${base(workspace)}/work-item-rules`),
  create: (workspace: string, body: RuleInput) =>
    api<Rule>(`${base(workspace)}/work-item-rules`, { method: "POST", body: JSON.stringify(body) }),
  update: (workspace: string, id: string, body: Partial<RuleInput>) =>
    api<Rule>(one(workspace, id), { method: "PATCH", body: JSON.stringify(body) }),
  remove: (workspace: string, id: string) => api<void>(one(workspace, id), { method: "DELETE" }),
  runs: (workspace: string, ruleId = "") =>
    api<{ items: RuleRun[] }>(`${base(workspace)}/work-item-rule-runs${ruleId ? `?${new URLSearchParams({ rule_id: ruleId })}` : ""}`),
  /** Has an Agent write rules for `request`; they arrive as proposals. */
  draftByAgent: (workspace: string, agent_id: string, request: string) =>
    api<{ item: { id: string } }>(`${base(workspace)}/work-item-rules/agent`, { method: "POST", body: JSON.stringify({ agent_id, request }) }),
  draft: (workspace: string, text: string) =>
    api<RuleDraft>(`${base(workspace)}/work-item-rules-draft?${new URLSearchParams({ text })}`),
  /** Notification channels a rule can send to (empty without access). */
  channels: (workspace: string) =>
    api<{ items: { id: string; name: string }[] }>(`${base(workspace)}/notification-channels?page_size=200`),
};

/** A new action of `type` with its first choices filled in. */
export function blankAction(type: ActionType): Action {
  switch (type) {
    case "set_status": return { type, status: "review" };
    case "set_assignee": return { type, assignee: "" };
    case "set_priority": return { type, priority: "high" };
    case "set_iteration": return { type, iteration_id: "0" };
    case "note": return { type, text: "" };
    case "create_child": return { type, kind: "task", title: "", description: "", assignee: "" };
    case "close_parent": return { type, status: "done" };
    case "notify": return { type, channel_id: "", message: "" };
    case "hand_to_agent": return { type, agent_id: "", note: "" };
  }
}

/** A trigger of `type` with its options. */
export function blankTrigger(type: TriggerType): Trigger {
  if (type === "status_changed") return { type, from: "", to: "" };
  if (type === "due") return { type, when: "overdue" };
  return { type };
}

/** Whether every action has what it needs; the server checks the rest. */
export function actionComplete(action: Action): boolean {
  switch (action.type) {
    case "note": return action.text.trim().length > 0;
    case "create_child": return action.title.trim().length > 0;
    case "notify": return action.channel_id !== "";
    case "hand_to_agent": return action.agent_id !== "";
    default: return true;
  }
}
