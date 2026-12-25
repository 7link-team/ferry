import { isFalse, isTrue, type Expr } from "./expression";
import { downloaded, isJunit, levels, pathsOf, plan, shellMode, stricter, supported, uploads, Variables, type OutJob, type OutStep } from "./export-plan";
import { dict, own, str, type ConvertResult } from "./types";
import { Notes } from "./workflow";

const single = (value: string) => value.includes("\n") ? `'''${value.replaceAll("\\", "\\\\").replaceAll("'''", "\\'\\'\\'").replace(/'$/, "\\'")}'''` : `'${value.replaceAll("\\", "\\\\").replaceAll("'", "\\'")}'`;
const indent = (lines: string[]) => lines.map(line => line ? `    ${line}` : line);
const block = (head: string, lines: string[]) => [`${head} {`, ...indent(lines), "}"];
/** Text lines of a multi-line string must not be indented with the code around them. */
const HOLD = "\u0001";

export function exportJenkins(source: string): ConvertResult {
  const notes = new Notes(), variables = new Variables("jenkins", notes), model = plan(source, notes, "irregular"), jobs = model.jobs, sent = uploads(jobs);
  /** Credentials the pipeline declares for all stages. */
  const pairs = new Set<string>();
  const held: string[] = [], inputs = new Set(model.inputs.map(input => input.name));
  const literal = (value: string) => { const text = single(value); if (!text.includes("\n")) return text; held.push(text); return `${HOLD}${held.length - 1}${HOLD}`; };
  const place = (path: string, name: string) => path.startsWith("inputs.") || path.startsWith("github.event.inputs.") || (inputs.has(name) && !path.startsWith("env.")) ? `params.${name}` : `env.${name}`;
  /** A config value: plain text single quoted, with variables a GString. */
  const config = (value: string, where: string): string => {
    if (!value.includes("${{")) return literal(value);
    declare(value);
    const text = variables.text(value.replace(/["\\]|\$(?!\{\{)/g, "\\$&").replaceAll("\n", "\\n"), "config", (name, path) => `\${${place(path, name)}}`);
    if (text === undefined) { notes.add("error", "unsupported", where); return "''"; }
    return `"${text}"`;
  };
  /** Secrets inside longer text: Jenkins only offers them as variables declared up front. */
  const declare = (text: string) => { for (const [, name] of text.matchAll(/\$\{\{[^}]*?\bsecrets\.(\w+)/g)) { const pair = /^(.+)_(USR|PSW)$/.exec(name!); pairs.add(pair?.[1] ?? name!); } };
  const secretOf = (value: string) => /^\$\{\{\s*secrets\.(\w+)\s*\}\}$/.exec(value.trim())?.[1];
  /** `NAME = value` lines; Jenkins resolves credentials by id. */
  const environment = (values: Record<string, string>, where: string): string[] => Object.entries(values).flatMap(([name, value]) => {
    const secret = secretOf(value);
    if (!secret && variables.identity(name, value)) return [];
    if (!secret) return [`${name} = ${config(value, `${where} ${name}`)}`];
    const pair = /^(.+)_(USR|PSW)$/.exec(secret);
    notes.add("warning", "secretRef", pair?.[1] ?? secret);
    if (!pair) return [`${name} = credentials(${single(secret)})`];
    pairs.add(pair[1]!);
    return name === secret ? [] : [`${name} = "\${env.${secret}}"`];
  });
  const condition = (e: Expr, where: string): string => {
    if (isFalse(e)) return "false";
    // Jenkins has no single value for what started a build, so such a condition stays closed.
    if (!supported(e, variables) || JSON.stringify(e).includes('"github.event_name"')) { notes.add("error", "conditionClosed", where); return "false"; }
    const value = (part: Expr): string => part.k === "lit" ? typeof part.v === "string" ? single(part.v) : String(part.v) : part.k === "ref" ? part.path === "github.ref_type" ? (notes.add("error", "conditionClosed", `${where}: ${part.path}`), "null") : place(part.path, variables.name(part.path)!) : "null";
    const print = (part: Expr): string => {
      switch (part.k) {
        case "lit": return String(Boolean(part.v));
        case "ref": return value(part);
        case "not": return `!(${print(part.e)})`;
        case "call": return `${value(part.args[0]!)}.${part.name}(${value(part.args[1]!)})`;
        case "bin": {
          if (part.op === "==" || part.op === "!=") {
            if (part.l.k === "ref" && part.l.path === "github.ref_type" && part.r.k === "lit") return (part.r.v === "tag") === (part.op === "==") ? "env.TAG_NAME != null" : "env.TAG_NAME == null";
            return `${value(part.l)} ${part.op} ${value(part.r)}`;
          }
          const side = (inner: Expr) => inner.k === "bin" && ["&&", "||"].includes(inner.op) && inner.op !== part.op ? `(${print(inner)})` : print(inner);
          return `${side(part.l)} ${part.op} ${side(part.r)}`;
        }
        default: return "false";
      }
    };
    if (JSON.stringify(e).includes('"github.ref_name"')) notes.add("info", "renamed", "github.ref_name → BRANCH_NAME (Multibranch)");
    return print(e);
  };
  const agent = (job: OutJob | undefined): string[] => {
    if (!job) return ["agent any"];
    const label = job.labels.join(" && ");
    if (label) notes.add("info", "labels", label);
    if (job.image) return block("agent", block("docker", [`image ${config(job.image, "container")}`, ...(job.options ? [`args ${config(job.options, "container options")}`] : []), ...(label ? [`label ${single(label)}`] : [])]));
    return label ? [`agent { label ${single(label)} }`] : ["agent any"];
  };

  function command(step: OutStep, job: OutJob, label: string, shared: Record<string, string>): string[] {
    let lines: string[];
    const error = (text: string) => [`error ${single(`Not converted: ${text}`)}`];
    if (step.kind === "checkout") {
      const url = str(step.with.repository), ref = str(step.with.ref);
      lines = url && /^(https?:\/\/|ssh:\/\/|git@)/.test(url) ? [`git ${ref ? `branch: ${config(ref, "ref")}, ` : ""}url: ${config(url, "repository")}`] : ["checkout scm"];
      if (url) notes.add("warning", "checkoutBind", url); else notes.add("info", "checkoutBind");
      for (const key of ["fetch-depth", "submodules"]) if (step.with[key] !== undefined) notes.add("warning", "unsupported", `checkout ${key}`);
      if (step.with.path) lines = block(`dir(${config(str(step.with.path), "path")})`, lines);
    } else if (step.kind === "upload") {
      const name = str(step.with.name) || "artifact", paths = pathsOf(step), include = paths.filter(path => !path.startsWith("!")).join(","), exclude = paths.filter(path => path.startsWith("!")).map(path => path.slice(1)).join(",");
      const wanted = jobs.some(other => other.steps.some(item => item.kind === "download" && downloaded(item, sent).includes(name)));
      const pattern = (value: string) => value.split(",").map(path => path.endsWith("/") ? `${path}**` : path).join(",");
      lines = [];
      if (isJunit(name)) lines.push(`junit ${config(include, "junit")}`);
      else if (!step.with.overwrite) lines.push(`archiveArtifacts artifacts: ${config(pattern(include), "artifacts")}${exclude ? `, excludes: ${config(exclude, "excludes")}` : ""}${step.with["if-no-files-found"] === "error" ? "" : ", allowEmptyArchive: true"}`);
      if (wanted || step.with.overwrite) lines.push(`stash name: ${config(name, "stash")}, includes: ${config(pattern(include), "stash")}`);
    } else if (step.kind === "download") {
      const found = downloaded(step, sent);
      lines = found.flatMap(name => {
        const origin = sent.get(name)!, path = str(step.with.path) || ".";
        if (origin.root !== path) notes.add("error", "artifactPath", `${name}: ${path} ≠ ${origin.root}`);
        return [`unstash ${config(name, "unstash")}`];
      });
      if (!found.length) { notes.add("error", "failing", `${step.name}: ${str(step.with.name)}`); lines = error(step.name); }
    } else if (step.kind === "cache") { notes.add("warning", "unsupported", `${job.name}: cache`); return []; }
    else if (step.kind === "fail") lines = error(`${step.name}: ${step.script}`);
    else {
      const mode = shellMode(step.shell);
      let script = mode === "python" ? step.script.includes("${{") ? undefined : `python3 - <<'FERRY_PYTHON'\n${step.script.trimEnd()}\nFERRY_PYTHON` : mode && variables.script(step, mode);
      if (script === undefined) { if (!mode) notes.add("error", "shell", step.shell); notes.add("error", "failing", step.name); return error(step.name); }
      script = script.trimEnd(); declare(step.script);
      const kind = mode === "cmd" ? "bat" : mode === "pwsh" ? step.shell : "sh", first = script.trim().split("\n")[0]!.trim().slice(0, 60);
      lines = [label && label !== first ? `${kind} label: ${single(label)}, script: ${literal(script)}` : `${kind} ${literal(script)}`];
      const env = dict([...Object.entries(variables.implied(step.script, { ...job.env, ...step.env })), ...Object.entries(step.env)].filter(([name, value]) => own(shared, name) !== value));
      const secrets = Object.entries(env).filter(([, value]) => secretOf(value)), plain = Object.entries(env).filter(([name, value]) => !secretOf(value) && !variables.identity(name, value));
      if (plain.length) lines = block(`withEnv([${plain.map(([name, value]) => config(`${name}=${value}`, `env ${name}`)).join(", ")}])`, lines);
      if (secrets.length) {
        const users = new Map<string, string[]>(), rows: string[] = [];
        for (const [name, value] of secrets) {
          const id = secretOf(value)!, pair = /^(.+)_(USR|PSW)$/.exec(id);
          notes.add("warning", "secretRef", pair?.[1] ?? id);
          if (pair) users.set(pair[1]!, [...users.get(pair[1]!) ?? [], `${pair[2] === "USR" ? "usernameVariable" : "passwordVariable"}: ${single(name)}`]);
          else rows.push(`string(credentialsId: ${single(id)}, variable: ${single(name)})`);
        }
        for (const [id, names] of users) {
          // The binding needs both names, also when a script reads only one.
          const missing = names.length > 1 ? [] : [names[0]!.startsWith("username") ? `passwordVariable: ${single(`${id}_PSW`)}` : `usernameVariable: ${single(`${id}_USR`)}`];
          rows.push(`usernamePassword(credentialsId: ${single(id)}, ${[...names, ...missing].sort().reverse().join(", ")})`);
        }
        lines = block(`withCredentials([${rows.join(", ")}])`, lines);
      }
    }
    if (step.directory && step.kind === "run") lines = block(`dir(${config(step.directory, "working-directory")})`, lines);
    if (step.timeout) lines = block(`timeout(time: ${step.timeout}, unit: 'MINUTES')`, lines);
    if (step.allow) lines = block("catchError(buildResult: 'SUCCESS', stageResult: 'UNSTABLE')", lines);
    return lines;
  }
  const guarded = (step: OutStep, lines: string[], shared: string) => JSON.stringify(step.when) === shared || !lines.length ? lines : block("script", block(`if (${condition(step.when, step.name)})`, lines));

  /** Stages of one job, from the `Stage / step` names an import writes. */
  function groups(job: OutJob) {
    const result: { name: string; steps: { step: OutStep; label: string }[]; post: { step: OutStep; label: string }[] }[] = [], post: { step: OutStep; label: string }[] = [];
    const parent = (name: string) => name.includes(" / ") ? name.slice(0, name.lastIndexOf(" / ")) : name, own = job.steps.filter(step => !step.status);
    const rest = own.filter(step => step.name !== "Checkout"), whole = rest.length > 0 && rest.every(step => step.name === job.name || parent(step.name) === job.name);
    // Stages nested in a job's stage carry its name in front.
    const nested = !whole && job.steps.length > 1 && job.steps.every(step => step.name.startsWith(`${job.name} / `));
    for (const step of job.steps) {
      if (whole && !step.status) {
        if (!result.length) result.push({ name: job.name, steps: [], post: [] });
        result[0]!.steps.push({ step, label: step.name === job.name ? "" : step.name.slice(step.name.lastIndexOf(" / ") + (step.name.includes(" / ") ? 3 : 1)) }); continue;
      }
      const parts = (nested ? step.name.slice(job.name.length + 3) : step.name).split(" / "), at = parts.lastIndexOf("post");
      if (step.status) {
        const target = at > 0 ? result.find(group => group.name === parts.slice(0, at).join(" / ")) : undefined;
        (target?.post ?? post).push({ step, label: parts.at(-1)! }); continue;
      }
      const name = parts.length > 1 ? parts.slice(0, -1).join(" / ") : parts[0]!, label = parts.length > 1 ? parts.at(-1)! : "", last = result.at(-1);
      if (last?.name === name) last.steps.push({ step, label }); else { let title = name, index = 2; while (result.some(group => group.name === title)) title = `${name} ${index++}`; result.push({ name: title, steps: [{ step, label }], post: [] }); }
    }
    return { groups: result, post };
  }
  function postBlock(items: { step: OutStep; label: string }[], job: OutJob): string[] {
    if (!items.length) return [];
    const names: Record<string, string> = { always: "always", failure: "failure", cancelled: "aborted" }, lines: string[] = [];
    for (const status of ["always", "failure", "cancelled"]) {
      const rows = items.filter(item => item.step.status === status).flatMap(({ step, label }) => guarded(step, command(step, job, label, {}), JSON.stringify({ k: "lit", v: true })));
      if (rows.length) lines.push(...block(names[status]!, rows));
    }
    return lines.length ? block("post", lines) : [];
  }
  function stage(group: ReturnType<typeof groups>["groups"][number], job: OutJob, extra: string[]): string[] {
    const runs = group.steps.filter(item => item.step.kind === "run"), all = group.steps.map(item => JSON.stringify(item.step.when)), same = all.every(item => item === all[0]) ? all[0]! : JSON.stringify({ k: "lit", v: true });
    const shared = dict<string>();
    for (const [name, value] of Object.entries(runs[0]?.step.env ?? {})) if (!/_(USR|PSW)$/.test(secretOf(value) ?? "") && runs.every(item => own(item.step.env, name) === value)) shared[name] = value;
    const env = environment(shared, group.name), when = JSON.parse(same) as Expr;
    const lines = [...extra];
    if (!isTrue(when)) lines.push(...block("when", [`expression { ${condition(when, group.name)} }`]));
    if (env.length) lines.push(...block("environment", env));
    const steps = group.steps.flatMap(({ step, label }) => guarded(step, command(step, job, label, shared), same));
    lines.push(...block("steps", steps.length ? steps : ["echo 'No steps'"]), ...postBlock(group.post, job));
    return block(`stage(${single(group.name)})`, lines);
  }
  /** The job as one stage; `lifted` puts its parts at pipeline level instead. */
  function convert(job: OutJob, lifted: boolean): { head: string[]; stages: string[][]; post: string[] } {
    const parts = groups(job), head: string[] = [];
    if (job.concurrency) notes.add("warning", "unsupported", `${job.name}: concurrency`);
    if (job.environment) notes.add("info", "ignored", `${job.name}: environment ${job.environment.name}`);
    if (Object.keys(job.services).length) notes.add("error", "unsupported", `${job.name}: services ${Object.keys(job.services).join(", ")}`);
    if (job.allow) for (const group of parts.groups) for (const item of group.steps) item.step.allow = true;
    const when: string[] = [];
    if (job.status === "failure" || job.status === "cancelled") { notes.add("error", "conditionClosed", `${job.name}: ${job.status}()`); when.push("expression { false }"); }
    else {
      if (job.status === "always") notes.add("error", "postApprox", job.name);
      if (!isTrue(job.when)) when.push(`expression { ${condition(job.when, job.name)} }`);
    }
    if (when.length) head.push(...block("when", when));
    const env = environment(job.env, job.name);
    if (env.length && !lifted) head.push(...block("environment", env));
    if (job.timeout && !lifted) head.push(...block("options", [`timeout(time: ${job.timeout}, unit: 'MINUTES')`]));
    return { head, stages: parts.groups.map(group => stage(group, job, [])), post: postBlock(parts.post, job) };
  }
  function jobStage(job: OutJob): string[] {
    if (job.approval) { notes.add("info", "approval", job.name); return block(`stage(${single(job.name)})`, block("steps", [`input message: ${single(job.name)}`])); }
    const parts = convert(job, false), only = groups(job).groups;
    if (job.matrix) {
      const axes = Object.entries(job.matrix.axes).flatMap(([name, values]) => block("axis", [`name ${single(name)}`, `values ${values.map(single).join(", ")}`]));
      const kept = new Set(job.matrix.legs.map(leg => JSON.stringify(Object.entries(leg).sort()))), names = Object.entries(job.matrix.axes);
      const gone = names.reduce<Record<string, string>[]>((rows, [name, values]) => rows.flatMap(row => values.map(value => ({ ...row, [name]: value }))), [{}]).filter(leg => !kept.has(JSON.stringify(Object.entries(leg).sort())));
      const excludes = gone.flatMap(leg => block("exclude", Object.entries(leg).flatMap(([name, value]) => block("axis", [`name ${single(name)}`, `values ${single(value)}`]))));
      return block(`stage(${single(job.name)})`, block("matrix", [...agent(job), ...parts.head, ...block("axes", axes), ...(excludes.length ? block("excludes", excludes) : []), ...block("stages", parts.stages.flat()), ...parts.post]));
    }
    if (only.length === 1 && only[0]!.name === job.name) return stage(only[0]!, job, [...agent(job), ...parts.head]);
    return block(`stage(${single(job.name)})`, [...agent(job), ...parts.head, ...block("stages", parts.stages.length ? parts.stages.flat() : block("stage('No steps')", block("steps", ["echo 'No steps'"]))), ...parts.post]);
  }

  // Jobs that only run on a status are the pipeline's `post`.
  const finals = jobs.filter(job => job.status && !job.approval && !job.matrix && !jobs.some(other => other.needs.includes(job.id)) && isTrue(job.when) && job.steps.every(step => !step.status)), main = jobs.filter(job => !finals.includes(job));
  const rows = levels(main).filter(Boolean), alone = main.length === 1 && !main[0]!.approval && !main[0]!.matrix && isTrue(main[0]!.when) ? main[0]! : undefined;
  if (stricter(rows)) notes.add("warning", "orderStricter", main.filter(job => job.level > 0).map(job => job.name).join(", "));
  const body: string[] = [], stages: string[] = [], post: string[] = [];
  let options = ["skipDefaultCheckout()"];
  let globalEnv = model.env;
  if (alone) {
    const parts = convert(alone, true);
    stages.push(...parts.stages.flat()); post.push(...parts.post.slice(1, -1).map(line => line.slice(4)));
    if (alone.timeout) options = [...options, `timeout(time: ${alone.timeout}, unit: 'MINUTES')`];
    globalEnv = { ...globalEnv, ...alone.env };
  } else rows.forEach((row, index) => stages.push(...(row.length === 1 ? jobStage(row[0]!) : block(`stage('Parallel ${index + 1}')`, block("parallel", row.flatMap(jobStage))))));
  for (const status of ["always", "failure", "cancelled"]) {
    const found = finals.filter(job => job.status === status);
    if (!found.length) continue;
    // Pipeline-level post runs on the pipeline's agent, in a workspace of its own.
    const inner = found.flatMap(job => job.steps.flatMap(step => guarded(step, command({ ...step, env: { ...job.env, ...step.env } }, job, step.name.split(" / ").pop()!, {}), JSON.stringify({ k: "lit", v: true }))));
    post.push(...block({ always: "always", failure: "failure", cancelled: "aborted" }[status]!, inner));
    if (found.some(job => job.labels.length || job.image)) notes.add("warning", "postApprox", found.map(job => job.name).join(", "));
  }
  const env = environment(globalEnv, "env");
  body.push(...(alone ? agent(alone) : finals.length ? ["agent any"] : ["agent none"]));
  if (model.concurrency) options.push(model.concurrency.cancel ? "disableConcurrentBuilds(abortPrevious: true)" : "disableConcurrentBuilds()");
  body.push(...block("options", options));
  if (model.crons.length) body.push(...block("triggers", [`cron(${literal(model.crons.join("\n"))})`]));
  for (const event of ["push", "pull_request"]) if (model.events.includes(event)) notes.add("info", "triggerFerry", event);
  if (model.inputs.length) body.push(...block("parameters", model.inputs.map(input => {
    const rest = input.description ? `, description: ${single(input.description)}` : "", options = input.value ? [input.value, ...input.options.filter(option => option !== input.value)] : input.options;
    return input.type === "boolean" ? `booleanParam(name: ${single(input.name)}, defaultValue: ${input.value === "true"}${rest})` : input.type === "choice" ? `choice(name: ${single(input.name)}, choices: [${options.map(single).join(", ")}]${rest})` : `string(name: ${single(input.name)}, defaultValue: ${literal(input.value)}${rest})`;
  })));
  const globals = [...[...pairs].map(name => `${name} = credentials(${single(name)})`), ...env];
  if (globals.length) body.push(...block("environment", globals));
  body.push(...block("stages", stages));
  if (post.length) body.push(...block("post", post));
  const text = block("pipeline", body).join("\n").replace(new RegExp(`${HOLD}(\\d+)${HOLD}`, "g"), (_, index: string) => held[Number(index)]!);
  return { text: `${text}\n`, notes: notes.sorted() };
}
