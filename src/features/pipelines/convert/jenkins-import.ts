import { and, bad, call, eq, globExpr, isTrue, lit, ne, not, or, parseActionsExpr, ref, regexExpr, type Expr } from "./expression";
import { GroovyError, lex, parseGroovy, type Part, type Statement, type Token, type Value } from "./groovy";
import { dict, own, type ConvertResult, type Dict } from "./types";
import { isUnmapped, predefined, usedVariables } from "./variables";
import { artifactRoot, checkoutStep, combine, downloadStep, failingStep, failure, ifValue, Notes, safeScript, safeValue, secretName, secretRef, shebangShell, uploadStep, Workflow, type Job, type Step } from "./workflow";

interface Agent { runsOn: unknown; container?: unknown }
/** What applies to the steps being converted; nested blocks copy it. */
interface Scope {
  steps: Step[]; prefix: string; env: Record<string, string>; local: Record<string, string>; condition?: Expr;
  directory?: string; allowFailure?: boolean; timeout?: number;
}
type Flow = { needs: string[]; open?: { id: string; job: Job } };

const OPTIONS: Record<string, string> = {
  sh: "script label returnStatus", bat: "script label returnStatus", powershell: "script label returnStatus", pwsh: "script label returnStatus", archiveArtifacts: "artifacts excludes allowEmptyArchive", junit: "testResults",
  stash: "name includes", unstash: "name", git: "url branch credentialsId", timeout: "time unit", retry: "count", catchError: "buildResult stageResult message", lock: "resource",
};
const NOTIFY = new Set(["slackSend", "slackUploadFile", "mail", "emailext", "dingtalk", "dingTalk", "wechatWork", "qyWechatNotification", "office365ConnectorSend", "telegramSend", "discordSend", "hipchatSend", "rocketSend", "googlechatnotification", "feiShuTalk", "larkBot"]);
const HARMLESS = new Set(["cleanWs", "deleteDir", "milestone", "skipDefaultCheckout", "buildDiscarder", "timestamps", "ansiColor", "preserveStashes", "disableResume", "durabilityHint", "newContainerPerStage", "quietPeriod", "checkoutToSubdirectory", "overrideIndexTriggers", "parallelsAlwaysFailFast", "gitLabConnection", "copyArtifactPermission"]);
const WRAPPERS = new Set(["timestamps", "ansiColor", "wrap", "ws", "script"]);
const SHELLS: Record<string, string> = { bat: "cmd", powershell: "powershell", pwsh: "pwsh" };
const TOOLS = new Set(["nodejs", "withMaven", "withSonarQubeEnv", "withGradle", "withAnt", "tool"]);

export class JenkinsImport {
  readonly wf: Workflow;
  private env = dict<string>();
  private params = dict<string>();
  private agent: Agent = { runsOn: "self-hosted" };
  private agentNone = false;
  private implicitCheckout = true;
  private timeoutMinutes: number | undefined;
  private counters = { report: 0 };
  constructor(readonly notes: Notes, private scm: Dict = {}) { this.wf = new Workflow(notes); }

  static convert(source: string, notes = new Notes(), scm: Dict = {}, setup?: (target: JenkinsImport) => void): ConvertResult {
    const target = new JenkinsImport(notes, scm);
    setup?.(target);
    let statements: Statement[];
    try { statements = parseGroovy(source); } catch (cause) {
      if (!(cause instanceof GroovyError)) throw cause;
      notes.add("error", "parse", cause.detail, cause.line); return failure(notes);
    }
    const pipeline = statements.find(item => item.k === "call" && item.name === "pipeline" && item.body);
    if (pipeline) {
      for (const item of statements) if (item !== pipeline) target.outside(item);
      target.declarative(pipeline.body!);
    } else { notes.add("warning", "scripted"); target.scripted(statements, { needs: [] }, target.scope([], "")); }
    return target.finish();
  }
  finish(): ConvertResult { return this.wf.finish(); }
  addParameter(name: string, type: string, value: string, description: string, options: string[] = [], line?: number) {
    if (type === "password") { this.params[name] = secretRef(name); this.notes.add("warning", "secretRef", secretName(name), line); return; }
    const fallback = safeValue(this.notes, name, value, line);
    if (fallback !== value) { this.params[name] = fallback; return; }
    this.params[name] = `\${{ inputs.${name} }}`;
    this.wf.inputs[name] = {
      ...(description ? { description } : {}), type,
      ...(type === "choice" ? { options, ...(options.length ? { default: options[0] } : {}) } : type === "boolean" ? { default: value === "true" } : value ? { default: value } : {}),
    };
  }
  addCron(spec: string, line?: number) {
    for (const row of spec.split("\n").map(item => item.trim()).filter(item => item && !item.startsWith("#"))) {
      if (row.startsWith("TZ=")) { this.notes.add("warning", "unsupported", row, line); continue; }
      const cron = jenkinsCron(row);
      if (!cron) { this.notes.add("warning", "unsupported", `cron ${row}`, line); continue; }
      if (cron !== row) this.notes.add("info", "cronHash", `${row} → ${cron}`, line);
      this.wf.crons.push(cron);
    }
  }
  private outside(item: Statement) {
    if (item.text.startsWith("@Library") || item.name === "library") this.notes.add("error", "include", item.text.split("\n")[0]!, item.line);
    else if (item.k === "assign") this.assign(item, this.scope([], ""));
    else if (item.name !== "_") this.notes.add("warning", "unsupported", item.name, item.line, item.text);
  }

  // Values
  private resolve(code: string, scope: Scope): string | undefined {
    const name = code.replace(/^env\./, "").replace(/\.(toString|trim)\(\)$/, "");
    if (/^params\.\w+$/.test(name)) return own(this.params, name.slice(7)) ?? `\${{ inputs.${name.slice(7)} }}`;
    if (name === "currentBuild.number") return "${{ github.run_number }}";
    if (!/^\w+$/.test(name)) return;
    const pair = /^(.+)_(USR|PSW)$/.exec(name), credential = pair && own(this.credentialPairs, pair[1]!);
    if (credential && own(scope.env, name) === undefined) return secretRef(`${credential}_${pair![2]}`);
    const known = own(scope.env, name) ?? own(scope.local, name) ?? own(this.params, name);
    if (known !== undefined) return known;
    const path = predefined.jenkins.get(name);
    return path && `\${{ ${path} }}`;
  }
  /** Text of a string; undefined when part of it only exists while Jenkins runs. */
  private text(value: Value | undefined, scope: Scope, line?: number): string | undefined {
    if (!value) return;
    if (value.k === "num" || value.k === "bool") return String(value.v);
    if (value.k === "path") return this.resolve(value.name, scope) ?? this.unresolved(value.name, line);
    if (value.k === "call" && value.name === "credentials") return;
    if (value.k !== "str") return value.k === "raw" ? this.unresolved(value.text, line) : undefined;
    let text = "";
    for (const part of value.parts) {
      const next = typeof part === "string" ? part : this.resolve(part.code, scope);
      if (next === undefined) return this.unresolved((part as { code: string }).code, line);
      text += next;
    }
    return text;
  }
  private unresolved(code: string, line?: number): undefined { this.notes.add("error", "interpolation", code, line); }
  private plain(value: Value | undefined): string {
    if (!value) return "";
    if (value.k === "str") return value.parts.map((part: Part) => typeof part === "string" ? part : `\${${part.code}}`).join("");
    return value.k === "num" || value.k === "bool" ? String(value.v) : value.k === "path" ? value.name : value.k === "raw" ? value.text : value.k === "call" ? value.name : "";
  }
  private arg(item: { args: Value[]; named: Map<string, Value> }, name: string): string { return this.plain(item.named.get(name)); }
  private scope(steps: Step[], prefix: string, base?: Partial<Scope>): Scope {
    return { steps, prefix, env: dict(Object.entries(base?.env ?? this.env)), local: base?.local ?? dict(), ...(base?.condition ? { condition: base.condition } : {}) };
  }
  private nest(scope: Scope, change: Partial<Scope> = {}): Scope { return { ...scope, env: dict(Object.entries(scope.env)), ...change }; }

  // Conditions
  condition(code: string, scope: Scope): Expr {
    let tokens: Token[];
    try { tokens = lex(code.trim().replace(/^return\s+/, "")).filter(token => token.t !== "nl"); } catch { return bad(code); }
    let at = 0, depth = 0;
    const is = (v: string) => tokens[at]?.t === "op" && tokens[at]!.v === v;
    const fail = (): never => { throw new GroovyError("condition", 0); };
    const value = (text: string | undefined): Expr => {
      if (text === undefined) return fail();
      const whole = /^\$\{\{ ([^{}]*) \}\}$/.exec(text);
      if (whole) return whole[1]!.startsWith("secrets.") ? fail() : parseActionsExpr(whole[1]!);
      return text.includes("${{") ? fail() : text === "true" || text === "false" ? lit(text) : lit(text);
    };
    const primary = (): Expr => {
      if (++depth > 400) return fail();
      const token = tokens[at++]!;
      if (token.t === "op" && token.v === "!") return not(primary());
      if (token.t === "op" && token.v === "(") { const inner = either(); if (!is(")")) fail(); at++; return inner; }
      let result: Expr;
      if (token.t === "num") result = lit(Number.parseFloat(token.v));
      else if (token.t === "str") result = token.parts!.length === 1 && typeof token.parts![0] === "string" ? lit(token.parts![0]) : value(token.parts!.map(part => typeof part === "string" ? part : this.resolve(part.code, scope) ?? fail()).join(""));
      else if (token.t === "id") {
        if (token.v === "true" || token.v === "false") result = lit(token.v === "true");
        else if (token.v === "null") result = lit("");
        else {
          let name = token.v;
          while ((is(".") || is("?.")) && tokens[at + 1]?.t === "id" && !(tokens[at + 2]?.t === "op" && tokens[at + 2]!.v === "(")) { name += `.${tokens[at + 1]!.v}`; at += 2; }
          result = value(this.resolve(name, scope));
        }
      } else return fail();
      while ((is(".") || is("?.")) && tokens[at + 1]?.t === "id" && tokens[at + 2]?.v === "(") {
        const method = tokens[at + 1]!.v; at += 3;
        const args: Expr[] = [];
        while (!is(")")) { args.push(either()); if (is(",")) at++; else if (!is(")")) fail(); }
        at++;
        if (["startsWith", "endsWith", "contains"].includes(method) && args.length === 1) result = call(method, result, args[0]!);
        else if (["equals", "equalsIgnoreCase"].includes(method) && args.length === 1) result = eq(result, args[0]!);
        else if (method === "toBoolean" && !args.length) result = eq(result, lit("true"));
        else if (!["trim", "toString"].includes(method)) return fail();
      }
      return result;
    };
    const compare = (): Expr => {
      const l = primary();
      if (is("==") || is("!=")) { const equal = tokens[at++]!.v === "=="; const r = primary(); return equal ? eq(l, r) : ne(l, r); }
      if (is("==~") || is("=~")) {
        const whole = tokens[at++]!.v === "==~", pattern = tokens[at++];
        if (pattern?.t !== "str" || pattern.parts!.some(part => typeof part !== "string")) return fail();
        const body = pattern.parts!.join("");
        return regexExpr(l, whole ? `^${body.replace(/^\^/, "").replace(/\$$/, "")}$` : body);
      }
      return l;
    };
    const both = (): Expr => { let l = compare(); while (is("&&")) { at++; l = and(l, compare()); } return l; };
    const either = (): Expr => { let l = both(); while (is("||")) { at++; l = or(l, both()); } return l; };
    try { const result = either(); return tokens[at]!.t === "eof" ? result : bad(code.trim()); } catch (cause) { if (cause instanceof GroovyError) return bad(code.trim()); throw cause; }
  }
  private when(items: Statement[], scope: Scope): Expr[] {
    return items.flatMap((item): Expr[] => {
      const first = this.plain(item.args[0]), branch = ref("github.ref_name");
      switch (item.name) {
        case "branch": case "tag": {
          const pattern = first || this.arg(item, "pattern");
          const match = this.arg(item, "comparator") === "REGEXP" ? regexExpr(branch, `^${pattern}$`) : globExpr(branch, pattern);
          return [item.name === "tag" ? and(eq(ref("github.ref_type"), lit("tag")), match) : match];
        }
        case "buildingTag": return [eq(ref("github.ref_type"), lit("tag"))];
        case "environment": return [this.condition(`env.${this.arg(item, "name")} == '${this.arg(item, "value").replaceAll("\\", "\\\\").replaceAll("'", "\\'")}'`, scope)];
        case "equals": { const side = (name: string) => { const v = item.named.get(name); return v?.k === "str" ? lit(this.plain(v)) : this.condition(this.plain(v), scope); }; return [eq(side("actual"), side("expected"))]; }
        case "expression": return [item.body?.length === 1 ? item.body[0]!.k === "call" || item.body[0]!.k === "raw" ? this.condition(item.body[0]!.text, scope) : bad(item.text) : bad(item.text)];
        case "not": return this.when(item.body ?? [], scope).map(not);
        case "allOf": return [combine(...this.when(item.body ?? [], scope))];
        case "anyOf": return [this.when(item.body ?? [], scope).reduce<Expr>(or, lit(false))];
        case "changeset": case "changelog": this.notes.add("warning", "changesTrue", `${item.name} ${first}`, item.line); return [lit(true)];
        case "beforeAgent": case "beforeInput": case "beforeOptions": return [];
        default: return [bad(item.text)];
      }
    });
  }

  // Declarative
  private agentOf(item: Statement, scope: Scope): Agent | "none" {
    const word = item.args[0]?.k === "path" ? item.args[0].name : "";
    if (word === "none") return "none";
    if (word === "any") return { runsOn: "self-hosted" };
    const kind = item.body?.[0];
    if (!kind) { this.notes.add("error", "unsupported", "agent", item.line, item.text); return { runsOn: "self-hosted" }; }
    const inner = (name: string) => { const found = kind.body?.find(row => row.name === name); return found ? this.text(found.args[0], scope, found.line) ?? this.plain(found.args[0]) : kind.named.has(name) ? this.arg(kind, name) : ""; };
    if (kind.name === "label" || kind.name === "node") {
      const label = kind.name === "label" ? this.text(kind.args[0], scope, kind.line) ?? this.plain(kind.args[0]) : inner("label");
      if (inner("customWorkspace")) this.notes.add("warning", "unsupported", "customWorkspace", kind.line);
      return { runsOn: this.labels(label, kind.line) };
    }
    if (kind.name === "docker") {
      const image = this.text(kind.args[0], scope, kind.line) ?? inner("image");
      for (const row of kind.body ?? []) if (!["image", "label", "args"].includes(row.name)) this.notes.add(row.name === "registryCredentialsId" ? "error" : "warning", "unsupported", `docker ${row.name}`, row.line);
      const options = inner("args");
      if (image) return { runsOn: this.labels(inner("label"), kind.line), container: options ? { image, options } : image };
    }
    this.notes.add("error", "unsupported", `agent ${kind.name}`, kind.line, kind.text);
    return { runsOn: "self-hosted" };
  }
  labels(label: string, line?: number): unknown {
    const text = label.trim();
    if (!text) return "self-hosted";
    if (/\|\||!|->|[()]/.test(text)) { this.notes.add("warning", "labels", text, line); return "self-hosted"; }
    const names = text.split(/\s*&&\s*|\s+/).map(name => name.replace(/^["']|["']$/g, "")).filter(Boolean);
    this.notes.add("info", "labels", names.join(", "), line);
    return ["self-hosted", ...names.filter(name => name !== "self-hosted")];
  }
  private environment(items: Statement[], scope: Scope): Record<string, string> {
    const added = dict<string>();
    const set = (name: string, value: string) => { added[name] = value; scope.env[name] = value; };
    for (const item of items) {
      if (item.k !== "assign") { this.notes.add("error", "unsupported", item.name, item.line, item.text); continue; }
      const value = item.value!;
      if (value.k === "call" && value.name === "credentials") {
        const id = this.plain(value.args[0]);
        this.notes.add("warning", "secretRef", secretName(id), item.line);
        set(item.name, secretRef(id));
        // Jenkins also sets X_USR and X_PSW, but only for a user name with password.
        this.credentialPairs[item.name] = id;
        continue;
      }
      const text = this.text(value, scope, item.line);
      if (text === undefined) { this.notes.add("error", "unsupported", item.name, item.line, item.text); continue; }
      set(item.name, safeValue(this.notes, item.name, text, item.line));
    }
    return added;
  }
  private credentialPairs = dict<string>();

  declarative(items: Statement[]) {
    const part = (name: string) => items.find(item => item.name === name);
    this.unread(items);
    for (const item of part("parameters")?.body ?? []) this.parameter(item);
    const scope = this.scope([], "");
    const env = part("environment");
    if (env) for (const [name, value] of Object.entries(this.environment(env.body ?? [], scope))) { this.env[name] = value; this.wf.env[name] = value; }
    for (const item of part("options")?.body ?? []) {
      if (item.name === "timeout") this.timeoutMinutes = this.duration(item);
      else if (item.name === "disableConcurrentBuilds") this.wf.concurrency = { group: "${{ github.workflow }}", "cancel-in-progress": this.arg(item, "abortPrevious") === "true" };
      else if (item.name === "skipDefaultCheckout") this.implicitCheckout = this.plain(item.args[0]) === "false";
      else if (item.name === "retry") this.notes.add("warning", "retry", "options retry", item.line);
      else if (HARMLESS.has(item.name)) this.notes.add("info", "ignored", item.name, item.line);
      else this.notes.add("warning", "unsupported", `options ${item.name}`, item.line, item.text);
    }
    for (const item of part("triggers")?.body ?? []) {
      if (item.name === "cron") this.addCron(this.plain(item.args[0]), item.line);
      else if (item.name === "pollSCM" || item.name === "githubPush" || item.name === "gitlab") this.wf.trigger("push");
      else this.notes.add("warning", "unsupported", `triggers ${item.name}`, item.line, item.text);
    }
    this.tools(part("tools"));
    if (part("agent")) { const agent = this.agentOf(part("agent")!, scope); if (agent === "none") this.agentNone = true; else this.agent = agent; }
    for (const item of items) if (!["agent", "environment", "options", "parameters", "triggers", "tools", "stages", "post"].includes(item.name)) this.notes.add("error", "unsupported", item.name, item.line, item.text);
    this.stages(part("stages")?.body ?? [], { needs: [] }, scope, this.agentNone ? undefined : this.agent, "");
    const post = part("post");
    if (post) this.pipelinePost(post, scope);
  }
  /** Code in a place where only sections belong. */
  private unread(items: Statement[]) { for (const item of items) if (item.k === "raw" || item.k === "if") this.notes.add("error", "unsupported", item.name, item.line, item.text); }
  private tools(item: Statement | undefined) { for (const tool of item?.body ?? []) this.notes.add("warning", "tool", `${tool.name} ${this.plain(tool.args[0])}`, tool.line); }
  private parameter(item: Statement) {
    const name = this.arg(item, "name"), value = this.arg(item, "defaultValue"), description = this.arg(item, "description");
    const kind = { string: "string", text: "string", booleanParam: "boolean", choice: "choice", password: "password" }[item.name];
    if (!kind || !/^\w[\w-]*$/.test(name)) { this.notes.add("warning", "unsupported", `parameters ${item.name} ${name}`, item.line); return; }
    const choices = item.named.get("choices");
    this.addParameter(name, kind, value, description, choices?.k === "list" ? choices.items.map(row => this.plain(row)) : this.plain(choices).split("\n").filter(Boolean), item.line);
  }
  private duration(item: Statement): number | undefined {
    const time = this.plain(item.named.get("time") ?? item.args[0]), unit = (this.arg(item, "unit") || "MINUTES").toUpperCase();
    const factor = { NANOSECONDS: 1 / 6e10, MICROSECONDS: 1 / 6e7, MILLISECONDS: 1 / 6e4, SECONDS: 1 / 60, MINUTES: 1, HOURS: 60, DAYS: 1440 }[unit];
    return /^\d+$/.test(time) && factor ? Math.max(1, Math.ceil(Number(time) * factor)) : undefined;
  }
  newJob(label: string, agent: Agent | undefined, needs: string[], checkout = this.implicitCheckout): { id: string; job: Job } {
    const use = agent ?? { runsOn: "self-hosted" }, steps: Step[] = [];
    if (checkout) { steps.push(checkoutStep(this.scm)); this.notes.add("info", "checkoutBind", String(this.scm.repository ?? "")); }
    if (needs.length) this.notes.add("warning", "workspaceSplit", label);
    const job: Job = { ...(needs.length ? { needs } : {}), "runs-on": use.runsOn, ...(use.container ? { container: use.container } : {}), ...(this.timeoutMinutes ? { "timeout-minutes": this.timeoutMinutes } : {}), steps };
    const id = this.wf.add(label, job);
    return { id, job: this.wf.jobs.get(id)! };
  }
  /** Consecutive stages on one agent share a job, because in Jenkins they share a workspace. */
  private stages(items: Statement[], flow: Flow, outer: Scope, agent: Agent | undefined, prefix: string) {
    for (const stage of items) {
      if (stage.name !== "stage" || !stage.body) { this.notes.add("error", "unsupported", stage.name, stage.line, stage.text); continue; }
      const title = this.plain(stage.args[0]) || "Stage", label = prefix ? `${prefix} / ${title}` : title;
      const part = (name: string) => stage.body!.find(item => item.name === name);
      this.unread(stage.body);
      const scope = this.nest(outer);
      const environment = part("environment");
      if (environment) this.environment(environment.body ?? [], scope);
      this.tools(part("tools"));
      const when = part("when");
      if (when) scope.condition = combine(outer.condition, ...this.when(when.body ?? [], scope));
      for (const item of part("options")?.body ?? []) {
        if (item.name === "timeout") { const limit = this.duration(item); if (limit) { scope.timeout = limit; this.notes.add("warning", "timeoutPerStep", label, item.line); } }
        else if (item.name === "retry") this.notes.add("warning", "retry", label, item.line);
        else this.notes.add(HARMLESS.has(item.name) ? "info" : "warning", HARMLESS.has(item.name) ? "ignored" : "unsupported", `options ${item.name}`, item.line);
      }
      for (const item of stage.body) if (!["agent", "environment", "tools", "when", "options", "input", "steps", "stages", "parallel", "matrix", "post", "failFast"].includes(item.name)) this.notes.add("error", "unsupported", item.name, item.line, item.text);
      if (part("failFast")) this.notes.add("info", "ignored", `failFast ${label}`, part("failFast")!.line);
      const close = () => { if (flow.open) { flow.needs = [flow.open.id]; delete flow.open; } };
      let own = agent, separate = !agent;
      const declared = part("agent");
      if (declared) { const next = this.agentOf(declared, scope); if (next !== "none") { own = next; separate = true; } else own = undefined; }
      const steps = [...part("steps")?.body ?? []];
      const input = part("input") ?? (steps[0]?.name === "input" ? steps.shift() : undefined);
      if (input) {
        close();
        if (when) this.notes.add("warning", "unsupported", `when + input ${label}`, input.line);
        const message = this.plain(input.args[0]) || this.arg(input, "message") || this.plain(input.body?.find(item => item.name === "message")?.args[0]);
        if (input.body?.some(item => item.name === "parameters") || input.named.has("parameters")) this.notes.add("error", "unsupported", "input parameters", input.line);
        flow.needs = [this.wf.approval(steps.length || part("stages") ? message || `${label} approval` : label, flow.needs, input.line)];
        if (!steps.length && !part("stages") && !part("parallel")) continue;
      }
      const parallel = part("parallel"), nested = part("stages"), matrix = part("matrix");
      if (parallel) {
        close();
        const ends: string[] = [];
        for (const child of parallel.body ?? []) {
          const branch: Flow = { needs: flow.needs };
          this.stages([child], branch, scope, own, label);
          ends.push(...(branch.open ? [branch.open.id] : branch.needs));
        }
        flow.needs = [...new Set(ends)];
        if (part("post")) this.notes.add("error", "unsupported", `post ${label}`, part("post")!.line, part("post")!.text);
        continue;
      }
      if (matrix) { close(); flow.needs = this.matrix(matrix, flow.needs, scope, own, label); continue; }
      if (nested) {
        if (separate && own) close();
        const inner: Flow = separate ? { needs: flow.needs } : flow;
        this.stages(nested.body ?? [], inner, scope, own, label);
        if (inner !== flow) flow.needs = inner.open ? [inner.open.id] : inner.needs;
        if (part("post")) this.notes.add("error", "unsupported", `post ${label}`, part("post")!.line, part("post")!.text);
        continue;
      }
      if (separate) close();
      flow.open ??= this.newJob(label, own, flow.needs);
      const job = flow.open.job, first = job.steps!.length;
      this.steps(steps, { ...scope, steps: job.steps!, prefix: label });
      const post = part("post");
      if (post) this.post(post, { ...scope, steps: job.steps!, prefix: label }, first > 1);
      // A stage with one command is that command; "Build / npm ci" only helps when there are several.
      if (job.steps!.length === first + 1) job.steps![first]!.name = label;
      if (separate) close();
    }
  }
  private matrix(item: Statement, needs: string[], scope: Scope, agent: Agent | undefined, label: string): string[] {
    const axes = dict<string[]>(), inner = this.nest(scope);
    const pairs = (rows: Statement[] | undefined) => (rows ?? []).filter(row => {
      const valid = row.name === "axis" && row.body?.some(entry => entry.name === "name" && entry.k === "call");
      if (!valid) this.notes.add("error", "unsupported", `matrix ${row.name}`, row.line, row.text);
      return valid;
    }).map(row => {
      const find = (name: string) => row.body?.find(entry => entry.name === name);
      return { name: this.plain(find("name")?.args[0]), values: (find("values") ?? find("notValues"))?.args.map(value => this.plain(value)) ?? [], negated: !!find("notValues") };
    });
    const part = (name: string) => item.body?.find(row => row.name === name);
    this.unread(item.body ?? []);
    for (const axis of pairs(part("axes")?.body)) { axes[axis.name] = axis.values; inner.env[axis.name] = `\${{ matrix.${axis.name} }}`; }
    let exclude: Dict[] = [];
    for (const rule of part("excludes")?.body ?? []) {
      let rows: Dict[] = [{}];
      for (const axis of pairs(rule.body)) {
        const values = axis.negated ? (own(axes, axis.name) ?? []).filter(value => !axis.values.includes(value)) : axis.values;
        rows = rows.flatMap(row => values.map(value => ({ ...row, [axis.name]: value }))).slice(0, 200);
      }
      exclude = [...exclude, ...rows];
    }
    const environment = part("environment"); if (environment) this.environment(environment.body ?? [], inner);
    const when = part("when"); if (when) inner.condition = combine(inner.condition, ...this.when(when.body ?? [], inner));
    this.tools(part("tools"));
    if (part("agent")) { const next = this.agentOf(part("agent")!, inner); if (next !== "none") agent = next; }
    const open = this.newJob(label, agent, needs);
    open.job.strategy = { "fail-fast": false, matrix: { ...axes, ...(exclude.length ? { exclude } : {}) } };
    for (const stage of part("stages")?.body ?? []) {
      const own = (name: string) => stage.body?.find(row => row.name === name);
      const nested = ["parallel", "matrix", "stages", "agent", "input"].find(own), title = this.plain(stage.args[0]);
      const child = { ...this.nest(inner), steps: open.job.steps!, prefix: title };
      if (nested) { this.emit(child, failingStep(this.notes, `matrix ${title}: ${nested}`, stage.line, stage.text), nested); continue; }
      if (own("environment")) this.environment(own("environment")!.body ?? [], child);
      if (own("when")) child.condition = combine(child.condition, ...this.when(own("when")!.body ?? [], child));
      this.steps(own("steps")?.body ?? [], child);
      if (own("post")) this.post(own("post")!, child, true);
    }
    if (part("post")) this.post(part("post")!, { ...inner, steps: open.job.steps!, prefix: "Post" }, true);
    return [open.id];
  }
  private status(name: string): Expr | undefined {
    return { always: call("always"), cleanup: call("always"), success: lit(true), failure: call("failure"), aborted: call("cancelled"), unsuccessful: or(call("failure"), call("cancelled")) }[name];
  }
  private post(item: Statement, scope: Scope, shared: boolean) {
    for (const block of item.body ?? []) {
      const status = this.status(block.name);
      if (!status) { this.notes.add("error", "unsupported", `post ${block.name}`, block.line, block.text); continue; }
      if (shared && !isTrue(status)) this.notes.add("info", "postApprox", scope.prefix, block.line);
      this.steps(block.body ?? [], this.nest(scope, { condition: combine(status, scope.condition), prefix: `${scope.prefix} / post` }));
    }
  }
  private pipelinePost(item: Statement, scope: Scope) {
    const jobs = [...this.wf.jobs].filter(([, job]) => !job["ferry-approval"]);
    if (jobs.length === 1 && jobs[0]) {
      this.post(item, { ...scope, steps: jobs[0][1].steps!, prefix: "Pipeline" }, false);
      return;
    }
    const all = [...this.wf.jobs.keys()];
    for (const block of item.body ?? []) {
      const status = this.status(block.name);
      if (!status) { this.notes.add("error", "unsupported", `post ${block.name}`, block.line, block.text); continue; }
      const probe: Step[] = [];
      this.steps(block.body ?? [], { ...this.nest(scope), steps: probe, prefix: "" });
      if (!probe.length) continue;
      const open = this.newJob(`post_${block.name}`, this.agentNone ? undefined : this.agent, all);
      const condition = ifValue(this.notes, status, block.line);
      if (condition) open.job.if = condition;
      open.job.steps!.push(...probe);
    }
  }

  // Scripted
  private hasNode(items: Statement[] | undefined): boolean {
    return (items ?? []).some(item => item.name === "node" || this.hasNode(item.body) || this.hasNode(item.other) || [...item.named.values()].some(value => value.k === "closure" && this.hasNode(value.body)));
  }
  private scripted(items: Statement[], flow: Flow, scope: Scope) {
    this.implicitCheckout = false;
    for (const item of items) {
      const label = scope.prefix || "Pipeline";
      if (item.name === "node" && item.body) {
        const open = this.newJob(label === "Pipeline" ? "Build" : label, { runsOn: this.labels(this.plain(item.args[0]), item.line) }, flow.needs, false);
        this.steps(item.body, { ...this.nest(scope), steps: open.job.steps!, prefix: "" });
        flow.needs = [open.id];
      } else if (item.name === "stage" && item.body && (this.hasNode(item.body) || item.body.some(row => row.name === "input"))) this.scripted(item.body, flow, this.nest(scope, { prefix: this.plain(item.args[0]) }));
      else if (WRAPPERS.has(item.name) && item.body) this.scripted(item.body, flow, scope);
      else if (item.name === "timeout" && item.body) { this.timeoutMinutes = this.duration(item); this.scripted(item.body, flow, scope); }
      else if (item.name === "input") flow.needs = [this.wf.approval(scope.prefix || this.plain(item.args[0]) || this.arg(item, "message") || "Approval", flow.needs, item.line)];
      else if (item.name === "parallel" && [...item.named.values()].some(value => value.k === "closure" && this.hasNode(value.body))) {
        const ends: string[] = [];
        for (const [name, branch] of item.named) {
          if (branch.k !== "closure") { this.notes.add("info", "ignored", name, item.line); continue; }
          const child: Flow = { needs: flow.needs };
          this.scripted(branch.body, child, this.nest(scope, { prefix: name }));
          ends.push(...child.needs);
        }
        flow.needs = [...new Set(ends)];
      } else if (item.k === "assign") this.assign(item, scope);
      else if (item.name === "properties") this.properties(item);
      else if (item.text.startsWith("@") || item.name === "_" || item.name === "import" || item.name === "library") this.outside(item);
      else {
        const steps: Step[] = [];
        this.steps([item], { ...this.nest(scope), steps });
        if (steps.length) { const open = this.newJob(label, undefined, flow.needs, false); open.job.steps!.push(...steps); flow.needs = [open.id]; }
      }
    }
  }
  private properties(item: Statement) {
    const rows = item.args[0]?.k === "list" ? item.args[0].items : [];
    const statement = (value: Value): Statement | undefined => value.k === "call" ? { k: "call", name: value.name, args: value.args, named: value.named, line: item.line, text: value.name } : undefined;
    for (const row of rows) {
      const inner = row.k === "call" && row.args[0]?.k === "list" ? row.args[0].items.map(statement) : [];
      if (row.k === "call" && row.name === "parameters") for (const parameter of inner) { if (parameter) this.parameter(parameter); }
      else if (row.k === "call" && row.name === "pipelineTriggers") for (const trigger of inner) { if (trigger?.name === "cron") this.addCron(this.plain(trigger.args[0]), item.line); else this.notes.add("warning", "unsupported", trigger?.name ?? "trigger", item.line); }
      else this.notes.add("info", "ignored", this.plain(row), item.line);
    }
  }

  // Steps
  private assign(item: Statement, scope: Scope) {
    const name = item.name.replace(/^env\./, ""), global = item.name.startsWith("env.");
    const quiet = item.value!;
    if (["str", "num", "bool"].includes(quiet.k)) {
      const text = this.text(quiet, scope, item.line);
      if (text !== undefined) {
        const safe = safeValue(this.notes, name, text, item.line);
        if (global) { scope.env[name] = safe; this.env[name] = safe; } else scope.local[name] = safe;
        return;
      }
    }
    this.emit(scope, failingStep(this.notes, item.name, item.line, item.text), item.name);
  }
  private emit(scope: Scope, step: Step, label: string, line?: number) {
    const condition = scope.condition && ifValue(this.notes, scope.condition, line);
    const name = label.split("\n").map(row => row.trim()).find(row => row && !row.startsWith("#")) ?? "Script";
    // An expression in a name would be evaluated, and ` / ` separates stages.
    const title = String(step.name ?? name).replace(/\$\{\{\s*([^}]*?)\s*\}\}/g, "$1").replaceAll(" / ", "/").slice(0, 60);
    scope.steps.push({
      ...step, name: scope.prefix ? `${scope.prefix} / ${title}` : title,
      ...(condition ? { if: condition } : {}), ...(scope.directory && step.run ? { "working-directory": scope.directory } : {}),
      ...(scope.allowFailure ? { "continue-on-error": true } : {}), ...(scope.timeout ? { "timeout-minutes": scope.timeout } : {}),
    });
  }
  /** Environment a script needs that Actions does not provide under the same name. */
  scriptEnv(script: string, scope: Scope): Record<string, string> {
    const env = dict<string>();
    for (const [name, value] of Object.entries(scope.env)) if (own(this.wf.env, name) !== value) env[name] = value;
    for (const name of usedVariables(script)) {
      if (own(scope.env, name) !== undefined) continue;
      const pair = /^(.*)_(USR|PSW)$/.exec(name), credential = pair && own(this.credentialPairs, pair[1]!);
      const path = predefined.jenkins.get(name);
      if (credential) { env[name] = secretRef(`${credential}_${pair![2]}`); this.notes.add("warning", "secretRef", secretName(`${credential}_${pair![2]}`)); }
      else if (own(this.params, name)) env[name] = own(this.params, name)!;
      else if (path) env[name] = `\${{ ${path} }}`;
      else if (isUnmapped("jenkins", name)) this.notes.add("warning", "variableUnknown", name);
    }
    return env;
  }
  run(script: string, scope: Scope, shell?: string, label?: string, line?: number) {
    const body = safeScript(this.notes, script, line).replace(/^\s*\n/, "").replace(/\s+$/, ""), indent = Math.min(...body.split("\n").filter(row => row.trim()).map(row => /^\s*/.exec(row)![0].length));
    const text = Number.isFinite(indent) ? body.split("\n").map(row => row.slice(indent)).join("\n") : body;
    if (!text.trim()) return;
    const kind = shell ?? shebangShell(this.notes, text, line);
    this.emit(scope, { ...(label ? { name: label } : {}), ...(kind ? { shell: kind } : {}), env: this.scriptEnv(text, scope), run: text }, text, line);
  }
  freestyleScope(job: Job, env: Record<string, string> = {}): Scope { return { ...this.scope(job.steps!, ""), env: dict([...Object.entries(this.env), ...Object.entries(env)]) }; }

  /** Options of a converted step that have no counterpart. */
  private extras(item: Statement, known: string) { for (const name of item.named.keys()) if (!known.split(" ").includes(name)) this.notes.add("info", "ignored", `${item.name} ${name}`, item.line); }
  private steps(items: Statement[], scope: Scope) {
    for (const item of items) {
      const options = own(OPTIONS, item.name);
      if (options !== undefined && item.k === "call") this.extras(item, options);
      const fail = (name = item.name) => this.emit(scope, failingStep(this.notes, name, item.line, item.text), name);
      if (item.k === "assign") { this.assign(item, scope); continue; }
      if (item.k === "if") {
        const condition = this.condition(item.condition!, scope);
        this.steps(item.body!, this.nest(scope, { condition: combine(scope.condition, condition) }));
        if (item.other) this.steps(item.other, this.nest(scope, { condition: combine(scope.condition, condition.k === "bad" ? condition : not(condition)) }));
        continue;
      }
      if (item.k === "raw") { if (item.name !== "_") fail(item.text.split("\n")[0]!.slice(0, 60)); continue; }
      const first = item.args[0], body = item.body;
      switch (item.name) {
        case "sh": case "bat": case "powershell": case "pwsh": {
          const script = this.text(first ?? item.named.get("script"), scope, item.line);
          if (script === undefined) { fail(); break; }
          this.run(script, this.arg(item, "returnStatus") === "true" ? { ...scope, allowFailure: true } : scope, SHELLS[item.name], this.arg(item, "label") || undefined, item.line); break;
        }
        case "echo": case "println": case "print": {
          const message = this.text(first ?? item.named.get("message"), scope, item.line);
          if (message === undefined) { this.notes.add("warning", "unsupported", "echo", item.line, item.text); break; }
          this.emit(scope, { run: `echo '${message.replaceAll("'", "'\\''")}'` }, `echo ${message}`, item.line); break;
        }
        case "error": this.emit(scope, { run: `echo '${this.plain(first).replaceAll("'", "'\\''")}'\nexit 1` }, "error", item.line); break;
        case "sleep": this.emit(scope, { run: `sleep ${Number(this.plain(first ?? item.named.get("time"))) * ({ MINUTES: 60, HOURS: 3600 }[this.arg(item, "unit")] ?? 1) || 1}` }, "sleep", item.line); break;
        case "checkout": case "git": this.checkout(item, scope); break;
        case "dir": {
          const path = this.text(first ?? item.named.get("path"), scope, item.line);
          if (path === undefined || !body) { fail(); break; }
          this.steps(body, this.nest(scope, { directory: scope.directory && !/^[/$]/.test(path) ? `${scope.directory}/${path}` : path })); break;
        }
        case "withEnv": {
          const rows = first?.k === "list" ? first.items.map(row => this.text(row, scope, item.line)) : [];
          if (!body || !rows.length || rows.some(row => !row?.includes("=") || row.startsWith("PATH+"))) { fail(); break; }
          const inner = this.nest(scope);
          for (const row of rows as string[]) { const at = row.indexOf("="); inner.env[row.slice(0, at)] = safeValue(this.notes, row.slice(0, at), row.slice(at + 1), item.line); }
          this.steps(body, inner); break;
        }
        case "withCredentials": this.credentials(item, scope, () => fail()); break;
        case "timeout": {
          const limit = this.duration(item);
          if (!body) { fail(); break; }
          if (!limit) this.notes.add("warning", "unsupported", "timeout", item.line); else if (body.length > 1) this.notes.add("warning", "timeoutPerStep", scope.prefix, item.line);
          this.steps(body, this.nest(scope, limit ? { timeout: limit } : {})); break;
        }
        case "retry": if (!body) { fail(); break; } this.notes.add("warning", "retry", `retry ${this.plain(first ?? item.named.get("count"))}`, item.line); this.steps(body, scope); break;
        case "catchError": case "warnError": if (!body) { fail(); break; } this.steps(body, this.nest(scope, { allowFailure: true })); break;
        case "lock": if (!body) { fail(); break; } this.notes.add("warning", "unsupported", `lock ${this.plain(first ?? item.named.get("resource"))}`, item.line); this.steps(body, scope); break;
        case "stage": {
          const prefix = scope.prefix ? `${scope.prefix} / ${this.plain(first)}` : this.plain(first), before = scope.steps.length;
          this.steps(body ?? [], this.nest(scope, { prefix }));
          if (scope.steps.length === before + 1) scope.steps[before]!.name = prefix;
          break;
        }
        case "parallel":
          this.notes.add("warning", "orderStricter", scope.prefix || "parallel", item.line);
          for (const [name, branch] of item.named) if (branch.k === "closure") this.steps(branch.body, this.nest(scope, { prefix: scope.prefix ? `${scope.prefix} / ${name}` : name }));
          break;
        case "archiveArtifacts": case "archive": this.archive(this.text(first?.k === "str" ? first : item.named.get("artifacts"), scope, item.line) ?? "", this.arg(item, "excludes"), this.arg(item, "allowEmptyArchive") === "true", scope, item.line); break;
        case "stash": {
          const name = this.arg(item, "name") || this.plain(first), files = (this.arg(item, "includes") || "**").split(",").map(row => row.trim());
          this.stashes[name] = artifactRoot(files);
          this.emit(scope, uploadStep(name, files, { overwrite: true }), "stash", item.line); break;
        }
        case "unstash": { const name = this.arg(item, "name") || this.plain(first), root = own(this.stashes, name) ?? "."; this.emit(scope, downloadStep(name, scope.directory ? `${scope.directory}/${root}` : root), "unstash", item.line); break; }
        case "junit": this.report(this.text(first?.k === "str" ? first : item.named.get("testResults"), scope, item.line) ?? "", scope, "junit", item.line); break;
        case "publishHTML": {
          const target = item.named.get("target") ?? first, entries = target?.k === "map" ? new Map(target.entries) : item.named;
          const path = this.plain(entries.get("reportDir")); if (path) this.report(path, scope, "publishHTML", item.line); else fail(); break;
        }
        case "fileExists": case "pwd": case "isUnix": this.notes.add("info", "ignored", item.name, item.line); break;
        default:
          if (WRAPPERS.has(item.name) && body) this.steps(body, scope);
          else if (TOOLS.has(item.name)) { this.notes.add("warning", "tool", `${item.name} ${this.plain(first)}`, item.line); if (body) this.steps(body, scope); }
          else if (NOTIFY.has(item.name)) this.notes.add("warning", "notification", item.name, item.line, item.name);
          else if (HARMLESS.has(item.name) && !body) this.notes.add("info", "ignored", item.name, item.line);
          else fail();
      }
    }
  }
  private stashes = dict<string>();
  archive(paths: string, excludes: string, allowEmpty: boolean, scope: Scope, line?: number) {
    const files = [...paths.split(","), ...excludes.split(",").filter(Boolean).map(row => `!${row.trim()}`)].map(row => row.trim()).filter(Boolean).map(row => scope.directory ? row.replace(/^!?/, mark => `${mark}${scope.directory}/`) : row);
    if (!files.length) { this.emit(scope, failingStep(this.notes, "archiveArtifacts", line), "archiveArtifacts"); return; }
    const count = this.wf.jobs.size > 1 || scope.steps.some(step => String(step.uses).startsWith("actions/upload-artifact")) ? `-${++this.archives}` : "";
    this.emit(scope, uploadStep(`artifacts${count}`, files, { "if-no-files-found": allowEmpty ? "ignore" : "error" }), "archiveArtifacts", line);
  }
  private archives = 0;
  report(paths: string, scope: Scope, kind: string, line?: number) {
    this.notes.add("warning", "report", `${kind} ${paths}`, line);
    this.emit(scope, uploadStep(`${kind === "junit" ? "junit" : "report"}-${++this.counters.report}`, paths.split(",").map(row => row.trim()).filter(Boolean), { "if-no-files-found": "warn" }), kind, line);
  }
  private checkout(item: Statement, scope: Scope) {
    const first = item.args[0];
    if (item.name === "checkout" && first?.k === "path" && first.name === "scm") {
      if (scope.steps.some(step => String(step.uses).startsWith("actions/checkout")) && !scope.directory) return;
      this.notes.add("info", "checkoutBind", String(this.scm.repository ?? ""), item.line);
      this.emit(scope, checkoutStep({ ...this.scm, ...(scope.directory ? { path: scope.directory } : {}) }), "checkout", item.line); return;
    }
    let url = "", branch = "";
    if (item.name === "git") { url = this.arg(item, "url") || (first?.k === "str" ? this.plain(first) : ""); branch = this.arg(item, "branch"); }
    else {
      const seek = (value: Value | undefined, depth = 0): void => {
        if (!value || depth > 8) return;
        const entries: [string, Value][] = value.k === "map" ? value.entries : value.k === "call" ? [...value.named] : [];
        for (const [key, inner] of entries) { if (key === "url") url ||= this.plain(inner); else if (key === "name" && inner.k === "str") branch ||= this.plain(inner); else seek(inner, depth + 1); }
        if (value.k === "list") value.items.forEach(inner => seek(inner, depth + 1)); else if (value.k === "call") value.args.forEach(inner => seek(inner, depth + 1));
      };
      seek(first ?? { k: "map", entries: [...item.named] });
    }
    if (!url) { this.emit(scope, failingStep(this.notes, item.name, item.line, item.text), item.name); return; }
    this.emit(scope, checkoutStep({ ...scmOf(this.notes, url, branch, item.line), ...(scope.directory ? { path: scope.directory } : {}) }), "checkout", item.line);
  }
  private credentials(item: Statement, scope: Scope, fail: () => void) {
    const rows = item.args[0]?.k === "list" ? item.args[0].items : item.args;
    const inner = this.nest(scope);
    if (!item.body || !rows.length) { fail(); return; }
    for (const row of rows) {
      if (row.k !== "call") { fail(); return; }
      const id = this.plain(row.named.get("credentialsId")), variable = this.arg(row, "variable");
      if (!this.binding(row.name, id, { variable, user: this.arg(row, "usernameVariable"), password: this.arg(row, "passwordVariable") }, inner, item.line)) { fail(); return; }
    }
    this.steps(item.body, inner);
  }
  binding(kind: string, id: string, names: { variable: string; user: string; password: string }, scope: Scope, line?: number): boolean {
    const set = (name: string, secret: string) => { if (name) { scope.env[name] = secretRef(secret); this.notes.add("warning", "secretRef", secretName(secret), line); } };
    if (!id) return false;
    if (kind === "string" || kind === "usernameColonPassword") set(names.variable, id);
    else if (kind === "usernamePassword") { set(names.user, `${id}_USR`); set(names.password, `${id}_PSW`); }
    else if (kind === "file" && names.variable) {
      const target = `\${{ runner.temp }}/${secretName(id).toLowerCase()}`;
      this.notes.add("warning", "secretRef", secretName(id), line);
      this.emit(scope, { name: `Write ${names.variable}`, env: { SECRET_FILE_CONTENT: secretRef(id), SECRET_FILE_PATH: target }, run: "umask 077\nprintf '%s' \"$SECRET_FILE_CONTENT\" > \"$SECRET_FILE_PATH\"" }, "secret file", line);
      scope.env[names.variable] = target;
    } else return false;
    return true;
  }
}

/** Repository and branch for a checkout step. Credentials in the URL are dropped. */
export function scmOf(notes: Notes, url: string, branch: string, line?: number): Dict {
  const clean = url.replace(/^([a-z][a-z0-9+.-]*:\/\/)[^/@\s]*@/i, (all, scheme: string) => /^ssh/i.test(scheme) ? all.replace(/:[^/@]*@/, "@") : scheme);
  notes.add("warning", "checkoutBind", clean, line);
  const ref = branch.replace(/^(refs\/heads\/|\*\/|origin\/)/, "");
  return { repository: clean, ...(ref && !/[*$]/.test(ref) ? { ref } : {}) };
}

const ALIASES: Record<string, string> = { "@yearly": "H H 1 1 *", "@annually": "H H 1 1 *", "@monthly": "H H H * *", "@weekly": "H H * * H", "@daily": "H H * * *", "@midnight": "H H(0-2) * * *", "@hourly": "H * * * *" };
/** `H` spreads jobs over time by hashing their name; a fixed number keeps the frequency. */
export function jenkinsCron(spec: string): string | undefined {
  const fields = (own(ALIASES, spec) ?? spec).split(/\s+/);
  if (fields.length !== 5) return;
  const start = [7, 2, 5, 1, 3], range: [number, number][] = [[0, 59], [0, 23], [1, 28], [1, 12], [0, 6]];
  const result = fields.map((field, index) => field.split(",").map(part => {
    const hash = /^H(?:\((\d+)-(\d+)\))?(?:\/(\d+))?$/.exec(part);
    if (!hash) return /^[\d*/A-Za-z-]+$/.test(part) && !part.includes("H") ? part : undefined;
    const [low, high] = hash[1] ? [Number(hash[1]), Number(hash[2])] : range[index]!;
    if (hash[3]) return `${low + Math.min(start[index]!, Number(hash[3]) - 1, high - low)}-${high}/${hash[3]}`;
    return String(low + start[index]! % (high - low + 1));
  }));
  return result.some(parts => parts.includes(undefined)) ? undefined : result.map(parts => parts.join(",")).join(" ");
}
