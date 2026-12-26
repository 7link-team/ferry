/**
 * The actions every list row and every detail page offers: view, edit, clone,
 * delete. They look the same and sit in the same order everywhere; a resource
 * leaves one out only when the business or the caller's permissions rule it out.
 * Design: docs/superpowers/specs/2026-12-25-list-actions-design.md
 */
import { CopyPlus, Eye, Pencil, Trash2 } from "lucide-react";
import type { ReactNode } from "react";
import { commonText } from "../i18n/i18n";
import type { FormConfig, ListConfig, RowAction } from "./types";

export type ActionKind = NonNullable<RowAction<unknown>["kind"]>;

const ORDER: readonly ActionKind[] = ["view", "edit", "clone", "delete"];
const ICONS: Record<ActionKind, ReactNode> = {
  view: <Eye className="size-4" />,
  edit: <Pencil className="size-4" />,
  clone: <CopyPlus className="size-4" />,
  delete: <Trash2 className="size-4" />,
};

export const kindIcon = (kind: ActionKind | undefined) => kind && ICONS[kind];
/** View, edit and clone first, then the resource's own actions, delete last. */
const place = (kind: ActionKind | undefined) => kind === "delete" ? ORDER.length : kind ? ORDER.indexOf(kind) : ORDER.length - 1;

/** The places of a list's rows, in order. Actions of one `slot` share a place. */
export function actionPlaces<T>(actions: RowAction<T>[]): RowAction<T>[][] {
  const places = new Map<unknown, RowAction<T>[]>();
  for (const action of [...actions].sort((a, b) => place(a.kind) - place(b.kind))) {
    const key = action.slot ?? action;
    places.set(key, [...(places.get(key) ?? []), action]);
  }
  return [...places.values()];
}

/** What a place holds for one row, and why it is out of reach there. */
export function placeFor<T>(choices: RowAction<T>[], row: T): { action: RowAction<T>; unavailable?: string } {
  const fits = (action: RowAction<T>) => !action.when || action.when(row);
  const action = choices.find(fits) ?? choices[0]!;
  return fits(action) && !action.disabled?.(row) ? { action }
    : { action, unavailable: action.disabledReason?.(row) || commonText("unavailable.state") };
}

/** Whether a new record can start from this one. A form nobody can create from has an empty `blank`. */
export function cloneable<T>(form: FormConfig<T>, row?: T): boolean {
  if (form.clone === false || !Object.keys(form.blank).length) return false;
  return !row || !form.clone?.when || form.clone.when(row);
}

/** Leaves room for the "copy" suffix; 60 is the shortest name limit. */
export const copyName = (name: string, room = 48) => commonText("resource-domain:resource.copyName", { name: name.slice(0, room) });

/**
 * The create form's starting values taken from an existing record: only what the
 * form itself can set. Identity, version, run state and stored secrets stay behind.
 */
export function cloneDraft<T>(form: FormConfig<T>, source: T): Partial<T> {
  if (form.copy) return form.copy(source);
  const row = { ...source, ...form.editValues?.(source) } as Record<string, unknown>;
  const fields = form.sections.flatMap(section => section.fields);
  const secret = new Set(fields.filter(field => (field.type === "secret" || field.type === "password") && (!field.when || field.when(source))).map(field => field.key));
  const keys = new Set([
    ...Object.keys(form.blank),
    ...fields.filter(field => !field.immutable && !field.display && field.type !== "records").map(field => field.key),
  ]);
  const values = Object.fromEntries([...keys].filter(key => !secret.has(key) && row[key] !== undefined).map(key => [key, row[key]]));
  return {
    ...form.blank, ...values,
    ...(typeof row.name === "string" && keys.has("name") ? { name: copyName(row.name) } : {}),
    ...(form.clone ? form.clone.values?.(source) : {}),
  } as Partial<T>;
}

/** Stored secrets are never copied, so a clone of such a record needs them again. */
export function hasStoredSecret<T>(form: FormConfig<T>, row: T) {
  if (form.clone && form.clone.secrets?.(row)) return true;
  const secrets = form.sections.flatMap(section => section.fields).filter(field => field.type === "secret" || field.type === "password");
  // `has_value` of a plain variable is no secret: its secret input does not apply to that row.
  if (secrets.length && !secrets.some(field => !field.when || field.when(row))) return false;
  return Object.entries(row as object).some(([key, value]) => key.startsWith("has_") && value === true);
}

/** The standard actions of a list whose records open in place (a drawer or dialog) instead of a page. */
export function inPlaceActions<T>(permission: string, on: { view?: (row: T) => void; edit?: (row: T) => void; clone?: (row: T) => void; remove?: (row: T) => Promise<void>; editable?: (row: T) => boolean }): RowAction<T>[] {
  const run = (open: (row: T) => void) => async (row: T) => { open(row); };
  return [
    ...(on.view ? [{ kind: "view" as const, label: "查看", labelKey: "common-domain:common.view", action: run(on.view) }] : []),
    ...(on.edit ? [{ kind: "edit" as const, label: "编辑", labelKey: "common-domain:common.edit", permission: `${permission}.update`, ...(on.editable ? { when: on.editable } : {}), action: run(on.edit) }] : []),
    ...(on.clone ? [{ kind: "clone" as const, label: "克隆", labelKey: "common-domain:common.clone", permission: `${permission}.create`, action: run(on.clone) }] : []),
    ...(on.remove ? [{ kind: "delete" as const, label: "删除", labelKey: "common-domain:common.delete", permission: `${permission}.delete`, destructive: true, action: on.remove }] : []),
  ];
}

/** Complete a list from its form: every list whose form can show or create records offers both. */
export function withStandardActions<T>(list: ListConfig<T>, form: FormConfig<T> | undefined): ListConfig<T> {
  if (!form) return list;
  const actions = [...(list.actions ?? [])];
  const has = (kind: ActionKind) => actions.some(action => action.kind === kind);
  if (!has("view") && !list.onRowClick) actions.push({
    kind: "view", label: "查看", labelKey: "common-domain:common.view", to: row => ({ id: list.rowKey(row), mode: "view" }),
  });
  if (!has("clone") && cloneable(form)) {
    const view = actions.find(action => action.kind === "view");
    actions.push({
      kind: "clone", label: "克隆", labelKey: "common-domain:common.clone",
      permission: `${list.permissionResource ?? list.resource}.create`,
      when: row => cloneable(form, row),
      ...(form.clone && form.clone.reason ? { disabledReason: form.clone.reason } : {}),
      // Same page as the record itself, also when the list is embedded elsewhere.
      to: row => { const { id: _, ...page } = view?.to?.(row) ?? {}; return { ...page, mode: "new" }; },
      query: row => ({ copy: list.rowKey(row) }),
    });
  }
  return { ...list, actions };
}
