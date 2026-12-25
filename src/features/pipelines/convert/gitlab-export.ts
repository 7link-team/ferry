import { stringify } from "yaml";
import { isFalse, isTrue, lit, pushNot, regexEscape, type Expr } from "./expression";
import { downloaded, foldApprovals, isJunit, levels, pathsOf, plan, supported, uploads, Variables, type OutJob } from "./export-plan";
import { cloneScript, shellBlock, shellEnv } from "./script-export";
import { dict, str, type ConvertResult, type Dict } from "./types";
import { Notes } from "./workflow";

const SOURCES: Record<string, string> = { workflow_dispatch: "web", push: "push", schedule: "schedule", pull_request: "merge_request_event" };

/** `rules:if` has no negation, so it is pushed down to the comparisons. */
export function gitlabCondition(e: Expr, variables: Variables): string | undefined {
  let failed = false;
  const operand = (part: Expr): string => {
    if (part.k === "lit") return part.v === "" || part.v === null ? "null" : `"${str(part.v).replace(/"/g, "")}"`;
    const name = part.k === "ref" ? variables.name(part.path) : undefined;
    if (!name) failed = true;
    return `$${name}`;
  };
  const print = (part: Expr, off: boolean): string => {
    switch (part.k) {
      case "lit": return part.v ? off ? '"a" == "b"' : '"a" == "a"' : off ? '"a" == "a"' : '"a" == "b"';
      case "not": return print(part.e, !off);
      case "ref": { const name = operand(part); return off ? `(${name} == null || ${name} == "" || ${name} == "false")` : `(${name} && ${name} != "false")`; }
      case "call": {
        const [subject, text] = part.args;
        if (text?.k !== "lit" || !["startsWith", "endsWith", "contains"].includes(part.name)) { failed = true; return ""; }
        const body = regexEscape(str(text.v));
        return `${operand(subject!)} ${off ? "!~" : "=~"} /${part.name === "startsWith" ? "^" : ""}${body}${part.name === "endsWith" ? "$" : ""}/`;
      }
      case "bin": {
        if (part.op === "&&" || part.op === "||") {
          const side = (inner: Expr) => { const text = print(inner, false); return inner.k === "bin" && ["&&", "||"].includes(inner.op) && inner.op !== part.op ? `(${text})` : text; };
          return `${side(part.l)} ${part.op} ${side(part.r)}`;
        }
        const same = (part.op === "==") !== off;
        if (part.l.k === "ref" && part.l.path === "github.ref_type" && part.r.k === "lit") return (part.r.v === "tag") === same ? "$CI_COMMIT_TAG" : "$CI_COMMIT_TAG == null";
        if (part.l.k === "ref" && part.l.path === "github.event_name" && part.r.k === "lit") { const event = SOURCES[str(part.r.v)]; if (!event) failed = true; return `$CI_PIPELINE_SOURCE ${same ? "==" : "!="} "${event}"`; }
        return `${operand(part.l)} ${same ? "==" : "!="} ${part.r.k === "lit" && typeof part.r.v === "boolean" ? `"${part.r.v}"` : operand(part.r)}`;
      }
      default: failed = true; return "";
    }
  };
  const text = print(pushNot(e), false).replace(/^\((.*)\)$/s, (all, inner: string) => /[()]/.test(inner) ? all : inner);
  return failed ? undefined : text;
}

export function exportGitlab(source: string): ConvertResult {
  const notes = new Notes(), variables = new Variables("gitlab", notes), model = plan(source, notes, false), jobs = foldApprovals(model.jobs, notes), rows = levels(jobs), sent = uploads(jobs);
  const config = (text: string, where: string) => { const value = variables.text(text.replace(/\$(?!\{\{)/g, "$$$$"), "config", (_, path) => `$${variables.name(path)}`); if (value === undefined) notes.add("error", "unsupported", where); return value ?? ""; };
  const env = (values: Record<string, string>, where: string) => dict(Object.entries(values).filter(([name, value]) => !variables.identity(name, value)).map(([name, value]) => [name, config(value, `${where}${name}`)] as const));
  const names = new Map<string, string>(), reserved = new Set(["stages", "variables", "default", "workflow", "include", "image", "services", "before_script", "after_script", "cache", "spec", "pages", "true", "false", "nil"]);
  for (const job of jobs) { let name = reserved.has(job.name) || job.name.startsWith(".") ? `job ${job.name}` : job.name, index = 2; while ([...names.values()].includes(name)) name = `${job.name} ${index++}`; names.set(job.id, name); }
  const stages = rows.map((row, index) => row.length === 1 ? names.get(row[0]!.id)! : `stage-${index + 1}`);
  const result: Dict = {};
  const workflow: Dict = {};
  if (model.name) workflow.name = model.name;
  if (!model.events.includes("push")) workflow.rules = model.events.filter(event => Object.hasOwn(SOURCES, event)).map(event => ({ if: `$CI_PIPELINE_SOURCE == "${SOURCES[event]}"` }));
  if (Object.keys(workflow).length) result.workflow = workflow;
  if (model.crons.length) notes.add("warning", "fillIn", `schedule ${model.crons.join(", ")}`);
  if (model.concurrency) notes.add("warning", "unsupported", "concurrency");
  result.stages = stages;
  const globals: Dict = dict(model.inputs.map(input => [input.name, { value: input.value, ...(input.description ? { description: input.description } : { description: input.name }), ...(input.type === "choice" ? { options: input.options } : input.type === "boolean" ? { options: ["true", "false"] } : {}) }] as const));
  Object.assign(globals, env(model.env, "env "));
  if (Object.keys(globals).length) result.variables = globals;

  for (const [index, row] of rows.entries()) for (const job of row) result[names.get(job.id)!] = one(job, index);
  function one(job: OutJob, level: number): Dict {
    const out: Dict = { stage: stages[level] };
    if (job.image) { const image = config(job.image, `${job.name}: image`); out.image = image; if (job.options) notes.add("error", "unsupported", `${job.name}: container options`); }
    const services = Object.entries(job.services).map(([alias, service]) => {
      for (const key of Object.keys(service)) if (!["image", "env", "ports"].includes(key)) notes.add("warning", "unsupported", `${job.name}: services ${alias} ${key}`);
      const own = env(dict(Object.entries((service.env ?? {}) as Dict).map(([key, value]) => [key, str(value)] as const)), `services ${alias} `);
      return { name: config(str(service.image), `services ${alias}`), alias, ...(Object.keys(own).length ? { variables: own } : {}) };
    });
    if (services.length) out.services = services;
    if (job.labels.length) { out.tags = job.labels.map(label => config(label, `${job.name}: runs-on`)); notes.add("info", "labels", job.labels.join(", ")); }
    const previous = level ? rows[level - 1]! : [], ordered = previous.length === job.needs.length && previous.every(item => job.needs.includes(item.id));
    const main = job.steps.filter(step => !step.status && step.kind !== "checkout"), after = job.steps.filter(step => step.status);
    const wanted = new Set(job.steps.filter(step => step.kind === "download").flatMap(step => {
      const found = downloaded(step, sent);
      if (!found.length) notes.add("error", "unsupported", `${step.name}: ${str(step.with.name)}`);
      for (const name of found) if (sent.get(name)!.job !== job.id && (str(step.with.path) || ".") !== sent.get(name)!.root) notes.add("error", "artifactPath", `${name}: ${str(step.with.path) || "."} ≠ ${sent.get(name)!.root}`);
      return found.map(name => sent.get(name)!.job);
    }).filter(id => id !== job.id));
    if (!ordered) out.needs = [...new Set([...job.needs, ...wanted])].map(id => wanted.has(id) || !jobs.find(item => item.id === id)!.steps.some(step => step.kind === "upload") ? names.get(id) : { job: names.get(id), artifacts: false });
    else {
      const earlier = jobs.filter(item => item.level < job.level && item.steps.some(step => step.kind === "upload")).map(item => item.id);
      if (earlier.some(id => !wanted.has(id))) out.dependencies = [...wanted].map(id => names.get(id));
    }

    let when = job.when;
    if (!isTrue(when) && !supported(when, variables)) { notes.add("error", "conditionClosed", job.name); when = lit(false); }
    const start = job.manual ? "manual" : job.status === "always" ? "always" : job.status === "failure" ? "on_failure" : undefined;
    if (job.status === "cancelled") notes.add("error", "unsupported", `${job.name}: cancelled()`);
    if (isFalse(when) || job.status === "cancelled") out.rules = [{ when: "never" }];
    else if (!isTrue(when)) { const text = gitlabCondition(when, variables); if (text === undefined) notes.add("error", "conditionClosed", job.name); out.rules = text === undefined ? [{ when: "never" }] : [{ if: text, ...(start ? { when: start } : {}) }]; }
    else if (start) { out.when = start; if (start === "manual") out.allow_failure = false; }
    if (job.allow) out.allow_failure = true;
    if (job.timeout) out.timeout = `${job.timeout} minutes`;
    if (job.concurrency) out.resource_group = config(job.concurrency, `${job.name}: concurrency`);
    if (job.environment) out.environment = job.environment.url ? { name: config(job.environment.name, "environment"), url: config(job.environment.url, "environment") } : config(job.environment.name, "environment");
    if (job.matrix) {
      const count = job.matrix.axes.CI_NODE_INDEX;
      if (count && Object.keys(job.matrix.axes).length === 1) out.parallel = count.length;
      else out.parallel = { matrix: job.matrix.simple ? [job.matrix.axes] : job.matrix.legs };
    }

    const values = env(job.env, `${job.name}: `), checkout = job.steps.find(step => step.kind === "checkout" && !step.with.path);
    for (const name of ["CI_NODE_INDEX", "CI_NODE_TOTAL"]) if (job.matrix?.axes.CI_NODE_INDEX) delete values[name];
    if (!checkout) values.GIT_STRATEGY = "none";
    else {
      if (checkout.with["fetch-depth"] !== undefined) values.GIT_DEPTH = str(checkout.with["fetch-depth"]);
      if (checkout.with.submodules) values.GIT_SUBMODULE_STRATEGY = checkout.with.submodules === "recursive" ? "recursive" : "normal";
      const other = [checkout.with.repository, checkout.with.ref].filter(Boolean).map(str).join(" @ ");
      if (other) notes.add("warning", "checkoutBind", other);
    }
    // A single command keeps its environment on the job, where GitLab shows it.
    const commands = main.filter(step => step.kind === "run" || step.kind === "fail"), first = commands[0], alone = commands.length === 1 && !job.steps.some(step => step.kind === "checkout" && step.with.path);
    if (alone && first && isTrue(first.when) && !first.directory && !first.allow) { Object.assign(values, env(dict([...Object.entries(variables.implied(first.script, first.env)), ...Object.entries(first.env)]), `${job.name}: `)); first.env = {}; first.script = first.script.trimEnd(); }
    const moved = first && alone ? new Set(Object.keys(values)) : new Set<string>();
    if (Object.keys(values).length) out.variables = values;

    const block = (step: OutJob["steps"][number], single: boolean) => {
      if (step.kind === "checkout") { const text = cloneScript(step, variables); if (text) return `# ${step.name}\n${text}`; notes.add("error", "failing", step.name); return shellBlock({ ...step, kind: "fail" }, variables, notes, [], false); }
      return shellBlock(step, variables, notes, shellEnv(step, variables, notes).filter(([name]) => !single || !moved.has(name)), single);
    };
    const script = job.steps.filter(step => (step.kind === "checkout" && step.with.path) || (!step.status && (step.kind === "run" || step.kind === "fail"))).map(step => block(step, alone));
    out.script = script.length ? script : ["true"];
    const trailing = after.filter(step => step.kind === "run" || step.kind === "fail");
    if (trailing.length) {
      if (trailing.some(step => !step.allow)) notes.add("warning", "postApprox", job.name);
      const plain = trailing.length === 1 && trailing[0]!.status === "always";
      out.after_script = trailing.map(step => {
        const text = block({ ...step, allow: false }, plain);
        return step.status === "always" ? text : `if [ "$CI_JOB_STATUS" = ${step.status === "failure" ? "failed" : "canceled"} ]; then\n${text}\nfi`;
      });
    }
    const caches = job.steps.filter(step => step.kind === "cache").map(step => {
      const key = str(step.with.key), files = /^(?:(.*)-)?\$\{\{\s*hashFiles\(([^)]*)\)\s*\}\}$/.exec(key);
      const inner = files ? [...files[2]!.matchAll(/'((?:[^']|'')*)'/g)].map(match => match[1]!.replaceAll("''", "'")) : [];
      if (step.with["restore-keys"]) notes.add("warning", "unsupported", `${job.name}: restore-keys`);
      return { key: inner.length && inner.length <= 2 ? { files: inner, ...(files![1] ? { prefix: config(files![1], "cache") } : {}) } : config(key, `${job.name}: cache key`) || "default", paths: pathsOf(step), ...(step.shell === "restore" ? { policy: "pull" } : {}) };
    });
    if (caches.length) out.cache = caches.length === 1 ? caches[0] : caches;
    const files = job.steps.filter(step => step.kind === "upload");
    if (files.length) {
      const reports = files.filter(step => isJunit(str(step.with.name))), rest = files.filter(step => !reports.includes(step)), paths = rest.flatMap(pathsOf);
      if (rest.length > 1) notes.add("warning", "renamed", rest.map(step => str(step.with.name)).join(" + "));
      if (files.some(step => !isTrue(step.when))) notes.add("warning", "unsupported", `${job.name}: artifacts if`);
      const status = new Set(rest.map(step => step.status)), days = Math.max(0, ...rest.map(step => Number(step.with["retention-days"]) || 0)), excluded = paths.filter(path => path.startsWith("!")).map(path => path.slice(1));
      out.artifacts = {
        ...(paths.length ? { paths: paths.filter(path => !path.startsWith("!")).map(path => config(path, "artifacts")) } : {}), ...(excluded.length ? { exclude: excluded } : {}),
        ...(status.has("always") ? { when: "always" } : status.size === 1 && status.has("failure") ? { when: "on_failure" } : {}), ...(days ? { expire_in: `${days} days` } : {}),
        ...(reports.length ? { reports: { junit: reports.flatMap(pathsOf) } } : {}),
      };
    }
    return out;
  }
  return { text: stringify(result, { lineWidth: 0, aliasDuplicateObjects: false }), notes: notes.sorted() };
}
