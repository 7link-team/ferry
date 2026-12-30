import { useEffect, useState } from "react";
import { Bot, X } from "lucide-react";
import { Dialog } from "radix-ui";
import { api, errorText } from "../../shared/api/api";
import { base } from "../../shared/api/resource";
import { Button } from "../../shared/ui/button";
import { Input } from "../../shared/ui/input";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { conversationText as t } from "./resource-config";

interface Identity { id: string; name: string; active: boolean }
type Page = { items: Identity[]; total: number };
type TokenResponse = { agent: Identity; token: string };

type Props = { workspace: string; room: string; endpoint: string };

export function ExternalAgents(props: Props) {
  const title = t("connectExternalAgent");
  const webhook = t("conversationWebhook");
  return <Dialog.Root>
    <Dialog.Trigger asChild><Button type="button" variant="outline" className="my-3 h-auto min-h-11 w-full justify-start whitespace-normal [overflow-wrap:anywhere]">
      <Bot />{webhook}
    </Button></Dialog.Trigger>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-50 bg-black/50" />
      <Dialog.Content className="dialog-shell fixed left-1/2 top-1/2 z-50 flex max-h-[90dvh] w-[min(36rem,calc(100%-1rem))] -translate-x-1/2 -translate-y-1/2 flex-col rounded-xl border bg-background shadow-xl">
        <header className="flex shrink-0 items-center gap-3 border-b px-4 py-2">
          <Bot className="size-5 shrink-0 text-muted-foreground" />
          <Dialog.Title className="min-w-0 flex-1 font-semibold [overflow-wrap:anywhere]">{title}</Dialog.Title>
          <Dialog.Close asChild><Button type="button" variant="ghost" size="icon" className="size-11" aria-label={t("close")}><X /></Button></Dialog.Close>
        </header>
        <div className="min-h-0 space-y-4 overflow-y-auto p-4">
          <Dialog.Description className="text-sm text-muted-foreground">{t("externalConnectHelp")}</Dialog.Description>
          <ExternalAgentAccess {...props} />
        </div>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

function ExternalAgentAccess({ workspace, room, endpoint }: Props) {
  const resource = base(workspace, "external-agents");
  const grants = `${endpoint}/external-agents`;
  const [loaded, setLoaded] = useState(false);
  const [identities, setIdentities] = useState<Identity[]>([]);
  const [allowed, setAllowed] = useState<string[]>([]);
  const [name, setName] = useState("");
  const [selected, setSelected] = useState("");
  const [issued, setIssued] = useState<TokenResponse>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function refresh() {
    const limit = 100;
    const [first, roomAgents] = await Promise.all([
      api<Page>(`${resource}?page=1&page_size=${limit}`),
      api<Page>(grants),
    ]);
    const items = [...first.items];
    for (let page = 2; items.length < first.total; page++) {
      const next = await api<Page>(`${resource}?page=${page}&page_size=${limit}`);
      if (!next.items.length) break;
      items.push(...next.items);
    }
    setIdentities(items);
    setAllowed(roomAgents.items.map(agent => agent.id));
    setLoaded(true);
  }

  async function run(operation: () => Promise<unknown>) {
    setBusy(true);
    setError("");
    try {
      await operation();
      await refresh();
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setBusy(false);
    }
  }

  useEffect(() => { void run(async () => {}); }, [resource, grants]);

  const current = identities.find(agent => agent.id === selected);
  const hasAccess = allowed.includes(selected);
  return <section className="space-y-3" aria-label={t("externalAgents")}>
    {!loaded ? error ? <Button type="button" variant="outline" className="min-h-11" disabled={busy} onClick={() => void run(async () => {})}>{t("externalRetry")}</Button> : <p role="status" className="text-sm text-muted-foreground">{t("externalLoading")}</p> : <>
      <div className="flex flex-wrap gap-2">
        <Input aria-label={t("externalAgentName")} className="min-h-11 min-w-0 flex-1 basis-40" value={name} maxLength={128} onChange={event => setName(event.target.value)} />
        <Button type="button" className="min-h-11" disabled={busy || !name.trim()} onClick={() => void run(async () => {
          const result = await api<TokenResponse>(resource, { method: "POST", body: JSON.stringify({ name }) });
          setIssued(result);
          setSelected(result.agent.id);
          setName("");
        })}>{t("externalAgentCreate")}</Button>
      </div>
      {identities.length > 0 && <div className="flex flex-wrap gap-2">
        <select aria-label={t("externalAgents")} className="min-h-11 min-w-0 flex-1 basis-40 rounded-md border bg-background px-2" value={selected} onChange={event => { setSelected(event.target.value); setIssued(undefined); }}>
          <option value="">{t("externalAgentSelect")}</option>
          {identities.map(agent => <option key={agent.id} value={agent.id}>{agent.name}</option>)}
        </select>
        {current && <>
          <Button type="button" variant="outline" className="min-h-11" disabled={busy || (!hasAccess && !current.active)} onClick={() => void run(() => api(`${grants}/${current.id}`, { method: hasAccess ? "DELETE" : "PUT" }))}>{t(hasAccess ? "externalAgentRemove" : "externalAgentAllow")}</Button>
          <Button type="button" variant="outline" className="min-h-11" disabled={busy} onClick={() => void run(async () => {
            setIssued(await api<TokenResponse>(`${resource}/${current.id}/credentials`, { method: "POST" }));
          })}>{t("externalAgentRotate")}</Button>
          {current.active && <Button type="button" variant="ghost" className="min-h-11" disabled={busy} onClick={() => void run(async () => {
            await api(`${resource}/${current.id}/credentials`, { method: "DELETE" });
            setIssued(undefined);
          })}>{t("externalAgentRevoke")}</Button>}
        </>}
      </div>}
      {issued && <div className="space-y-2 rounded-md bg-muted p-3 text-sm">
        <p>{t("externalAgentTokenOnce")}</p>
        <Input aria-label={t("externalAgentToken")} className="min-h-11" readOnly value={issued.token} onFocus={event => event.currentTarget.select()} autoComplete="off" />
        <code className="block [overflow-wrap:anywhere]">POST /api/external-agents/{issued.agent.id}/rooms/{room}/events</code>
        <code className="block [overflow-wrap:anywhere]">{'{ "event_id": "1", "kind": "message", "text": "…" }'}</code>
        <p>{t("externalFileHelp")}</p>
        <code className="block [overflow-wrap:anywhere]">POST /api/external-agents/{issued.agent.id}/rooms/{room}/files</code>
        <p>{t("externalFileRequest")}</p>
      </div>}
    </>}
    {error && <InlineAlert>{error}</InlineAlert>}
  </section>;
}
