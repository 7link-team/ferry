import { LineCounter, parseDocument } from "yaml";
import { and, bad, call, eq, isTrue, lit, ne, not, or, ref, type Expr } from "./expression";
import { yamlLines } from "./gitlab-import";
import { scmOf } from "./jenkins-import";
import { dict, isDict, list, own, str, type ConvertResult, type Dict } from "./types";
import { isUnmapped, predefined, usedVariables } from "./variables";
import { artifactRoot, checkoutStep, downloadStep, failingStep, failure, ifValue, Notes, safeScript, safeValue, uploadStep, Workflow, type Job, type Step } from "./workflow";

const TOP = new Set(["name", "sources", "variables", "stages", "variableGroups", "cache", "defaultWorkspace", "concurrencyConfig", "mountDirs"]);
const JOB = new Set(["name", "runsOn", "timeoutMinutes", "needs", "driven", "continueOnFail", "condition", "sourceOption", "steps", "component", "with", "plugins", "debugPolicy", "variables"]);
const EVENTS: Record<string, string> = { push: "push", tagPush: "push", mergeRequestMerged: "pull_request", mergeRequestOpenedOrUpdate: "pull_request" };
const lines = (value: unknown): string[] => list(value).flatMap(item => str(item).split(/[\n,]/)).map(item => item.trim()).filter(Boolean);

export function importYunxiao(source: string): ConvertResult {
  const notes = new Notes(), counter = new LineCounter(), document = parseDocument(source, { lineCounter: counter });
  const broken = document.errors[0];
  if (broken) { notes.add("error", "parse", broken.message.split("\n")[0], broken.linePos?.[0].line); return failure(notes); }
  let root: unknown;
  try { root = document.toJS({ maxAliasCount: 100 }); } catch (cause) { notes.add("error", "parse", cause instanceof Error ? cause.message : String(cause)); return failure(notes); }
  if (!isDict(root)) { notes.add("error", "parse", "YAML"); return failure(notes); }
  return new YunxiaoImport(root, notes, yamlLines(document, counter)).convert();
}

class YunxiaoImport {
  private wf: Workflow;
  private variables = dict<string>();
  private sources: { id: string; scm: Dict }[] = [];
  /** Artifact name by `stage.job.step` and by its own name. */
  private artifacts = new Map<string, { name: string; root: string; job: string }>();
  constructor(private root: Dict, private notes: Notes, private line: (...path: (string | number)[]) => number | undefined) { this.wf = new Workflow(notes); }

  convert(): ConvertResult {
    const { root, notes, wf } = this;
    wf.name = str(root.name);
    for (const key of Object.keys(root)) if (!TOP.has(key)) notes.add("error", "unsupported", key, this.line(key));
    for (const key of ["defaultWorkspace", "mountDirs"]) if (root[key] !== undefined) notes.add("warning", "unsupported", key, this.line(key));
    for (const group of list(root.variableGroups)) notes.add("warning", "variableExternal", `variableGroups ${str(isDict(group) ? group.name ?? group.id : group)}`, this.line("variableGroups"));
    if (root.concurrencyConfig) wf.concurrency = { group: "${{ github.workflow }}" };
    list(root.variables).filter(isDict).forEach((item, index) => {
      const name = str(item.key); if (!name) return;
      const value = this.expand(str(item.value), this.line("variables", index));
      this.variables[name] = wf.env[name] = safeValue(notes, name, value, this.line("variables", index));
    });
    if (isDict(root.sources)) for (const [id, raw] of Object.entries(root.sources)) this.source(id, raw);
    let previous: string[] = [];
    const jobs = new Map<string, string>();
    for (const [stageId, stage] of Object.entries(isDict(root.stages) ? root.stages : {})) {
      if (!isDict(stage) || !isDict(stage.jobs)) { notes.add("error", "unsupported", `stages ${stageId}`, this.line("stages", stageId)); continue; }
      for (const key of Object.keys(stage)) if (key !== "name" && key !== "jobs") notes.add("error", "unsupported", `${stageId}: ${key}`, this.line("stages", stageId, key));
      const current = new Map<string, string>(), waiting = Object.entries(stage.jobs), names = new Set(waiting.map(([id]) => id));
      while (waiting.length) {
        const next = waiting.findIndex(([, raw]) => lines(isDict(raw) ? raw.needs : undefined).every(need => !names.has(need.split(".").pop()!) || current.has(need.split(".").pop()!)));
        const [entry] = waiting.splice(Math.max(next, 0), 1), [jobId, raw] = entry!;
        if (!isDict(raw)) { notes.add("error", "unsupported", `${stageId}.${jobId}`, this.line("stages", stageId, "jobs", jobId)); continue; }
        const needs = [...new Set([...previous, ...lines(raw.needs).flatMap(need => { const id = current.get(need.split(".").pop()!) ?? jobs.get(need) ?? jobs.get(need.split(".").pop()!); if (!id) notes.add("error", "unsupported", `${jobId}: needs ${need}`, this.line("stages", stageId, "jobs", jobId, "needs")); return id ? [id] : []; })])];
        const id = this.job(stageId, jobId, raw, needs);
        current.set(jobId, id); jobs.set(jobId, id); jobs.set(`${stageId}.${jobId}`, id);
      }
      if (current.size) previous = [...current.values()];
    }
    return wf.finish();
  }
  private source(id: string, raw: unknown) {
    const { notes } = this, line = this.line("sources", id);
    if (!isDict(raw)) return;
    const type = str(raw.type), url = str(raw.endpoint);
    // A placeholder from Ferry's own export means "the repository of this pipeline".
    if (/^<.*>$/.test(str(raw.endpoint))) { this.sources.push({ id, scm: {} }); notes.add("info", "checkoutBind", id, line); return; }
    if (!url || ["packages", "acr", "flowPipeline", "jenkins", "svn"].includes(type)) { notes.add("error", "unsupported", `sources ${id} (${type})`, line); return; }
    const scm = scmOf(notes, url, this.expand(str(raw.branch), line), line);
    if (raw.cloneDepth) scm["fetch-depth"] = Number(raw.cloneDepth) || 1;
    if (raw.submodule === true) scm.submodules = "recursive";
    this.sources.push({ id, scm });
    for (const event of lines(raw.triggerEvents)) { const mapped = own(EVENTS, event); if (mapped) this.wf.trigger(mapped); else notes.add("warning", "unsupported", `${id}: ${event}`, line); }
    for (const key of ["branchesFilter", "branchFilter", "pathFilter", "branchMode"]) if (raw[key] !== undefined) notes.add("warning", "unsupported", `${id}: ${key}`, this.line("sources", id, key));
    if (raw.certificate) notes.add("info", "ignored", `${id}: certificate`, this.line("sources", id, "certificate"));
    if (raw.triggerSecret !== undefined) notes.add("warning", "literalSecret", `${id}: triggerSecret`, this.line("sources", id, "triggerSecret"));
  }
  private expand(value: string, line?: number, scope: Record<string, string> = this.variables): string {
    return value.replace(/\$\{?([A-Za-z_]\w*)\}?/g, (whole, name: string) => {
      const known = own(scope, name), path = predefined.yunxiao.get(name);
      if (known !== undefined) return known;
      if (path) return `\${{ ${path} }}`;
      this.notes.add("warning", isUnmapped("yunxiao", name) ? "variableUnknown" : "variableExternal", name, line);
      return isUnmapped("yunxiao", name) ? whole : `\${{ vars.${name} }}`;
    });
  }
  condition(source: string): Expr {
    const tokens = [...source.replace(/^\$\[\[?([\s\S]*?)\]?\]$/, "$1").matchAll(/\s+|"((?:\\.|[^"\\])*)"|'([^']*)'|\$\{?([A-Za-z_]\w*)\}?|([A-Za-z_][\w.]*)|(&&|\|\||==|!=|[!(),])|(\d+)|(.)/g)].filter(match => match[0].trim());
    let at = 0;
    const is = (v: string) => tokens[at]?.[5] === v;
    const fail = (): never => { throw new Error("condition"); };
    const variable = (name: string): Expr => {
      const known = own(this.variables, name), path = predefined.yunxiao.get(name);
      if (known !== undefined) { const whole = /^\$\{\{ ([\w.]+) \}\}$/.exec(known); return whole ? whole[1]!.startsWith("secrets.") ? fail() : ref(whole[1]!) : known.includes("${{") ? fail() : lit(known); }
      if (path) return ref(path);
      if (isUnmapped("yunxiao", name)) return fail();
      this.notes.add("warning", "variableExternal", name);
      return ref(`vars.${name}`);
    };
    const primary = (): Expr => {
      const token = tokens[at++];
      if (!token) return fail();
      if (token[1] !== undefined || token[2] !== undefined) {
        const text = token[1] ?? token[2]!, whole = /^\$\{?([A-Za-z_]\w*)\}?$/.exec(text);
        return whole ? variable(whole[1]!) : text.includes("$") ? fail() : lit(text);
      }
      if (token[3]) return variable(token[3]);
      if (token[6]) return lit(token[6]);
      if (token[5] === "(") { const inner = either(); if (!is(")")) fail(); at++; return inner; }
      if (token[5] === "!") return not(primary());
      if (token[4] === "true" || token[4] === "false") return lit(token[4] === "true");
      if (!token[4] || !is("(")) return fail();
      at++;
      const args: Expr[] = [];
      while (!is(")")) { args.push(either()); if (is(",")) at++; else if (!is(")")) fail(); }
      at++;
      if (["startsWith", "endsWith", "contains"].includes(token[4]) && args.length === 2) return call(token[4], ...args);
      if (token[4] === "always" && !args.length) return call("always");
      if (token[4] === "succeed" || token[4] === "failed") { if (args.length) this.notes.add("warning", "postApprox", source); return call(token[4] === "failed" ? "failure" : "success"); }
      return fail();
    };
    const compare = (): Expr => { const l = primary(); if (is("==") || is("!=")) { const same = tokens[at++]![5] === "=="; return (same ? eq : ne)(l, primary()); } return l; };
    const both = (): Expr => { let l = compare(); while (is("&&")) { at++; l = and(l, compare()); } return l; };
    function either(): Expr { let l = both(); while (is("||")) { at++; l = or(l, both()); } return l; }
    try { const result = either(); return at === tokens.length ? result : bad(source); } catch { return bad(source); }
  }

  private job(stageId: string, jobId: string, raw: Dict, needs: string[]): string {
    const { notes, wf } = this, name = str(raw.name) || jobId, line = (...path: (string | number)[]) => this.line("stages", stageId, "jobs", jobId, ...path);
    for (const key of Object.keys(raw)) if (!JOB.has(key)) notes.add("error", "unsupported", `${name}: ${key}`, line(key));
    for (const plugin of list(raw.plugins)) notes.add("warning", "notification", `${name}: ${str(isDict(plugin) ? plugin.plugin ?? plugin.type : plugin)}`, line("plugins"));
    if (raw.debugPolicy !== undefined) notes.add("info", "ignored", `${name}: debugPolicy`, line("debugPolicy"));
    if (raw.driven === "manual") needs = [wf.approval(`${name} approval`, needs, line("driven"))];
    const job: Job = { ...(needs.length ? { needs } : {}), "runs-on": "self-hosted" }, runs = raw.runsOn;
    if (isDict(runs)) {
      const labels = lines(runs.labels);
      if (labels.length) job["runs-on"] = ["self-hosted", ...labels];
      if (labels.length || runs.group) notes.add("info", "labels", [str(runs.group), ...labels].filter(Boolean).join(", "), line("runsOn"));
      for (const key of Object.keys(runs)) if (!["group", "labels", "container", "vm"].includes(key)) notes.add("warning", "unsupported", `${name}: runsOn ${key}`, line("runsOn", key));
      if (runs.container) job.container = this.expand(str(runs.container), line("runsOn"));
    } else if (runs) notes.add("info", "labels", str(runs), line("runsOn"));
    if (raw.timeoutMinutes !== undefined) job["timeout-minutes"] = Number(raw.timeoutMinutes) || 240;
    if (raw.continueOnFail === true) job["continue-on-error"] = true;
    if (raw.condition !== undefined) { const condition = this.condition(str(raw.condition)); if (!isTrue(condition)) { const text = ifValue(notes, condition, line("condition")); if (text) job.if = text; } }
    const steps: Step[] = [];
    if (raw.component !== undefined) steps.push(failingStep(notes, `${name}: ${str(raw.component)}`, line("component"), `component: ${str(raw.component)}\nwith: ${Object.keys(isDict(raw.with) ? raw.with : {}).join(", ")}`));
    else {
      const chosen = raw.sourceOption === undefined ? this.sources : this.sources.filter(item => list(raw.sourceOption).map(str).includes(item.id));
      chosen.forEach((item, index) => steps.push({ ...checkoutStep({ ...item.scm, ...(index ? { path: item.id } : {}) }), ...(index ? { name: `Checkout ${item.id}` } : {}) }));
    }
    const cached = isDict(this.root.cache) ? lines(this.root.cache.cacheDirs) : [];
    if (cached.length && raw.component === undefined) steps.push({ name: "Cache", uses: "actions/cache@v4", with: { path: cached.join("\n"), key: "pipeline-cache" } });
    const id = wf.add(name, { ...job, steps }, jobId);
    if (isDict(raw.steps)) for (const [stepId, step] of Object.entries(raw.steps)) this.step(steps, `${stageId}.${jobId}.${stepId}`, isDict(step) ? step : {}, id, line("steps", stepId));
    return id;
  }
  private step(steps: Step[], path: string, raw: Dict, job: string, line?: number) {
    const { notes } = this, kind = str(raw.step), input = isDict(raw.with) ? raw.with : {}, name = str(raw.name) || path.split(".").pop()!;
    const workspace = raw.workspace ? { "working-directory": this.expand(str(raw.workspace), line) } : {};
    for (const key of Object.keys(raw)) if (!["step", "name", "with", "workspace"].includes(key)) notes.add("error", "unsupported", `${name}: ${key}`, line);
    const run = str(input.run);
    if (kind === "ArtifactUpload") {
      const files = lines(input.filePath ?? input.path), type = str(input.uploadType ?? input.type) || "flowPublic", label = str(input.artifact) || `artifact-${this.artifacts.size + 1}`;
      if (type !== "flowPublic") { steps.push(failingStep(notes, `${name}: ArtifactUpload ${type}`, line)); return; }
      if (files.length) steps.push({ ...uploadStep(label, files), name });
      this.artifacts.set(path, { name: label, root: artifactRoot(files), job }); this.artifacts.set(label, { name: label, root: artifactRoot(files), job });
      return;
    }
    if (kind === "ArtifactDownload" || kind === "FlowPublicArtifactDownload") {
      const wanted = [...str(input.artifact ?? input.artifacts ?? JSON.stringify(input)).matchAll(/artifacts\.([\w-]+)/g)].map(match => match[1]!);
      const found = [...wanted, str(input.artifact)].map(item => this.artifacts.get(item)).find(Boolean);
      if (found) { steps.push({ ...downloadStep(found.name, str(input.filePath ?? input.path) || found.root), name }); return; }
    }
    if (!run) { steps.push(failingStep(notes, `${name}: ${kind || "step"}`, line, `step: ${kind}\nwith: ${Object.keys(input).join(", ")}`)); return; }
    // References to files of earlier jobs: fetch those files first, then use their place in the workspace.
    let script = safeScript(notes, run, line);
    for (const match of run.matchAll(/\$\[stages\.([\w-]+\.[\w-]+\.[\w-]+)\.artifacts\.([\w-]+)\]/g)) {
      const found = this.artifacts.get(match[1]!) ?? this.artifacts.get(match[2]!);
      if (!found) { notes.add("error", "unsupported", match[0], line); continue; }
      if (found.job !== job) steps.push(downloadStep(found.name, found.root));
      notes.add("warning", "artifactPath", match[0], line); script = script.replace(match[0], found.root);
    }
    const env = dict<string>();
    for (const item of list(input.variables).filter(isDict)) env[str(item.key)] = safeValue(notes, str(item.key), this.expand(str(item.value), line), line);
    for (const variable of usedVariables(script)) {
      if (own(this.variables, variable) !== undefined || own(env, variable) !== undefined) continue;
      const mapped = predefined.yunxiao.get(variable);
      if (mapped) env[variable] = `\${{ ${mapped} }}`; else if (isUnmapped("yunxiao", variable)) notes.add("warning", "variableUnknown", variable, line);
    }
    const shell = str(input.givenExecShell), rest = Object.entries(input).filter(([key]) => !["run", "variables", "givenExecShell", "reportPath", "reportDir", "reportIndex", "qualityGate"].includes(key));
    if (kind !== "Command") for (const [key, value] of rest) notes.add("warning", "tool", `${key} ${/secret|password|token|certificate/i.test(key) ? "***" : str(value).slice(0, 40)}`, line);
    steps.push({ name, ...workspace, ...(shell ? { shell } : {}), env: { ...env }, run: script });
    if (input.reportPath || input.reportDir) {
      const report = str(input.reportPath ?? input.reportDir);
      notes.add("warning", "report", `${kind} ${report}`, line);
      steps.push({ ...uploadStep(`${path.split(".").pop()}-report`, [report], { "if-no-files-found": "warn" }), if: "${{ always() }}" });
    }
    if (input.qualityGate) notes.add("error", "unsupported", `${name}: qualityGate`, line);
    if (!["Command", ""].includes(kind) && !/^(JunitReport|.*Build|.*Test.*|Setup.*|Npm.*|Golang.*|Python.*)$/.test(kind)) notes.add("error", "unsupported", `${name}: ${kind}`, line);
  }
}
