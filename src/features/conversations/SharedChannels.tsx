import { useEffect, useRef, useState } from "react";
import { Dialog } from "radix-ui";
import { ArrowLeft, ChevronRight, Network, Share2, X } from "lucide-react";
import { cn } from "cn";
import { api, ApiError, errorText } from "../../shared/api/api";
import { base } from "../../shared/api/resource";
import { Button } from "../../shared/ui/button";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { randomUUID } from "../../shared/uuid";
import { AttachmentView, type Attachment } from "./AttachmentView";
import { Composer, type ComposerDraft } from "./Composer";
import { ConversationMessage } from "./ConversationMarkdown";
import { conversationText as t } from "./resource-config";

interface Share {
  id: string;
  title: string;
  state: string;
  target_workspace: string;
  source_workspace: string;
  can_open: boolean;
  version: number;
  member_ids?: string[];
}
type Page = { items: Share[] };

export function SharedChannels({ workspace, endpoint, manage, canSend, sidebar }: {
  workspace: string; endpoint?: string; manage: boolean; canSend: boolean; sidebar?: boolean;
}) {
  const location = endpoint ? `${endpoint}/shared-channels` : base(workspace, "shared-channels");
  const [open, setOpen] = useState(false);
  const [items, setItems] = useState<Share[]>([]);
  const [selected, setSelected] = useState<Share>();
  const [workspaceId, setWorkspaceId] = useState("");
  const [members, setMembers] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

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

  const validMembers = /^\d+(?:[ ,]+\d+)*$/.test(members.trim());
  const title = t(endpoint ? "shareWithWorkspace" : "sharedChannels");
  return <Dialog.Root open={open} onOpenChange={value => {
    setOpen(value);
    setSelected(undefined);
    if (value) void run();
  }}>
    <Dialog.Trigger asChild><Button type="button" variant={sidebar || endpoint ? "ghost" : "outline"}
      aria-label={title} title={title}
      className={sidebar ? "min-h-11 w-full justify-start gap-3 whitespace-normal px-3 text-left hover:bg-sidebar-accent hover:text-sidebar-accent-foreground" : endpoint ? "min-h-11 md:w-11 md:px-0" : "min-h-11"}>
      {endpoint ? <Share2 /> : <Network />}
      <span className={endpoint ? "md:hidden" : "min-w-0 flex-1 [overflow-wrap:anywhere]"}>{title}</span>
      {sidebar && <ChevronRight className="size-4 text-muted-foreground" />}
    </Button></Dialog.Trigger>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-50 bg-black/50" />
      <Dialog.Content aria-describedby={undefined} className={cn(
        "dialog-shell fixed left-1/2 top-1/2 z-50 w-[min(44rem,calc(100%-1rem))] -translate-x-1/2 -translate-y-1/2 gap-3 rounded-xl border bg-background p-3 shadow-xl sm:p-4",
        selected?.can_open && "h-[min(48rem,90dvh)]",
      )}>
        <header className="flex shrink-0 items-center gap-2 border-b pb-2">
          {selected?.can_open ? <Button type="button" variant="ghost" size="icon" className="size-11" aria-label={title} onClick={() => setSelected(undefined)}><ArrowLeft /></Button> : <span className="flex size-10 shrink-0 items-center justify-center rounded-lg bg-muted text-muted-foreground"><Network className="size-5" /></span>}
          <Dialog.Title className="min-w-0 flex-1 font-semibold [overflow-wrap:anywhere]">{selected?.can_open ? selected.title : title}</Dialog.Title>
          <Dialog.Close asChild><Button type="button" variant="ghost" size="icon" className="size-11" aria-label={t("close")}><X /></Button></Dialog.Close>
        </header>
        {!selected?.can_open && <p className="px-1 text-sm text-muted-foreground">{t(endpoint ? "sharedOutgoingHelp" : "sharedIncomingHelp")}</p>}
        {error && <InlineAlert>{error}</InlineAlert>}
        {selected?.can_open ? <SharedHistory key={selected.id} endpoint={`${location}/${selected.id}`} canSend={canSend} /> :
          <div className="dialog-body min-h-0 space-y-3 overflow-y-auto">
            {busy && <p role="status" className="p-3 text-sm text-muted-foreground">{t("sharedLoading")}</p>}
            {endpoint && manage && <div className="flex flex-wrap gap-2">
              <Input className="min-h-11 min-w-0 flex-1 basis-44" inputMode="numeric" aria-label={t("sharedWorkspaceId")} placeholder={t("sharedWorkspaceId")} value={workspaceId} onChange={e => setWorkspaceId(e.target.value)} />
              <Button type="button" className="min-h-11" disabled={busy || !/^\d+$/.test(workspaceId)} onClick={() => void run(async () => {
                await api(location, {method:"POST", body:JSON.stringify({target_workspace:workspaceId})});
                setWorkspaceId("");
              })}>{t("sharedInvite")}</Button>
            </div>}
            {!busy && !error && items.length === 0 && <p className="rounded-lg border border-dashed p-6 text-center text-sm text-muted-foreground">{t("sharedEmpty")}</p>}
            {items.map(item => <section key={item.id} className="grid min-w-0 items-center gap-x-3 gap-y-2 border-b px-2 py-3 sm:grid-cols-[minmax(0,1fr)_auto]">
              <div className="min-w-0">
                <p className="font-medium [overflow-wrap:anywhere]">{item.title || item.target_workspace}</p>
                <p className="mt-0.5 text-sm text-muted-foreground">{t(`sharedState.${item.state}`)}</p>
              </div>
              <div className="flex min-w-0 flex-wrap gap-2 [&>button]:h-auto [&>button]:whitespace-normal">
                {item.can_open && <Button type="button" className="min-h-11" onClick={() => setSelected(item)}>{t("sharedOpen")}</Button>}
                {!endpoint && manage && <Button type="button" variant="outline" className="min-h-11" onClick={() => {
                  setSelected({...item, can_open:false});
                  setMembers(item.member_ids?.join(", ") ?? "");
                }}>{t("sharedMembers")}</Button>}
                {item.state !== "revoked" && manage && <Button type="button" variant="ghost" className="min-h-11" disabled={busy} onClick={() => void run(() => api(`${location}/${item.id}`, endpoint ? { method:"DELETE" } : { method:"PATCH", body:JSON.stringify({ version:item.version, revoke:true }) }))}>{t("sharedRevoke")}</Button>}
              </div>
              {!endpoint && selected?.id === item.id && !selected.can_open && <div className="flex flex-wrap gap-2 rounded-lg bg-muted/50 p-2 sm:col-span-2">
                <Input aria-label={t("sharedMemberIds")} placeholder={t("sharedMemberIds")} value={members} onChange={e => setMembers(e.target.value)} className="min-h-11 min-w-0 flex-1 basis-44" />
                <Button type="button" className="min-h-11" disabled={busy || !validMembers} onClick={() => void run(async () => {
                  await api(`${location}/${item.id}`, {method:"PATCH",body:JSON.stringify({ version:item.version, member_ids:members.trim().split(/[ ,]+/) })});
                  setSelected(undefined);
                })}>{t("sharedConfirm")}</Button>
              </div>}
            </section>)}
          </div>}
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

interface History {
  state: string;
  viewer_id: string;
  members: { id: string; name: string }[];
  messages: { id: string; prompt: string; sender_name: string; retracted_at?: number; unread?: boolean; attachments: Attachment[] }[];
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
          <ConversationMessage endpoint={endpoint} streaming={false}>{message.retracted_at ? t("retracted") : message.prompt}</ConversationMessage>
          {message.attachments.map((attachment, index) => <AttachmentView key={index} attachment={attachment} endpoint={endpoint} />)}
        </article>)}
        {outgoing && <article className="rounded-md border p-3 [overflow-wrap:anywhere]">
          <p>{outgoing.text}</p>
          <p role="status">{t(outgoing.failed ? "messageSendFailed" : "messageSending")}</p>
          {outgoing.failed && <Button type="button" className="min-h-11" onClick={() => void send()}>{t("resendMessage")}</Button>}
        </article>}
      </div>
      {canSend && <Composer endpoint={endpoint} messageId="shared-channel-message" draft={draft} onChange={setDraft} onSend={send}
        disabled={room.state !== "active" || !!outgoing} busy={false} onStop={() => {}} group agents={[]}
        people={room.members.filter(member => member.id !== room.viewer_id)} />}
    </>}
  </>;
}
