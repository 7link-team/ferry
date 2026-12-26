import { ShieldCheck } from "lucide-react";
import { useCallback,useEffect,useRef,useState } from "react";
import { api,errorText } from "../../shared/api/api";
import { base,runItemAction } from "../../shared/api/resource";
import { commonText,useCommonTranslation } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { InlineAlert } from "../../shared/ui/inline-alert";

type Check = { recorded: string; presented: string; changed: boolean };
const t = (key: string) => commonText(`resource-domain:hostKey.${key}`);

function Fingerprint({ label, value }: { label: string; value: string }) {
  return <div className="min-w-0"><dt className="text-xs text-muted-foreground">{label}</dt><dd className="break-all font-mono text-sm text-foreground">{value || "—"}</dd></div>;
}

/** Shows an SSH host's fingerprint and lets an authorized person accept a changed one after comparing both. */
export function HostKey({ workspace, hostId, recorded: initial, offline, canTrust }: {
  workspace: string;
  hostId: string;
  recorded: string;
  offline: boolean;
  canTrust: boolean;
}) {
  useCommonTranslation();
  const [recorded, setRecorded] = useState(initial);
  const [check, setCheck] = useState<Check>();
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const live = useRef(true);
  const endpoint = `${base(workspace, "hosts")}/${encodeURIComponent(hostId)}`;

  const run = useCallback(async (work: () => Promise<void>) => {
    setBusy(true); setNotice(""); setError("");
    try { await work(); }
    catch (cause) { if (live.current) { setNotice(""); setError(errorText(cause)); } }
    finally { if (live.current) setBusy(false); }
  }, []);
  const compare = useCallback(() => run(async () => {
    setCheck(undefined);
    const result = await api<Check>(`${endpoint}/host-key-checks`, { method: "POST", body: "{}" });
    if (!live.current) return;
    setCheck(result); setRecorded(result.recorded);
    if (!result.changed) setNotice(t(result.recorded ? "same" : "notRecorded"));
  }), [run, endpoint]);
  const trust = (reviewed: Check) => run(async () => {
    await api(`${endpoint}/host-key`, { method: "PUT", body: JSON.stringify({ recorded: reviewed.recorded, fingerprint: reviewed.presented }) });
    if (!live.current) return;
    setRecorded(reviewed.presented); setCheck(undefined); setNotice(t("trusted"));
    // Brings the host back online at once instead of at the next collection.
    const result = await runItemAction<{ ok: boolean; stderr: string }>(workspace, "hosts", hostId, "test-connection", {});
    if (!result.ok) throw new Error(result.stderr || commonText("resource-domain:host.testFailed"));
    if (live.current) setNotice(t("connected"));
  });

  useEffect(() => {
    live.current = true;
    // A changed key is a common reason for an SSH host to be offline.
    if (offline && initial) void compare();
    return () => { live.current = false; };
  }, [offline, initial, compare]);

  return <section aria-label={commonText("resource-domain:host.fingerprint")} className="mb-5 space-y-3 rounded-md border p-4">
    <div className="flex flex-wrap items-start justify-between gap-3">
      <dl className="min-w-0 flex-1"><Fingerprint label={commonText("resource-domain:host.fingerprint")} value={recorded} /></dl>
      <Button type="button" variant="outline" size="sm" disabled={busy} onClick={() => void compare()}><ShieldCheck className="size-4" />{busy ? commonText("common.processing") : t("check")}</Button>
    </div>
    {check?.changed
      ? <InlineAlert>
        <p className="font-medium">{t("changed")}</p>
        <dl className="my-3 grid gap-3 md:grid-cols-2"><Fingerprint label={t("recorded")} value={check.recorded} /><Fingerprint label={t("presented")} value={check.presented} /></dl>
        <p>{t("changedHelp")}</p>
        <code className="mt-1 block break-all text-xs text-foreground">for f in /etc/ssh/ssh_host_*_key.pub; do ssh-keygen -lf "$f"; done</code>
        {canTrust
          ? <Button type="button" variant="destructive" size="sm" className="mt-3 h-auto min-h-8 whitespace-normal" disabled={busy} onClick={() => void trust(check)}>{t("trust")}</Button>
          : <p className="mt-3">{t("needPermission")}</p>}
      </InlineAlert>
      : <p className="text-xs text-muted-foreground">{commonText("resource-domain:host.fingerprintHelp")}</p>}
    {notice && <p role="status" className="text-sm">{notice}</p>}
    {error && <InlineAlert>{error}</InlineAlert>}
  </section>;
}
