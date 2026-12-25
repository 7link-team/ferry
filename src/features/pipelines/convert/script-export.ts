import { isTrue } from "./expression";
import { dict, str } from "./types";
import { failScript, shellMode, shellTest, squote, type OutStep, type Variables } from "./export-plan";
import type { Notes } from "./workflow";

/**
 * A step as one piece of a longer shell script. GitLab runs all steps of a job
 * in one shell, so a step that changes directory, variables or options gets a
 * subshell. `body` is undefined when the step cannot run there.
 */
export function shellBlock(step: OutStep, variables: Variables, notes: Notes, env: [string, string][], alone: boolean): string {
  const mode = shellMode(step.shell);
  const fail = (code: "failing" | "shell", reason: string) => { notes.add("error", code, `${step.name}: ${reason}`); return `# ${step.name}\n${failScript(step.name)}`; };
  if (step.kind === "fail") return `# ${step.name.replace(/\n/g, " ")}\n${failScript(`${step.name}: ${step.script}`)}`;
  if (mode === "cmd" || mode === undefined) return fail("shell", step.shell);
  let body = variables.script(step, mode === "python" ? "config" : mode);
  if (body === undefined || (mode === "python" && step.script.includes("${{"))) return fail("failing", "${{ }}");
  body = body.trimEnd();
  if (step.timeout) notes.add("warning", "unsupported", `${step.name}: timeout-minutes`);
  if (mode === "pwsh") {
    if (!alone || !isTrue(step.when) || env.length || step.directory || step.allow) return fail("shell", step.shell);
    notes.add("warning", "shell", `${step.name}: ${step.shell}`);
    return body;
  }
  if (mode === "python") body = `python3 - <<'FERRY_PYTHON'\n${body}\nFERRY_PYTHON`;
  const test = isTrue(step.when) ? "" : shellTest(step.when, variables);
  if (test === undefined) { notes.add("error", "conditionClosed", step.name); return `# ${step.name}\necho ${squote(`Condition not converted, skipped: ${step.name}`)}`; }
  const directory = step.directory ? variables.text(step.directory, "config", name => `\${${name}}`) : "";
  if (directory === undefined) return fail("failing", "working-directory");
  const prefix = [directory && `cd "${directory.replace(/["`\\]/g, "\\$&")}"`, ...env.map(([name, value]) => `export ${name}="${value}"`)].filter(Boolean);
  const scoped = prefix.length > 0 || step.allow || (!alone && /(^|\n)\s*(cd|exit|export|set|source|shopt|trap|\.)\b|(^|\n)\s*\w+=/.test(body));
  if (scoped) body = ["(", ...(step.allow ? ["set -e"] : []), ...prefix, body, ")"].join("\n");
  if (step.allow) body = `set +e\n${body}\nset -e`;
  if (test) body = `if ${test}; then\n${body}\nfi`;
  return alone && !scoped && !test ? body : `# ${step.name.replace(/\n/g, " ")}\n${body}`;
}
/** Step environment as shell assignments. */
export function shellEnv(step: OutStep, variables: Variables, notes: Notes): [string, string][] {
  const all = dict([...Object.entries(variables.implied(step.script, step.env)), ...Object.entries(step.env)]);
  return Object.entries(all).filter(([name, value]) => !variables.identity(name, value)).flatMap(([name, value]): [string, string][] => {
    const text = variables.text(value.replace(/[\\"`]|\$(?!\{\{)/g, "\\$&"), "config", target => `\${${target}}`);
    if (text === undefined) { notes.add("error", "unsupported", `env ${name}`); return []; }
    return [[name, text]];
  });
}
/** Another repository cloned next to the pipeline's own. */
export function cloneScript(step: OutStep, variables: Variables): string | undefined {
  const url = str(step.with.repository), path = str(step.with.path), ref = str(step.with.ref);
  if (!/^(https?:\/\/|ssh:\/\/|git@)/.test(url)) return;
  return variables.text(`git clone ${ref ? `--branch ${squote(ref)} ` : ""}${squote(url)} ${squote(path)}`, "sh", name => `\${${name}}`);
}
