import { stringify } from "yaml";
import { isFalse, isTrue, type Expr } from "./expression";
import { failScript, foldApprovals, levels, pathsOf, plan, stricter, supported, uploads, Variables, downloaded, type OutJob, type OutStep } from "./export-plan";
import { cloneScript, shellBlock, shellEnv } from "./script-export";
import { dict, str, type ConvertResult, type Dict } from "./types";
import { Notes } from "./workflow";

/** Conditions of a job: strings hold variables, functions take strings. */
export function yunxiaoCondition(e: Expr, variables: Variables): string | undefined {
  let failed = false;
  const value = (part: Expr): string => {
    if (part.k === "lit") return `"${str(part.v).replace(/["\\]/g, "")}"`;
    const name = part.k === "ref" ? variables.name(part.path) : undefined;
    if (!name) failed = true;
    return `"\${${name}}"`;
  };
  const print = (part: Expr): string => {
    switch (part.k) {
      case "lit": return part.v ? '"a" == "a"' : '"a" == "b"';
      case "ref": return `(${value(part)} != "" && ${value(part)} != "false")`;
      case "not": return `!(${print(part.e)})`;
      case "call": if (!["startsWith", "endsWith", "contains"].includes(part.name)) failed = true; return `${part.name}(${part.args.map(value).join(", ")})`;
      case "bin": {
        if (part.op === "==" || part.op === "!=") return `${value(part.l)} ${part.op} ${value(part.r)}`;
        const side = (inner: Expr) => inner.k === "bin" && ["&&", "||"].includes(inner.op) && inner.op !== part.op ? `(${print(inner)})` : print(inner);
        return `${side(part.l)} ${part.op} ${side(part.r)}`;
      }
      default: failed = true; return "";
    }
  };
  const text = print(e);
  return failed ? undefined : text;
}
const sourceType = (url: string) => ([[/codeup\.aliyun\.com/, "codeup"], [/github\.com/, "github"], [/gitlab\.com/, "gitlab"], [/gitee\.com/, "gitee"]] as const).find(([test]) => test.test(url))?.[1] ?? "git";
/** Ids: a letter first, then letters, digits and `_`, at most 30 characters. */
function ids() {
  const used = new Set<string>();
  return (label: string, fallback: string) => {
    let base = label.replace(/[^A-Za-z0-9_]+/g, "_").replace(/^_+|_+$/g, "").slice(0, 26) || fallback;
    if (!/^[A-Za-z]/.test(base)) base = `${fallback}_${base}`.slice(0, 26);
    let id = base, index = 2; while (used.has(id)) id = `${base}_${index++}`;
    used.add(id); return id;
  };
}

export function exportYunxiao(source: string): ConvertResult {
  const notes = new Notes(), variables = new Variables("yunxiao", notes), model = plan(source, notes, true), jobs = foldApprovals(model.jobs, notes), rows = levels(jobs), sent = uploads(jobs);
  const config = (text: string, where: string) => { const value = variables.text(text, "config", name => `\${${name}}`); if (value === undefined) notes.add("error", "unsupported", where); return value ?? ""; };
  const result: Dict = { name: model.name || "pipeline" };
  const checkouts = jobs.flatMap(job => job.steps).filter(step => step.kind === "checkout" && !step.with.path), sourceIds = new Map<string, string>(), sources: Dict = {}, sourceId = ids();
  for (const step of checkouts) {
    const url = str(step.with.repository), key = JSON.stringify([url, step.with.ref]);
    if (sourceIds.has(key)) continue;
    const id = sourceId(url ? url.replace(/\.git$/, "").split("/").pop()! : "repo", "repo"); sourceIds.set(key, id);
    if (!url) notes.add("error", "fillIn", `sources.${id}.endpoint`);
    if (!url || sourceType(url) !== "git") notes.add("error", "fillIn", `sources.${id}.certificate.serviceConnection`);
    sources[id] = {
      type: sourceType(url), name: id, endpoint: url ? config(url, "endpoint") : "<repository url>", ...(step.with.ref ? { branch: config(str(step.with.ref), "branch") } : {}),
      ...(Number(step.with["fetch-depth"]) > 0 ? { cloneDepth: Number(step.with["fetch-depth"]) } : {}), ...(step.with.submodules ? { submodule: true } : {}),
      ...(model.events.includes("push") ? { triggerEvents: "push" } : {}), certificate: { type: "serviceConnection", serviceConnection: "<service connection id>" },
    };
  }
  if (sourceIds.size) result.sources = sources;
  if (model.crons.length) notes.add("warning", "fillIn", `schedule ${model.crons.join(", ")}`);
  if (model.events.includes("pull_request")) notes.add("warning", "triggerFerry", "pull_request");
  if (model.concurrency) notes.add("warning", "unsupported", "concurrency");
  const globals: Dict[] = [
    ...model.inputs.map(input => { notes.add("info", "variableDefine", input.name); return { key: input.name, type: "String", value: input.value }; }),
    ...Object.entries(model.env).filter(([name, value]) => !variables.identity(name, value)).map(([name, value]) => ({ key: name, type: "String", value: config(value, `env ${name}`) })),
  ];
  if (globals.length) result.variables = globals;
  const caches = [...new Set(jobs.flatMap(job => job.steps.filter(step => step.kind === "cache").flatMap(pathsOf)))];
  if (caches.length) { result.cache = { cacheDirs: caches, cacheMode: "remote" }; notes.add("info", "renamed", "actions/cache key"); }
  if (stricter(rows)) notes.add("warning", "orderStricter", rows.flat().filter(job => job.level > 0).map(job => job.name).join(", "));
  const stages: Dict = {}, stageId = ids(), jobId = ids();
  rows.forEach((row, index) => {
    const title = row.length === 1 ? row[0]!.name : `Stage ${index + 1}`;
    stages[stageId(row.length === 1 ? row[0]!.id.replace("\u0000", "_") : `stage_${index + 1}`, "stage")] = { name: title.slice(0, 30), jobs: dict(row.map(job => [jobId(job.id.replace("\u0000", "_"), "job"), one(job)] as const)) };
  });
  result.stages = stages;

  function one(job: OutJob): Dict {
    const out: Dict = { name: job.name.slice(0, 30) };
    if (job.labels.length) { out.runsOn = { group: "<runner group id>", labels: job.labels.map(label => config(label, "runs-on")).join(",") }; notes.add("error", "fillIn", `${job.name}: runsOn.group`); if (job.image) notes.add("error", "unsupported", `${job.name}: container ${job.image}`); }
    else { out.runsOn = job.image ? { group: "public/cn-beijing", container: config(job.image, "container") } : "public/cn-beijing"; notes.add("warning", "fillIn", `${job.name}: runsOn public/cn-beijing`); }
    if (job.options) notes.add("error", "unsupported", `${job.name}: container options`);
    if (Object.keys(job.services).length) notes.add("error", "unsupported", `${job.name}: services ${Object.keys(job.services).join(", ")}`);
    if (job.environment) notes.add("info", "ignored", `${job.name}: environment ${job.environment.name}`);
    if (job.concurrency) notes.add("warning", "unsupported", `${job.name}: concurrency`);
    if (job.timeout) out.timeoutMinutes = Math.min(1440, job.timeout);
    if (job.allow) out.continueOnFail = true;
    if (job.manual) out.driven = "manual";
    const status = job.status === "always" ? "always()" : job.status === "failure" ? "failed()" : "";
    const known = isTrue(job.when) || supported(job.when, variables), condition = isTrue(job.when) ? "" : known ? yunxiaoCondition(job.when, variables) : undefined;
    if (condition === undefined || isFalse(job.when) || job.status === "cancelled") { if (!isFalse(job.when)) notes.add("error", "conditionClosed", job.name); out.condition = '"a" == "b"'; }
    else if (status || condition) out.condition = status && condition ? `${status} && (${condition})` : status || condition;
    const own = job.steps.filter(step => step.kind === "checkout" && !step.with.path);
    const chosen = own.map(step => sourceIds.get(JSON.stringify([str(step.with.repository), step.with.ref]))!);
    if (chosen.length !== sourceIds.size) out.sourceOption = chosen;
    const steps: Dict = {}, stepId = ids(), shared = variables, extra = dict(Object.entries(job.env));
    for (const step of job.steps) {
      if (step.kind === "cache" || own.includes(step)) continue;
      const item = build(step, shared, extra);
      if (item) steps[stepId(step.name, "step")] = item;
    }
    if (!Object.keys(steps).length) steps.noop = { step: "Command", name: "noop", with: { run: "true" } };
    out.steps = steps;
    return out;

    function build(step: OutStep, names: Variables, inherited: Record<string, string>): Dict | undefined {
      const command = (run: string, rest: Dict = {}) => ({ step: "Command", name: step.name.slice(0, 30), with: { run, ...rest } });
      if (step.status === "failure" || step.status === "cancelled") { notes.add("error", "unsupported", `${job.name}: ${step.name} (${step.status}())`); return; }
      if (step.status === "always") notes.add("warning", "postApprox", `${job.name}: ${step.name}`);
      if (step.kind === "checkout") { const text = cloneScript(step, names); if (!text) notes.add("error", "failing", step.name); return command(text ?? failScript(step.name)); }
      if (step.kind === "upload") {
        if (!isTrue(step.when)) notes.add("warning", "unsupported", `${step.name}: if`);
        const paths = pathsOf(step);
        if (paths.some(path => path.startsWith("!"))) notes.add("warning", "unsupported", `${step.name}: exclude`);
        return { step: "ArtifactUpload", name: step.name.slice(0, 30), with: { uploadType: "flowPublic", artifact: str(step.with.name) || "artifact", filePath: paths.filter(path => !path.startsWith("!")).map(path => config(path, "artifacts")) } };
      }
      if (step.kind === "download") {
        const found = downloaded(step, sent);
        if (found.length && found.every(name => sent.get(name)!.job === job.id)) return;
        notes.add("error", "artifactPath", `${job.name}: ${str(step.with.name) || str(step.with.pattern)}`);
        return command(failScript(`${step.name} ${str(step.with.name)}`));
      }
      const merged = { ...step, env: dict([...Object.entries(inherited), ...Object.entries(step.env)]) };
      const direct = isTrue(step.when) && !step.allow, env = shellEnv(merged, names, notes);
      // Plain values become variables of the step; anything the wrapper must see goes into the script.
      const shell = step.shell === "pwsh" || step.shell === "powershell" || (job.labels.length && /^(bash|sh)$/.test(step.shell)) ? { givenExecShell: step.shell } : {};
      const text = shellBlock({ ...merged, directory: direct ? "" : step.directory }, names, notes, direct ? [] : env, true);
      return {
        ...command(text, { ...(direct && env.length ? { variables: env.map(([key]) => ({ key, value: config(merged.env[key] ?? variables.implied(step.script, {})[key]!, `env ${key}`) })) } : {}), ...shell }),
        ...(direct && step.directory ? { workspace: config(step.directory, "working-directory") } : {}),
      };
    }
  }
  return { text: stringify(result, { lineWidth: 0, aliasDuplicateObjects: false }), notes: notes.sorted() };
}
