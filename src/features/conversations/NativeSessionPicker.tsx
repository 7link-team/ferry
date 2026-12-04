import { useEffect, useState } from "react";
import { RefreshCw } from "lucide-react";
import { api, errorText } from "../../shared/api/api";
import { AutoField } from "../../shared/forms/auto-form";
import { commonText } from "../../shared/i18n/i18n";
import { WorkspaceDate } from "../../shared/timezone";
import { Button } from "../../shared/ui/button";

const t = (key: string, values?: Record<string, string>) => commonText(`conversations:${key}`, values);

interface NativeSession {
  id: string;
  title: string;
  cwd: string;
  updated_at: number;
  conversation_id: string | null;
}
interface Listing {
  items: NativeSession[];
  host: { id: string; name: string };
}

/**
 * Picks a CLI session on the Agent's fixed host to continue as this
 * conversation. Nothing is read from the host until the user asks: an Agent
 * on a dynamic-host model gets the server's reason instead of a list.
 */
export function NativeSessionPicker({
  workspace,
  agentId,
  value,
  onChange,
}: {
  workspace: string;
  agentId: string;
  value: string;
  onChange: (id: string) => void;
}) {
  const [listing, setListing] = useState<Listing | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  // Another Agent has other sessions: forget the list and the choice.
  useEffect(() => {
    setListing(null);
    setError("");
  }, [agentId]);
  async function load() {
    setBusy(true);
    setError("");
    try {
      const found = await api<Listing>(
        `/workspaces/${encodeURIComponent(workspace)}/native-sessions?agent_id=${encodeURIComponent(agentId)}`,
      );
      setListing(found);
      if (value && !found.items.some((item) => item.id === value && !item.conversation_id)) onChange("");
    } catch (e) {
      setListing(null);
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <AutoField
      label={t("importSession")}
      help={listing ? t("importSessionHelp", { host: listing.host.name }) : undefined}
    >
      <div className="min-w-0 space-y-2">
        <Button type="button" variant="outline" className="min-h-11" disabled={busy} onClick={() => void load()}>
          {listing && <RefreshCw className="size-4" />}
          {busy ? t("importSessionLoading") : listing ? t("importSessionRefresh") : t("importSessionLoad")}
        </Button>
        {error && <p role="alert" className="break-words text-sm text-destructive">{error}</p>}
        {listing && (
          <div role="radiogroup" aria-label={t("importSession")} className="max-h-96 min-w-0 space-y-1 overflow-y-auto rounded-md border p-1">
            <Choice checked={!value} onSelect={() => onChange("")} title={t("importSessionNone")} />
            {listing.items.length === 0 && <p className="px-3 py-2 text-sm text-muted-foreground">{t("importSessionEmpty")}</p>}
            {listing.items.map((item) => (
              <Choice
                key={item.id}
                checked={value === item.id}
                disabled={!!item.conversation_id}
                onSelect={() => onChange(item.id)}
                title={item.title.trim() || t("importSessionUntitled")}
                detail={
                  <>
                    <WorkspaceDate value={item.updated_at} />
                    {item.conversation_id && <span> · {t("importSessionContinued")}</span>}
                    <span className="block break-all font-mono">{item.cwd}</span>
                  </>
                }
              />
            ))}
          </div>
        )}
      </div>
    </AutoField>
  );
}

function Choice({
  checked,
  disabled,
  onSelect,
  title,
  detail,
}: {
  checked: boolean;
  disabled?: boolean;
  onSelect: () => void;
  title: string;
  detail?: React.ReactNode;
}) {
  return (
    <button
      type="button"
      role="radio"
      aria-checked={checked}
      disabled={disabled}
      onClick={onSelect}
      className="flex min-h-11 w-full min-w-0 flex-col items-start gap-0.5 rounded-md px-3 py-2 text-left text-sm hover:bg-muted disabled:opacity-50 aria-checked:bg-muted aria-checked:ring-1 aria-checked:ring-primary"
    >
      <span className="w-full min-w-0 break-words font-medium">{title}</span>
      {detail && <span className="w-full min-w-0 text-xs text-muted-foreground">{detail}</span>}
    </button>
  );
}
