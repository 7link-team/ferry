import { useState, type FormEvent } from "react";
import { Dialog } from "radix-ui";
import { api, localizedFetch } from "../shared/api/api";
import { AutoForm } from "../shared/forms/auto-form";
import { formatDate } from "../shared/timezone";
import { Button } from "../shared/ui/button";
import { Input } from "../shared/ui/input";
import { InlineAlert } from "../shared/ui/inline-alert";
import { backupsRoute, CommandText, ConfirmationForm, reauthenticate, SystemLink, SystemLoading, systemText as t, useSystemRecord } from "./FerrySystemControls";
import { navigate } from "./router";

const path = "/platform/ferry-system/backups";
type BackupState = {
  target?: string;
  last_backup?: number | null;
  last_backup_location?: string | null;
  last_test_restore?: number | null;
  outside_machine?: boolean;
  configured_s3?: boolean;
  pending?: boolean;
  failed?: boolean;
  primary_changed?: boolean;
  available?: boolean;
};
const showDate = (seconds?: number | null) => seconds == null ? "—" : formatDate(seconds * 1000, null);
const targetRoute = { ...backupsRoute, mode: "edit", id: "target" } as const;

function BackupTarget({ state }: { state: BackupState }) {
  const [kind, setKind] = useState<"directory" | "s3">(state.target?.startsWith("s3://") ? "s3" : "directory");
  const [draft, setDraft] = useState({ directory: state.target?.startsWith("s3://") ? "" : state.target ?? "", s3: state.target?.startsWith("s3://") ? state.target : "" });
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  async function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    const data = new FormData(event.currentTarget);
    const target = String(data.get("target") ?? "").trim();
    const credentials = Object.fromEntries(["endpoint", "region", "access_key", "secret_key", "session_token"].flatMap(field => {
      const value = data.get(field);
      return typeof value === "string" && value.length ? [[field, value]] : [];
    }));
    setError("");
    setBusy(true);
    try {
      if (kind === "s3" && !target.startsWith("s3://")) throw new Error(t("invalidTarget"));
      if (kind === "directory" && !target.startsWith("/")) throw new Error(t("invalidTarget"));
      if (Object.keys(credentials).length && (!credentials.access_key || !credentials.secret_key || !credentials.region)) throw new Error(t("invalidCredentials"));
      await api(`${path}/target`, { method: "PUT", body: JSON.stringify({ target,
        credentials: kind === "s3" && Object.keys(credentials).length ? credentials : undefined,
      }) });
      navigate(backupsRoute, {});
    } catch (error) {
      setError(error instanceof Error ? error.message : t("failed"));
    } finally { setBusy(false); }
  }
  return <section className="max-w-2xl space-y-3 pb-4">
    <h1 className="text-lg font-semibold">{t("editTarget")}</h1>
    <AutoForm columns={1} className="space-y-4" onSubmit={event => void save(event)}>
      <label className="block space-y-1">{t("installation")}
        <select className="block min-h-11 w-full rounded border bg-background p-2" value={kind} onChange={event => setKind(event.target.value as keyof typeof draft)}>
          <option value="directory">{t("directory")}</option><option value="s3">S3</option>
        </select>
      </label>
      <label className="block space-y-1">{t("target")}<Input className="min-h-11" name="target" required maxLength={4096}
        value={draft[kind]} onChange={event => setDraft(previous => ({ ...previous, [kind]: event.target.value }))} /></label>
      {kind === "s3" && <>
        {state.configured_s3 && <p className="text-sm text-muted-foreground">{t("keepCredentials")}</p>}
        <div className="grid gap-3 sm:grid-cols-2">
          {([["endpoint", "endpoint"], ["region", "region"], ["access_key", "accessKey"], ["secret_key", "secretKey"], ["session_token", "sessionToken"]] as const).map(([name, key]) =>
            <label key={name} className="block min-w-0 space-y-1">{t(key)}
              <Input name={name} className="min-h-11" maxLength={2048} type={["access_key", "secret_key", "session_token"].includes(name) ? "password" : "text"}
                required={!state.configured_s3 && (name === "access_key" || name === "secret_key" || name === "region")} autoComplete="off" />
            </label>)}
        </div>
      </>}
      {error && <InlineAlert>{error}</InlineAlert>}
      <div className="flex flex-wrap items-center gap-2">
        <Button className="min-h-11" disabled={busy || state.pending || !state.available}>{t(busy ? "pending" : "save")}</Button>
        <SystemLink route={backupsRoute}>{t("cancel")}</SystemLink>
      </div>
    </AutoForm>
    <details><summary className="min-h-11 cursor-pointer py-2">{t("showCommand")}</summary>
      <CommandText command={'ferry cluster backup --configure-only --to "$FERRY_BACKUP_TARGET"' + (kind === "s3" ? ' --s3-credentials "$FERRY_BACKUP_CREDENTIALS"' : "")} />
    </details>
  </section>;
}

function RecoveryDialog({ disabled }: { disabled: boolean }) {
  const [open, setOpen] = useState(false);
  return <Dialog.Root open={open} onOpenChange={setOpen}>
    <Dialog.Trigger asChild><Button variant="outline" disabled={disabled} className="min-h-11 max-w-full whitespace-normal">{t("download")}</Button></Dialog.Trigger>
    <Dialog.Portal><Dialog.Overlay className="fixed inset-0 z-50 bg-black/40" />
      <Dialog.Content className="dialog-shell fixed left-1/2 top-1/2 z-50 max-h-[85dvh] w-[min(36rem,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 overflow-auto rounded-lg border bg-background p-4 shadow-lg">
        <Dialog.Title className="font-semibold">{t("download")}</Dialog.Title>
        <Dialog.Description className="my-3 text-sm text-muted-foreground">{t("keepRecovery")}</Dialog.Description>
        <ConfirmationForm label={t("download")} onSubmit={async data => {
          if (data.get("passphrase") !== data.get("repeat")) throw new Error(t("passphraseMismatch"));
          const headers = await reauthenticate("backup_recovery", data);
          const response = await localizedFetch(`/api${path}/recovery`, {
            method: "POST", headers: { ...headers, "Content-Type": "application/json", "X-Ferry-Request": "1" },
            body: JSON.stringify({ passphrase: data.get("passphrase"), confirm_passphrase: data.get("repeat") }),
          });
          if (!response.ok) throw new Error(t("failed"));
          const url = URL.createObjectURL(await response.blob());
          const anchor = document.createElement("a");
          anchor.href = url;
          anchor.download = "recovery.json";
          anchor.click();
          setTimeout(() => URL.revokeObjectURL(url), 1000);
          setOpen(false);
        }}>
          <label className="block space-y-1">{t("passphrase")}<Input className="min-h-11" name="passphrase" type="password" autoComplete="new-password" maxLength={4096} required /></label>
          <label className="block space-y-1">{t("repeatPassphrase")}<Input className="min-h-11" name="repeat" type="password" autoComplete="new-password" maxLength={4096} required /></label>
        </ConfirmationForm>
        <details className="mt-3"><summary className="min-h-11 cursor-pointer py-2">{t("showCommand")}</summary>
          <CommandText command="ferry cluster recovery-file export --output recovery.json" />
        </details>
        <Dialog.Close asChild><Button variant="outline" className="mt-3 min-h-11">{t("cancel")}</Button></Dialog.Close>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

export function FerrySystemBackups({ editing }: { editing: boolean }) {
  const [revision, setRevision] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const query = useSystemRecord<BackupState>(path, 3000, revision);
  if (!query.value) return <SystemLoading error={query.error} retry={() => setRevision(value => value + 1)} />;
  const state = query.value;
  if (editing) return <BackupTarget state={state} />;
  const disabled = !state.available || state.pending === true || busy;
  async function runBackup() {
    if (disabled) return;
    setBusy(true);
    setError("");
    try {
      await api(`${path}/run`, { method: "POST" });
      setRevision(value => value + 1);
    } catch (error) {
      setError(error instanceof Error ? error.message : t("failed"));
    } finally { setBusy(false); }
  }
  return <section className="min-w-0 space-y-4 break-words pb-4">
    <h1 className="text-lg font-semibold">{t("backups")}</h1>
    <dl className="grid gap-3 md:grid-cols-3">
      {[[t("target"), state.last_backup_location ?? state.target ?? "—"], [t("lastBackup"), showDate(state.last_backup)], [t("lastRestore"), showDate(state.last_test_restore)]].map(([label, value]) =>
        <div key={label} className="min-w-0 rounded-md border p-3"><dt className="text-sm text-muted-foreground">{label}</dt><dd>{value}</dd></div>)}
    </dl>
    {state.last_backup != null && state.outside_machine === false && <p>{t("backupLocal")}</p>}
    <p className="text-sm text-muted-foreground">{t("backupScope")}</p>
    {!state.available && <p role="status">{t("unavailable")}</p>}
    {(state.pending || busy) && <p role="status">{t("pending")}</p>}
    {state.primary_changed ? <InlineAlert>{t("backupPrimaryChanged")}</InlineAlert>
      : (error || state.failed) && <InlineAlert>{error || t("failed")}</InlineAlert>}
    <div className="flex flex-wrap items-center gap-2">
      <Button className="min-h-11 whitespace-normal" disabled={disabled} onClick={() => void runBackup()}>{t("runBackup")}</Button>
      <SystemLink route={targetRoute}>{t("editTarget")}</SystemLink>
      <RecoveryDialog disabled={disabled} />
    </div>
    <details><summary className="min-h-11 cursor-pointer py-2">{t("showCommand")}</summary><CommandText command="ferry cluster backup" /></details>
  </section>;
}
