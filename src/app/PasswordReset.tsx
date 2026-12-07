import { useEffect, useState } from "react";
import { Loader2 } from "lucide-react";
import { api, ApiError, errorText } from "../shared/api/api";
import { AutoField, AutoForm } from "../shared/forms/auto-form";
import { commonText as t, useCommonTranslation } from "../shared/i18n/i18n";
import { Button } from "../shared/ui/button";
import { Input } from "../shared/ui/input";
import { InlineAlert } from "../shared/ui/inline-alert";

/**
 * Forgotten password: request an emailed code, then set a new password with
 * it. The server answers identically for unknown addresses, so the page never
 * says whether an account exists.
 */
export function PasswordReset({ onDone, onCancel }: { onDone: () => void; onCancel: () => void }) {
  useCommonTranslation();
  const [email, setEmail] = useState("");
  const [sent, setSent] = useState(false);
  const [retryAt, setRetryAt] = useState(0);
  const [seconds, setSeconds] = useState(0);
  const [code, setCode] = useState("");
  const [password, setPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [passwordError, setPasswordError] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!retryAt) return;
    const update = () => setSeconds(Math.max(0, Math.ceil((retryAt - Date.now()) / 1000)));
    update(); const timer = setInterval(update, 1000); return () => clearInterval(timer);
  }, [retryAt]);
  const send = async () => {
    if (busy || seconds > 0) return;
    setBusy(true); setError("");
    try {
      const result = await api<{ retry_after: number }>("/password-reset/code", { method: "POST", body: JSON.stringify({ email: email.trim() }) });
      setRetryAt(Date.now() + result.retry_after * 1000); setSent(true);
    } catch (cause) { setError(errorText(cause)); } finally { setBusy(false); }
  };
  const reset = async () => {
    if (busy) return;
    setError(""); setPasswordError("");
    if (password !== confirm) { setPasswordError(t("security:passwordMismatch")); return; }
    setBusy(true);
    try {
      await api("/password-reset", { method: "POST", body: JSON.stringify({ email: email.trim(), code: code.trim(), new_password: password }) });
      onDone();
    } catch (cause) {
      // 422: the password itself was refused (recently used); the code is still valid.
      if (cause instanceof ApiError && cause.status === 422) setPasswordError(errorText(cause));
      else setError(errorText(cause));
    } finally { setBusy(false); }
  };
  return <div className="min-w-0 space-y-4">
    <div className="space-y-1">
      <h2 className="text-lg font-semibold">{t("security:resetTitle")}</h2>
      <p className="text-sm text-muted-foreground">{t("security:resetEmailHelp")}</p>
    </div>
    {error && <InlineAlert>{error}</InlineAlert>}
    <AutoForm id="password-reset-email" columns={1} className="space-y-3" onSubmit={event => { event.preventDefault(); event.stopPropagation(); void send(); }}>
      <AutoField label={t("auth.email")} required>
        <Input name="email" type="email" value={email} onChange={event => setEmail(event.target.value)} required readOnly={sent} autoComplete="username" maxLength={254} className="min-h-11" />
      </AutoField>
      <div className="flex flex-wrap gap-2">
        <Button type="submit" variant={sent ? "outline" : "default"} className="min-h-11" disabled={busy || seconds > 0}>{busy && !sent && <Loader2 className="size-4 animate-spin" />}{seconds > 0 ? t("security:resendIn", { count: seconds }) : t("security:sendCode")}</Button>
        {sent && <Button type="button" variant="ghost" className="min-h-11" disabled={busy} onClick={() => { setSent(false); setCode(""); setRetryAt(0); setSeconds(0); }}>{t("security:changeEmail")}</Button>}
      </div>
      {sent && <p role="status" className="text-sm text-muted-foreground">{t("security:codeSent")}</p>}
    </AutoForm>
    {sent && <AutoForm id="password-reset" columns={1} className="space-y-3" onSubmit={event => { event.preventDefault(); event.stopPropagation(); void reset(); }}>
      <AutoField label={t("security:code")} required>
        <Input name="code" value={code} onChange={event => setCode(event.target.value)} required inputMode="numeric" pattern="[0-9]{6}" maxLength={6} autoComplete="one-time-code" className="min-h-11 font-mono tracking-wider" />
      </AutoField>
      <AutoField label={t("security:newPassword")} help={t("security:newPasswordHelp")} error={passwordError || undefined} required>
        <Input name="new_password" type="password" value={password} onChange={event => { setPassword(event.target.value); setPasswordError(""); }} required minLength={8} maxLength={1024} autoComplete="new-password" className="min-h-11" />
      </AutoField>
      <AutoField label={t("security:confirmPassword")} required>
        <Input name="confirm_password" type="password" value={confirm} onChange={event => setConfirm(event.target.value)} required minLength={8} maxLength={1024} autoComplete="new-password" className="min-h-11" />
      </AutoField>
      <Button type="submit" className="min-h-11 w-full" disabled={busy}>{busy && <Loader2 className="size-4 animate-spin" />}{t("security:resetSubmit")}</Button>
    </AutoForm>}
    <Button type="button" variant="link" className="min-h-11 w-full" disabled={busy} onClick={onCancel}>{t("security:backToSignIn")}</Button>
  </div>;
}
