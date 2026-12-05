import { useState } from "react";
import { api, errorText } from "../../shared/api/api";
import { base } from "../../shared/api/resource";
import { Button } from "../../shared/ui/button";
import { Input } from "../../shared/ui/input";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { conversationText as t } from "./resource-config";

interface Identity { id: string; name: string; active: boolean }
type Page = { items: Identity[]; total: number };
type TokenResponse = { agent: Identity; token: string };

export function ExternalAgents({ workspace, room, endpoint }: { workspace: string; room: string; endpoint: string }) {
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

  const current = identities.find(agent => agent.id === selected);
  const hasAccess = allowed.includes(selected);
  return <section className="space-y-3 border-t pt-3" aria-label={t("externalAgents")}>
    {!loaded ? <Button type="button" variant="outline" className="min-h-11" disabled={busy} onClick={() => void run(async () => {})}>{t("externalAgents")}</Button> : <>
      <h3 className="font-semibold">{t("externalAgents")}</h3>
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
      </div>}
    </>}
    {error && <InlineAlert>{error}</InlineAlert>}
  </section>;
}
