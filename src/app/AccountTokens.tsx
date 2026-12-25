import { useEffect, useState } from "react";
import { Copy, Loader2 } from "lucide-react";
import { toast } from "sonner";
import { api, errorText } from "../shared/api/api";
import { AutoField, AutoForm } from "../shared/forms/auto-form";
import { commonText as t, useCommonTranslation } from "../shared/i18n/i18n";
import { formatDate } from "../shared/timezone";
import { Button } from "../shared/ui/button";
import { Input } from "../shared/ui/input";
import { InlineAlert } from "../shared/ui/inline-alert";
import { SecurityDialog } from "./AccountOtp";

export type Token = { id: string; name: string; workspace_id: string; prefix: string; expires_at: number; last_used_at: number; created_at: number };
type Created = Token & { token: string };
const EXPIRY_DAYS = [7, 30, 90, 365];
const selectClass = "min-h-11 w-full min-w-0 rounded-md border border-input bg-background px-3 text-sm";

const dates = (value: number, empty: string) => value ? formatDate(value, null) : empty;

/** Active tokens, never their values; `onRevoke` ends one. Shared with the platform's user page. */
export function TokenRows({ items, workspaceName, onRevoke }: { items: Token[]; workspaceName: (id: string) => string; onRevoke: (item: Token) => void }) {
  return <ul className="grid min-w-0 gap-2">
    {items.map(item => <li key={item.id} className="flex min-w-0 flex-col gap-3 rounded-md border p-3 sm:flex-row sm:items-center">
      <div className="min-w-0 flex-1 space-y-1">
        <p className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-sm">
          <span className="min-w-0 break-words font-medium [overflow-wrap:anywhere]">{item.name}</span>
          <code className="break-all rounded bg-muted px-1.5 py-0.5 text-xs">{item.prefix}…</code>
        </p>
        <dl className="grid grid-cols-1 gap-x-4 gap-y-1 text-xs text-muted-foreground sm:grid-cols-3">
          <div className="min-w-0"><dt className="inline">{t("security:tokenWorkspace")}: </dt><dd className="inline break-words">{workspaceName(item.workspace_id)}</dd></div>
          <div className="min-w-0"><dt className="inline">{t("security:expires")}: </dt><dd className="inline">{item.expires_at && item.expires_at <= Date.now() ? t("security:expired") : dates(item.expires_at, t("security:never"))}</dd></div>
          <div className="min-w-0"><dt className="inline">{t("security:lastUsed")}: </dt><dd className="inline">{dates(item.last_used_at, t("security:neverUsed"))}</dd></div>
        </dl>
      </div>
      <Button type="button" variant="outline" className="min-h-11 shrink-0 self-start sm:self-center" onClick={() => onRevoke(item)}>{t("security:revokeToken")}</Button>
    </li>)}
  </ul>;
}

/** Personal API tokens: the secret is kept in component memory only until the dialog closes. */
export function AccountTokens({ workspaces }: { workspaces: { id: string; name: string }[] }) {
  useCommonTranslation();
  const [items, setItems] = useState<Token[]>();
  const [loadError, setLoadError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [mode, setMode] = useState<"create" | Token>();
  const [created, setCreated] = useState<Created>();
  const [name, setName] = useState("");
  const [workspace, setWorkspace] = useState("");
  const [expiry, setExpiry] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    let live = true; setLoadError("");
    void api<{ items: Token[] }>("/profile/tokens", { cache: "no-store" })
      .then(value => { if (live) setItems(value.items); })
      .catch(cause => { if (live) setLoadError(errorText(cause)); });
    return () => { live = false; };
  }, [attempt]);
  const workspaceName = (id: string) => workspaces.find(item => item.id === id)?.name ?? id;
  const open = () => { setName(""); setWorkspace(workspaces[0]?.id ?? ""); setExpiry(""); setError(""); setMode("create"); };
  const close = () => {
    if (busy) return;
    const reload = Boolean(created);
    setMode(undefined); setCreated(undefined); setError("");
    if (reload) setAttempt(n => n + 1);
  };
  const submit = async () => {
    if (busy) return;
    setBusy(true); setError("");
    try {
      if (mode === "create") {
        setCreated(await api<Created>("/profile/tokens", { method: "POST", body: JSON.stringify({ name: name.trim(), workspace_id: workspace, ...(expiry ? { expires_in_days: Number(expiry) } : {}) }) }));
      } else if (mode) {
        await api(`/profile/tokens/${mode.id}`, { method: "DELETE" });
        setMode(undefined); setAttempt(n => n + 1);
      }
    } catch (cause) { setError(errorText(cause)); } finally { setBusy(false); }
  };
  return <div className="min-w-0 space-y-3">
    <p className="break-words text-sm text-muted-foreground [overflow-wrap:anywhere]">{t("security:tokensHelp")}</p>
    {loadError ? <div role="alert" className="space-y-2"><p className="text-sm text-destructive">{loadError}</p><Button type="button" variant="outline" className="min-h-11" onClick={() => setAttempt(n => n + 1)}>{t("security:retry")}</Button></div>
      : !items ? <div role="status" aria-label={t("security:loading")} className="h-20 animate-pulse rounded-md bg-muted" />
      : items.length === 0 ? <p className="rounded-md border border-dashed p-3 text-sm text-muted-foreground">{t("security:tokensEmpty")}</p>
      : <TokenRows items={items} workspaceName={workspaceName} onRevoke={item => { setError(""); setMode(item); }} />}
    <div className="flex flex-wrap items-center gap-3">
      <Button type="button" className="min-h-11" disabled={!workspaces.length} onClick={open}>{t("security:createToken")}</Button>
      {!workspaces.length && <span className="text-sm text-muted-foreground">{t("security:noWorkspaces")}</span>}
    </div>
    {mode && <SecurityDialog
      title={t(created ? "security:tokenCreated" : mode === "create" ? "security:createToken" : "security:revokeToken")}
      help={t(created ? "security:tokenCreatedHelp" : mode === "create" ? "security:createTokenHelp" : "security:revokeTokenHelp")}
      close={close}
      footer={created ? <Button type="button" onClick={close}>{t("security:close")}</Button> : <>
        <Button type="button" variant="outline" disabled={busy} onClick={close}>{t("security:cancel")}</Button>
        {mode === "create"
          ? <Button type="submit" form="token-create" disabled={busy || !name.trim() || !workspace}>{busy && <Loader2 className="size-4 animate-spin" />}{t("security:createToken")}</Button>
          : <Button type="button" variant="destructive" disabled={busy} onClick={() => void submit()}>{busy && <Loader2 className="size-4 animate-spin" />}{t("security:confirm")}</Button>}
      </>}>
      {created ? <>
        <AutoField label={t("security:token")}><Input name="new_token" readOnly value={created.token} className="min-h-11 font-mono text-xs" onFocus={event => event.currentTarget.select()} /></AutoField>
        <Button type="button" variant="outline" className="min-h-11" onClick={() => void navigator.clipboard.writeText(created.token).then(() => toast.success(t("security:copied"))).catch(() => toast.error(t("security:copyFailed")))}><Copy />{t("security:copy")}</Button>
      </> : mode === "create" ? <AutoForm id="token-create" columns={1} className="space-y-4" onSubmit={event => { event.preventDefault(); event.stopPropagation(); void submit(); }}>
        <AutoField label={t("security:tokenName")} help={t("security:tokenNameHelp")} required><Input name="token_name" value={name} onChange={event => setName(event.target.value)} required maxLength={80} autoFocus className="min-h-11" /></AutoField>
        <AutoField label={t("security:tokenWorkspace")} required><select name="token_workspace" className={selectClass} value={workspace} onChange={event => setWorkspace(event.target.value)} required>{workspaces.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}</select></AutoField>
        <AutoField label={t("security:tokenExpiry")}><select name="token_expiry" className={selectClass} value={expiry} onChange={event => setExpiry(event.target.value)}>
          <option value="">{t("security:never")}</option>
          {EXPIRY_DAYS.map(days => <option key={days} value={days}>{t("security:days", { count: days })}</option>)}
        </select></AutoField>
        {error && <InlineAlert>{error}</InlineAlert>}
      </AutoForm> : <>
        <p className="break-words text-sm [overflow-wrap:anywhere]">{mode.name} · <code className="text-xs">{mode.prefix}…</code></p>
        {error && <InlineAlert>{error}</InlineAlert>}
      </>}
    </SecurityDialog>}
  </div>;
}
