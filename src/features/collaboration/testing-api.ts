import { api } from "../../shared/api/api";
import type { Assignee, Priority, Status, WorkItem } from "./types";

const base = (workspace: string) => `/workspaces/${encodeURIComponent(workspace)}`;
const post = (body: unknown): RequestInit => ({ method: "POST", body: JSON.stringify(body) });
const query = (values: Record<string, string | undefined>) => {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(values)) if (value) params.set(key, value);
  const text = params.toString();
  return text ? `?${text}` : "";
};

/** Server limits (collaboration::testing). */
export const LIMITS = { title: 200, module: 64, preconditions: 5000, steps: 50, step: 2000, tags: 10, tag: 32, note: 2000, planName: 200 } as const;
export const RESULTS = ["passed", "failed", "blocked", "skipped"] as const;
export type TestResultKind = typeof RESULTS[number];

export interface TestStep { step: string; expected: string }
export interface TestResult {
  id: string;
  plan_id: string;
  plan_name: string;
  case_id: string;
  result: TestResultKind;
  note: string;
  executor_kind: "user" | "agent";
  executor_id: string;
  executor: Assignee;
  /** "0" until a defect is linked. */
  defect_id: string;
  executed_at: number;
}
export interface TestCase {
  id: string;
  title: string;
  module: string;
  preconditions: string;
  steps: TestStep[];
  priority: Priority;
  requirement_id: string;
  requirement: { id: string; number: number; title: string; status: Status } | null;
  tags: string[];
  /** The newest result (in the plan, when read through a plan). */
  latest: TestResult | null;
  created_at: number;
  updated_at: number;
}
export type TestCaseInput = Partial<Pick<TestCase, "title" | "module" | "preconditions" | "steps" | "priority" | "requirement_id" | "tags">>;
export interface Progress { total: number; passed: number; failed: number; blocked: number; skipped: number; untested: number; executed: number; percent: number; pass_rate: number }
export interface TestPlan {
  id: string;
  name: string;
  iteration_id: string;
  milestone_id: string;
  progress: Progress;
  created_at: number;
  updated_at: number;
  /** Only when read one at a time. */
  cases?: TestCase[];
}
export interface TestPlanInput { name?: string; iteration_id?: string; milestone_id?: string; case_ids?: string[] }

const cases = (workspace: string) => `${base(workspace)}/test-cases`;
const plans = (workspace: string) => `${base(workspace)}/test-plans`;
const one = (path: string, id: string) => `${path}/${encodeURIComponent(id)}`;

export const testingApi = {
  cases: (workspace: string, filters: { module?: string | undefined; requirement_id?: string | undefined; q?: string | undefined; tag?: string | undefined } = {}) =>
    api<{ items: TestCase[]; total: number; modules: { name: string; count: number }[] }>(`${cases(workspace)}${query(filters)}`),
  createCase: (workspace: string, body: TestCaseInput) => api<TestCase>(cases(workspace), post(body)),
  updateCase: (workspace: string, id: string, body: TestCaseInput) => api<TestCase>(one(cases(workspace), id), { method: "PATCH", body: JSON.stringify(body) }),
  removeCase: (workspace: string, id: string) => api<void>(one(cases(workspace), id), { method: "DELETE" }),
  plans: (workspace: string) => api<{ items: TestPlan[] }>(plans(workspace)),
  plan: (workspace: string, id: string) => api<TestPlan>(one(plans(workspace), id)),
  createPlan: (workspace: string, body: TestPlanInput) => api<TestPlan>(plans(workspace), post(body)),
  updatePlan: (workspace: string, id: string, body: TestPlanInput) => api<TestPlan>(one(plans(workspace), id), { method: "PATCH", body: JSON.stringify(body) }),
  removePlan: (workspace: string, id: string) => api<void>(one(plans(workspace), id), { method: "DELETE" }),
  setCases: (workspace: string, id: string, case_ids: string[]) => api<TestPlan>(`${one(plans(workspace), id)}/cases`, { method: "PUT", body: JSON.stringify({ case_ids }) }),
  record: (workspace: string, plan: string, body: { case_id: string; result: TestResultKind; note?: string }) =>
    api<TestResult>(`${one(plans(workspace), plan)}/results`, post(body)),
  linkDefect: (workspace: string, plan: string, result: string, defect_id: string) =>
    api<TestResult>(`${one(plans(workspace), plan)}/results/${encodeURIComponent(result)}`, { method: "PATCH", body: JSON.stringify({ defect_id }) }),
  /** Cases drafted from a requirement's acceptance criteria, not saved. */
  draft: (workspace: string, requirement: string) =>
    api<{ items: Required<TestCaseInput>[] }>(`${base(workspace)}/work-items/${encodeURIComponent(requirement)}/test-case-draft`),
  byAgent: (workspace: string, requirement: string, agent_id: string, note = "") =>
    api<{ item: WorkItem }>(`${base(workspace)}/work-items/${encodeURIComponent(requirement)}/test-cases/agent`, post({ agent_id, note })),
};

/** Counts of cases by their latest result, as the server counts a plan. */
export function progressOf(list: TestCase[]): Progress {
  const p: Progress = { total: list.length, passed: 0, failed: 0, blocked: 0, skipped: 0, untested: 0, executed: 0, percent: 0, pass_rate: 0 };
  for (const c of list) {
    const result = c.latest?.result;
    if (result) p[result] += 1; else p.untested += 1;
  }
  p.executed = p.total - p.untested;
  p.percent = p.total ? Math.floor(p.executed * 100 / p.total) : 0;
  p.pass_rate = p.executed ? Math.floor(p.passed * 100 / p.executed) : 0;
  return p;
}

/** The defect raised from a failed case: what was run, expected and seen, and where it came from. */
export function defectDraft(testCase: TestCase, plan: Pick<TestPlan, "name" | "iteration_id">, actual: string, label: (key: string) => string) {
  const lines = [`**${label("defect.case")}**: ${testCase.title}`, `**${label("defect.plan")}**: ${plan.name}`];
  if (testCase.requirement) lines.push(`**${label("defect.requirement")}**: #${testCase.requirement.number} ${testCase.requirement.title}`);
  if (testCase.preconditions) lines.push("", `**${label("preconditions")}**`, "", testCase.preconditions);
  if (testCase.steps.length) {
    lines.push("", `**${label("steps")}**`, "");
    testCase.steps.forEach((s, i) => lines.push(`${i + 1}. ${s.step}${s.expected ? ` → ${s.expected}` : ""}`));
  }
  const expected = testCase.steps.map(s => s.expected).filter(Boolean);
  if (expected.length) lines.push("", `**${label("defect.expected")}**`, "", ...expected.map(e => `- ${e}`));
  lines.push("", `**${label("defect.actual")}**`, "", actual.trim() || "-");
  return {
    kind: "defect" as const,
    title: testCase.title.slice(0, 200),
    description: lines.join("\n"),
    priority: testCase.priority,
    severity: "major",
    ...(testCase.requirement_id !== "0" && testCase.requirement ? { parent_id: testCase.requirement_id } : {}),
    ...(plan.iteration_id !== "0" ? { iteration_id: plan.iteration_id } : {}),
  };
}
