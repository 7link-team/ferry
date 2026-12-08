import { useState } from "react";
import { AutoField } from "../shared/forms/auto-form";
import { commonText, i18n, useCommonTranslation, type TextValues } from "../shared/i18n/i18n";
import { Input } from "../shared/ui/input";
import { fileSizeLabel } from "../features/files/file-browser-model";

export const workspaceLimitKeys = ["file_upload_bytes", "file_total_bytes"] as const;
const units = [["MiB", 1024 ** 2], ["GiB", 1024 ** 3], ["TiB", 1024 ** 4]] as const;
const text = (key: string, values?: TextValues) => commonText(`resource-domain:platform.${key}`, values);
/** The largest unit the size is a whole number of. */
const unitFor = (bytes: number) => [...units].reverse().find(([, size]) => bytes >= size && bytes % size === 0)?.[1] ?? units[0][1];

type Props = {
  draft: Record<string, unknown>;
  readOnly: boolean;
  onPatch: (patch: { file_limits: Record<string, number | null> }) => void;
};

/**
 * A workspace's own file limits beside the platform's: follow the platform,
 * unlimited, or its own size, larger or smaller than the platform's.
 */
export function PlatformWorkspaceLimits({ draft, readOnly, onPatch }: Props) {
  useCommonTranslation();
  const locale = i18n.language || "en";
  const own = (draft.file_limits ?? {}) as Record<string, number | null>;
  const platform = (draft.platform_file_limits ?? {}) as Record<string, number | null>;
  const used = typeof draft.file_used_bytes === "number" ? draft.file_used_bytes : undefined;
  const [chosen, setChosen] = useState<Record<string, number>>({});
  const size = (value: number | null | undefined) => value ? fileSizeLabel(value, locale) : text("resourceLimits.unlimited");
  const patch = (key: string, value: number | null | undefined) => {
    const next = { ...own };
    if (value === undefined) delete next[key]; else next[key] = value;
    onPatch({ file_limits: next });
  };
  return <div className="min-w-0 space-y-4" data-workspace-limits>
    <p className="text-sm leading-relaxed text-muted-foreground">{text("fileLimits.help")}</p>
    {used !== undefined && <p className="text-sm" data-file-used>{text("fileLimits.used", { size: fileSizeLabel(used, locale) })}</p>}
    <div className="grid min-w-0 gap-4 xl:grid-cols-2">
      {workspaceLimitKeys.map(key => {
        const mode = !(key in own) ? "inherit" : own[key] == null ? "unlimited" : "custom";
        const value = own[key];
        const unit = chosen[key] ?? (value ? unitFor(value) : units[1][1]);
        const label = text(`resourceLimits.field.${key}`);
        return <AutoField key={key} name={`file_limits.${key}`} label={label} data-workspace-limit={key}>
          {readOnly ? <span className="min-h-11 py-2.5 text-sm">{mode === "inherit" ? text("fileLimits.inherit", { value: size(platform[key]) }) : size(value)}</span>
            : <div className="flex min-w-0 flex-wrap items-center gap-2">
              <select aria-label={label} className="min-h-11 max-w-full rounded-md border border-input bg-background px-3 text-sm" value={mode}
                onChange={event => patch(key, event.target.value === "inherit" ? undefined : event.target.value === "unlimited" ? null : (platform[key] ?? 10 * 1024 ** 3))}>
                <option value="inherit">{text("fileLimits.inherit", { value: size(platform[key]) })}</option>
                <option value="unlimited">{text("resourceLimits.unlimited")}</option>
                <option value="custom">{text("resourceLimits.custom")}</option>
              </select>
              {mode === "custom" && value != null && <>
                <Input type="number" min={1} step="any" className="min-h-11 w-32 max-w-full grow basis-24" aria-label={`${label} (${units.find(([, n]) => n === unit)![0]})`}
                  value={String(Math.round((value / unit) * 100) / 100)}
                  onChange={event => { const n = Number(event.target.value); if (Number.isFinite(n) && n > 0) patch(key, Math.max(1, Math.min(Number.MAX_SAFE_INTEGER, Math.round(n * unit)))); }} />
                <select aria-label={`${label} unit`} className="min-h-11 rounded-md border border-input bg-background px-2 text-sm" value={unit}
                  onChange={event => { const next = Number(event.target.value); setChosen(current => ({ ...current, [key]: next })); patch(key, Math.max(1, Math.min(Number.MAX_SAFE_INTEGER, Math.round((value / unit) * next)))); }}>
                  {units.map(([name, n]) => <option key={name} value={n}>{name}</option>)}
                </select>
              </>}
            </div>}
        </AutoField>;
      })}
    </div>
  </div>;
}
