import type { ReactNode } from "react";
import { cn } from "cn";
import { ct } from "./types";

/** A labelled form field: a red * when required and a live count against the
 * server's length limit, so nobody learns the rules from a rejected save. */
export function FormField({ id, label, children, wide = false, help, required = false, count }: {
  id: string;
  label: string;
  children: ReactNode;
  wide?: boolean;
  help?: string | undefined;
  required?: boolean;
  /** Characters used and allowed. */
  count?: { value: string; max: number } | undefined;
}) {
  const used = count ? [...count.value].length : 0;
  return <div className={wide ? "sm:col-span-2" : undefined} data-form-field={id}>
    <label htmlFor={id} className="mb-1 flex items-baseline gap-1 text-sm font-medium">
      <span>{label}</span>
      {required && <span className="text-destructive" aria-hidden="true" data-required>*</span>}
      {required && <span className="sr-only">{ct("required")}</span>}
    </label>
    {children}
    {(help || count) && <div className="mt-1 flex items-start gap-2 text-xs text-muted-foreground">
      {help && <p className="min-w-0 flex-1">{help}</p>}
      {count && <span className={cn("ml-auto shrink-0 tabular-nums", used >= count.max && "font-medium text-destructive")} data-char-count aria-live="polite">{used}/{count.max}</span>}
    </div>}
  </div>;
}
