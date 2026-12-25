import { parseActions } from "../actions-workflow";
import { importGitlab } from "./gitlab-import";
import { exportGitlab } from "./gitlab-export";
import { exportJenkins } from "./jenkins-export";
import { JenkinsImport } from "./jenkins-import";
import { importJenkinsXml } from "./jenkins-xml";
import { MAX_SOURCE, type ConvertResult, type SourceFormat, type TargetFormat } from "./types";
import { Notes } from "./workflow";
import { exportYunxiao } from "./yunxiao-export";
import { importYunxiao } from "./yunxiao-import";

export { choicesFor, resolveImport, suggest } from "./resolve";
export type { Choice, Resolution, Resolutions } from "./resolve";
export type { ConvertResult, Note, NoteCode, NoteLevel, SourceFormat, TargetFormat } from "./types";
export { MAX_SOURCE } from "./types";
export const SOURCE_FORMATS: readonly SourceFormat[] = ["actions", "jenkinsfile", "jenkins-xml", "gitlab", "yunxiao"];
export const TARGET_FORMATS: readonly TargetFormat[] = ["jenkinsfile", "gitlab", "yunxiao"];
export const FILE_NAMES: Record<SourceFormat, string> = { actions: "pipeline.yml", jenkinsfile: "Jenkinsfile", "jenkins-xml": "config.xml", gitlab: ".gitlab-ci.yml", yunxiao: "flow.yml" };

/** Which platform a file belongs to, from its name and the keys only that platform has. */
export function detectFormat(source: string, fileName = ""): SourceFormat | undefined {
  const text = source.slice(0, MAX_SOURCE), name = fileName.toLowerCase().split(/[\\/]/).pop() ?? "";
  if (/^\s*</.test(text)) return "jenkins-xml";
  if (/^jenkinsfile/.test(name) || name.endsWith(".groovy")) return "jenkinsfile";
  if (/^\.?gitlab-ci/.test(name)) return "gitlab";
  if (/^\s*(pipeline|node)\b[^\n:]*\{|^\s*(@Library|properties\s*\()/m.test(text)) return "jenkinsfile";
  if (/^stages:[ \t]*(#.*)?\r?$/m.test(text) && /^[ ]+jobs:/m.test(text)) return "yunxiao";
  if (/^sources:/m.test(text) && /^stages:/m.test(text)) return "yunxiao";
  if (/^jobs:/m.test(text)) return "actions";
  if (/^(stages|include|before_script|default|image|workflow):/m.test(text) || /^[ \t]+(script|extends|trigger):/m.test(text)) return "gitlab";
  return /^\s*(stage|sh|def)\b/m.test(text) && !/^[\w-]+:/m.test(text) ? "jenkinsfile" : undefined;
}
const failed = (code: "tooLarge" | "parse" | "empty", name = ""): ConvertResult => ({ text: "", notes: [{ id: code, level: "error", code, name }] });
const guard = (source: string, run: () => ConvertResult): ConvertResult => {
  if (!source.trim()) return failed("empty");
  if (source.length > MAX_SOURCE) return failed("tooLarge");
  try { return run(); } catch (cause) { return failed("parse", cause instanceof Error ? cause.message.split("\n")[0]!.slice(0, 160) : "?"); }
};

/**
 * Any supported source to Ferry's Actions YAML. The text parses, or is empty and the notes say why.
 * `includes` holds the files a GitLab source refers to, by the name shown in their note.
 */
export function importPipeline(source: string, format: SourceFormat, includes: Record<string, string> = {}): ConvertResult {
  return guard(source, () => {
    switch (format) {
      case "actions": parseActions(source); return { text: source, notes: [] };
      case "jenkinsfile": return JenkinsImport.convert(source.replace(/\r\n/g, "\n"), new Notes());
      case "jenkins-xml": return importJenkinsXml(source.replace(/\r\n/g, "\n"));
      case "gitlab": return importGitlab(source, includes);
      case "yunxiao": return importYunxiao(source);
    }
  });
}
export function exportPipeline(source: string, format: TargetFormat): ConvertResult {
  return guard(source, () => format === "jenkinsfile" ? exportJenkins(source) : format === "gitlab" ? exportGitlab(source) : exportYunxiao(source));
}
