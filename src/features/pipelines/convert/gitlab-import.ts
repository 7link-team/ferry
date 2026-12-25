import { LineCounter, parseDocument, isMap, isSeq, type Document } from "yaml";
import { and, bad, call, eq, globExpr, isFalse, isTrue, lit, ne, not, or, ref, regexExpr, type Expr } from "./expression";
import { dict, isDict, list, MAX_MATRIX, own, str, type ConvertResult, type Dict } from "./types";
import { isUnmapped, predefined, usedVariables } from "./variables";
import { artifactRoot, checkoutStep, downloadStep, failingStep, failure, ifValue, minutes, Notes, redact, safeScript, safeValue, shebangShell, uploadStep, Workflow, type Job, type Step } from "./workflow";

const GLOBAL = new Set(["stages", "variables", "default", "workflow", "include", "image", "services", "before_script", "after_script", "cache", "spec", "types"]);
const DEFAULTS = ["image", "services", "before_script", "after_script", "cache", "artifacts", "tags", "timeout", "interruptible", "retry", "id_tokens", "hooks", "identity"];
const KNOWN = new Set([...DEFAULTS, "stage", "script", "extends", "variables", "rules", "only", "except", "when", "needs", "dependencies", "allow_failure", "parallel", "resource_group", "environment", "inherit", "coverage", "start_in", "description"]);
const EVENTS: Record<string, string> = { push: "push", schedule: "schedule", web: "workflow_dispatch", api: "workflow_dispatch", trigger: "workflow_dispatch", merge_request_event: "pull_request" };
const strings = (value: unknown): string[] => list(value).flatMap(item => Array.isArray(item) ? strings(item) : [str(item)]);

/** Line numbers of keys and items; duplicates and anchors keep their own place. */
export function yamlLines(document: Document, counter: LineCounter) {
  return (...path: (string | number)[]): number | undefined => {
    let node: unknown = document.contents, line: number | undefined;
    for (const key of path) {
      if (isMap(node)) { const pair = node.items.find(item => str((item.key as { value?: unknown })?.value ?? item.key) === String(key)); const range = (pair?.key as { range?: [number] } | undefined)?.range; if (!pair) return line; if (range) line = counter.linePos(range[0]).line; node = pair.value; }
      else if (isSeq(node)) { node = node.items[Number(key)]; const range = (node as { range?: [number] } | undefined)?.range; if (range) line = counter.linePos(range[0]).line; }
      else return line;
    }
    return line;
  };
}

/** How an `include:` entry is shown; the same text finds the file someone supplied for it. */
const includeName = (item: unknown) => redact(typeof item === "string" ? item : isDict(item) ? Object.entries(item).filter(([key]) => ["local", "file", "project", "template", "remote", "component"].includes(key)).map(([key, value]) => `${key}: ${str(value)}`).join(", ") : "include").slice(0, 160);
/** Deep merge as GitLab does it: maps are combined, everything else is replaced. */
function mergeMaps(base: Dict, over: Dict): Dict {
  const result = dict<unknown>(Object.entries(base));
  for (const [key, value] of Object.entries(over)) { const old = own(result, key); result[key] = isDict(old) && isDict(value) ? mergeMaps(old, value) : value; }
  return result;
}
export function importGitlab(source: string, includes: Record<string, string> = {}): ConvertResult {
  const notes = new Notes(), main = readGitlab(source, notes);
  if (!main) return failure(notes);
  /** Included files come first and the including file overrides them. */
  const expand = (root: Dict, above: string[]): Dict => {
    let base: Dict = dict();
    const missing: unknown[] = [];
    for (const item of list(root.include)) {
      const name = includeName(item), text = own(includes, name);
      const file = text?.trim() && !above.includes(name) && above.length < 10 ? readGitlab(text, notes) : undefined;
      if (file) { const part = expand(file.root, [...above, name]); missing.push(...list(part.include)); base = mergeMaps(base, { ...part, include: undefined }); } else missing.push(item);
    }
    return mergeMaps(base, { ...root, include: missing });
  };
  return new GitlabImport(expand(main.root, []), notes, main.line).convert();
}
function readGitlab(source: string, notes: Notes) {
  const counter = new LineCounter();
  const document = parseDocument(source, { lineCounter: counter, merge: true, customTags: [{ tag: "!reference", collection: "seq", resolve: seq => seq }] });
  const broken = document.errors[0];
  if (broken) { notes.add("error", "parse", broken.message.split("\n")[0], broken.linePos?.[0].line); return; }
  let root: unknown;
  try {
    markReferences(document.contents);
    root = document.toJS({ maxAliasCount: 100 });
  } catch (cause) { notes.add("error", "parse", cause instanceof Error ? cause.message : String(cause)); return; }
  if (!isDict(root)) { notes.add("error", "parse", "YAML"); return; }
  return { root, line: yamlLines(document, counter) };
}
/** Turn `!reference [job, key]` into a value the merge step can look up. */
function markReferences(node: unknown) {
  if (isSeq(node)) { if (node.tag === "!reference") { const path = node.items.map(item => str((item as { value?: unknown })?.value)); node.tag = undefined as never; node.items = [referenceNode(path)] as never; } else node.items.forEach(markReferences); }
  else if (isMap(node)) node.items.forEach(item => markReferences(item.value));
}
const MARK = "\u0000reference:";
const referenceNode = (path: string[]) => ({ toJSON: () => MARK + JSON.stringify(path) });

class GitlabImport {
  private wf: Workflow;
  private hidden = dict<Dict>();
  private variables = dict<string>();
  private inputs = new Set<string>();
  private gate: Expr = lit(true);
  private built = new Map<string, { ids: string[]; stage: number; artifact?: { name: string; root: string; matrix: boolean } }>();
  constructor(private root: Dict, private notes: Notes, private line: (...path: (string | number)[]) => number | undefined) { this.wf = new Workflow(notes); }

  /** `extends` merges maps deeply and replaces everything else. */
  private merge(base: Dict, over: Dict): Dict {
    return mergeMaps(base, over);
  }
  private references(value: unknown, depth = 0): unknown {
    const target = (item: unknown) => typeof item === "string" && item.startsWith(MARK) ? JSON.parse(item.slice(MARK.length)) as string[] : Array.isArray(item) && item.length === 1 && typeof item[0] === "string" && item[0].startsWith(MARK) ? JSON.parse(item[0].slice(MARK.length)) as string[] : undefined;
    const path = target(value);
    if (path) {
      if (depth > 10) return [];
      let found: unknown = this.root;
      for (const key of path) found = isDict(found) ? own(found, key) : undefined;
      if (found === undefined) this.notes.add("error", "include", `!reference [${path.join(", ")}]`);
      return this.references(found, depth + 1);
    }
    if (Array.isArray(value)) return value.map(item => this.references(item, depth));
    if (isDict(value)) return dict(Object.entries(value).map(([key, item]) => [key, this.references(item, depth)] as const));
    return value;
  }
  private resolved(name: string, seen: string[] = []): Dict {
    const cached = own(this.hidden, name);
    if (cached) return cached;
    const raw = own(this.root, name);
    if (!isDict(raw) || seen.includes(name) || seen.length > 10) { this.notes.add("error", "include", `extends ${name}`, this.line(seen.at(-1) ?? name, "extends")); return {}; }
    let result: Dict = {};
    for (const parent of strings(raw.extends)) result = this.merge(result, this.resolved(parent, [...seen, name]));
    result = this.merge(result, raw);
    delete result.extends;
    return this.hidden[name] = result;
  }

  convert(): ConvertResult {
    const { notes, root } = this;
    for (const item of list(root.include)) notes.add("error", "include", includeName(item), this.line("include"));
    if (root.spec) notes.add("error", "unsupported", "spec", this.line("spec"));
    if (isDict(root.default)) for (const key of Object.keys(root.default)) if (!DEFAULTS.includes(key)) notes.add("error", "unsupported", `default ${key}`, this.line("default", key));
    if (isDict(root.variables)) for (const [name, raw] of Object.entries(root.variables)) {
      const line = this.line("variables", name), detail = isDict(raw) ? raw : undefined, value = str(detail ? detail.value : raw);
      if (detail && (detail.description !== undefined || detail.options)) {
        const safe = safeValue(notes, name, value, line);
        if (safe === value) {
          const options = strings(detail.options);
          this.wf.inputs[name] = { ...(detail.description ? { description: str(detail.description) } : {}), type: options.length ? "choice" : "string", ...(options.length ? { options } : {}), ...(value ? { default: value } : {}) };
          this.inputs.add(name); this.variables[name] = `\${{ inputs.${name} }}`; this.wf.env[name] = this.variables[name]!; continue;
        }
        this.variables[name] = safe;
      } else this.variables[name] = safeValue(notes, name, value, line);
    }
    for (const [name, value] of Object.entries(this.variables)) if (!this.inputs.has(name)) { this.variables[name] = this.expand(value, this.variables); this.wf.env[name] = this.variables[name]!; }
    if (isDict(root.workflow)) {
      if (root.workflow.name) this.wf.name = str(root.workflow.name).replace(/\$/g, "");
      const events = this.sources(root.workflow.rules);
      if (events) events.forEach(event => { if (event !== "workflow_dispatch") this.wf.trigger(event); });
      else if (root.workflow.rules) this.gate = this.rules(list(this.references(root.workflow.rules)), "workflow", this.variables).run;
      for (const key of Object.keys(root.workflow)) if (key !== "name" && key !== "rules") notes.add("warning", "unsupported", `workflow ${key}`, this.line("workflow", key));
    }
    // Without workflow rules GitLab starts a pipeline for every push.
    if (!(isDict(root.workflow) && root.workflow.rules)) this.wf.trigger("push");
    const stages = [".pre", ...(root.stages ? strings(root.stages) : ["build", "test", "deploy"]).filter(name => name !== ".pre" && name !== ".post"), ".post"];
    const jobs = Object.keys(root).filter(name => !GLOBAL.has(name) && !name.startsWith(".") && isDict(root[name])).map(name => {
      const own = this.resolved(name), inherit = isDict(own.inherit) ? own.inherit.default : undefined;
      const defaults: Dict = {};
      for (const key of DEFAULTS) {
        const value = isDict(root.default) && root.default[key] !== undefined ? root.default[key] : GLOBAL.has(key) ? root[key] : undefined;
        if (value !== undefined && inherit !== false && !(Array.isArray(inherit) && !inherit.includes(key))) defaults[key] = value;
      }
      const job = this.references({ ...defaults, ...own }) as Dict, stage = str(job.stage) || "test";
      let at = stages.indexOf(stage);
      if (at < 0) { notes.add("error", "unsupported", `stage ${stage}`, this.line(name, "stage")); at = stages.length - 2; }
      return { name, job, at };
    });
    // needs: may point forward inside a stage, so convert in dependency order.
    const waiting = [...jobs].sort((a, b) => a.at - b.at), names = new Set(jobs.map(item => item.name));
    while (waiting.length) {
      const next = waiting.findIndex(item => item.job.needs === undefined ? !waiting.some(other => other.at < item.at) : this.needNames(item.job).every(name => this.built.has(name) || !names.has(name)));
      const [item] = waiting.splice(next < 0 ? 0 : next, 1);
      if (next < 0) notes.add("error", "unsupported", `needs ${item!.name}`, this.line(item!.name, "needs"));
      this.job(item!.name, item!.job, item!.at);
    }
    return this.wf.finish();
  }
  /** `workflow:rules` that only name how the pipeline starts are triggers, not conditions. */
  private sources(rules: unknown): string[] | undefined {
    const events = list(rules).map(rule => {
      const match = isDict(rule) && Object.keys(rule).length === 1 ? /^\$CI_PIPELINE_SOURCE\s*==\s*["'](\w+)["']$/.exec(str(rule.if).trim()) : null;
      return match ? own(EVENTS, match[1]!) : undefined;
    });
    return events.length && events.every(event => event !== undefined) ? [...new Set(events)].filter(event => event !== "schedule") : undefined;
  }
  private needNames(job: Dict): string[] { return list(job.needs).map(item => isDict(item) ? str(item.job) : str(item)).filter(Boolean); }

  /** Replace `$X` in a YAML value. GitLab expands these before the job starts. */
  private expand(value: string, scope: Record<string, string>, line?: number): string {
    return value.replace(/\$\$|\$\{?([A-Za-z_]\w*)\}?/g, (whole, name?: string) => {
      if (!name) return "$";
      const known = own(scope, name);
      if (known !== undefined && !known.includes(whole)) return known;
      const path = predefined.gitlab.get(name);
      if (path) return `\${{ ${path} }}`;
      this.notes.add("warning", isUnmapped("gitlab", name) ? "variableUnknown" : "variableExternal", name, line);
      return isUnmapped("gitlab", name) ? whole : `\${{ vars.${name} }}`;
    });
  }
  private value(name: string, scope: Record<string, string>): Expr {
    const special: Record<string, Expr> = {
      CI_COMMIT_TAG: { k: "bin", op: "&&", l: eq(ref("github.ref_type"), lit("tag")), r: ref("github.ref_name") }, CI_DEFAULT_BRANCH: ref("github.event.repository.default_branch"),
      CI_COMMIT_BRANCH: ref("github.ref_name"),
    };
    if (own(special, name)) return own(special, name)!;
    const known = own(scope, name);
    if (known !== undefined) {
      const whole = /^\$\{\{ ([\w.]+) \}\}$/.exec(known);
      return whole ? whole[1]!.startsWith("secrets.") ? bad(`$${name}`) : ref(whole[1]!) : known.includes("${{") ? bad(`$${name}`) : lit(known);
    }
    const path = predefined.gitlab.get(name);
    if (path) return ref(path);
    if (isUnmapped("gitlab", name)) return bad(`$${name}`);
    this.notes.add("warning", "variableExternal", name);
    return ref(`vars.${name}`);
  }
  /** `rules:if` expressions: variables, strings, null, == != =~ !~ && || and parentheses. */
  condition(source: string, scope: Record<string, string>): Expr {
    const tokens = [...source.matchAll(/\s+|\$\{?([A-Za-z_]\w*)\}?|"([^"]*)"|'([^']*)'|\/((?:\\.|[^/\\])+)\/([a-zA-Z]*)|(null)\b|(==|!=|=~|!~|&&|\|\||[()!])|(.)/g)].filter(match => match[0].trim());
    let at = 0;
    const is = (v: string) => tokens[at]?.[7] === v;
    const fail = (): never => { throw new Error("rule"); };
    const primary = (): Expr => {
      const token = tokens[at++];
      if (!token) return fail();
      if (token[1]) return this.value(token[1], scope);
      if (token[2] !== undefined || token[3] !== undefined) return lit(token[2] ?? token[3]!);
      if (token[6]) return lit("");
      if (token[7] === "(") { const inner = either(); if (!is(")")) fail(); at++; return inner; }
      if (token[7] === "!") return not(primary());
      return fail();
    };
    const compare = (): Expr => {
      const name = tokens[at]?.[1], l = primary();
      if (is("==") || is("!=")) {
        const same = tokens[at++]![7] === "==", r = primary();
        if (name === "CI_PIPELINE_SOURCE" && r.k === "lit") {
          const event = own(EVENTS, String(r.v));
          return event ? (same ? eq : ne)(l, lit(event)) : bad(source);
        }
        return (same ? eq : ne)(l, r);
      }
      if (is("=~") || is("!~")) {
        const match = tokens[at++]![7] === "=~", pattern = tokens[at++];
        if (!pattern?.[4] || pattern[5]) return fail();
        const subject = name === "CI_COMMIT_TAG" ? ref("github.ref_name") : l;
        const test = regexExpr(subject, pattern[4]), whole = name === "CI_COMMIT_TAG" ? and(eq(ref("github.ref_type"), lit("tag")), test) : test;
        return match ? whole : whole.k === "bad" ? whole : not(whole);
      }
      return l;
    };
    const both = (): Expr => { let l = compare(); while (is("&&")) { at++; l = and(l, compare()); } return l; };
    function either(): Expr { let l = both(); while (is("||")) { at++; l = or(l, both()); } return l; }
    try { const result = either(); return at === tokens.length ? result : bad(source); } catch (cause) { if (cause instanceof RangeError) return bad(source.slice(0, 80)); return bad(source); }
  }
  /** First matching rule wins; the outcome is one condition per kind of start. */
  private rules(rows: unknown[], name: string, scope: Record<string, string>): { run: Expr; manual: boolean; always: boolean; failure: boolean; allow: boolean } {
    let never: Expr = lit(false), run: Expr = lit(false);
    let manual = false, automatic = false, always = false, failed = false, allow = false;
    rows.flat().forEach((raw, index) => {
      if (!isDict(raw)) return;
      const line = this.line(name, "rules", index), when = str(raw.when) || "on_success";
      let match = raw.if === undefined ? lit(true) : this.condition(str(raw.if), scope);
      if (raw.changes) this.notes.add("warning", "changesTrue", `${name}: ${strings(isDict(raw.changes) ? raw.changes.paths : raw.changes).join(", ")}`, line);
      if (raw.exists) match = and(match, bad(`exists ${strings(raw.exists).join(", ")}`));
      for (const key of ["variables", "needs", "interruptible", "auto_cancel"]) if (raw[key] !== undefined) this.notes.add("error", "unsupported", `rules ${key}`, line);
      if (when === "manual") manual = true; else if (when !== "never") automatic = true;
      if (when === "always") always = true; if (when === "on_failure") failed = true;
      if (when === "delayed") this.notes.add("warning", "unsupported", `${name} delayed`, line);
      if (raw.allow_failure === true) allow = true;
      // Every other outcome starts the job, so only an earlier "never" takes something away.
      if (when === "never") never = or(never, match); else run = or(run, and(match, never.k === "bad" ? never : not(never)));
    });
    if (manual && automatic) this.notes.add("warning", "approval", name, this.line(name, "rules"));
    return { run, manual, always, failure: failed, allow };
  }
  private only(job: Dict, name: string): Expr {
    const test = (value: unknown): Expr => {
      const rows = isDict(value) ? value : { refs: value };
      if (isDict(value) && value.changes) this.notes.add("warning", "changesTrue", name, this.line(name, "only"));
      if (isDict(value) && value.kubernetes) return bad("kubernetes");
      const refs = strings(rows.refs).map(item => {
        const event = { pushes: "push", schedules: "schedule", web: "workflow_dispatch", api: "workflow_dispatch", merge_requests: "pull_request" }[item];
        if (event) return eq(ref("github.event_name"), lit(event));
        if (item === "branches") return ne(ref("github.ref_type"), lit("tag"));
        if (item === "tags") return eq(ref("github.ref_type"), lit("tag"));
        const pattern = /^\/(.*)\/$/.exec(item);
        return pattern ? regexExpr(ref("github.ref_name"), pattern[1]!) : globExpr(ref("github.ref_name"), item);
      }).reduce<Expr>(or, lit(false));
      const variables = strings(rows.variables).map(item => this.condition(item, this.variables)).reduce<Expr>(or, lit(false));
      return and(rows.refs ? refs : lit(true), rows.variables ? variables : lit(true));
    };
    const skip = job.except === undefined ? lit(false) : test(job.except);
    return and(job.only === undefined ? lit(true) : test(job.only), skip.k === "bad" ? skip : not(skip));
  }

  private job(name: string, job: Dict, at: number) {
    const { notes, wf } = this, line = (...path: (string | number)[]) => this.line(name, ...path) ?? this.line(name);
    for (const key of Object.keys(job)) if (!KNOWN.has(key) && key !== "trigger") notes.add("error", "unsupported", `${name}: ${key}`, line(key));
    for (const key of ["id_tokens", "identity", "hooks"]) if (job[key] !== undefined) notes.add("error", "unsupported", `${name}: ${key}`, line(key));
    for (const need of list(job.needs).filter(isDict)) for (const key of Object.keys(need)) if (key !== "job" && key !== "artifacts") notes.add("error", "unsupported", `${name}: needs ${key}`, line("needs"));
    for (const key of ["interruptible", "coverage", "start_in"]) if (job[key] !== undefined) notes.add("info", "ignored", `${name}: ${key}`, line(key));
    const scope = dict(Object.entries(isDict(job.inherit) && job.inherit.variables === false ? {} : this.variables)), env = dict<string>();
    if (isDict(job.variables)) for (const [key, raw] of Object.entries(job.variables)) scope[key] = env[key] = safeValue(notes, key, str(isDict(raw) ? raw.value : raw), line("variables", key));
    for (const key of Object.keys(env)) scope[key] = env[key] = this.expand(env[key]!, scope, line("variables", key));

    const explicit = job.needs !== undefined, previous = [...this.built.entries()].filter(([, item]) => item.stage < at);
    const lastStage = Math.max(-1, ...previous.map(([, item]) => item.stage));
    const sources = explicit ? this.needNames(job).filter(item => { const known = this.built.has(item); if (!known) notes.add("error", "unsupported", `${name}: needs ${item}`, line("needs")); return known; }) : previous.filter(([, item]) => item.stage === lastStage).map(([key]) => key);
    let needs = [...new Set(sources.flatMap(item => this.built.get(item)!.ids))];

    const ruled = job.rules ? this.rules(list(job.rules), name, scope) : undefined;
    const when = str(job.when) || (ruled?.manual ? "manual" : ruled?.always ? "always" : ruled?.failure ? "on_failure" : "on_success");
    let condition = and(this.gate, ruled ? ruled.run : this.only(job, name));
    if (when === "never") condition = lit(false);
    if (when === "delayed") notes.add("warning", "unsupported", `${name}: when delayed`, line("when"));
    const optional = job.allow_failure === true || isDict(job.allow_failure) || ruled?.allow === true;
    if (isDict(job.allow_failure)) notes.add("warning", "unsupported", `${name}: allow_failure exit_codes`, line("allow_failure"));
    if (when === "manual") {
      needs = [wf.approval(`${name} approval`, needs, line("when"))];
      if (job.allow_failure !== false) notes.add("warning", "approval", `${name} (allow_failure)`, line("when"));
    }
    const target: Job = { ...(needs.length ? { needs } : {}) };
    if (when === "always") condition = and(call("always"), condition);
    if (when === "on_failure") condition = and(call("failure"), condition);
    if (!isTrue(condition)) { const text = isFalse(condition) ? "${{ false }}" : ifValue(notes, condition, line("rules")); if (text) target.if = text; }

    const tags = strings(job.tags).map(item => this.expand(item, scope));
    if (tags.length) notes.add("info", "labels", tags.join(", "), line("tags"));
    target["runs-on"] = tags.length ? ["self-hosted", ...tags] : "self-hosted";
    const image = isDict(job.image) ? job.image : { name: job.image };
    if (image.name) {
      const options = [image.entrypoint !== undefined ? `--entrypoint ${strings(image.entrypoint)[0] || '""'}` : "", isDict(image.docker) && image.docker.user ? `--user ${str(image.docker.user)}` : "", isDict(image.docker) && image.docker.platform ? `--platform ${str(image.docker.platform)}` : ""].filter(Boolean).join(" ");
      const reference = this.expand(str(image.name), scope, line("image"));
      target.container = options ? { image: reference, options } : reference;
    }
    const services = list(job.services).map(item => isDict(item) ? item : { name: item });
    if (services.length) {
      if (!target.container) notes.add("error", "unsupported", `${name}: services without image`, line("services"));
      else target.services = dict(services.map(item => {
        const full = this.expand(str(item.name), scope, line("services"));
        const alias = str(item.alias).split(/[ ,]+/)[0] || full.replace(/^.*\$\{\{.*\}\}/, "service").replace(/@.*$|:[^:/]*$/g, "").replace(/\//g, "-");
        if (item.command || item.entrypoint) notes.add("error", "unsupported", `${name}: services ${alias} command`, line("services"));
        const variables = dict([...Object.entries(scope), ...Object.entries(isDict(item.variables) ? item.variables : {}).map(([key, value]) => [key, safeValue(notes, key, str(value))] as const)]);
        return [alias.replace(/[^\w-]/g, "-"), { image: full, ...(Object.keys(variables).length ? { env: { ...variables } } : {}) }] as const;
      }));
    }
    if (job.timeout !== undefined) { const limit = minutes(str(job.timeout)); if (limit) target["timeout-minutes"] = limit; else notes.add("warning", "unsupported", `${name}: timeout ${str(job.timeout)}`, line("timeout")); }
    if (job.retry) notes.add("warning", "retry", `${name}: retry`, line("retry"));
    if (job.resource_group) target.concurrency = { group: this.expand(str(job.resource_group), scope) };
    if (job.environment) {
      const place = isDict(job.environment) ? job.environment : { name: job.environment };
      const url = place.url ? this.expand(str(place.url), scope, line("environment")) : "";
      target.environment = url ? { name: this.expand(str(place.name), scope), url } : this.expand(str(place.name), scope);
      for (const key of Object.keys(place)) if (key !== "name" && key !== "url") notes.add("warning", "unsupported", `${name}: environment ${key}`, line("environment", key));
    }
    if (optional && when !== "manual") target["continue-on-error"] = true;
    const matrix = this.parallel(job.parallel, name, line("parallel"));
    if (matrix) { target.strategy = { "fail-fast": false, matrix: matrix.matrix }; Object.assign(env, matrix.env); Object.assign(scope, matrix.env); }

    const script = [...strings(job.before_script), ...strings(job.script)], after = strings(job.after_script);
    for (const variable of usedVariables([...script, ...after].join("\n"))) {
      if (own(scope, variable) !== undefined) continue;
      const path = predefined.gitlab.get(variable);
      if (path) env[variable] = `\${{ ${path} }}`;
      else if (isUnmapped("gitlab", variable)) notes.add("warning", "variableUnknown", variable, line("script"));
    }
    if (Object.keys(env).length) target.env = { ...env };

    const steps: Step[] = [];
    if (job.trigger !== undefined) { steps.push(failingStep(notes, `${name}: trigger`, line("trigger"))); }
    else {
      const strategy = scope.GIT_STRATEGY, depth = scope.GIT_DEPTH, modules = scope.GIT_SUBMODULE_STRATEGY;
      if (strategy !== "none" && strategy !== "empty") {
        steps.push(checkoutStep({ ...(depth && /^\d+$/.test(depth) ? { "fetch-depth": Number(depth) } : {}), ...(modules === "recursive" ? { submodules: "recursive" } : modules === "normal" ? { submodules: true } : {}) }));
        notes.add("info", "checkoutBind");
      }
      const from = job.dependencies !== undefined ? strings(job.dependencies) : explicit ? list(job.needs).filter(item => !(isDict(item) && item.artifacts === false)).map(item => isDict(item) ? str(item.job) : str(item)) : previous.map(([key]) => key);
      for (const item of from) {
        const artifact = this.built.get(item)?.artifact;
        if (!artifact) continue;
        const download = downloadStep(artifact.name, artifact.root);
        if (artifact.matrix) download.with = { pattern: `${artifact.name.split("${{")[0]}*`, path: artifact.root, "merge-multiple": true };
        steps.push({ ...download, name: `Download ${item}` });
      }
      for (const raw of list(job.cache)) {
        if (!isDict(raw)) continue;
        const paths = strings(raw.paths), key = isDict(raw.key) ? `${raw.key.prefix ? `${this.expand(str(raw.key.prefix), scope)}-` : ""}\${{ hashFiles(${strings(raw.key.files).map(file => `'${file.replaceAll("'", "''")}'`).join(", ")}) }}` : this.expand(str(raw.key) || "default", scope, line("cache"));
        if (raw.untracked || raw.unprotect || raw.fallback_keys || (raw.when && raw.when !== "on_success") || (raw.policy && raw.policy !== "pull-push" && raw.policy !== "pull")) notes.add("warning", "unsupported", `${name}: cache options`, line("cache"));
        if (paths.length) steps.push({ name: "Cache", uses: raw.policy === "pull" ? "actions/cache/restore@v4" : "actions/cache@v4", with: { path: paths.join("\n"), key } });
      }
      if (script.length) { const text = safeScript(notes, script.join("\n"), line("script")), shell = shebangShell(notes, text, line("script")); steps.push({ name, ...(shell ? { shell } : {}), run: text }); }
      else steps.push(failingStep(notes, `${name}: script`, line()));
      if (after.length) steps.push({ name: "after_script", if: "${{ always() }}", run: safeScript(notes, after.join("\n"), line("after_script")), "continue-on-error": true });
      const artifact = this.artifacts(job.artifacts, name, scope, steps, !!matrix, line);
      const id = wf.add(name, { ...target, steps });
      this.built.set(name, { ids: [id], stage: at, ...(artifact ? { artifact } : {}) });
      return;
    }
    this.built.set(name, { ids: [wf.add(name, { ...target, steps })], stage: at });
  }
  private artifacts(raw: unknown, name: string, scope: Record<string, string>, steps: Step[], matrix: boolean, line: (...path: (string | number)[]) => number | undefined) {
    if (!isDict(raw)) return;
    const when = str(raw.when) || "on_success", condition = when === "always" ? "${{ always() }}" : when === "on_failure" ? "${{ failure() }}" : undefined;
    const suffix = matrix ? "-${{ strategy.job-index }}" : "";
    const label = `${name.replace(/["':<>|*?\r\n\\/]/g, "-")}${suffix}`;
    if (raw.reports !== undefined) for (const [kind, value] of Object.entries(isDict(raw.reports) ? raw.reports : {})) {
      const paths = strings(isDict(value) ? value.path : value);
      if (kind === "dotenv") { this.notes.add("error", "unsupported", `${name}: reports dotenv`, line("artifacts", "reports")); continue; }
      this.notes.add("warning", "report", `${kind} ${paths.join(", ")}`, line("artifacts", "reports"));
      if (paths.length) steps.push({ ...uploadStep(`${label}-${kind}`, paths, { "if-no-files-found": "warn" }), if: "${{ always() }}" });
    }
    for (const key of ["expose_as", "public", "access"]) if (raw[key] !== undefined) this.notes.add("info", "ignored", `${name}: artifacts ${key}`, line("artifacts", key));
    for (const key of Object.keys(raw)) if (!["paths", "exclude", "name", "when", "expire_in", "reports", "untracked", "expose_as", "public", "access"].includes(key)) this.notes.add("error", "unsupported", `${name}: artifacts ${key}`, line("artifacts", key));
    if (raw.untracked) this.notes.add("error", "unsupported", `${name}: artifacts untracked`, line("artifacts", "untracked"));
    if (raw.name) this.notes.add("info", "renamed", `${str(raw.name)} → ${label}`, line("artifacts", "name"));
    const paths = [...strings(raw.paths), ...strings(raw.exclude).map(item => `!${item}`)].map(item => this.expand(item, scope, line("artifacts", "paths")).replace("${{ github.workspace }}/", ""));
    if (!strings(raw.paths).length) return;
    const expiry = raw.expire_in === undefined ? undefined : str(raw.expire_in) === "never" ? undefined : minutes(raw.expire_in);
    if (raw.expire_in !== undefined && !expiry && str(raw.expire_in) !== "never") this.notes.add("warning", "unsupported", `${name}: expire_in ${str(raw.expire_in)}`, line("artifacts", "expire_in"));
    steps.push({ ...uploadStep(label, paths, { ...(expiry ? { "retention-days": Math.max(1, Math.ceil(expiry / 1440)) } : {}) }), ...(condition ? { if: condition } : {}) });
    return { name: label, root: artifactRoot(paths), matrix };
  }
  private parallel(value: unknown, name: string, line?: number): { matrix: Dict; env: Record<string, string> } | undefined {
    if (value === undefined) return;
    if (typeof value === "number") {
      if (value > MAX_MATRIX) { this.notes.add("error", "unsupported", `${name}: parallel ${value}`, line); return; }
      return { matrix: { CI_NODE_INDEX: Array.from({ length: value }, (_, index) => index + 1) }, env: { CI_NODE_INDEX: "${{ matrix.CI_NODE_INDEX }}", CI_NODE_TOTAL: String(value) } };
    }
    const rows = isDict(value) ? list(value.matrix).filter(isDict) : [];
    if (!rows.length) return;
    const axes = [...new Set(rows.flatMap(row => Object.keys(row)))], env = dict(axes.map(axis => [axis, `\${{ matrix.${axis} }}`] as const));
    if (rows.length === 1) return { matrix: dict(Object.entries(rows[0]!).map(([axis, values]) => [axis, strings(values)] as const)), env };
    const combinations = rows.flatMap(row => Object.entries(row).reduce<Dict[]>((all, [axis, values]) => all.length > MAX_MATRIX ? all : all.flatMap(item => strings(values).slice(0, MAX_MATRIX).map(entry => ({ ...item, [axis]: entry }))), [{}]));
    if (combinations.length > MAX_MATRIX) { this.notes.add("error", "unsupported", `${name}: parallel matrix`, line); return; }
    return { matrix: { include: combinations }, env };
  }
}
