import { WandSparkles } from "lucide-react";
import { Popover } from "radix-ui";
import type { ButtonHTMLAttributes, ReactElement, ReactNode } from "react";
import { cn } from "cn";
import { Button } from "../../shared/ui/button";

type WritingPopoverProps = {
  label: string;
  children: ReactNode;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  trigger: ReactElement;
  wide?: boolean;
  contentAttrs?: Record<`data-${string}`, string | boolean>;
};

/** Shared anchored surface for writing helpers. Opening never submits a draft. */
export function WritingPopover({ label, children, open, onOpenChange, trigger, wide, contentAttrs }: WritingPopoverProps) {
  return <Popover.Root open={open} onOpenChange={onOpenChange}>
    <Popover.Trigger asChild>{trigger}</Popover.Trigger>
    <Popover.Portal>
      <Popover.Content {...contentAttrs} aria-label={label} align="end" sideOffset={6} collisionPadding={12} className={cn("z-[100] flex max-h-[var(--radix-popover-content-available-height)] max-w-[calc(100vw-1.5rem)] min-w-0 flex-col gap-3 overflow-auto rounded-lg border bg-popover p-4 text-popover-foreground shadow-lg", wide ? "w-[30rem]" : "w-80")}>
        {children}
      </Popover.Content>
    </Popover.Portal>
  </Popover.Root>;
}

/** Contextual writing tools; the caller still owns inputs and async mutations. */
export function AgentWritingPopover({ label, children, triggerProps, ...control }: Pick<WritingPopoverProps, "label" | "children" | "open" | "onOpenChange"> & { triggerProps?: Pick<ButtonHTMLAttributes<HTMLButtonElement>, "disabled"> & Record<`data-${string}`, string> }) {
  return <WritingPopover label={label} {...control} trigger={
    <Button {...triggerProps} type="button" variant="ghost" size="icon" className="size-11 shrink-0 text-primary" aria-label={label} title={label}>
      <WandSparkles className="size-4" aria-hidden="true" />
    </Button>
  }>
    <p className="break-words text-sm font-semibold">{label}</p>
    {children}
  </WritingPopover>;
}
