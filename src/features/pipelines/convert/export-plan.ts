import { parseActions, type ActionJob } from "../actions-workflow";
import { parseActionsExpr, parseCondition, statusCall, withoutStatus, lit, walk, type Expr } from "./expression";
import { dict, isDict, list, MAX_MATRIX, own, str, type Dict } from "./types";
import { githubEnvironment, usedVariables, variableFor, type Platform } from "./variables";
import { artifactRoot, redact, type Notes } from "./workflow";

/** What every exporter prints: jobs and steps with conditions parsed and platform-independent parts sorted out. */
export interface OutStep {
  kind: "run" | "checkout" | "upload" | "download" | "cache" | "fail"; name: string; status?: string; when: Expr;
  script: string; shell: string; env: Record<string, string>; directory: string; allow: boolean; timeout?: number; with: Dict;
}
export interface OutJob {
  id: string; name: string; needs: string[]; approval: boolean; manual?: string; labels: string[]; image: string; options: string; services: Record<string, Dict>;
  env: Record<string, string>; when: Expr; status?: string; timeout?: number; allow: boolean; matrix?: { axes: Record<string, string[]>; legs: Record<string, string>[]; simple: boolean };
  concurrency: string; environment: { name: string; url: string } | undefined; steps: OutStep[]; level: number;
}
export interface Input { name: string; type: string; value: string; options: string[]; description: string }
export interface Plan { name: string; env: Record<string, string>; inputs: Input[]; crons: string[]; events: string[]; concurrency?: { cancel: boolean }; jobs: OutJob[] }

const scalars = (value: unknown): Record<string, string> => dict(Object.entries(isDict(value) ? value : {}).map(([key, item]) => [key, str(item)] as const));
export const inputName = (name: string) => name.replace(/[^\w]/g, "_").replace(/^(\d)/, "_$1");

function matrixOf(raw: unknown, notes: Notes, name: string): OutJob["matrix"] {
  if (!isDict(raw)) { if (raw !== undefined) notes.add("error", "unsupported", `${name}: matrix`); return; }
  const axes = dict(Object.entries(raw).filter(([key, value]) => key !== "include" && key !== "exclude" && Array.isArray(value)).map(([key, value]) => [key, list(value).map(str)] as const));
  const rows = (key: string) => list(raw[key]).filter(isDict).map(scalars);
  let legs: Record<string, string>[] = Object.keys(axes).length ? [dict<string>()] : [];
  for (const [axis, values] of Object.entries(axes)) { if (legs.length * values.length > MAX_MATRIX) { notes.add("error", "unsupported", `${name}: matrix > ${MAX_MATRIX}`); return; } legs = legs.flatMap(leg => values.map(value => dict([...Object.entries(leg), [axis, value] as const]))); }
  legs = legs.filter(leg => !rows("exclude").some(row => Object.entries(row).every(([key, value]) => own(leg, key) === value)));
  for (const row of rows("include").slice(0, MAX_MATRIX)) {
    const matching = legs.filter(leg => Object.entries(row).every(([key, value]) => !Object.hasOwn(axes, key) || own(leg, key) === value));
    if (matching.length && Object.keys(axes).length) matching.forEach(leg => Object.assign(leg, row)); else legs.push(row);
  }
  return { axes, legs, simple: !rows("include").length && !rows("exclude").length };
}

function step(raw: Dict, index: number, notes: Notes, defaults: Dict): OutStep | undefined {
  const uses = str(raw.uses), name = str(raw.name) || (uses ? uses.split("@")[0]! : str(raw.run).trim().split("\n")[0]!.slice(0, 60)) || `Step ${index + 1}`;
  const condition = raw.if === undefined ? lit(true) : parseCondition(raw.if), status = statusCall(condition);
  const base: OutStep = {
    kind: "run", name, when: withoutStatus(condition), script: str(raw.run), shell: str(raw.shell ?? defaults.shell), env: scalars(raw.env), directory: str(raw["working-directory"] ?? defaults["working-directory"]),
    allow: raw["continue-on-error"] === true, with: isDict(raw.with) ? raw.with : {}, ...(status && status !== "success" ? { status } : {}), ...(typeof raw["timeout-minutes"] === "number" ? { timeout: raw["timeout-minutes"] } : {}),
  };
  for (const key of ["continue-on-error", "timeout-minutes"]) if (typeof raw[key] === "string") notes.add("error", "unsupported", `${name}: ${key} ${raw[key]}`);
  if (!uses) return base;
  const action = uses.split("@")[0]!;
  const kind = ({ "actions/checkout": "checkout", "actions/upload-artifact": "upload", "actions/download-artifact": "download", "actions/cache": "cache", "actions/cache/restore": "cache" } as const)[action as "actions/cache"] as OutStep["kind"] | undefined;
  if (kind === "checkout") for (const key of Object.keys(base.with)) if (!["repository", "ref", "path", "fetch-depth", "submodules"].includes(key)) notes.add("warning", "unsupported", `${name}: ${key}`);
  if (kind) return { ...base, kind, ...(action === "actions/cache/restore" ? { shell: "restore" } : { shell: "" }) };
  if (action === "ferry/notify") { notes.add("warning", "notification", name); return; }
  if (/^actions\/setup-|\/setup-[\w-]+$/.test(action)) { notes.add("warning", "tool", `${uses} ${Object.entries(base.with).map(([key, value]) => `${key}=${str(value)}`).join(" ")}`); return; }
  notes.add("error", "failing", `${name}: ${uses}`);
  return { ...base, kind: "fail", script: uses };
}

export function plan(source: string, notes: Notes, expand: boolean | "irregular"): Plan {
  const parsed = parseActions(source), raw = parsed.document.toJS({ maxAliasCount: 50 }) as Dict, on = raw.on;
  const events = typeof on === "string" ? [on] : Array.isArray(on) ? on.map(str) : isDict(on) ? Object.keys(on) : [];
  for (const event of events) if (!["workflow_dispatch", "push", "schedule", "pull_request"].includes(event)) notes.add("warning", "unsupported", `on ${event}`);
  for (const key of Object.keys(raw)) if (!["name", "run-name", "on", "env", "jobs", "defaults", "concurrency", "permissions"].includes(key)) notes.add("warning", "unsupported", key);
  const dispatch = isDict(on) && isDict(on.workflow_dispatch) && isDict(on.workflow_dispatch.inputs) ? on.workflow_dispatch.inputs : {};
  const inputs = Object.entries(dispatch).map(([name, item]) => {
    const row = isDict(item) ? item : {}, clean = inputName(name);
    if (clean !== name) notes.add("info", "renamed", `${name} → ${clean}`);
    return { name: clean, type: str(row.type) || "string", value: str(row.default), options: list(row.options).map(str), description: str(row.description) };
  });
  const defaults = (value: Dict): Dict => isDict(value.defaults) && isDict(value.defaults.run) ? value.defaults.run : {};
  const jobs = parsed.jobs.flatMap(job => legs(job, notes, expand)).map(({ job, matrix }): OutJob => {
    const value = job.raw, condition = value.if === undefined ? lit(true) : parseCondition(value.if), status = statusCall(condition);
    const container = isDict(value.container) ? value.container : { image: value.container }, place = isDict(value.environment) ? value.environment : { name: value.environment };
    for (const key of Object.keys(value)) if (["outputs", "permissions"].includes(key)) notes.add(key === "outputs" ? "error" : "info", key === "outputs" ? "unsupported" : "ignored", `${job.name}: ${key}`);
    if (isDict(value.container)) for (const key of Object.keys(value.container)) if (!["image", "options", "env"].includes(key)) notes.add("error", "unsupported", `${job.name}: container ${key}`);
    const inherited = { ...defaults(raw), ...defaults(value) };
    const steps = job.steps.map((item, index) => step(item, index, notes, inherited)).filter(item => item !== undefined);
    if (value.uses) { notes.add("error", "failing", `${job.name}: ${str(value.uses)}`); steps.push({ kind: "fail", name: job.name, when: lit(true), script: str(value.uses), shell: "", env: {}, directory: "", allow: false, with: {} }); }
    return {
      id: job.id, name: job.name, needs: [...job.needs], approval: value["ferry-approval"] === true, labels: job.runsOn.filter(label => label !== "self-hosted"), image: str(container.image), options: str(container.options),
      services: isDict(value.services) ? dict(Object.entries(value.services).map(([key, item]) => [key, isDict(item) ? item : { image: item }] as const)) : {},
      env: dict([...Object.entries(scalars(container.env)), ...Object.entries(scalars(value.env))]), when: withoutStatus(condition), ...(status && status !== "success" ? { status } : {}),
      ...(typeof value["timeout-minutes"] === "number" ? { timeout: value["timeout-minutes"] } : {}), allow: value["continue-on-error"] === true, ...(matrix ? { matrix } : {}),
      concurrency: str(isDict(value.concurrency) ? value.concurrency.group : value.concurrency), environment: place.name ? { name: str(place.name), url: str(place.url) } : undefined, steps, level: 0,
    };
  });
  // A job expanded from a matrix replaces the original in every `needs`.
  const copies = new Map<string, string[]>();
  for (const job of jobs) { const origin = job.id.split("\u0000")[0]!; copies.set(origin, [...copies.get(origin) ?? [], job.id]); }
  for (const job of jobs) job.needs = job.needs.flatMap(id => copies.get(id) ?? []);
  const byId = new Map(jobs.map(job => [job.id, job])), done = new Set<string>();
  const level = (job: OutJob): number => { if (!done.has(job.id)) { done.add(job.id); job.level = job.needs.length ? 1 + Math.max(...job.needs.map(id => level(byId.get(id)!))) : 0; } return job.level; };
  jobs.forEach(level);
  const schedule = isDict(on) ? list(on.schedule).filter(isDict).map(item => str(item.cron)).filter(Boolean) : [];
  return {
    name: str(raw.name), env: scalars(raw.env), inputs, crons: schedule, events, jobs,
    ...(raw.concurrency ? { concurrency: { cancel: isDict(raw.concurrency) && raw.concurrency["cancel-in-progress"] === true } } : {}),
  };
}
function legs(job: ActionJob, notes: Notes, expand: boolean | "irregular"): { job: ActionJob; matrix?: NonNullable<OutJob["matrix"]> }[] {
  const strategy = isDict(job.raw.strategy) ? job.raw.strategy : {}, matrix = strategy.matrix === undefined ? undefined : matrixOf(strategy.matrix, notes, job.name);
  if (strategy["max-parallel"]) notes.add("warning", "unsupported", `${job.name}: max-parallel`);
  if (!matrix) return [{ job }];
  if (expand !== true && (expand === false || matrix.simple || !list((strategy.matrix as Dict).include).length)) return [{ job, matrix }];
  notes.add("warning", "expanded", `${job.name} × ${matrix.legs.length}`);
  return matrix.legs.map((leg, index) => {
    const replace = (value: unknown): unknown => typeof value === "string" ? value.replace(/\$\{\{([\s\S]*?)\}\}/g, (all, body: string) => {
      const next = body.replace(/\bmatrix\.([\w-]+)/g, (whole, key: string) => own(leg, key) === undefined ? whole : `'${own(leg, key)!.replaceAll("'", "''")}'`).replace(/\bstrategy\.job-index\b/g, String(index));
      const plain = /^\s*(?:'((?:[^']|'')*)'|(\d+))\s*$/.exec(next);
      return next === body ? all : plain ? plain[1]?.replaceAll("''", "'") ?? plain[2]! : `\${{${next}}}`;
    }) : Array.isArray(value) ? value.map(replace) : isDict(value) ? dict(Object.entries(value).map(([key, item]) => [key, replace(item)] as const)) : value;
    const { strategy: removed, ...rest } = job.raw; void removed;
    const raw = replace(typeof rest.if === "string" && !rest.if.includes("${{") ? { ...rest, if: `\${{ ${rest.if} }}` } : rest) as Dict, runner = raw["runs-on"];
    return { job: { ...job, id: `${job.id}\u0000${index}`, name: `${job.name} ${Object.values(leg).join(" ")}`, runsOn: list(isDict(runner) ? runner.labels : runner).map(str), steps: list(raw.steps) as ActionJob["steps"], raw } };
  });
}

/** Fold approval jobs into the jobs behind them, for platforms where a job itself is started by hand. */
export function foldApprovals(jobs: OutJob[], notes: Notes): OutJob[] {
  const byId = new Map(jobs.map(job => [job.id, job]));
  const through = (ids: string[], found: string[] = []): string[] => ids.flatMap(id => { const job = byId.get(id)!; if (!job.approval) return [id]; if (!found.includes(job.name)) found.push(job.name); return through(job.needs, found); });
  const behind = (id: string, target: string): boolean => byId.get(id)!.needs.some(need => need === target || behind(need, target));
  const result: OutJob[] = [];
  for (const job of jobs) {
    // An approval that another needed job already waited for is not asked for again.
    job.needs = job.needs.filter(id => !byId.get(id)!.approval || !job.needs.some(other => other !== id && behind(other, id)));
    if (job.approval) {
      if (!jobs.some(other => other.needs.includes(job.id))) result.push({ ...job, approval: false, manual: job.name, needs: [...new Set(through(job.needs))], steps: [{ kind: "run", name: job.name, when: lit(true), script: "true", shell: "", env: {}, directory: "", allow: false, with: {} }] });
      continue;
    }
    const passed: string[] = [], needs = [...new Set(through(job.needs, passed))];
    if (passed.length) notes.add("info", "approval", passed.join(", "));
    result.push({ ...job, needs, ...(passed.length ? { manual: passed.join(", ") } : {}) });
  }
  const kept = new Map(result.map(job => [job.id, job])), done = new Set<string>();
  const level = (job: OutJob): number => { if (!done.has(job.id)) { done.add(job.id); job.level = job.needs.length ? 1 + Math.max(...job.needs.map(id => level(kept.get(id)!))) : 0; } return job.level; };
  result.forEach(level);
  return result;
}
export function levels(jobs: OutJob[]): OutJob[][] {
  const result: OutJob[][] = [];
  for (const job of jobs) (result[job.level] ??= []).push(job);
  return result;
}
/** Whether waiting for the whole previous level is more than the job asked for. */
export const stricter = (rows: OutJob[][]) => rows.some((row, index) => index > 0 && row.some(job => rows[index - 1]!.some(before => !job.needs.includes(before.id))));

export type Mode = "sh" | "cmd" | "pwsh" | "config";
/** Turns `${{ }}` into the target's variables and collects what the target has to define. */
export class Variables {
  constructor(readonly platform: Platform, private notes: Notes) {}
  /** The environment variable holding this context value on the target. */
  name(path: string): string | undefined {
    const [context, ...rest] = path.split("."), key = rest.join(".");
    if (context === "env" || context === "matrix") return /^\w+$/.test(key) ? key : undefined;
    if (context === "inputs") return inputName(key);
    if (path.startsWith("github.event.inputs.")) return inputName(path.slice(20));
    if (context === "vars") { this.notes.add("warning", "variableDefine", key); return key; }
    if (context === "secrets") { this.notes.add("warning", "secretRef", key); return key; }
    return variableFor(this.platform, path);
  }
  /** Text with every expression replaced; undefined when one has no counterpart. */
  text(source: string, mode: Mode, wrap: (name: string, path: string) => string): string | undefined {
    let result = "", quote = "", failed = false;
    const put = (body: string) => {
      const e = parseActionsExpr(body);
      if (e.k === "lit") { result += str(e.v); return; }
      const fallback = mode === "sh" && e.k === "bin" && e.op === "||" && e.l.k === "ref" && e.r.k === "lit" && typeof e.r.v === "string" && /^[\w./:-]*$/.test(e.r.v) ? e.r.v : undefined;
      const target = e.k === "ref" ? e : fallback !== undefined && e.k === "bin" && e.l.k === "ref" ? e.l : undefined;
      if (target?.path === "runner.temp") { result += "/tmp"; return; }
      const name = target && this.name(target.path);
      if (!name) { failed = true; this.notes.add("error", "interpolation", body.trim()); return; }
      const text = fallback !== undefined ? `\${${name}:-${fallback}}` : wrap(name, target.path);
      result += mode === "sh" && quote === "'" ? `'"${text}"'` : text;
    };
    for (let at = 0; at < source.length;) {
      if (source.startsWith("${{", at)) { const end = source.indexOf("}}", at); if (end < 0) { result += source.slice(at); break; } put(source.slice(at + 3, end)); at = end + 2; continue; }
      const ch = source[at]!;
      if (mode === "sh") {
        if (ch === "\\" && quote !== "'") { result += source.slice(at, at + 2); at += 2; continue; }
        if (!quote && ch === "#" && /(^|\s)$/.test(source.slice(at - 1, at))) { while (at < source.length && source[at] !== "\n" && !source.startsWith("${{", at)) result += source[at++]; continue; }
        if (ch === quote) quote = ""; else if (!quote && (ch === "'" || ch === '"')) quote = ch;
      }
      result += ch; at++;
    }
    return failed ? undefined : result;
  }
  script(step: OutStep, shell: Mode): string | undefined {
    for (const name of usedVariables(step.script)) if (/^GITHUB_(OUTPUT|ENV|PATH|STATE|STEP_SUMMARY)$/.test(name)) this.notes.add("error", "unsupported", `${step.name}: ${name}`);
    return this.text(step.script, shell, name => shell === "cmd" ? `%${name}%` : shell === "pwsh" ? `\${env:${name}}` : `\${${name}}`);
  }
  /** GitHub sets these by itself, so a script moving away needs them defined. */
  implied(script: string, env: Record<string, string>): Record<string, string> {
    const result = dict<string>();
    for (const name of usedVariables(script)) { const path = githubEnvironment.get(name); if (path && !own(env, name)) result[name] = `\${{ ${path} }}`; }
    return result;
  }
  /** `X: ${{ secrets.X }}` and the like, which the target provides without being told. */
  identity(name: string, value: string): boolean {
    const whole = /^\$\{\{([\s\S]*)\}\}$/.exec(value.trim()), e = whole && !whole[1]!.includes("${{") ? parseActionsExpr(whole[1]!) : undefined;
    return e?.k === "ref" && this.name(e.path) === name;
  }
}
export const shellMode = (shell: string): Mode | "python" | undefined => !shell || /^(bash|sh)\b/.test(shell) ? "sh" : shell === "cmd" ? "cmd" : /^(pwsh|powershell)$/.test(shell) ? "pwsh" : shell === "python" ? "python" : undefined;
export const squote = (value: string) => `'${value.replaceAll("'", "'\\''")}'`;
export const failScript = (name: string) => `echo ${squote(`Not converted: ${redact(name).replace(/[^\w ./:@-]+/g, " ").slice(0, 100)}`)}\nexit 1`;

/** A condition as a POSIX shell test, for steps on platforms without step conditions. */
export function shellTest(e: Expr, variables: Variables): string | undefined {
  let failed = false;
  const value = (part: Expr): string => {
    if (part.k === "lit") return squote(str(part.v));
    const name = part.k === "ref" ? variables.name(part.path) : undefined;
    if (!name) failed = true;
    return `"\${${name}:-}"`;
  };
  const test = (part: Expr): string => {
    switch (part.k) {
      case "lit": return part.v ? "true" : "false";
      case "ref": { const text = value(part); return `{ [ -n ${text} ] && [ ${text} != false ]; }`; }
      case "not": return `! ${test(part.e)}`;
      case "bin": return part.op === "==" || part.op === "!=" ? `[ ${value(part.l)} ${part.op === "==" ? "=" : "!="} ${value(part.r)} ]` : `{ ${test(part.l)} ${part.op} ${test(part.r)}; }`;
      case "call": {
        const pattern = { startsWith: ["", "*"], endsWith: ["*", ""], contains: ["*", "*"] }[part.name];
        if (!pattern || part.args.length !== 2 || part.args[1]!.k !== "lit") { failed = true; return "false"; }
        return `case ${value(part.args[0]!)} in ${pattern[0]}${value(part.args[1]!)}${pattern[1]}) true ;; *) false ;; esac`;
      }
      default: failed = true; return "false";
    }
  };
  const text = test(e);
  return failed ? undefined : text;
}
/** Whether a condition can be written on the target. */
export function supported(e: Expr, variables: Variables): boolean {
  let ok = true;
  walk(e, node => {
    if (node.k === "bad" || (node.k === "call" && !["startsWith", "endsWith", "contains"].includes(node.name))) ok = false;
    if (node.k === "ref" && !["github.ref_type", "github.event_name"].includes(node.path) && !variables.name(node.path)) ok = false;
  });
  return ok;
}
/** Which job uploads each artifact, and where its files belong. */
export function uploads(jobs: OutJob[]): Map<string, { job: string; root: string; paths: string[] }> {
  const result = new Map<string, { job: string; root: string; paths: string[] }>();
  for (const job of jobs) for (const item of job.steps) if (item.kind === "upload") { const paths = pathsOf(item); result.set(str(item.with.name) || "artifact", { job: job.id, root: artifactRoot(paths), paths }); }
  return result;
}
export const pathsOf = (item: OutStep) => str(item.with.path).split("\n").map(path => path.trim()).filter(Boolean);
/** Uploads a download step refers to. */
export function downloaded(item: OutStep, all: ReturnType<typeof uploads>): string[] {
  const name = str(item.with.name), pattern = str(item.with.pattern);
  if (name) return all.has(name) ? [name] : [];
  return [...all.keys()].filter(key => !pattern || key.startsWith(pattern.split("*")[0]!));
}
export const isJunit = (name: string) => /(^|-)junit(-\d+)?$/.test(name);
