import { useState } from "react";
import { api } from "../shared/api/api";
import { formatDate } from "../shared/timezone";
import { Button } from "../shared/ui/button";
import { InlineAlert } from "../shared/ui/inline-alert";
import { Input } from "../shared/ui/input";
import { CommandDetails, ConfirmationForm, reauthenticate, SystemLoading, systemText as t, useSystemRecord } from "./FerrySystemControls";

const protectionPath = "/platform/ferry-system/protection";
type Protection = {
  primary: string | null;
  protected: boolean | null;
  maintenance: boolean;
  can_protect: boolean;
  switch_targets: string[];
  pending: "protect" | "switch" | null;
  failed: boolean;
};

export function DatabaseProtection({ machines, switching }: { machines: { id: string; name: string }[];
  switching: "unavailable" | "manual" | "verified_automatic" | undefined }) {
  const [revision, setRevision] = useState(0);
  const [action, setAction] = useState<"protect" | "switch">();
  const [target, setTarget] = useState("");
  const query = useSystemRecord<Protection>(protectionPath, 3000, revision, false);
  const state = query.value;
  const canProtect = Boolean(state?.can_protect && !state.maintenance && !state.pending);
  const canSwitch = Boolean(state?.switch_targets.length && !state.maintenance && !state.pending);
  const selectedTarget = state?.switch_targets.includes(target) ? target : "";
  const name = (id: string) => machines.find(machine => machine.id === id)?.name ?? id;
  const status = state?.pending ? "pending" : state?.protected == null ? "unknown" : state.protected ? "protected" : "unprotected";
  return <section data-database-protection className="min-w-0 space-y-3 rounded-lg border p-4">
    <h2 className="font-semibold">{t("protection.title")}</h2>
    {!state ? <SystemLoading error={query.error} retry={() => setRevision(value => value + 1)} /> : <>
      <p role="status">{t(`protection.${status}`)}</p>
      {state.primary && <p>{t("database.primary")} · {name(state.primary)}</p>}
      {switching && <p>{t(`protection.switching.${switching}`)}</p>}
      {state.maintenance && <p>{t("protection.maintenance")}</p>}
      {state.failed && <InlineAlert>{t("protection.failed")}</InlineAlert>}
      <div className="flex flex-wrap gap-2">
        {canProtect && <Button variant="outline" className="min-h-11 whitespace-normal"
          aria-expanded={action === "protect"} onClick={() => setAction(action === "protect" ? undefined : "protect")}>{t("protection.protect")}</Button>}
        {canSwitch && <Button variant="outline" className="min-h-11 whitespace-normal"
          aria-expanded={action === "switch"} onClick={() => setAction(action === "switch" ? undefined : "switch")}>{t("protection.switch")}</Button>}
      </div>
      {action && (action === "protect" ? canProtect : canSwitch) &&
        <ConfirmationForm key={action} label={t(`protection.${action}`)} onSubmit={async data => {
          if (action === "switch" && !selectedTarget) throw new Error(t("protection.choose"));
          const headers = await reauthenticate(action === "protect" ? "protect_database" : "switch_database", data,
            action === "switch" ? selectedTarget : undefined);
          await api(`${protectionPath}/${action}${action === "switch" ? `/${encodeURIComponent(selectedTarget)}` : ""}`, { method: "POST", headers });
          setAction(undefined);
          setRevision(value => value + 1);
        }}>
          {action === "switch" && <label className="block space-y-1">{t("protection.choose")}
            <select required value={selectedTarget} onChange={event => setTarget(event.target.value)}
              className="block min-h-11 w-full rounded border bg-background p-2">
              <option value="">—</option>
              {state.switch_targets.map(id => <option key={id} value={id}>{name(id)}</option>)}
            </select>
          </label>}
          <CommandDetails command={action === "protect" ? "ferry cluster protect" : `ferry cluster failover ${selectedTarget || '"$FERRY_MACHINE_ID"'}`} />
        </ConfirmationForm>}
    </>}
  </section>;
}

const certPath = "/platform/domain-certificate";
const certificateFailures = new Set([
  "directory", "order", "entries_unavailable", "validation", "issued_certificate_invalid",
  "lease_expired", "staging_expired",
]);
type CertificateStatus = {
  domain: string | null;
  automatic?: boolean | null;
  phase: "unconfigured" | "waiting" | "issuing" | "staging" | "ready" | "failed";
  active_domain: string | null;
  valid_until: number | null;
  error: string | null;
  entries: number;
  confirmed: number;
};
const maxPemLength = 96 * 1024;
const certRequest = 'curl --fail-with-body -X PUT "$FERRY_URL/api/platform/domain-certificate" -H "Cookie: $FERRY_COOKIE" -H \'X-Ferry-Request: 1\' -H "X-Ferry-Reauth: $FERRY_REAUTH" -H \'Content-Type: application/json\' --data-binary @-';
const certCommand = {
  acme: `jq -n --arg domain "$FERRY_DOMAIN" '{mode:"acme",domain:$domain}' | ${certRequest}`,
  upload: `jq -n --arg domain "$FERRY_DOMAIN" --rawfile certificate "$FERRY_CERTIFICATE" --rawfile private_key "$FERRY_PRIVATE_KEY" '{mode:"upload",domain:$domain,certificate:$certificate,private_key:$private_key}' | ${certRequest}`,
};

export function DomainCertificate() {
  const [revision, setRevision] = useState(0);
  const [editing, setEditing] = useState(false);
  const [mode, setMode] = useState<keyof typeof certCommand>("acme");
  const query = useSystemRecord<CertificateStatus>(certPath, 5000, revision, false);
  const state = query.value;
  return <section data-domain-certificate className="min-w-0 space-y-3 rounded-lg border p-4">
    <h2 className="font-semibold">{t("certificate.title")}</h2>
    {!state ? <SystemLoading error={query.error} retry={() => setRevision(value => value + 1)} /> : <>
      <p role="status">{t(`certificate.${state.phase}`)}</p>
      <dl className="grid gap-2 sm:grid-cols-2">
        <div><dt>{t("certificate.domain")}</dt><dd>{state.domain ?? "—"}</dd></div>
        <div><dt>{t("certificate.active")}</dt><dd>{state.active_domain ?? "—"}</dd></div>
        <div><dt>{t("certificate.expires")}</dt><dd>{state.valid_until == null ? "—" : formatDate(state.valid_until, null)}</dd></div>
        {state.automatic != null && <div><dt>{t("certificate.mode")}</dt><dd>{t(state.automatic ? "certificate.automatic" : "certificate.upload")}</dd></div>}
        <div><dt>{t("certificate.confirmed")}</dt><dd>{state.confirmed} / {state.entries}</dd></div>
      </dl>
      {(state.error || state.phase === "failed") && <InlineAlert>{t(
        state.error && certificateFailures.has(state.error) ? `certificate.error.${state.error}` : "certificate.failed",
      )}</InlineAlert>}
      <Button variant="outline" className="min-h-11 whitespace-normal" aria-expanded={editing}
        onClick={() => { if (!editing) setMode(state.automatic === false ? "upload" : "acme"); setEditing(!editing); }}>{t(editing ? "cancel" : "certificate.configure")}</Button>
      {editing && <ConfirmationForm label={t("save")} onSubmit={async data => {
        const domain = String(data.get("domain")).trim();
        const certificate = data.get("certificate");
        const privateKey = data.get("private_key");
        if (mode === "upload" && (!(certificate instanceof File) || !(privateKey instanceof File)
          || !certificate.size || !privateKey.size || certificate.size > maxPemLength || privateKey.size > maxPemLength)) {
          throw new Error(t("certificate.fileSize"));
        }
        const body = certificate instanceof File && privateKey instanceof File
          ? { mode, domain, certificate: await certificate.text(), private_key: await privateKey.text() }
          : { mode, domain };
        const headers = await reauthenticate("change_domain_certificate", data);
        try {
          await api(certPath, { method: "PUT", headers, body: JSON.stringify(body) });
        } catch {
          throw new Error(t("certificate.failed"));
        }
        setEditing(false);
        setRevision(value => value + 1);
      }}>
        <label className="block space-y-1">{t("certificate.domain")}<Input name="domain" className="min-h-11" required maxLength={253}
          defaultValue={state.domain ?? ""} autoCapitalize="none" /></label>
        <label className="block space-y-1">{t("certificate.mode")}
          <select className="block min-h-11 w-full rounded border bg-background p-2" value={mode}
            onChange={event => setMode(event.target.value as keyof typeof certCommand)}>
            <option value="acme">{t("certificate.automatic")}</option>
            <option value="upload">{t("certificate.upload")}</option>
          </select>
        </label>
        {mode === "upload" && (["certificate", "private_key"] as const).map(field => <label key={field} className="block space-y-1">
          {t(`certificate.${field}`)}
          <Input className="min-h-11" type="file" name={field} required />
        </label>)}
        <CommandDetails command={certCommand[mode]} />
      </ConfirmationForm>}
    </>}
  </section>;
}
