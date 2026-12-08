import type { FileUsage } from "./api"
import { useLocale, useTranslations } from "./compat"
import { fileSizeLabel } from "./file-browser-model"

/**
 * What the workspace's files take against its capacity, and the largest file
 * it accepts. A limit left unset reads as unlimited.
 */
export function StorageUsage({ usage }: { usage: FileUsage }) {
  const tf = useTranslations("files")
  const locale = useLocale()
  const used = fileSizeLabel(usage.used_bytes, locale)
  const total = usage.total_bytes
  const share = total ? Math.min(1, usage.used_bytes / total) : 0
  return (
    <div data-storage-usage className="space-y-1.5 px-2 text-xs text-muted-foreground">
      <p className="flex flex-wrap justify-between gap-x-2">
        <span>{tf("storageUsed")}</span>
        <span className="tabular-nums text-foreground">
          {total
            ? tf("storageOf", { used, total: fileSizeLabel(total, locale) })
            : tf("storageUnlimited", { used })}
        </span>
      </p>
      {total ? (
        <div
          role="progressbar"
          aria-label={tf("storageUsed")}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={Math.round(share * 100)}
          className="h-1.5 overflow-hidden rounded-full bg-muted"
        >
          <div
            className={share >= 0.9 ? "h-full bg-destructive" : "h-full bg-primary"}
            style={{ width: `${share * 100}%` }}
          />
        </div>
      ) : null}
      <p>
        {usage.upload_bytes
          ? tf("storageUploadLimit", { size: fileSizeLabel(usage.upload_bytes, locale) })
          : tf("storageUploadUnlimited")}
      </p>
    </div>
  )
}
