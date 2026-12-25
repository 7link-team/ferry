import type { SourceFormat } from "./types";

/**
 * Predefined variables with the same meaning. Sources are listed in
 * docs/superpowers/specs/2026-12-25-pipeline-conversion-design.md. The first
 * name for a path is the one exports write.
 */
const jenkins: [string, string][] = [
  ["BUILD_NUMBER", "github.run_number"], ["BUILD_ID", "github.run_number"], ["JOB_NAME", "github.workflow"], ["WORKSPACE", "github.workspace"],
  ["GIT_COMMIT", "github.sha"], ["BRANCH_NAME", "github.ref_name"], ["GIT_BRANCH", "github.ref_name"], ["NODE_NAME", "runner.name"],
];
const gitlab: [string, string][] = [
  ["CI_COMMIT_SHA", "github.sha"], ["CI_COMMIT_REF_NAME", "github.ref_name"], ["CI_COMMIT_BRANCH", "github.ref_name"], ["CI_PIPELINE_IID", "github.run_number"],
  ["CI_PIPELINE_ID", "github.run_id"], ["CI_PROJECT_DIR", "github.workspace"], ["CI_PROJECT_PATH", "github.repository"], ["CI_JOB_NAME", "github.job"],
  ["GITLAB_USER_LOGIN", "github.actor"], ["CI_SERVER_URL", "github.server_url"], ["CI_API_V4_URL", "github.api_url"], ["CI_PIPELINE_SOURCE", "github.event_name"],
];
const yunxiao: [string, string][] = [
  ["BUILD_NUMBER", "github.run_number"], ["PIPELINE_NAME", "github.workflow"], ["CI_COMMIT_SHA", "github.sha"], ["CI_COMMIT_REF_NAME", "github.ref_name"],
  ["BUILD_EXECUTOR", "github.actor"], ["PROJECT_DIR", "github.workspace"],
];
export type Platform = "jenkins" | "gitlab" | "yunxiao";
export const predefined: Record<Platform, ReadonlyMap<string, string>> = { jenkins: new Map(jenkins), gitlab: new Map(gitlab), yunxiao: new Map(yunxiao) };
export const platformOf = (format: SourceFormat): Platform | undefined => format === "gitlab" || format === "yunxiao" ? format : format === "actions" ? undefined : "jenkins";
const reverse = Object.fromEntries(Object.entries({ jenkins, gitlab, yunxiao }).map(([platform, rows]) => {
  const map = new Map<string, string>();
  for (const [name, path] of rows) if (!map.has(path)) map.set(path, name);
  return [platform, map];
})) as Record<Platform, Map<string, string>>;
export const variableFor = (platform: Platform, path: string): string | undefined => reverse[platform].get(path);

/** Set by the platform, without an equivalent in Ferry. */
const unmapped: Record<Platform, RegExp> = {
  jenkins: /^(BUILD_(URL|TAG|DISPLAY_NAME)|JOB_(URL|BASE_NAME)|JENKINS_(URL|HOME)|EXECUTOR_NUMBER|STAGE_NAME|CHANGE_[A-Z_]+|TAG_NAME|GIT_(URL|PREVIOUS_COMMIT|LOCAL_BRANCH))$/,
  gitlab: /^(CI|GITLAB)_[A-Z0-9_]+$/,
  yunxiao: /^(CI_[A-Z0-9_]+|PIPELINE_ID|DATETIME|TIMESTAMP|BUILD_(REMARK|MESSAGE))$/,
};
export const isUnmapped = (platform: Platform, name: string) => !predefined[platform].has(name) && unmapped[platform].test(name);

/** Variables GitHub sets in every step, for scripts leaving Ferry. */
export const githubEnvironment = new Map([
  ["GITHUB_SHA", "github.sha"], ["GITHUB_REF_NAME", "github.ref_name"], ["GITHUB_RUN_NUMBER", "github.run_number"], ["GITHUB_RUN_ID", "github.run_id"],
  ["GITHUB_WORKSPACE", "github.workspace"], ["GITHUB_REPOSITORY", "github.repository"], ["GITHUB_JOB", "github.job"], ["GITHUB_WORKFLOW", "github.workflow"],
  ["GITHUB_ACTOR", "github.actor"], ["GITHUB_EVENT_NAME", "github.event_name"],
]);

/** Names a script reads as `$X`, `${X}`, `%X%` or `$env:X`. */
export function usedVariables(script: string): Set<string> {
  const names = new Set<string>();
  for (const match of script.matchAll(/\$(?:env:)?\{?([A-Za-z_]\w*)|%([A-Za-z_]\w*)%/g)) names.add(match[1] ?? match[2]!);
  return names;
}
