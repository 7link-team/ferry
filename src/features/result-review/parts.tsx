import { useState, type ReactNode } from "react";
import { cn } from "cn";
import { ApiError, errorText } from "../../shared/api/api";
import { commonText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { LIMITS, rt, type AnchorRange } from "./api";

/** 44px targets on tablets, phones and any touch screen. */
export const touch = "max-[1199px]:min-h-11 pointer-coarse:min-h-11";
/** The shared dialogs close with a 36px button; make it a full target here. */
export const closeTouch = "[&>button:last-child]:max-[1199px]:size-11 [&>button:last-child]:pointer-coarse:size-11";
export const field = `w-full min-w-0 rounded-md border bg-background px-2 text-base outline-none focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 disabled:opacity-50 min-[1200px]:h-9 min-[1200px]:text-sm ${touch}`;

/** A conflict reloads the page's data but never what the person typed. */
export const problem = (cause: unknown) => cause instanceof ApiError && cause.status === 409 ? `${errorText(cause)} ${rt("conflict")}` : errorText(cause);
export const lineLabel = ({ start, end }: { start: number; end: number }) => start === end ? rt("line", { start }) : rt("lines", { start, end });
export const positionLabel = (place: AnchorRange) => place.path
  ? `${place.path} · ${rt(place.side === "old" ? "diffOldSide" : "diffNewSide")} · ${lineLabel(place)}`
  : lineLabel(place);

/** Untrusted text, shown as written and folded when long. */
export function PlainText({ children, rows, className }: { children: string; rows: number; className?: string }) {
  const [open, setOpen] = useState(false);
  const long = children.split("\n").length > rows || children.length > rows * 80;
  return <div className="min-w-0">
    <div className={cn("whitespace-pre-wrap [overflow-wrap:anywhere]", className)}
      style={long && !open ? { display: "-webkit-box", WebkitBoxOrient: "vertical", WebkitLineClamp: rows, overflow: "hidden" } : undefined}>{children}</div>
    {long && <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className={cn("inline-flex items-center rounded text-xs text-primary underline-offset-4 outline-none hover:underline focus-visible:ring-2 focus-visible:ring-ring", touch)}>{rt(open ? "less" : "more")}</button>}
  </div>;
}

export function Quote({ children, label, rows = 3 }: { children: string; label?: string | undefined; rows?: number }) {
  return <figure className="min-w-0 border-l-2 border-border pl-2 text-xs text-muted-foreground">
    {label && <figcaption className="font-medium">{label}</figcaption>}
    <PlainText rows={rows}>{children}</PlainText>
  </figure>;
}

/** The text box behind adding, editing and reopening; the owner keeps the text. */
export function Composer({ label, value, onChange, onSubmit, onCancel, submitLabel, busy, error, optional = false, blocked, autoFocus = true, children }: {
  label: string; value: string; onChange: (value: string) => void;
  onSubmit: () => void; onCancel: () => void; submitLabel: string;
  busy: boolean; error: string; optional?: boolean;
  /** Something other than the text prevents saving. */
  blocked?: boolean; autoFocus?: boolean; children?: ReactNode;
}) {
  const length = [...value.trim()].length;
  const ready = !busy && !blocked && length <= LIMITS.body && (optional || length > 0);
  return <div role="group" aria-label={label} data-review-composer className="flex min-w-0 flex-col gap-2">
    {children}
    <textarea aria-label={label} autoFocus={autoFocus} rows={4} value={value} disabled={busy} aria-invalid={length > LIMITS.body}
      onChange={event => onChange(event.target.value)}
      onKeyDown={event => { if (event.key === "Enter" && (event.ctrlKey || event.metaKey) && ready) { event.preventDefault(); onSubmit(); } }}
      className="max-h-60 min-h-24 w-full min-w-0 resize-y rounded-md border bg-background px-3 py-2 text-base outline-none focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 aria-invalid:border-destructive min-[1200px]:text-sm" />
    {error && <InlineAlert>{error}</InlineAlert>}
    <div className="flex flex-wrap items-center justify-end gap-2">
      <span className={cn("mr-auto text-xs tabular-nums", length > LIMITS.body ? "text-destructive" : "text-muted-foreground")}>{length}/{LIMITS.body}</span>
      <Button variant="outline" size="sm" className={touch} disabled={busy} onClick={onCancel}>{commonText("common.cancel")}</Button>
      <Button size="sm" className={touch} disabled={!ready} onClick={onSubmit}>{busy ? commonText("common.saving") : submitLabel}</Button>
    </div>
  </div>;
}
