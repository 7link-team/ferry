import { AutoField, FieldControl } from "../../shared/forms/auto-form";
import type { AnyRow } from "../../shared/resources/config";
import { commonText } from "../../shared/i18n/i18n";

const t = (s: string) => commonText(`models:${s}`);

export type ModelEfforts = { id: string; efforts: string[]; default?: string };
/** What the CLI's own catalog said, one list per host that was read. */
export type NativeEfforts = { source: string; hosts: ModelEfforts[][] };

/** Levels read for one CLI and host selection say nothing about another. */
export const effortSource = (draft: Partial<AnyRow>) =>
  JSON.stringify([draft.runtime, draft.hosts ?? []]);

const CLAUDE = ["low", "medium", "high", "xhigh", "max"];
const CODEX = ["low", "medium", "high", "xhigh"];

/** Levels every host that was read lists for this model; undefined is unknown. */
export function knownEfforts(
  native: NativeEfforts | undefined,
  source: string,
  model: string,
): string[] | undefined {
  if (!native?.hosts.length || native.source !== source || !model) return;
  const lists = native.hosts.map((rows) => rows.find((row) => row.id === model)?.efforts);
  if (lists.some((list) => !list)) return;
  const [first, ...rest] = lists as string[][];
  return first!.filter((effort) => rest.every((list) => list.includes(effort)));
}

export const hasEffort = (draft: Partial<AnyRow>) =>
  draft.kind === "cli" && ["claude", "codex"].includes(String(draft.runtime));

/** Reasoning effort of a CLI model, for its own login and a custom API alike. */
export function CliEffort({
  draft,
  readOnly,
  onPatch,
}: {
  draft: Partial<AnyRow>;
  readOnly: boolean;
  onPatch: (p: Partial<AnyRow>) => void;
}) {
  const options = (draft.cli_options as Record<string, unknown> | null) ?? {};
  const value = String(options.reasoning_effort ?? "");
  const label = t("opt.reasoning_effort");
  if (readOnly)
    return (
      <AutoField label={label}>
        <p className="break-words text-sm">{value || t("cliDefault")}</p>
      </AutoField>
    );
  const codex = draft.runtime === "codex";
  const custom =
    !!draft.connection ||
    !!draft.cliSource ||
    (!!draft.provider_id && draft.provider_id !== "0");
  const model = String(draft.default_model ?? "").trim();
  // The catalog describes the host's own login, not a custom API behind it.
  const known =
    codex && !custom
      ? knownEfforts(draft.nativeEfforts as NativeEfforts | undefined, effortSource(draft), model)
      : undefined;
  const levels = codex ? (known ?? CODEX) : CLAUDE;
  const needsModel = codex && !custom && !model;
  const note = needsModel
    ? t("effortNeedsModel")
    : value && !levels.includes(value) && (known || !codex)
      ? t("effortNotListed")
      : codex && !known
        ? t("effortUnconfirmed")
        : t("effortHelp");
  return (
    <AutoField label={label} help={note}>
      <FieldControl
        name="cli-reasoning_effort"
        field={{
          type: "select",
          name: label,
          width: "full",
          config: {
            emptyLabel: t("cliDefault"),
            options: [...new Set([...levels, ...(value ? [value] : [])])].map(
              (level) => ({ value: level, label: level }),
            ),
          },
        }}
        value={value}
        readonly={needsModel && !value}
        onChange={(next) => {
          const { reasoning_effort: _, ...rest } = options;
          const patched = next ? { ...rest, reasoning_effort: String(next) } : rest;
          onPatch({ cli_options: Object.keys(patched).length ? patched : null });
        }}
      />
    </AutoField>
  );
}
