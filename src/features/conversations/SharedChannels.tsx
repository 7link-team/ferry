import { useEffect, useRef, useState } from "react";
import { Dialog } from "radix-ui";
import { Network, Share2, X } from "lucide-react";
import { api, ApiError, errorText } from "../../shared/api/api";
import type { ReactNode } from "react";
import { Button } from "../../shared/ui/button";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { randomUUID } from "../../shared/uuid";
import type { Attachment } from "./AttachmentView";
import { Composer, type ComposerDraft } from "./Composer";
import { ConversationMessage } from "./ConversationMarkdown";
import { conversationText as t } from "./resource-config";

export interface Share {
  id: string;
  title: string;
  state: string;
  target_workspace: string;
  source_workspace: string;
  can_open: boolean;
  version: number;
  member_ids?: string[];
  updated_at?: number;
}
type Page = { items: Share[] };

export function SharedChannels({ endpoint }: { endpoint: string }) {
  const location = `${endpoint}/shared-channels`;
  const [items, setItems] = useState<Share[]>([]);
  const [workspaceId, setWorkspaceId] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const title = t("shareWithWorkspace");

  async function run(operation?: () => Promise<unknown>) {
    setBusy(true);
    setError("");
    try {
      await operation?.();
      setItems((await api<Page>(location)).items);
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setBusy(false);
    }
  }

  return <Dialog.Root onOpenChange={open => { if (open) void run(); }}>
    <Dialog.Trigger asChild><Button type="button" variant="ghost" aria-label={title} title={title} className="min-h-11 md:w-11 md:px-0">
      <Share2 /><span className="md:hidden">{title}</span>
    </Button></Dialog.Trigger>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-50 bg-black/50" />
      <Dialog.Content className="dialog-shell fixed left-1/2 top-1/2 z-50 w-[min(44rem,calc(100%-1rem))] -translate-x-1/2 -translate-y-1/2 gap-3 rounded-xl border bg-background p-3 shadow-xl sm:p-4">
        <header className="flex shrink-0 items-center gap-2 border-b pb-2">
          <Share2 className="size-5 shrink-0 text-muted-foreground" />
          <Dialog.Title className="min-w-0 flex-1 font-semibold [overflow-wrap:anywhere]">{title}</Dialog.Title>
          <Dialog.Close asChild><Button type="button" variant="ghost" size="icon" className="size-11" aria-label={t("close")}><X /></Button></Dialog.Close>
        </header>
        <Dialog.Description className="text-sm text-muted-foreground">{t("sharedOutgoingHelp")}</Dialog.Description>
        {error && <InlineAlert>{error}</InlineAlert>}
        <div className="dialog-body min-h-0 space-y-3 overflow-y-auto">
          <div className="flex flex-wrap gap-2">
            <Input className="min-h-11 min-w-0 flex-1 basis-44" inputMode="numeric" aria-label={t("sharedWorkspaceId")} placeholder={t("sharedWorkspaceId")} value={workspaceId} onChange={e => setWorkspaceId(e.target.value)} />
            <Button type="button" className="min-h-11" disabled={busy || !/^\d+$/.test(workspaceId)} onClick={() => void run(async () => {
              await api(location, { method: "POST", body: JSON.stringify({ target_workspace: workspaceId }) });
              setWorkspaceId("");
            })}>{t("sharedInvite")}</Button>
          </div>
          {busy && <p role="status" className="p-3 text-sm text-muted-foreground">{t("sharedLoading")}</p>}
          {!busy && !error && items.length === 0 && <p className="rounded-lg border border-dashed p-6 text-center text-sm text-muted-foreground">{t("sharedEmpty")}</p>}
          {items.map(item => <section key={item.id} className="grid min-w-0 items-center gap-x-3 gap-y-2 border-b px-2 py-3 sm:grid-cols-[minmax(0,1fr)_auto]">
            <div className="min-w-0">
              <p className="font-medium [overflow-wrap:anywhere]">{item.title || item.target_workspace}</p>
              <p className="mt-0.5 text-sm text-muted-foreground">{t(`sharedState.${item.state}`)}</p>
            </div>
            {item.state !== "revoked" && <Button type="button" variant="ghost" className="min-h-11 justify-self-start" disabled={busy}
              onClick={() => void run(() => api(`${location}/${item.id}`, { method: "DELETE" }))}>{t("sharedRevoke")}</Button>}
          </section>)}
        </div>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

export function SharedConversation({ endpoint, share, unavailable, error, manage, canSend, navigationAction, appActions, onChanged }: {
  endpoint: string; share: Share | undefined; unavailable: boolean; error?: string | undefined;
  manage: boolean; canSend: boolean; navigationAction: ReactNode; appActions?: ReactNode; onChanged: () => void;
}) {
  const [members, setMembers] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState("");

  async function change(revoke: boolean) {
    if (!share) return;
    setBusy(true);
    setActionError("");
    try {
      const fields = revoke ? { revoke: true } : { member_ids: (members ?? "").trim().split(/[ ,]+/) };
      await api(endpoint, { method: "PATCH", body: JSON.stringify({ version: share.version, ...fields }) });
      setMembers(undefined);
      onChanged();
    } catch (cause) {
      setActionError(errorText(cause));
      onChanged();
    } finally {
      setBusy(false);
    }
  }

  return <section className="flex min-h-0 min-w-0 flex-1 flex-col">
    <header className="flex shrink-0 items-center gap-2 border-b bg-background px-3 py-2 md:px-6 md:py-3">
      {navigationAction}
      <span aria-hidden className="hidden size-10 shrink-0 items-center justify-center rounded-lg bg-muted md:flex"><Network className="size-5" /></span>
      <h2 className="min-w-0 flex-1 truncate text-base font-semibold" title={share?.title}>{share?.title ?? t("sharedChannels")}</h2>
      <div data-header-bar data-compact="" className="flex min-w-0 flex-nowrap items-center gap-1 md:hidden">{appActions}</div>
    </header>
    {error && <InlineAlert className="m-3">{error}</InlineAlert>}
    {!share && !error && <p role="status" className="p-4 text-sm text-muted-foreground">{t(unavailable ? "sharedUnavailable" : "sharedLoading")}</p>}
    {share && manage && <div className="shrink-0 space-y-2 border-b px-3 py-2 md:px-6">
      <div className="flex flex-wrap items-center gap-2">
        {!share.can_open && <span className="text-sm text-muted-foreground">{t(`sharedState.${share.state}`)}</span>}
        <Button type="button" variant="outline" className="min-h-11" onClick={() => setMembers(members === undefined ? share.member_ids?.join(", ") ?? "" : undefined)}>{t("sharedMembers")}</Button>
        <Button type="button" variant="ghost" className="min-h-11" disabled={busy} onClick={() => void change(true)}>{t("sharedRevoke")}</Button>
      </div>
      {members !== undefined && <div className="flex flex-wrap gap-2">
        <Input aria-label={t("sharedMemberIds")} placeholder={t("sharedMemberIds")} value={members} onChange={e => setMembers(e.target.value)} className="min-h-11 min-w-0 flex-1 basis-44" />
        <Button type="button" className="min-h-11" disabled={busy || !/^\d+(?:[ ,]+\d+)*$/.test(members.trim())} onClick={() => void change(false)}>{t("sharedConfirm")}</Button>
      </div>}
      {actionError && <InlineAlert>{actionError}</InlineAlert>}
    </div>}
    {share?.can_open && <SharedHistory endpoint={endpoint} canSend={canSend} />}
  </section>;
}

interface History {
  state: string;
  viewer_id: string;
  members: { id: string; name: string }[];
  messages: { id: string; prompt: string; sender_name: string; role: string; retracted_at?: number; unread?: boolean; attachments: Attachment[] }[];
}
const emptyDraft = { prompt:"", attachments:[] };

function SharedHistory({ endpoint, canSend }: { endpoint: string; canSend: boolean }) {
  const [room, setRoom] = useState<History>();
  const [draft, setDraft] = useState<ComposerDraft>(emptyDraft);
  const [outgoing, setOutgoing] = useState<{ text: string; failed?: boolean }>();
  const [error, setError] = useState("");
  const request = useRef<{ id: string; draft: ComposerDraft }>(undefined);
  const feed = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const controller = new AbortController();
    async function load() {
      try {
        const latest = await api<History>(endpoint, { signal:controller.signal });
        if (controller.signal.aborted) return;
        setRoom(latest);
        setError("");
      } catch (cause) {
        if (controller.signal.aborted) return;
        if (cause instanceof ApiError && [401,403,404].includes(cause.status)) {
          setRoom(undefined);
          setDraft(emptyDraft);
          setOutgoing(undefined);
          request.current = undefined;
        }
        setError(errorText(cause));
      }
    }
    void load();
    const timer = setInterval(() => { if (document.visibilityState !== "hidden") void load(); }, 3000);
    return () => { controller.abort(); clearInterval(timer); };
  }, [endpoint]);
  const lastUnread = room?.messages.filter(message => message.unread).at(-1)?.id;
  useEffect(() => {
    if (!lastUnread) return;
    void api(`${endpoint}/read`, {method:"POST",body:JSON.stringify({message_id:lastUnread})}).catch(() => {});
  }, [endpoint, lastUnread]);
  const latest = room?.messages.at(-1)?.id;
  useEffect(() => {
    const node = feed.current;
    if (node) node.scrollTop = node.scrollHeight;
  }, [latest, outgoing]);

  async function send() {
    if (outgoing && !outgoing.failed) return;
    const message = request.current ?? { id:randomUUID(), draft };
    request.current = message;
    setDraft(emptyDraft);
    setOutgoing({ text:message.draft.prompt });
    try {
      await api(`${endpoint}/messages`, { method:"POST", body:JSON.stringify({
        client_id:message.id, prompt:message.draft.prompt, attachments:message.draft.attachments,
        mentions:message.draft.mentions,
      }) });
      setRoom(await api<History>(endpoint));
      setOutgoing(undefined);
      request.current = undefined;
    } catch {
      setOutgoing({ text:message.draft.prompt, failed:true });
    }
  }

  return <>
    {error && <InlineAlert>{error}</InlineAlert>}
    {!room && !error && <p role="status">{t("sharedLoading")}</p>}
    {room && <>
      <div ref={feed} className="dialog-body min-h-0 flex-1 space-y-2 overflow-auto p-1" aria-label={t("messages")}>
        {room.messages.map(message => <article key={message.id} className="min-w-0 rounded-md border p-3" aria-label={message.sender_name}>
          <p className="text-sm font-medium [overflow-wrap:anywhere]">{message.sender_name}</p>
          <ConversationMessage endpoint={endpoint} streaming={false} attachments={message.attachments}
            inlineImages={message.role === "assistant" && !message.retracted_at}>
            {message.retracted_at ? t("retracted") : message.prompt}
          </ConversationMessage>
        </article>)}
        {outgoing && <article className="rounded-md border p-3 [overflow-wrap:anywhere]">
          <p>{outgoing.text}</p>
          <p role="status">{t(outgoing.failed ? "messageSendFailed" : "messageSending")}</p>
          {outgoing.failed && <Button type="button" className="min-h-11" onClick={() => void send()}>{t("resendMessage")}</Button>}
        </article>}
      </div>
      {canSend && <Composer key={endpoint} endpoint={endpoint} messageId="shared-channel-message" uploadOwner={room.viewer_id} draft={draft} onChange={setDraft} onSend={send}
        disabled={room.state !== "active" || !!outgoing} busy={false} onStop={() => {}} group agents={[]}
        people={room.members.filter(member => member.id !== room.viewer_id)} />}
    </>}
  </>;
}
