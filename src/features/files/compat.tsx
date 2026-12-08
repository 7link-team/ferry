/**
 * The small UI kit the file manager was written against, on Ferry's radix
 * primitives and i18n: dialogs, sheets, context and dropdown menus, tooltips,
 * a simple select, and `useTranslations("files")` / `useLocale()`.
 */
import { cn } from "cn";
import { X } from "lucide-react";
import { ContextMenu as CM, Dialog as D, DropdownMenu as DM, Tooltip as T } from "radix-ui";
import * as React from "react";
import { i18n, type TextValues } from "../../shared/i18n/i18n";
import { currentLocale } from "../../shared/i18n/locale";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "../../shared/ui/select";

export { Button } from "../../shared/ui/button";

/** `render={<Button …/>}` children go inside the rendered element. */
function withRender(render: React.ReactElement | undefined, children: React.ReactNode) {
  return render ? React.cloneElement(render, undefined, children) : <button type="button">{children}</button>;
}

/* Dialog */
export const Dialog = D.Root;
export function DialogContent({ className, children, ...props }: React.ComponentProps<typeof D.Content>) {
  return <D.Portal>
    <D.Overlay className="fixed inset-0 z-50 bg-black/50" />
    <D.Content
      aria-describedby={undefined}
      className={cn("dialog-shell fixed left-1/2 top-1/2 z-50 grid w-[calc(100%-2rem)] max-w-lg -translate-x-1/2 -translate-y-1/2 gap-4 rounded-md border bg-background p-6 shadow-lg sm:w-full", className)}
      {...props}
    >
      {children}
      <D.Close className="absolute right-3 top-3 flex size-9 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-accent-foreground" aria-label={i18n.t("common.close", { defaultValue: "Close" })}>
        <X className="size-4" />
      </D.Close>
    </D.Content>
  </D.Portal>;
}
export function DialogHeader({ className, ...props }: React.ComponentProps<"div">) {
  return <div className={cn("flex flex-col space-y-1.5 text-center sm:text-left", className)} {...props} />;
}
export function DialogFooter({ className, ...props }: React.ComponentProps<"div">) {
  return <div className={cn("flex flex-col-reverse gap-2 sm:flex-row sm:justify-end", className)} {...props} />;
}
export function DialogTitle({ className, ...props }: React.ComponentProps<typeof D.Title>) {
  return <D.Title className={cn("text-lg font-semibold leading-none tracking-tight", className)} {...props} />;
}
export function DialogDescription({ className, ...props }: React.ComponentProps<typeof D.Description>) {
  return <D.Description className={cn("text-sm text-muted-foreground", className)} {...props} />;
}

/* Sheet: a dialog sliding in from a side. */
export const Sheet = D.Root;
export function SheetTrigger({ render, children }: { render?: React.ReactElement; children?: React.ReactNode }) {
  return <D.Trigger asChild>{withRender(render, children)}</D.Trigger>;
}
export function SheetContent({ side = "right", className, children, initialFocus, ...props }: React.ComponentProps<typeof D.Content> & { side?: "left" | "right" | "top" | "bottom"; initialFocus?: React.RefObject<HTMLElement | null> }) {
  const sides = {
    left: "inset-y-0 left-0 h-full w-3/4 border-r sm:max-w-[400px]",
    right: "inset-y-0 right-0 h-full w-3/4 border-l sm:max-w-[400px]",
    top: "inset-x-0 top-0 h-1/3 border-b",
    bottom: "inset-x-0 bottom-0 h-1/3 border-t",
  };
  return <D.Portal>
    <D.Overlay className="fixed inset-0 z-50 bg-black/50" />
    <D.Content
      aria-describedby={undefined}
      className={cn("fixed z-50 flex flex-col gap-4 bg-background shadow-lg", sides[side], className)}
      onOpenAutoFocus={initialFocus ? event => { event.preventDefault(); initialFocus.current?.focus(); } : undefined}
      {...props}
    >
      {children}
      <D.Close className="absolute right-3 top-3 flex size-9 items-center justify-center rounded-md text-muted-foreground hover:bg-accent" aria-label={i18n.t("common.close", { defaultValue: "Close" })}>
        <X className="size-4" />
      </D.Close>
    </D.Content>
  </D.Portal>;
}
export function SheetTitle({ className, ...props }: React.ComponentProps<typeof D.Title>) {
  return <D.Title className={cn("text-lg font-semibold leading-none tracking-tight", className)} {...props} />;
}

/* Tooltip */
export const TooltipProvider = ({ children }: { children: React.ReactNode }) => <T.Provider delayDuration={300}>{children}</T.Provider>;
export const Tooltip = T.Root;
export function TooltipTrigger({ render, children }: { render?: React.ReactElement; children?: React.ReactNode }) {
  return <T.Trigger asChild>{withRender(render, children)}</T.Trigger>;
}
export function TooltipContent({ className, ...props }: React.ComponentProps<typeof T.Content>) {
  return <T.Portal><T.Content sideOffset={4} className={cn("z-50 overflow-hidden rounded-md border bg-popover px-3 py-1.5 text-sm text-popover-foreground shadow-md", className)} {...props} /></T.Portal>;
}

const menuItem = "relative flex min-h-9 cursor-pointer select-none items-center gap-2 rounded-sm px-2 py-1.5 text-sm outline-none transition-colors focus:bg-accent focus:text-accent-foreground data-[disabled]:pointer-events-none data-[disabled]:opacity-50 [&_svg]:size-4 [&_svg]:shrink-0";
const menuContent = "z-50 min-w-[8rem] overflow-hidden rounded-md border bg-popover p-1 text-popover-foreground shadow-md";

/* Context menu: the trigger is a block element wrapping its content. */
export const ContextMenu = CM.Root;
export function ContextMenuTrigger({ children, ...props }: React.ComponentProps<"div">) {
  return <CM.Trigger asChild><div {...props}>{children}</div></CM.Trigger>;
}
export function ContextMenuContent({ className, ...props }: React.ComponentProps<typeof CM.Content>) {
  return <CM.Portal><CM.Content className={cn(menuContent, className)} {...props} /></CM.Portal>;
}
export function ContextMenuItem({ className, onClick, ...props }: React.ComponentProps<typeof CM.Item> & { onClick?: () => void }) {
  return <CM.Item className={cn(menuItem, className)} onSelect={onClick ? () => onClick() : undefined} {...props} />;
}
export function ContextMenuSeparator({ className, ...props }: React.ComponentProps<typeof CM.Separator>) {
  return <CM.Separator className={cn("-mx-1 my-1 h-px bg-muted", className)} {...props} />;
}
export const ContextMenuSub = CM.Sub;
export function ContextMenuSubTrigger({ className, children, ...props }: React.ComponentProps<typeof CM.SubTrigger>) {
  return <CM.SubTrigger className={cn(menuItem, className)} {...props}>{children}</CM.SubTrigger>;
}
export function ContextMenuSubContent({ className, ...props }: React.ComponentProps<typeof CM.SubContent>) {
  return <CM.Portal><CM.SubContent className={cn(menuContent, className)} {...props} /></CM.Portal>;
}

/* Dropdown menu */
export const DropdownMenu = DM.Root;
export function DropdownMenuTrigger(props: React.ComponentProps<typeof DM.Trigger>) {
  return <DM.Trigger {...props} />;
}
export function DropdownMenuContent({ className, ...props }: React.ComponentProps<typeof DM.Content>) {
  return <DM.Portal><DM.Content sideOffset={4} className={cn(menuContent, className)} {...props} /></DM.Portal>;
}
export function DropdownMenuItem({ className, onClick, ...props }: React.ComponentProps<typeof DM.Item> & { onClick?: () => void }) {
  return <DM.Item className={cn(menuItem, className)} onSelect={onClick ? () => onClick() : undefined} {...props} />;
}
export function DropdownMenuSeparator({ className, ...props }: React.ComponentProps<typeof DM.Separator>) {
  return <DM.Separator className={cn("-mx-1 my-1 h-px bg-muted", className)} {...props} />;
}

/* Select */
export function SimpleSelect({ options, value, onValueChange, disabled, className, triggerClassName, id, ...aria }: {
  options: { label: React.ReactNode; value: string }[] | Record<string, React.ReactNode>;
  value?: string;
  onValueChange: (value: string) => void;
  disabled?: boolean;
  className?: string;
  triggerClassName?: string;
  id?: string;
  "aria-label"?: string;
  "aria-labelledby"?: string;
}) {
  const items = Array.isArray(options) ? options : Object.entries(options).map(([value, label]) => ({ value, label }));
  return <Select value={value ?? ""} onValueChange={onValueChange} disabled={disabled}>
    <SelectTrigger id={id} className={cn(className, triggerClassName)} {...aria}><SelectValue /></SelectTrigger>
    <SelectContent>{items.map(o => <SelectItem key={o.value} value={o.value}>{o.label}</SelectItem>)}</SelectContent>
  </Select>;
}

/* i18n */
export function useLocale(): string {
  const [locale, setLocale] = React.useState(currentLocale());
  React.useEffect(() => {
    const update = () => setLocale(currentLocale());
    i18n.on("languageChanged", update);
    return () => i18n.off("languageChanged", update);
  }, []);
  return locale;
}

export type FileText = (key: string, values?: TextValues) => string;
/** The file manager's messages (`files` namespace), `{name}` placeholders. */
export function filesText(key: string, values?: TextValues): string {
  return i18n.t(key, { ns: "files", keySeparator: false, ...values });
}
export function useTranslations(_namespace: "files"): FileText {
  useLocale();
  return filesText;
}
