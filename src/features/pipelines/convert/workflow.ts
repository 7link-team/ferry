import { stringify } from "yaml";
import { parseActions } from "../actions-workflow";
import { and, badText, call, isTrue, lit, not, parseCondition, printActions, type Expr } from "./expression";
import { dict, isDict, list, str, type ConvertResult, type Dict, type Note, type NoteCode, type NoteLevel, type NoteTarget } from "./types";

/** Notes are shown and copied, so they never carry credentials found in the source. */
export function redact(text: string): string {
  return text.replace(/:\/\/[^/@\s'"]+@/g, "://***@")
    .replace(/(pass(?:word|wd)?|secret|token|api_?key|access_?key|private_?key)(["']?\s*[=:]\s*)(?!\s*(?:\$|credentials\b))["']?[^\s"',;)]+["']?/gi, "$1$2***");
}
export class Notes {
  readonly items: Note[] = [];
  private seen = new Set<string>();
  add(level: NoteLevel, code: NoteCode, name = "", line?: number, snippet?: string): string {
    const label = redact(name).slice(0, 160);
    const id = `${code}\0${label}\0${["failing", "unsupported", "conditionClosed"].includes(code) ? line ?? "" : ""}`;
    if (this.seen.has(id)) return id;
    this.seen.add(id);
    const text = snippet && redact(snippet.trim().slice(0, 1000)).split("\n").slice(0, 4).join("\n").slice(0, 240);
    this.items.push({ id, level, code, name: label, ...(line ? { line } : {}), ...(text ? { snippet: text } : {}) });
    return id;
  }
  locate(id: string, target: NoteTarget) { const note = this.items.find(item => item.id === id); if (note) (note.targets ??= []).push(target); }
  /** Most serious first, source order within a level. */
  sorted(): Note[] {
    const rank = { error: 0, warning: 1, info: 2 };
    return [...this.items].sort((a, b) => rank[a.level] - rank[b.level]);
  }
}
const NOTE = "\u0001note";
export const failure = (notes: Notes): ConvertResult => ({ text: "", notes: notes.sorted() });

export const secretName = (id: string) => {
  const name = id.toUpperCase().replace(/[^A-Z0-9_]+/g, "_").replace(/^_+|_+$/g, "") || "SECRET";
  return /^\d/.test(name) || name.startsWith("GITHUB_") ? `S_${name}` : name;
};
export const secretRef = (id: string) => `\${{ secrets.${secretName(id)} }}`;
export const secretLike = /(PASS(WORD|WD)?|SECRET|TOKEN|PRIVATE_?KEY|API_?KEY|ACCESS_?KEY)$/i;
/** A literal in a variable named like a password is replaced by a secret of the same name. */
export function safeValue(notes: Notes, name: string, value: string, line?: number): string {
  if (!secretLike.test(name) || !value || /[$%{]/.test(value) || /^(true|false|\d{1,4})$/i.test(value)) return value;
  notes.add("warning", "literalSecret", secretName(name), line);
  return secretRef(name);
}

/** Passwords typed into a script become secret references too, as far as they can be recognised. */
export function safeScript(notes: Notes, script: string, line?: number): string {
  const secret = (name: string) => { notes.add("warning", "literalSecret", secretName(name), line); return secretRef(name); };
  return script
    .replace(/(?<![\w$])([A-Za-z_][\w.-]{0,80})=(["']?)([^\s"'$`;&|(){}<>]{4,})\2/g, (all, name: string, quote: string, value: string) => secretLike.test(name) && !/^\d+$|^(true|false|null|none)$/i.test(value) ? `${name}=${quote}${secret(name.replace(/^.*\./, ""))}${quote}` : all)
    .replace(/(--(?:[a-z]{1,20}-){0,3}(?:password|token|secret)[ \t]+)(["']?)([^\s"'$`;&|(){}<>-][^\s"'$`;&|(){}<>]{3,})\2/gi, (_, option: string, quote: string) => `${option}${quote}${secret(option.trim().replace(/^--/, ""))}${quote}`)
    .replace(/(:\/\/[^/@\s'"$:]{1,100}:)([^/@\s'"$]{1,200})@/g, (_, head: string) => `${head}${secret("URL_PASSWORD")}@`)
    .replace(/(\b(?:Bearer|Basic)[ \t]+)([A-Za-z0-9._~+/=-]{12,})/g, (_, head: string) => `${head}${secret("AUTHORIZATION")}`);
}

export type Step = Dict;
export type Job = Dict & { name?: string; needs?: string[]; steps?: Step[] };

export class Workflow {
  name = "";
  readonly env = dict<unknown>();
  readonly on = dict<unknown>();
  readonly inputs = dict<unknown>();
  readonly crons: string[] = [];
  readonly jobs = new Map<string, Job>();
  concurrency: unknown;
  constructor(readonly notes: Notes) {}

  id(label: string): string {
    let base = label.trim().toLowerCase().replace(/[^a-z0-9_-]+/g, "_").replace(/^[_-]+|[_-]+$/g, "").slice(0, 60) || "job";
    if (/^[\d-]/.test(base)) base = `job_${base}`;
    let id = base, n = 2;
    while (this.jobs.has(id)) id = `${base}_${n++}`;
    return id;
  }
  /** `hint` names the job when its label has no Latin letters. */
  add(label: string, job: Job, hint = label): string { const id = this.id(hint); this.jobs.set(id, { name: label, ...job }); return id; }
  approval(label: string, needs: string[], line?: number): string {
    this.notes.add("info", "approval", label, line);
    return this.add(label, { ...(needs.length ? { needs } : {}), "ferry-approval": true });
  }
  trigger(event: string, value: unknown = null) {
    this.on[event] = value;
    this.notes.add("info", "triggerFerry", event);
  }
  /** Placeholders carry the id of their note until every step has its final place. */
  private locate() {
    const place = (item: Dict, target: NoteTarget) => {
      if (typeof item[NOTE] === "string") { this.notes.locate(item[NOTE], target); delete item[NOTE]; }
      const at = typeof item.if === "string" ? item.if.indexOf(NOTE) : -1;
      if (at >= 0) { this.notes.locate((item.if as string).slice(at + NOTE.length), target); item.if = (item.if as string).slice(0, at); }
    };
    for (const [id, job] of this.jobs) {
      place(job, { job: id });
      if (job.steps) job.steps = job.steps.map((step, index) => { const copy = { ...step }; place(copy, { job: id, step: index }); return copy; });
      const labels = list(job["runs-on"]).map(str).filter(name => name !== "self-hosted").join(", ");
      if (labels) for (const note of this.notes.items) if (note.code === "labels" && note.name === labels) this.notes.locate(note.id, { job: id });
    }
  }
  /** Actions skips every job behind a skipped one; the other platforms just leave the skipped job out. */
  private runAfterSkipped() {
    const conditional = (id: string, seen = new Set<string>()): boolean => {
      if (seen.has(id)) return false; seen.add(id);
      return (this.jobs.get(id)?.needs ?? []).some(need => this.jobs.get(need)?.if !== undefined || conditional(need, seen));
    };
    const affected = [...this.jobs.keys()].filter(id => conditional(id));
    for (const id of affected) {
      const job = this.jobs.get(id)!, current = job.if === undefined ? lit(true) : parseCondition(job.if);
      if (job["ferry-approval"] || /\b(always|failure|success|cancelled)\(\)/.test(String(job.if)) || (current.k === "lit" && current.v === false)) continue;
      job.if = `\${{ ${printActions(and(not(call("failure")), current))} }}`;
    }
  }
  finish(): ConvertResult {
    if (!this.jobs.size) { this.notes.add("error", "empty"); return failure(this.notes); }
    const on: Dict = { workflow_dispatch: Object.keys(this.inputs).length ? { inputs: { ...this.inputs } } : null, ...this.on };
    if (this.crons.length) { on.schedule = this.crons.map(cron => ({ cron })); this.notes.add("warning", "triggerFerry", this.crons.join(", ")); }
    this.locate();
    this.runAfterSkipped();
    for (const job of this.jobs.values()) {
      if (job["ferry-approval"] || job.uses) continue;
      if (!job.steps?.length) job.steps = [{ run: 'echo "No steps"' }];
    }
    const document = {
      name: this.name || "Imported pipeline", on, ...(Object.keys(this.env).length ? { env: { ...this.env } } : {}),
      ...(this.concurrency ? { concurrency: this.concurrency } : {}),
      jobs: Object.fromEntries([...this.jobs].map(([id, job]) => [id, clean(job)])),
    };
    const text = stringify(document, { lineWidth: 0, nullStr: "", aliasDuplicateObjects: false });
    try { parseActions(text); } catch (cause) {
      this.notes.add("error", "parse", cause instanceof Error ? cause.message : String(cause));
      return failure(this.notes);
    }
    return { text, notes: this.notes.sorted() };
  }
}
/** Actions key order, without empty members. */
const order = ["name", "id", "needs", "if", "ferry-approval", "runs-on", "container", "services", "environment", "concurrency", "strategy", "timeout-minutes", "continue-on-error", "env", "uses", "with", "shell", "working-directory", "run", "steps"];
function clean(value: Dict): Dict {
  const rank = (key: string) => { const at = order.indexOf(key); return at < 0 ? order.length : at; };
  return Object.fromEntries(Object.entries(value)
    .filter(([, item]) => item !== undefined && item !== "" && !(Array.isArray(item) && !item.length) && !(isDict(item) && !Object.keys(item).length))
    .sort(([a], [b]) => rank(a) - rank(b))
    .map(([key, item]) => [key, key === "steps" ? (item as Dict[]).map(clean) : isDict(item) ? { ...item } : item]));
}

/** `if:` for a condition; one that cannot be converted never runs, so nothing is deployed by accident. */
export function ifValue(notes: Notes, e: Expr, line?: number): string | undefined {
  if (isTrue(e)) return;
  const text = badText(e);
  if (text !== undefined) return `\${{ false }}${NOTE}${notes.add("error", "conditionClosed", text, line)}`;
  return `\${{ ${printActions(e)} }}`;
}
export const combine = (...parts: (Expr | undefined)[]) => {
  const seen = new Set<string>();
  return parts.flatMap(part => part ? conjuncts(part) : []).filter(part => { const key = JSON.stringify(part), fresh = !seen.has(key); seen.add(key); return fresh; }).reduce<Expr>(and, lit(true));
};
const conjuncts = (e: Expr): Expr[] => e.k === "bin" && e.op === "&&" ? [...conjuncts(e.l), ...conjuncts(e.r)] : [e];

/** Marks something untranslatable inside the run order: it fails instead of silently skipping work. */
export function failingStep(notes: Notes, name: string, line?: number, snippet?: string): Step {
  return { [NOTE]: notes.add("error", "failing", name, line, snippet), name: name.slice(0, 80), run: `echo 'Not converted: ${redact(name).replace(/[^\w ./:@-]+/g, " ").trim().slice(0, 80)}'\nexit 1` };
}
export const checkoutStep = (extra: Dict = {}): Step => ({ name: "Checkout", uses: "actions/checkout@v4", ...(Object.keys(extra).length ? { with: extra } : {}) });

const trim = (path: string) => path.replace(/^\.\//, "").replace(/\/+$/, "");
const directory = (path: string) => path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "";
/**
 * The directory actions/upload-artifact leaves out of an artifact (the least
 * common ancestor of its paths). Downloading there puts files back in place.
 */
export function artifactRoot(paths: string[]): string {
  const roots = paths.filter(path => !path.startsWith("!")).map(path => {
    const wildcard = path.search(/[*?[]/);
    if (wildcard >= 0) return trim(directory(path.slice(0, wildcard)));
    const name = trim(path);
    return !path.endsWith("/") && /\.[A-Za-z0-9]+$/.test(name.slice(name.lastIndexOf("/") + 1)) ? directory(name) : name;
  });
  if (!roots.length) return ".";
  const parts = roots.map(root => root ? root.split("/") : []);
  let shared = parts[0]!;
  for (const other of parts.slice(1)) { let at = 0; while (at < shared.length && shared[at] === other[at]) at++; shared = shared.slice(0, at); }
  return shared.join("/") || ".";
}
export const uploadStep = (name: string, paths: string[], extra: Dict = {}): Step => ({ name: `Upload ${name}`, uses: "actions/upload-artifact@v4", with: { name, path: paths.join("\n"), ...extra } });
export const downloadStep = (name: string, path: string): Step => ({ name: `Download ${name}`, uses: "actions/download-artifact@v4", with: { name, path } });

/** The interpreter of a script's first line, which `run:` ignores. */
export function shebangShell(notes: Notes, script: string, line?: number): string | undefined {
  const first = /^#!\s*(\S+)(?:\s+(\S+))?/.exec(script.trimStart());
  if (!first) return;
  const name = (first[1]!.endsWith("/env") ? first[2] ?? "" : first[1]!).split("/").pop()!;
  if (name === "bash" || name === "sh" || name === "pwsh") return name;
  if (/^python\d*(\.\d+)?$/.test(name)) return "python";
  notes.add("error", "shell", name, line);
}

/** Minutes from "1h 30m", "90 minutes", 3600 (seconds). */
export function minutes(value: unknown): number | undefined {
  if (typeof value === "number") return Math.max(1, Math.ceil(value / 60));
  const text = str(value).trim().toLowerCase();
  if (/^\d+$/.test(text)) return Math.max(1, Math.ceil(Number(text) / 60));
  const unit: Record<string, number> = { s: 1 / 60, m: 1, h: 60, d: 1440, w: 10080 };
  let total = 0, rest = text;
  for (const match of text.matchAll(/(\d+(?:\.\d+)?|one)\s*(mos?|months?|years?|yrs?|y|[smhdw])[a-z]*/g)) {
    const kind = match[2]!;
    total += (match[1] === "one" ? 1 : Number(match[1])) * (/^mo/.test(kind) ? 43200 : /^y/.test(kind) ? 525600 : unit[kind[0]!]!);
    rest = rest.replace(match[0], "");
  }
  return total && !/[a-z0-9]/.test(rest.replace(/and/g, "")) ? Math.max(1, Math.ceil(total)) : undefined;
}
