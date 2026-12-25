import { call, lit } from "./expression";
import { JenkinsImport, scmOf } from "./jenkins-import";
import type { ConvertResult, Dict } from "./types";
import { failingStep, failure, minutes, Notes, secretName } from "./workflow";

const children = (node: Element | undefined | null) => node ? [...node.children] : [];
const child = (node: Element | undefined | null, name: string) => children(node).find(item => item.tagName === name);
const text = (node: Element | undefined | null, name: string) => child(node, name)?.textContent?.trim() ?? "";
const yes = (node: Element | undefined | null, name: string) => text(node, name) === "true";
/** `hudson.plugins.build__timeout.X` → `X`; the content of unknown elements may hold secrets, so only the tag is reported. */
const short = (tag: string) => tag.replaceAll("__", "_").split(".").slice(-1)[0]!;

/** The job configuration Jenkins serves at `/job/<name>/config.xml`. */
export function importJenkinsXml(source: string): ConvertResult {
  const notes = new Notes();
  if (/<!(DOCTYPE|ENTITY)/i.test(source)) { notes.add("error", "doctype"); return failure(notes); }
  // Jenkins writes XML 1.1, which browsers do not parse; nothing here depends on the version.
  const document = new DOMParser().parseFromString(source.replace(/^\s*<\?xml[^>]*\?>/, "").trimStart(), "application/xml");
  const root = document.documentElement;
  if (!root || document.getElementsByTagName("parsererror").length) { notes.add("error", "parse", "XML"); return failure(notes); }
  const setup = (target: JenkinsImport) => {
    const description = text(root, "description");
    if (description) target.wf.name = description.split("\n")[0]!.replace(/<[^>]*>/g, "").slice(0, 60);
    settings(root, target, notes);
  };
  if (root.tagName === "flow-definition") {
    const definition = child(root, "definition"), kind = short(definition?.getAttribute("class") ?? "");
    if (kind !== "CpsFlowDefinition") {
      const scm = repository(child(definition, "scm"), notes);
      notes.add("error", "scriptExternal", [scm.repository, text(definition, "scriptPath") || "Jenkinsfile"].filter(Boolean).join(" "));
      return failure(notes);
    }
    return JenkinsImport.convert(child(definition, "script")?.textContent ?? "", notes, {}, setup);
  }
  if (root.tagName !== "project") { notes.add("error", "unsupported", `<${root.tagName}>`); return failure(notes); }
  const target = new JenkinsImport(notes);
  setup(target);
  freestyle(root, target, notes);
  return target.finish();
}

function repository(scm: Element | undefined, notes: Notes): Dict {
  const kind = short(scm?.getAttribute("class") ?? "NullSCM");
  if (kind === "NullSCM") return {};
  if (kind !== "GitSCM") { notes.add("error", "unsupported", `scm ${kind}`); return {}; }
  const remotes = children(child(scm, "userRemoteConfigs")), url = text(remotes[0], "url");
  if (remotes.length > 1) notes.add("warning", "unsupported", "userRemoteConfigs");
  for (const extension of children(child(scm, "extensions"))) notes.add("warning", "unsupported", short(extension.tagName));
  return url ? scmOf(notes, url, text(children(child(scm, "branches"))[0], "name")) : {};
}

/** Parameters, triggers and options, which freestyle and pipeline jobs store alike. */
function settings(root: Element, target: JenkinsImport, notes: Notes) {
  const triggers: Element[] = [...children(child(root, "triggers"))];
  for (const property of children(child(root, "properties"))) {
    const kind = short(property.tagName);
    if (kind === "ParametersDefinitionProperty") for (const item of children(child(property, "parameterDefinitions"))) {
      const name = text(item, "name"), type = short(item.tagName).replace(/ParameterDefinition$/, "");
      const mapped = { String: "string", Text: "string", Boolean: "boolean", Choice: "choice", Password: "password" }[type];
      if (!mapped || !/^\w[\w-]*$/.test(name)) { notes.add("warning", "unsupported", `${type} ${name}`); continue; }
      const choices = child(item, "choices");
      target.addParameter(name, mapped, mapped === "password" ? "" : text(item, "defaultValue"), text(item, "description"), [...choices?.getElementsByTagName("string") ?? []].map(row => row.textContent ?? ""));
    } else if (kind === "PipelineTriggersJobProperty") triggers.push(...children(child(property, "triggers")));
    else if (kind === "DisableConcurrentBuildsJobProperty") target.wf.concurrency = { group: "${{ github.workflow }}" };
    else notes.add("info", "ignored", kind);
  }
  if (root.tagName === "project" && text(root, "concurrentBuild") === "false") target.wf.concurrency = { group: "${{ github.workflow }}" };
  for (const trigger of triggers) {
    const kind = short(trigger.tagName);
    if (kind === "TimerTrigger") target.addCron(text(trigger, "spec"));
    else if (["SCMTrigger", "GitHubPushTrigger", "GitLabPushTrigger"].includes(kind)) target.wf.trigger("push");
    else notes.add("warning", "unsupported", kind);
  }
}

function freestyle(root: Element, target: JenkinsImport, notes: Notes) {
  const scm = repository(child(root, "scm"), notes), wrappers = children(child(root, "buildWrappers"));
  const label = text(root, "assignedNode");
  const { job } = target.newJob("Build", { runsOn: target.labels(yes(root, "canRoam") ? "" : label) }, [], false);
  if (scm.repository) job.steps!.push({ name: "Checkout", uses: "actions/checkout@v4", with: scm });
  if (yes(root, "disabled")) notes.add("warning", "unsupported", "disabled");
  const known = ["actions", "description", "properties", "scm", "assignedNode", "canRoam", "disabled", "triggers", "concurrentBuild", "builders", "publishers", "buildWrappers"];
  const harmless = ["keepDependencies", "logRotator", "displayName", "quietPeriod", "blockBuildWhenDownstreamBuilding", "blockBuildWhenUpstreamBuilding"];
  for (const node of children(root)) if (!known.includes(node.tagName)) notes.add(harmless.includes(node.tagName) ? "info" : "warning", harmless.includes(node.tagName) ? "ignored" : "unsupported", short(node.tagName));
  const scope = target.freestyleScope(job);
  for (const wrapper of wrappers) {
    const kind = short(wrapper.tagName);
    if (kind === "SecretBuildWrapper") for (const row of children(child(wrapper, "bindings"))) {
      const type = short(row.tagName), id = text(row, "credentialsId");
      const mapped = { StringBinding: "string", FileBinding: "file", UsernamePasswordBinding: "usernameColonPassword", UsernamePasswordMultiBinding: "usernamePassword" }[type] ?? type;
      const bound = target.binding(mapped, id, { variable: text(row, "variable"), user: text(row, "usernameVariable"), password: text(row, "passwordVariable") }, scope);
      if (!bound) scope.steps.push(failingStep(notes, type));
    } else if (kind === "BuildTimeoutWrapper") {
      const strategy = child(wrapper, "strategy"), limit = Number(text(strategy, "timeoutMinutes")) || (Number(text(strategy, "timeoutSecondsString")) ? minutes(Number(text(strategy, "timeoutSecondsString"))) : 0);
      if (limit) job["timeout-minutes"] = limit; else notes.add("warning", "unsupported", kind);
    } else if (["TimestamperBuildWrapper", "AnsiColorBuildWrapper", "PreBuildCleanup"].includes(kind)) notes.add("info", "ignored", kind);
    else if (kind === "MaskPasswordsBuildWrapper") {
      // Holds encrypted values: only the names are used.
      const pairs = [...wrapper.getElementsByTagName("*")].filter(item => item.hasAttribute("var"));
      for (const pair of pairs) { const name = pair.getAttribute("var")!; scope.env[name] = `\${{ secrets.${secretName(name)} }}`; notes.add("warning", "literalSecret", secretName(name)); }
    } else if (kind === "NodeJSBuildWrapper") notes.add("warning", "tool", `nodejs ${text(wrapper, "nodeJSInstallationName")}`);
    else notes.add("error", "unsupported", kind);
  }
  for (const builder of children(child(root, "builders"))) {
    const kind = short(builder.tagName), command = child(builder, "command")?.textContent ?? "";
    if (kind === "Shell") {
      if (text(builder, "unstableReturn")) notes.add("warning", "unsupported", "unstableReturn");
      target.run(command, scope);
    } else if (kind === "BatchFile") target.run(command, scope, "cmd");
    else if (kind === "PowerShell") target.run(command, scope, "powershell");
    else if (kind === "Maven" || kind === "Ant" || kind === "Gradle") {
      const tool = text(builder, "mavenName") || text(builder, "antName") || text(builder, "gradleName");
      if (tool && tool !== "(Default)") notes.add("warning", "tool", `${kind} ${tool}`);
      const file = text(builder, "pom") || text(builder, "buildFile"), goals = (text(builder, "targets") || text(builder, "tasks")).replace(/\s*\n\s*/g, " ");
      const extra = text(builder, "properties").split("\n").map(row => row.trim()).filter(Boolean);
      // Properties often hold passwords, so their values stay behind.
      for (const row of extra) notes.add("warning", "unsupported", `-D${row.split("=")[0]}`);
      const program = kind === "Maven" ? "mvn" : kind === "Ant" ? "ant" : yes(builder, "useWrapper") ? "./gradlew" : "gradle";
      const jvm = text(builder, "jvmOptions"), inner = jvm ? { ...scope, env: { ...scope.env, MAVEN_OPTS: jvm } } : scope;
      target.run([program, file && `${kind === "Gradle" ? "-b" : "-f"} ${quote(file)}`, goals].filter(Boolean).join(" "), inner);
    } else scope.steps.push(failingStep(notes, kind));
  }
  for (const publisher of children(child(root, "publishers"))) {
    const kind = short(publisher.tagName), always = { ...scope, condition: call("always") };
    if (kind === "ArtifactArchiver") target.archive(text(publisher, "artifacts"), text(publisher, "excludes"), yes(publisher, "allowEmptyArchive"), { ...scope, condition: yes(publisher, "onlyIfSuccessful") ? lit(true) : call("always") });
    else if (kind === "JUnitResultArchiver") target.report(text(publisher, "testResults"), always, "junit");
    else if (/mail|slack|dingtalk|dingding|wechat|notif|telegram|hipchat/i.test(kind)) notes.add("warning", "notification", kind);
    else if (["WsCleanup", "Fingerprinter"].includes(kind)) notes.add("info", "ignored", kind);
    else scope.steps.push(failingStep(notes, kind));
  }
}
const quote = (value: string) => /^[\w./:=@%+-]+$/.test(value) ? value : `'${value.replaceAll("'", "'\\''")}'`;
