import { useCallback, useEffect, useRef, useState } from "react";
import { api, errorText } from "../../shared/api/api";
import { base } from "../../shared/api/resource";
import { commonText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { InlineAlert } from "../../shared/ui/inline-alert";

const t = (key: string, options?: Record<string, string>) => commonText(`resource-domain:fileTools.${key}`, options);
type RuntimeNames = { runtime: string; skills?: string[]; mcp_servers?: string[] };
type Report = { tools: string[]; write_workdir: boolean; runtimes?: RuntimeNames[] };
const RUNTIME_NAMES: Record<string, string> = { codex: "Codex", claude: "Claude" };

/** Inspect on entry; explicit refresh is available after tools are installed. */
export function HostFileTools({ workspace, hostId }: { workspace: string; hostId: string }) {
  const [result, setResult] = useState<Report>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const request = useRef<AbortController | undefined>(undefined);
  const check = useCallback(async () => {
    request.current?.abort();
    const controller = new AbortController();
    request.current = controller;
    setBusy(true);
    setResult(undefined);
    setError("");
    try {
      const value = await api<Report>(`${base(workspace, "hosts")}/${encodeURIComponent(hostId)}/file-tools`, { signal: controller.signal });
      if (!controller.signal.aborted) setResult(value);
    } catch (cause) {
      if (!controller.signal.aborted) setError(errorText(cause));
    } finally {
      if (!controller.signal.aborted) setBusy(false);
    }
  }, [workspace, hostId]);
  useEffect(() => {
    void check();
    return () => request.current?.abort();
  }, [check]);
  return (
    <div className="space-y-2 text-sm" data-testid="host-file-tools" aria-busy={busy}>
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-medium">{t("label")}</span>
        <Button type="button" variant="outline" size="sm" disabled={busy} onClick={() => void check()}>
          {busy ? t("checking") : t("check")}
        </Button>
      </div>
      <p className="text-xs leading-5 text-muted-foreground">{t("help")}</p>
      {error && <InlineAlert onDismiss={() => setError("")}>{error}</InlineAlert>}
      {result && !result.write_workdir && (
        <p role="status" className="text-amber-700 dark:text-amber-400">{t("upgrade")}</p>
      )}
      {result && (result.tools.length ? (
        <ul className="list-disc space-y-1 pl-5" aria-label={t("label")}>
          {result.tools.map((tool) => <li key={tool} className="break-words">{tool}</li>)}
        </ul>
      ) : (
        <p role="status" className="text-muted-foreground">{t("none")}</p>
      ))}
      {result && <RuntimeNameRows runtimes={result.runtimes ?? []} />}
    </div>
  );
}

/** Skill and MCP server names per runtime; a runtime or list with none is not shown. */
function RuntimeNameRows({ runtimes }: { runtimes: RuntimeNames[] }) {
  const rows = runtimes.flatMap(({ runtime, skills = [], mcp_servers = [] }) => {
    const name = RUNTIME_NAMES[runtime] ?? runtime;
    const lists: [string, string[]][] = [["skills", skills], ["mcp", mcp_servers]];
    return lists
      .filter(([, names]) => names.length)
      .map(([kind, names]) => ({ key: `${runtime}-${kind}`, label: t(kind, { runtime: name }), names: names.join(", ") }));
  });
  if (!rows.length) return null;
  return (
    <div className="space-y-1 text-xs" data-testid="host-runtime-names">
      {rows.map(row => (
        <div key={row.key} className="min-w-0 break-words [overflow-wrap:anywhere]">
          <span className="font-medium">{row.label}</span><span className="text-muted-foreground">{row.names}</span>
        </div>
      ))}
    </div>
  );
}
