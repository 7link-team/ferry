import { useRef } from "react";
import { X } from "lucide-react";
import { Dialog } from "radix-ui";
import { Button } from "../../shared/ui/button";
import { conversationText as t } from "./resource-config";
import type { Inbox, InboxItem } from "./use-inbox";

export function inboxTarget(item: InboxItem) {
  if (item.kind === "action_card") return `card:${item.card_id}`;
  if (item.kind === "reminder") return `reminder:${item.reminder_id}`;
  return `turn:${item.turn_id}:${item.request_id}`;
}

function summary(item: InboxItem) {
  switch (item.kind) {
    case "approval": return `${t("approvalNeeded")} · ${item.tool}`;
    case "ended_approval": return `${t("decisionEnded")} · ${item.tool}`;
    case "question": return item.input?.question || t("waitingQuestion");
    case "action_card": return `${t("actionCardCreateGroup")} · ${item.title}`;
    case "reminder": return `${t("reminder")} · ${item.title}`;
  }
}

export function InboxBadge({ inbox, open }: {
  inbox: Inbox | undefined;
  open: (item: InboxItem) => void;
}) {
  /** The chosen item takes the focus in its conversation; the closing list must not take it back. */
  const chosen = useRef(false);
  if (!inbox?.items?.length) return null;
  const count = inbox.truncated ? "100+" : inbox.items.length;
  const label = `${t("personalInbox")} · ${count}`;
  return <Dialog.Root>
    <Dialog.Trigger asChild>
      <Button type="button" variant="ghost" className="h-11 min-w-11 px-1" aria-label={label} title={label}>
        <span data-inbox-badge className="min-w-5 rounded-full bg-primary px-1.5 text-xs font-semibold leading-5 text-primary-foreground tabular-nums">{count}</span>
      </Button>
    </Dialog.Trigger>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-50 bg-black/40" />
      <Dialog.Content aria-describedby={undefined} onOpenAutoFocus={() => { chosen.current = false; }}
        onCloseAutoFocus={event => { if (chosen.current) event.preventDefault(); }} className="fixed left-1/2 top-1/2 z-50 flex max-h-[85dvh] w-[min(28rem,calc(100vw-1.5rem))] -translate-x-1/2 -translate-y-1/2 flex-col rounded-xl border bg-background p-3 shadow-xl">
        <header className="flex items-center justify-between gap-2">
          <Dialog.Title className="min-w-0 font-semibold [overflow-wrap:anywhere]">{label}</Dialog.Title>
          <Dialog.Close asChild><Button type="button" variant="ghost" size="icon" className="size-11" aria-label={t("close")}><X /></Button></Dialog.Close>
        </header>
        <div className="min-h-0 divide-y overflow-y-auto overscroll-contain">
          {inbox.items.map(item => <Dialog.Close asChild key={inboxTarget(item)}>
            <button type="button" data-inbox-item className="block min-h-11 w-full rounded-md p-2 text-left text-sm [overflow-wrap:anywhere] hover:bg-accent focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" onClick={() => { chosen.current = true; open(item); }}>
              <span className="block font-medium">{item.conversation_title}</span>
              <span className="text-muted-foreground">{summary(item)}</span>
            </button>
          </Dialog.Close>)}
        </div>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}
