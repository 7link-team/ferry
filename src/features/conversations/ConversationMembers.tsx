import { useState, type ReactNode } from "react";
import { AlertDialog, Dialog } from "radix-ui";
import { ArrowLeft, MessageSquare, Search, X } from "lucide-react";
import { api, errorText } from "../../shared/api/api";
import { base } from "../../shared/api/resource";
import { Button } from "../../shared/ui/button";
import { Input } from "../../shared/ui/input";
import { IdentityAvatar, type AvatarValue } from "../../shared/ui/identity-avatar";
import { conversationText as t } from "./resource-config";
import { commonText } from "../../shared/i18n/i18n";
import { wt, type Tree } from "./worktrees";
import { MemberActivity, type ActivityItems, type ActivityTurn } from "./MemberActivity";
import { InlineAlert } from "../../shared/ui/inline-alert";

export interface ConversationMember {
  id: string; name: string; kind: "user" | "agent";
  avatar?: AvatarValue | null | undefined;
  runtime?: string | undefined; model?: string | undefined; revision_id?: string | undefined;
  /** The Runner host this Agent is bound to in the conversation, or "pending". */
  host?: string | undefined;
  /** Room Agents: the member who added it; its turns run as that member. */
  sponsor?: string | undefined;
  approvalMode?: string | undefined;
  /** Only the sponsor changes the Agent's approval mode. */
  canEditMode?: boolean | undefined;
  /** The sponsor or the room owner may remove a room Agent. */
  canRemove?: boolean | undefined;
  worktreeStatus?: string | undefined;
  removing?: boolean;
  removalTarget?: Pick<Tree, "id" | "version"> | undefined;
}
type MemberTurn = ActivityTurn;
const NO_ACTIVITY: ActivityItems = new Map();
export function memberWorkState(turns: MemberTurn[], connected: boolean) {
  if (!connected) return "statusUnknown";
  const current = turns.find(turn => ["queued", "running", "stopping"].includes(turn.state));
  if (!current) return "statusIdle";
  if (current.state === "stopping") return "stopping";
  if (Object.values(current.decisions).some(decision => decision.decision === null && !decision.resolved && !decision.sent)) return "statusApproval";
  return current.state;
}
export function ConversationMembers({ open, onOpenChange, selected, onSelect, title, members, turns, connected,
  ownerId, viewerId, primaryAgentId, workspace, permissions, onOpenConversation, manage, executionDetails, activity, files, onJumpToTurn,
  roomControls, deleteAction, onApprovalMode, onRemoveAgent, onCancelRemoval }: {
  open: boolean; onOpenChange: (value: boolean) => void;
  selected: string; onSelect: (value: string) => void; title: string;
  members: ConversationMember[]; turns: MemberTurn[]; connected: boolean;
  ownerId: string; viewerId: string; primaryAgentId: string; workspace: string;
  permissions: Set<string>; onOpenConversation?: ((id: string) => void) | undefined;
  manage: ReactNode; executionDetails: ReactNode;
  /** Execution items per turn, as already indexed by the conversation. */
  activity?: ActivityItems | undefined;
  /** Files delivered on each turn's reply, by turn id. */
  files?: ReadonlyMap<string, number> | undefined;
  /** Shows a turn's message in the conversation. */
  onJumpToTurn?: ((turnId: string) => void) | undefined;
  /** Room-wide controls shown under the member list (relay, adding Agents). */
  roomControls?: ReactNode;
  deleteAction?: ReactNode;
  onApprovalMode?: ((agentId: string, mode: string) => Promise<void>) | undefined;
  onRemoveAgent?: ((agentId: string) => Promise<void>) | undefined;
  onCancelRemoval?: (agentId:string, target:Pick<Tree, "id" | "version">) => Promise<void>;
}) {
  const [search, setSearch] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const member = members.find(item => `${item.kind}:${item.id}` === selected);
  const target = member?.removalTarget;
  const memberTurns = (item: ConversationMember) => item.kind === "agent" ? turns.filter(turn => (turn.agent_id || primaryAgentId) === item.id) : [];
  const status = (item: ConversationMember) => memberWorkState(memberTurns(item), connected);
  const filtered = members.filter(item => `${item.name} ${item.id}`.toLocaleLowerCase().includes(search.trim().toLocaleLowerCase()));
  const canChat = member?.kind === "agent" && onOpenConversation && ["conversations.create", "ai-agents.read", "ai-agents.use"].every(permission => permissions.has(permission));
  async function act(action: () => Promise<void>) {
    setBusy(true); setError("");
    try { await action(); } catch (cause) { setError(errorText(cause)); }
    finally { setBusy(false); }
  }
  async function startChat() {
    if (!member || !canChat) return;
    setBusy(true); setError("");
    try {
      const row = await api<{ id: string }>(base(workspace, "conversations"), { method: "POST", body: JSON.stringify({ agent_id: member.id, title: member.name }) });
      onOpenChange(false); onOpenConversation?.(row.id);
    } catch (cause) { setError(errorText(cause)); }
    finally { setBusy(false); }
  }
  return <Dialog.Root open={open} onOpenChange={value => { if (!busy) { onOpenChange(value); setError(""); } }}>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-50 bg-black/40" />
      <Dialog.Content aria-describedby={undefined} className="fixed inset-y-0 right-0 z-50 flex w-full max-w-lg flex-col border-l bg-background text-foreground shadow-xl">
        <header className="flex shrink-0 items-center gap-2 border-b px-4 py-3">
          {member && <Button variant="ghost" size="icon" className="size-11" aria-label={t("conversationInfo")} onClick={() => { onSelect(""); setError(""); }}><ArrowLeft /></Button>}
          <div className="min-w-0 flex-1"><Dialog.Title className="font-semibold">{t(member ? "memberDetails" : "conversationInfo")}</Dialog.Title><p className="max-h-20 overflow-auto text-sm text-muted-foreground [overflow-wrap:anywhere]">{title}</p></div>
          <Dialog.Close asChild><Button variant="ghost" size="icon" className="size-11" disabled={busy} aria-label={t("close")}><X /></Button></Dialog.Close>
        </header>
        <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain p-4">
          {member ? <>
            <div className="flex flex-col items-center gap-3 py-5 text-center"><IdentityAvatar {...member} value={member.avatar} className="size-24 text-3xl" /><h3 className="max-w-full break-words text-xl font-semibold">{member.name}</h3><p className="text-sm text-muted-foreground">{t(member.kind === "agent" ? "agent" : "member")}{member.id === viewerId && member.kind === "user" ? ` · ${t("you")}` : ""}</p></div>
            <dl className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)] gap-x-4 gap-y-4 rounded-xl border p-4 text-sm">
              <dt className="text-muted-foreground">ID</dt><dd className="break-all font-mono text-xs">{member.id}</dd>
              {member.kind === "agent" && <><dt className="text-muted-foreground">{t("memberWorkStatus")}</dt><dd>{t(status(member))}</dd><dt className="text-muted-foreground">{t("lastResult")}</dt><dd>{memberTurns(member).filter(turn => !["queued", "running", "stopping"].includes(turn.state)).at(-1)?.state ? t(memberTurns(member).filter(turn => !["queued", "running", "stopping"].includes(turn.state)).at(-1)!.state) : t("noExecution")}</dd><dt className="text-muted-foreground">{t("runtime")}</dt><dd className="break-words">{member.runtime || "—"}</dd><dt className="text-muted-foreground">{t("model")}</dt><dd className="break-words">{member.model || t("nativeModel")}</dd>{member.host && <><dt className="text-muted-foreground">{t(member.runtime === "api" ? "executionLocation" : "executionHost")}</dt><dd className="break-words">{member.host}</dd></>}{member.revision_id && <><dt className="text-muted-foreground">{t("revision")}</dt><dd className="break-all">{member.revision_id}</dd></>}{member.sponsor && <><dt className="text-muted-foreground">{t("agentSponsor")}</dt><dd className="break-words">{member.sponsor}</dd></>}{member.approvalMode && <><dt className="text-muted-foreground"><label htmlFor="room-agent-approval">{t("approvalMode")}</label></dt><dd>{member.canEditMode && onApprovalMode
                ? <select id="room-agent-approval" className="min-h-11 w-full rounded-md border bg-background px-2 text-base sm:text-sm" value={member.approvalMode} disabled={busy} onChange={event => void act(() => onApprovalMode(member.id, event.target.value))}>{["request", "assisted", "yolo"].map(mode => <option key={mode} value={mode}>{t(`approval${mode[0]!.toUpperCase()}${mode.slice(1)}`)}</option>)}</select>
                : t(`approval${member.approvalMode[0]!.toUpperCase()}${member.approvalMode.slice(1)}`)}</dd></>}</>}
              {member.kind === "user" && <><dt className="text-muted-foreground">{t("memberRole")}</dt><dd>{t(member.id === ownerId ? "conversationOwner" : "member")}</dd></>}
            </dl>
            {member.kind === "agent" && member.worktreeStatus && <div className="mt-3 space-y-1 text-sm [overflow-wrap:anywhere]">
              <p>{t("conversationExecution.tree")} · {t("conversationExecution." + member.worktreeStatus)}</p>
              {member.worktreeStatus !== "removed" && <p>{t("conversationExecution.protected")}</p>}
            </div>}
            {member.removing && <p role="status" className="mt-3 text-sm font-medium">{wt("removalPending")}</p>}
            {member.kind === "agent" && member.canRemove && onRemoveAgent && <>
              <Button variant="outline" className="mt-3 h-auto min-h-11 w-full whitespace-normal"
                data-continue-removal={member.removing || undefined} disabled={busy || (member.removing && !connected)}
                onClick={() => void act(async () => { await onRemoveAgent(member.id); onSelect(""); })}>
                {member.removing ? wt("continueRemoval") : t("removeAgent")}
              </Button>
              {member.removing && target && onCancelRemoval && <AlertDialog.Root key={JSON.stringify([member.id,target.id,target.version,connected])}>
                <AlertDialog.Trigger asChild>
                  <Button data-cancel-removal variant="outline" className="mt-2 h-auto min-h-11 w-full whitespace-normal"
                    disabled={busy || !connected}>{wt("cancelRemoval")}</Button>
                </AlertDialog.Trigger>
                <AlertDialog.Portal>
                  <AlertDialog.Overlay className="fixed inset-0 z-50 bg-black/40"/>
                  <AlertDialog.Content className="fixed left-1/2 top-1/2 z-50 max-h-[85dvh] w-[min(28rem,92vw)] -translate-x-1/2 -translate-y-1/2 space-y-3 overflow-y-auto rounded-lg border bg-background p-4 shadow-lg [overflow-wrap:anywhere]">
                    <AlertDialog.Title className="font-semibold">{wt("cancelRemoval")} · <bdi>{member.name}</bdi></AlertDialog.Title>
                    <AlertDialog.Description>{wt("cancelRemovalHint")}</AlertDialog.Description>
                    <div className="flex flex-wrap justify-end gap-2">
                      <AlertDialog.Cancel asChild><Button className="min-h-11" variant="outline">{commonText("common.cancel")}</Button></AlertDialog.Cancel>
                      <AlertDialog.Action asChild>
                        <Button data-confirm-cancel-removal className="min-h-11" disabled={busy || !connected}
                          onClick={() => void act(() => onCancelRemoval(member.id,target))}>
                          {commonText("common.confirm")}
                        </Button>
                      </AlertDialog.Action>
                    </div>
                  </AlertDialog.Content>
                </AlertDialog.Portal>
              </AlertDialog.Root>}
            </>}
            {member.kind === "agent" && <MemberActivity turns={memberTurns(member)} items={activity ?? NO_ACTIVITY} files={files} onJump={turnId => { onOpenChange(false); onJumpToTurn?.(turnId); }} />}
            <p className="mt-3 text-xs leading-relaxed text-muted-foreground">{t(member.kind === "agent" ? "memberStatusScope" : "humanPresenceUnavailable")}</p>
          </> : <>
            <h3 className="mb-2 text-sm font-semibold">{t("conversationMembers")}</h3>
            <div className="relative mb-4"><Search className="pointer-events-none absolute left-3 top-3 size-4 text-muted-foreground" /><Input className="min-h-11 pl-9" value={search} onChange={event => setSearch(event.target.value)} placeholder={t("searchMembers")} aria-label={t("searchMembers")} /></div>
            <p className="mb-3 text-xs text-muted-foreground">{t("memberStatusScope")}</p>
            <ul className="space-y-1">{filtered.map(item => <li key={`${item.kind}:${item.id}`}><button type="button" className="flex min-h-20 w-full flex-wrap items-center gap-3 rounded-xl border border-transparent px-3 py-3 text-left hover:border-border hover:bg-muted focus-visible:outline-2 focus-visible:outline-ring" onClick={() => onSelect(`${item.kind}:${item.id}`)}><IdentityAvatar {...item} value={item.avatar} className="size-12" /><span className="min-w-0 flex-1 basis-24"><span className="block truncate font-medium">{item.name}</span><span className="block text-xs text-muted-foreground">{t(item.kind === "agent" ? "agent" : "member")}{item.id === viewerId && item.kind === "user" ? ` · ${t("you")}` : ""}</span></span>{item.kind === "agent" && <span className={`max-w-full rounded-full px-2.5 py-1 text-xs [overflow-wrap:anywhere] ${["running", "queued", "statusApproval", "stopping"].includes(status(item)) ? "bg-primary/15 text-primary" : "bg-muted text-muted-foreground"}`}>{t(status(item))}</span>}</button></li>)}</ul>
            {!filtered.length && <p role="status" className="py-8 text-center text-sm text-muted-foreground">{t("noMatchingMembers")}</p>}
            {roomControls}
            {executionDetails}
          </>}
          {error && <InlineAlert className="mt-4">{error}</InlineAlert>}
        </div>
        {(canChat || !member && (manage || deleteAction)) && <footer className="shrink-0 border-t bg-background p-4 pb-[max(1rem,env(safe-area-inset-bottom))] space-y-2 [&>button]:h-auto [&>button]:min-h-11 [&>button]:min-w-0 [&>button]:w-full [&>button]:whitespace-normal [&>button]:[overflow-wrap:anywhere]">{member ? <Button disabled={busy} onClick={() => void startChat()}><MessageSquare />{t(busy ? "creatingConversation" : "startDirectChat")}</Button> : <>{manage}{deleteAction}</>}</footer>}
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}
