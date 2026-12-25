/** What a person decides for the notes of an import, applied on top of the converted pipeline. */
import { stringify } from "yaml";
import { parseActions } from "../actions-workflow";
import { badText, parseCondition, printActions } from "./expression";
import { isDict, list, str, type ConvertResult, type Dict, type Note, type SourceFormat } from "./types";
import { secretLike, type Step } from "./workflow";

export type Choice = "script" | "remove" | "condition" | "always" | "value" | "secret" | "runner" | "image" | "notify" | "include" | "accept";
/** `value` is what was typed for the choice; `inputs` are the settings of a notification step. */
export interface Resolution { choice: Choice; value?: string; inputs?: Record<string, unknown> }
export type Resolutions = Record<string, Resolution>;
export interface Resolved { text: string; handled: Set<string>; invalid: Set<string> }

const variable = /^[A-Za-z_]\w*$/;
const isSecret = (note: Note) => note.code === "secretRef" || note.code === "literalSecret";

/** The ways to deal with a note, the recommended one first. Notes that only inform have none. */
export function choicesFor(note: Note, format: SourceFormat): Choice[] {
  switch (note.code) {
    case "parse": case "empty": case "tooLarge": case "doctype": case "scriptExternal": return [];
    case "failing": return note.targets?.length ? ["script", "remove"] : ["accept"];
    case "conditionClosed": return note.targets?.length ? ["condition", "always", "accept"] : ["accept"];
    case "variableUnknown": case "variableExternal": case "variableDefine":
      return !variable.test(note.name) ? ["accept"] : secretLike.test(note.name) ? ["secret", "accept"] : ["value", "secret", "accept"];
    case "secretRef": case "literalSecret": return ["accept", "secret"];
    case "labels": return note.targets?.length ? ["accept", "runner"] : ["accept"];
    case "tool": return ["image", "accept"];
    case "notification": return ["notify", "accept"];
    case "include": return format === "gitlab" && !/^(extends |!reference)/.test(note.name) ? ["include", "accept"] : ["accept"];
    default: return note.level === "info" ? [] : ["accept"];
  }
}

/** Shell replacements for steps people often have. Empty settings stop the step instead of guessing. */
const scripts: [RegExp, string][] = [
  [/ssh_?publisher|publishoverssh|sshPut|sshCommand|sshagent|vmdeploy/i, 'scp -r dist/. "${DEPLOY_USER:?}@${DEPLOY_HOST:?}:${DEPLOY_PATH:?}"\nssh "${DEPLOY_USER}@${DEPLOY_HOST}" "${DEPLOY_COMMAND:?}"'],
  [/httpRequest|webhook/i, 'curl --fail --silent --show-error "${REQUEST_URL:?}"'],
  [/kube|k8s|helm/i, 'kubectl apply -f "${KUBE_MANIFEST:?}"\nkubectl rollout status "${KUBE_WORKLOAD:?}"'],
  [/docker|kaniko|acr/i, 'docker build -t "${IMAGE:?}" .\ndocker push "${IMAGE}"'],
  [/sonar|qualityGate/i, 'sonar-scanner -Dsonar.host.url="${SONAR_HOST_URL:?}" -Dsonar.token="${SONAR_TOKEN:?}" -Dsonar.qualitygate.wait=true'],
  [/nexus|artifactory|rtUpload/i, 'curl --fail --user "${NEXUS_USER:?}:${NEXUS_PASSWORD:?}" --upload-file "${ARTIFACT_FILE:?}" "${NEXUS_URL:?}"'],
  [/^build$|trigger|parameterized/i, 'curl --fail --request POST "${TRIGGER_URL:?}"'],
  [/unzip/i, 'unzip -o "${ARCHIVE:?}" -d "${TARGET_DIR:?}"'],
  [/zip|tar/i, 'tar -czf "${ARCHIVE:?}" "${SOURCE_DIR:?}"'],
  [/oss|s3Upload|minio/i, 'aws s3 cp dist "s3://${BUCKET:?}/" --recursive'],
  [/ansible/i, 'ansible-playbook -i "${INVENTORY:?}" "${PLAYBOOK:?}"'],
  [/writeFile/i, 'printf \'%s\\n\' "${FILE_CONTENT:?}" > "${FILE_PATH:?}"'],
];
const images: [RegExp, (version: string) => string][] = [
  [/node|npm/i, version => `node:${version || "22"}`], [/maven|mvn/i, () => "maven:3-eclipse-temurin-21"], [/gradle/i, () => "gradle:jdk21"],
  [/jdk|java/i, version => `eclipse-temurin:${version || "21"}`], [/golang|^go\b/i, version => `golang:${version || "1"}`], [/python/i, version => `python:${version || "3"}`],
];
/** A starting value for a choice; the person can change it. */
export function suggest(note: Note, choice: Choice): string {
  if (choice === "script") { const kind = note.name.split(": ").pop()!; return scripts.find(([pattern]) => pattern.test(kind))?.[1] ?? ""; }
  if (choice === "image") return images.find(([pattern]) => pattern.test(note.name))?.[1](/\d+(?:\.\d+)*/.exec(note.name)?.[0] ?? "") ?? "";
  if (choice === "value" && /COMMIT_(SHORT_)?SHA|COMMIT_ID/.test(note.name)) return "${{ github.sha }}";
  if (choice === "secret" || choice === "runner") return note.name;
  return "";
}

/** Replace `vars.NAME` everywhere; only a value that is nothing but the reference becomes the bare text. */
function substitute(node: unknown, name: string, plain: string, inside: string, condition = false): unknown {
  if (typeof node === "string") return node.replace(/\$\{\{([\s\S]*?)\}\}/g, (_, inner: string) =>
    !condition && inner.trim() === `vars.${name}` ? plain : `\${{${inner.replace(new RegExp(`\\bvars\\.${name}\\b`, "g"), () => inside)}}}`);
  if (Array.isArray(node)) return node.map(item => substitute(item, name, plain, inside));
  return isDict(node) ? Object.fromEntries(Object.entries(node).map(([key, item]) => [key, substitute(item, name, plain, inside, key === "if")])) : node;
}
const inCondition = (jobs: Record<string, Dict & { steps?: Step[] }>, name: string) => Object.values(jobs).flatMap(job => [job.if, ...(job.steps ?? []).map(step => step.if)]).some(value => new RegExp(`\\bvars\\.${name}\\b`).test(str(value)));

function invalidValue(note: Note, choice: Choice, value: string, inputs?: Record<string, unknown>): boolean {
  switch (choice) {
    case "script": case "include": return !value.trim();
    case "condition": return !value.trim() || badText(parseCondition(value)) !== undefined;
    case "secret": return !variable.test(value) || /^GITHUB_/i.test(value);
    case "runner": return !value.split(",").some(item => item.trim());
    case "image": return !/^[^\s'"]+$/.test(value);
    case "notify": return !str(inputs?.["channel-id"]).trim() || !str(inputs?.body).trim();
    // The value replaces `vars.X` inside expressions, where another expression cannot stand.
    case "value": return note.code === "variableExternal" && value.includes("${{");
    default: return false;
  }
}

/** The converted pipeline with every valid decision applied; the rest stays as the converter left it. */
export function resolveImport(result: ConvertResult, format: SourceFormat, resolutions: Resolutions): Resolved {
  const handled = new Set<string>(), invalid = new Set<string>();
  if (!result.text) return { text: "", handled, invalid };
  const root = parseActions(result.text).document.toJS() as Dict & { env?: Dict; jobs: Record<string, Dict & { steps?: Step[] }> };
  const removed = new Set<Step>(), renamed = new Map<string, string>();
  const original = Object.keys(root.jobs);
  let changed = false;
  const order = (note: Note) => note.code.startsWith("variable") ? 0 : 1;
  // Variables first: replacing them rebuilds the jobs that later decisions point into.
  for (const note of [...result.notes].sort((a, b) => order(a) - order(b))) {
    const answer = Object.hasOwn(resolutions, note.id) ? resolutions[note.id]! : undefined;
    if (!answer || !choicesFor(note, format).includes(answer.choice)) continue;
    const value = answer.value ?? "";
    // Actions conditions cannot read secrets.
    if (invalidValue(note, answer.choice, value, answer.inputs) || (answer.choice === "secret" && !isSecret(note) && inCondition(root.jobs, note.name))) { invalid.add(note.id); continue; }
    // Included files are merged before the conversion, which then drops the note.
    if (answer.choice === "include") continue;
    handled.add(note.id);
    if (answer.choice === "accept") continue;
    changed = true;
    const places = (note.targets ?? []).flatMap(({ job, step }) => { const target = root.jobs[job]; return !target ? [] : step === undefined ? [target] : target.steps?.[step] ? [target.steps[step]!] : []; });
    switch (answer.choice) {
      case "script": for (const step of places) step.run = value.replace(/\s+$/, ""); break;
      case "remove": for (const step of places) removed.add(step); break;
      case "always": for (const place of places) delete place.if; break;
      case "condition": for (const place of places) place.if = `\${{ ${printActions(parseCondition(value))} }}`; break;
      case "runner": { const names = value.split(",").map(item => item.trim()).filter(Boolean); for (const job of places) job["runs-on"] = ["self-hosted", ...names.filter(name => name !== "self-hosted")]; break; }
      case "value": root.jobs = substitute(root.jobs, note.name, value, `'${value.replaceAll("'", "''")}'`) as typeof root.jobs; root.env = { ...root.env, [note.name]: value }; break;
      case "secret": if (isSecret(note)) renamed.set(note.name, value); else { root.jobs = substitute(root.jobs, note.name, `\${{ secrets.${value} }}`, `secrets.${value}`) as typeof root.jobs; root.env = { ...root.env, [note.name]: `\${{ secrets.${value} }}` }; } break;
      case "image": for (const job of Object.values(root.jobs)) if (!job["ferry-approval"] && !job.uses && !job.container) job.container = value; break;
      default: break;
    }
  }
  // Separate from the image choice: the notification step runs on the host, never in a container.
  for (const note of result.notes) {
    const answer = resolutions[note.id];
    if (answer?.choice !== "notify" || !handled.has(note.id)) continue;
    let id = "notify", n = 2;
    while (Object.hasOwn(root.jobs, id)) id = `notify_${n++}`;
    root.jobs[id] = { name: "Notify", needs: original, if: "${{ always() }}", "runs-on": "self-hosted", steps: [{ name: note.name.slice(0, 60), uses: "ferry/notify@v1", with: answer.inputs }] };
  }
  if (!changed) return { text: result.text, handled, invalid };
  if (removed.size) for (const job of Object.values(root.jobs)) if (job.steps) { job.steps = list(job.steps).filter(isDict).filter(step => !removed.has(step)); if (!job.steps.length) job.steps = [{ run: 'echo "No steps"' }]; }
  let text = stringify(root, { lineWidth: 0, nullStr: "", aliasDuplicateObjects: false });
  if (renamed.size) text = text.replace(/(\bsecrets\.)([A-Za-z_]\w*)/g, (all, head: string, name: string) => renamed.has(name) ? head + renamed.get(name)! : all);
  parseActions(text);
  return { text, handled, invalid };
}
