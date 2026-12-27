import { Loader2 } from "lucide-react";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import { api, errorText } from "../shared/api/api";
import { AutoField } from "../shared/forms/auto-form";
import { commonText as t, useCommonTranslation } from "../shared/i18n/i18n";
import type { AnyRow } from "../shared/resources/config";
import type { FormConfig, FormField } from "../shared/resources/types";
import { type IpLocation, LocationAttribution, locationText } from "../shared/ip-location";
import { formatDate } from "../shared/timezone";
import { Badge } from "../shared/ui/badge";
import { Button } from "../shared/ui/button";
import { AvatarEditor, type AvatarValue } from "../shared/ui/identity-avatar";
import { InlineAlert } from "../shared/ui/inline-alert";
import { Input } from "../shared/ui/input";
import { SecurityDialog } from "./AccountOtp";
import { sessionName, TokenApplicability, SessionRows, type Session } from "./AccountSessions";
import { LoginHistory } from "./LoginHistory";
import { TokenRows, type Token } from "./AccountTokens";

type Row = AnyRow;
type Security = { otp_enabled: boolean; location_sources?: string[]; sessions: Session[]; tokens: (Token & { workspace_name?: string | null })[] };
type Pending = { action: "disable_otp" } | { action: "revoke_sessions"; session?: Session } | { action: "revoke_token"; token: Token };

const when = (key: string, labelKey: string): FormField<Row> => ({
  key, label: key, labelKey, type: "text", immutable: true, display: row => row[key] ? formatDate(Number(row[key]), null) : "—",
});

const sections = (editing: boolean): FormConfig<Row>["sections"] => [
  { title: "基本信息", titleKey: "common.basic", fields: [
    { key: "avatar", label: "Avatar", labelKey: "identity:avatar", type: "custom", span: 2,
      render: ({ draft, readOnly, onPatch, onValidityChange }) => <AvatarEditor id={String(draft.id ?? "")} name={String(draft.name ?? "")} kind="user" value={draft.avatar as AvatarValue | undefined} readOnly={readOnly} onBusyChange={onValidityChange} onChange={avatar => onPatch({ avatar })} /> },
    { key: "name", label: "姓名", labelKey: "common-domain:auth.name", type: "text", required: true },
    { key: "email", label: "邮箱", labelKey: "common-domain:auth.email", type: "text", required: true, help: "", helpKey: "security:adminEmailHelp" },
    { key: "email_verified", label: "验证状态", labelKey: "account.emailVerification", type: "custom", render: ({ draft }) => <div className="space-y-2"><p className="text-sm text-muted-foreground">{t("account.emailVerification")}</p><Badge variant={draft.email_verified ? "secondary" : "outline"}>{t(draft.email_verified ? "account.emailVerified" : "account.emailUnverified")}</Badge></div> },
    { key: "active", label: "启用账号", labelKey: "resource-domain:platform.enableAccount", type: "switch", help: "停用后该账号的所有会话立即失效。", helpKey: "resource-domain:platform.disableHelp" },
    { key: "is_superadmin", label: "平台超级管理员", labelKey: "resource-domain:platform.platformAdmin", type: "switch", help: "可管理平台及全部工作空间。变更后需要重新登录；必须保留一名启用的超管。", helpKey: "resource-domain:platform.adminHelp" },
    ...(editing ? [] : [when("created_at", "resource-domain:platform.registeredAt"), when("last_login_at", "resource-domain:platform.lastLoginAt"),
      { key: "last_login_ip", label: "最近登录 IP", labelKey: "resource-domain:platform.lastLoginIp", type: "text" as const, immutable: true, display: (row: Partial<Row>) => [row.last_login_ip, locationText(row.last_login_location as IpLocation | null | undefined)].filter(Boolean).join(" · ") || "—" }]),
  ] },
  ...(editing ? [{ title: "重置密码", titleKey: "security:resetPassword", fields: [
    { key: "new_password", label: "新密码", labelKey: "account.newPassword", type: "password" as const, help: "", helpKey: "security:resetPasswordHelp" },
    { key: "admin_password", label: "当前密码", labelKey: "security:adminPassword", type: "password" as const, required: (draft: Partial<Row>) => !!draft.new_password, help: "", helpKey: "security:adminPasswordHelp" },
  ] }] : []),
  { title: "登录安全", titleKey: "security:adminSection", fields: [
    { key: "security", label: "登录安全", labelKey: "security:adminSection", type: "custom", span: 2, render: ({ draft }) => draft.id ? <PlatformUserSecurity key={draft.id} userId={draft.id} /> : null },
  ] },
];
const form = (editing: boolean): FormConfig<Row> => ({ resource: "users", endpoint: "/platform/users", heading: row => String(row.name ?? ""), blank: {}, sections: sections(editing) });
const editForm = form(true), viewForm = form(false);
/** Everything the user's own profile shows, for an administrator to see and maintain. */
export const platformUserForm = (editing: boolean) => editing ? editForm : viewForm;

/** Second factor, devices and API tokens act immediately, independent of the form's Save. */
function PlatformUserSecurity({ userId }: { userId: string }) {
  useCommonTranslation();
  const endpoint = `/platform/users/${encodeURIComponent(userId)}/security`;
  const [state, setState] = useState<Security>();
  const [loadError, setLoadError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [pending, setPending] = useState<Pending>();
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    let live = true; setLoadError("");
    void api<Security>(endpoint, { cache: "no-store" })
      .then(value => { if (live) setState(value); })
      .catch(cause => { if (live) setLoadError(errorText(cause)); });
    return () => { live = false; };
  }, [endpoint, attempt]);
  const ask = (next: Pending) => { setError(""); setPassword(""); setPending(next); };
  const close = () => { if (!busy) { setPending(undefined); setPassword(""); } };
  const run = async () => {
    if (!pending || busy) return;
    setBusy(true); setError("");
    try {
      await api(endpoint, { method: "PATCH", body: JSON.stringify(
        pending.action === "disable_otp" ? { action: pending.action, admin_password: password }
          : pending.action === "revoke_token" ? { action: pending.action, token_id: pending.token.id }
            : { action: pending.action, ...(pending.session ? { session_id: pending.session.id } : {}) }) });
      toast.success(t("resource-domain:platform.saved"));
      setPending(undefined); setPassword(""); setAttempt(count => count + 1);
    } catch (cause) { setError(errorText(cause)); } finally { setBusy(false); }
  };
  if (loadError) return <div role="alert" className="space-y-2"><p className="text-sm text-destructive">{loadError}</p><Button type="button" variant="outline" className="min-h-11" onClick={() => setAttempt(count => count + 1)}>{t("security:retry")}</Button></div>;
  if (!state) return <div role="status" aria-label={t("security:loading")} className="h-20 animate-pulse rounded-md bg-muted" />;
  const title = !pending ? "" : pending.action === "disable_otp" ? "disableOtp" : pending.action === "revoke_token" ? "revokeToken" : pending.session ? "revokeSession" : "revokeAll";
  const empty = "rounded-md border border-dashed p-3 text-sm text-muted-foreground";
  return <div className="min-w-0 space-y-6">
    <section className="space-y-2">
      <h3 className="text-sm font-medium">{t("otp:title")}</h3>
      <div className="flex flex-wrap items-center gap-3">
        <Badge variant={state.otp_enabled ? "secondary" : "outline"}>{t(state.otp_enabled ? "security:otpOn" : "security:otpOff")}</Badge>
        {state.otp_enabled && <Button type="button" variant="outline" className="min-h-11" onClick={() => ask({ action: "disable_otp" })}>{t("security:disableOtp")}</Button>}
      </div>
    </section>
    <section className="space-y-2">
      <h3 className="text-sm font-medium">{t("security:sessionsTitle")}</h3>
      {state.sessions.length ? <>
        <p className="text-sm text-muted-foreground">{t("security:adminSessionsHelp")}</p>
        <SessionRows items={state.sessions} onRevoke={session => ask({ action: "revoke_sessions", session })} />
        <LocationAttribution names={state.location_sources} />
        {state.sessions.some(session => !session.current) && <Button type="button" variant="outline" className="min-h-11" onClick={() => ask({ action: "revoke_sessions" })}>{t("security:revokeAll")}</Button>}
      </> : <p className={empty}>{t("security:noSessions")}</p>}
    </section>
    <section className="space-y-2">
      <h3 className="text-sm font-medium">{t("security:loginHistory")}</h3>
      <LoginHistory endpoint={`/platform/monitor/logins?user_id=${encodeURIComponent(userId)}`} />
    </section>
    <section className="space-y-2">
      <h3 className="text-sm font-medium">{t("security:tokensTitle")}</h3>
      <TokenApplicability />
      {state.tokens.length ? <TokenRows items={state.tokens} workspaceName={id => state.tokens.find(token => token.workspace_id === id)?.workspace_name ?? id} onRevoke={token => ask({ action: "revoke_token", token })} />
        : <p className={empty}>{t("security:noTokens")}</p>}
    </section>
    {pending && <SecurityDialog title={t(`security:${title}`)} help={t(`security:${title}Help`)} close={close} footer={<>
      <Button type="button" variant="outline" disabled={busy} onClick={close}>{t("security:cancel")}</Button>
      <Button type="button" variant="destructive" disabled={busy || (pending.action === "disable_otp" && !password)} onClick={() => void run()}>{busy && <Loader2 className="size-4 animate-spin" />}{t("security:confirm")}</Button>
    </>}>
      {pending.action === "disable_otp" && <AutoField label={t("security:adminPassword")} required><Input type="password" name="admin_password" autoComplete="current-password" className="min-h-11" value={password} onChange={event => setPassword(event.target.value)} /></AutoField>}
      {pending.action === "revoke_sessions" && pending.session && <p className="break-words text-sm [overflow-wrap:anywhere]">{sessionName(pending.session)} · {pending.session.ip || "—"}</p>}
      {pending.action === "revoke_token" && <p className="break-words text-sm [overflow-wrap:anywhere]">{pending.token.name} · <code className="text-xs">{pending.token.prefix}…</code></p>}
      {error && <InlineAlert>{error}</InlineAlert>}
    </SecurityDialog>}
  </div>;
}
