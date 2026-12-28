/**
 * The one renderer for the actions of a list row. A list decides which actions
 * it has; every row then passes the same items in the same order, so the icons
 * line up from row to row and from list to list:
 *
 *   - up to four actions: one icon each;
 *   - more than four: the first three, and the rest in a "more" menu;
 *   - phones: everything in one menu, with names;
 *   - an action a row cannot offer stays in its place, greyed out, with the reason.
 */
import { cn } from "cn";
import { Ellipsis, EllipsisVertical, Loader2 } from "lucide-react";
import { useState, type MouseEvent, type ReactNode } from "react";
import { toast } from "sonner";
import { commonText, useCommonTranslation } from "../i18n/i18n";
import { Button } from "./button";
import { DropdownMenu, DropdownMenuCheckboxItem, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "./dropdown-menu";
import { useCoarsePointer, usePhone } from "./use-phone";

export interface RowActionItem {
  key: string;
  label: string;
  /** Accessible name where the label alone is ambiguous, e.g. "Delete note.txt". */
  name?: string;
  icon: ReactNode;
  destructive?: boolean | undefined;
  /** Why this row does not offer the action; it then stays visible but does nothing. */
  unavailable?: string | undefined;
  /** Running right now. */
  busy?: boolean | undefined;
  /** Locked for a moment, e.g. while another operation runs. */
  disabled?: boolean | undefined;
  pressed?: boolean | undefined;
  /** Makes the action a real link; `onSelect` then handles a plain click. */
  href?: string | undefined;
  newTab?: boolean | undefined;
  download?: string | undefined;
  onSelect?: (() => void) | undefined;
}

const POSITIONS = 4;
const inlineCount = (total: number) => total > POSITIONS ? POSITIONS - 1 : total;
/** Column width for a table whose rows have this many actions. */
export function useRowActionsWidth(total: number) {
  const phone = usePhone(), coarse = useCoarsePointer();
  return Math.max(80, (phone ? 1 : Math.min(total, POSITIONS)) * (coarse ? 44 : 36) + 24);
}

const linkProps = (item: RowActionItem) => ({
  href: item.href,
  ...(item.newTab ? { target: "_blank", rel: "noopener noreferrer" } : {}),
  ...(item.download !== undefined ? { download: item.download } : {}),
});
/** Middle-click, copy-link and open-in-new-tab keep working; only a plain click is taken over. */
const takesOver = (item: RowActionItem, event: MouseEvent) =>
  !!item.onSelect && !item.newTab && item.download === undefined && !(event.metaKey || event.ctrlKey || event.shiftKey || event.button !== 0);

function InlineAction({ item }: { item: RowActionItem }) {
  const name = item.name ?? item.label;
  const className = cn(
    "inline-flex size-8 shrink-0 items-center justify-center rounded-md outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50 pointer-coarse:size-11 [&_svg]:size-4",
    item.unavailable ? "cursor-not-allowed text-muted-foreground opacity-50 hover:bg-transparent"
      : item.destructive ? "text-destructive" : "text-primary",
    item.pressed && "bg-accent",
    "disabled:cursor-not-allowed disabled:opacity-50",
  );
  if (item.href !== undefined && !item.unavailable && !item.disabled && !item.busy) return <a
    {...linkProps(item)} data-row-action={item.key} aria-label={name} title={item.label} className={className}
    onClick={event => { if (takesOver(item, event)) { event.preventDefault(); item.onSelect!(); } }}
  >{item.icon}</a>;
  return <button
    type="button" data-row-action={item.key} aria-label={name} className={className}
    title={item.unavailable ? `${item.label}：${item.unavailable}` : item.label}
    disabled={item.disabled || item.busy} aria-busy={item.busy || undefined}
    aria-pressed={item.pressed}
    // Stays focusable, so the reason reaches the keyboard and, through a tap, touch screens.
    aria-disabled={item.unavailable ? true : undefined}
    onClick={() => { if (item.unavailable) toast.info(item.unavailable, { id: "row-action" }); else item.onSelect?.(); }}
  >{item.busy ? <Loader2 className="animate-spin" /> : item.icon}</button>;
}

function ActionMenu({ items, phone, name }: { items: RowActionItem[]; phone: boolean; name?: string | undefined }) {
  const [open, setOpen] = useState(false);
  const busy = items.some(item => item.busy);
  const label = commonText(phone ? "table.actions" : "table.moreActions");
  const Icon = busy ? Loader2 : phone ? EllipsisVertical : Ellipsis;
  return <DropdownMenu open={open} onOpenChange={setOpen}>
    <DropdownMenuTrigger asChild>
      <Button type="button" variant="ghost" size="icon" data-row-actions-more className={phone ? "size-11 shrink-0" : "size-8 text-primary pointer-coarse:size-11"}
        aria-label={name ? `${label} · ${name}` : label} title={label} aria-busy={busy || undefined}><Icon className={cn("size-4", busy && "animate-spin")} /></Button>
    </DropdownMenuTrigger>
    <DropdownMenuContent align="end" collisionPadding={8} className="max-w-[min(20rem,calc(100vw-1rem))]">
      {items.map((item, index) => {
        const content = <>
          {item.busy ? <Loader2 className="animate-spin" /> : item.icon}
          <span className="min-w-0 flex-1 break-words">{item.label}
            {item.unavailable && <span className="block text-xs font-normal">{item.unavailable}</span>}</span>
        </>;
        const shared = {
          "data-row-action": item.key,
          className: cn("min-h-9 max-md:min-h-11 pointer-coarse:min-h-11", item.unavailable && "cursor-not-allowed text-muted-foreground focus:text-muted-foreground [&_svg]:opacity-50"),
          ...(item.destructive && !item.unavailable ? { variant: "destructive" as const } : {}),
        };
        const locked = item.disabled || item.busy;
        const ariaDisabled = Boolean(locked || item.unavailable) || undefined;
        const select = (event: Event) => {
          if (item.unavailable) event.preventDefault(); else item.onSelect?.();
        };
        return <div key={item.key} role="none">
          {index > 0 && index === items.length - 1 && item.destructive && <DropdownMenuSeparator />}
          {item.href !== undefined && !item.unavailable && !locked
            ? <DropdownMenuItem asChild {...shared}><a {...linkProps(item)} onClick={event => {
                if (!takesOver(item, event)) return;
                // Preventing the navigation also keeps the menu open, so it is closed here.
                event.preventDefault(); setOpen(false); item.onSelect!();
              }}>{content}</a></DropdownMenuItem>
            : item.pressed !== undefined
              ? <DropdownMenuCheckboxItem {...shared} checked={item.pressed} disabled={!!locked} aria-disabled={ariaDisabled} onSelect={select}>{content}</DropdownMenuCheckboxItem>
              : <DropdownMenuItem {...shared} disabled={!!locked} aria-disabled={ariaDisabled} onSelect={select}>{content}</DropdownMenuItem>}
        </div>;
      })}
    </DropdownMenuContent>
  </DropdownMenu>;
}

/** `name` identifies the row for screen readers where the list shows no table row around it. */
export function RowActions({ items, name }: { items: RowActionItem[]; name?: string }) {
  useCommonTranslation();
  const phone = usePhone();
  if (!items.length) return null;
  const inline = phone ? 0 : inlineCount(items.length);
  return <div data-row-actions className="inline-flex shrink-0 items-center justify-end gap-1 pointer-coarse:gap-0">
    {items.slice(0, inline).map(item => <InlineAction key={item.key} item={item} />)}
    {items.length > inline && <ActionMenu items={items.slice(inline)} phone={phone} name={name} />}
  </div>;
}
