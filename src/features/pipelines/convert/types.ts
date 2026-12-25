export type SourceFormat = "actions" | "jenkinsfile" | "jenkins-xml" | "gitlab" | "yunxiao";
export type TargetFormat = "jenkinsfile" | "gitlab" | "yunxiao";
/** error: something is missing and must be redone by hand; warning: check it; info: for reference. */
export type NoteLevel = "error" | "warning" | "info";
export type NoteCode =
  | "secretRef" | "literalSecret" | "unsupported" | "failing" | "conditionClosed" | "workspaceSplit" | "labels" | "checkoutBind"
  | "triggerFerry" | "cronHash" | "tool" | "notification" | "retry" | "report" | "postApprox" | "variableUnknown" | "variableExternal"
  | "approval" | "changesTrue" | "artifactPath" | "ignored" | "orderStricter" | "scriptExternal" | "include" | "timeoutPerStep"
  | "interpolation" | "renamed" | "fillIn" | "parse" | "empty" | "tooLarge" | "expanded" | "shell" | "variableDefine" | "scripted" | "doctype";
/** Where a note applies in the result; without `step` it is the job itself. */
export interface NoteTarget { job: string; step?: number }
export interface Note { id: string; targets?: NoteTarget[]; level: NoteLevel; code: NoteCode; name: string; line?: number; snippet?: string }
/** `text` is empty when nothing could be converted; the notes say why. */
export interface ConvertResult { text: string; notes: Note[] }

export const MAX_SOURCE = 512 * 1024;
export const MAX_MATRIX = 200;

export type Dict = Record<string, unknown>;
export const isDict = (value: unknown): value is Dict => !!value && typeof value === "object" && !Array.isArray(value);
export const list = (value: unknown): unknown[] => value === undefined || value === null ? [] : Array.isArray(value) ? value : [value];
/** Objects keyed by untrusted names have no prototype to pollute or read from. */
export const dict = <T = unknown>(entries: Iterable<readonly [string, T]> = []): Record<string, T> => {
  const result = Object.create(null) as Record<string, T>;
  for (const [key, value] of entries) result[key] = value;
  return result;
};
export const own = <T>(value: Record<string, T> | undefined, key: string): T | undefined => value && Object.hasOwn(value, key) ? value[key] : undefined;
/** A scalar as text; mappings become JSON. */
export const str = (value: unknown): string => value === undefined || value === null ? "" : typeof value === "object" ? JSON.stringify(value) : String(value);
