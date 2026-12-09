import { useEffect, useState } from "react";
import { ArrowDown, ArrowUp, X } from "lucide-react";
import { errorText } from "../../shared/api/api";
import { listResource } from "../../shared/api/resource";
import { AutoField } from "../../shared/forms/auto-form";
import { commonText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { Input } from "../../shared/ui/input";
import { Tabs, TabsList, TabsTrigger } from "../../shared/ui/tabs";

const t = (key: string, values?: Record<string, string>) => commonText(`models:${key}`, values);

interface RunnerHost {
  id: string;
  name: string;
  state: string;
}

export type HostMode = "dynamic" | "fixed";
export interface HostPatch {
  hosts?: string[];
  host_mode?: HostMode;
  cwd?: string;
}

/**
 * Where a CLI model runs. Dynamic: the Runner hosts it prefers, in failover
 * order (empty = any online Runner with the CLI ready). Fixed: exactly one
 * host, optionally a working directory, never replaced.
 */
export function ModelHosts({
  workspace,
  value,
  mode,
  cwd,
  readOnly,
  onChange,
}: {
  workspace: string;
  value: string[];
  mode: HostMode;
  cwd: string;
  readOnly: boolean;
  onChange: (patch: HostPatch) => void;
}) {
  const [hosts, setHosts] = useState<RunnerHost[]>([]);
  const [error, setError] = useState("");
  useEffect(() => {
    const controller = new AbortController();
    void (async () => {
      try {
        const items: RunnerHost[] = [];
        for (let page = 1; ; page++) {
          const r = await listResource<RunnerHost>(workspace, "hosts", { connection: "runner", page, page_size: 200 }, controller.signal);
          items.push(...r.items);
          if (page * r.page_size >= r.total || !r.items.length) break;
        }
        if (!controller.signal.aborted) setHosts(items);
      } catch (e) {
        if (!controller.signal.aborted) setError(errorText(e));
      }
    })();
    return () => controller.abort();
  }, [workspace]);
  const setHostList = (next: string[]) => onChange({ hosts: next });
  const name = (id: string) => hosts.find((host) => host.id === id)?.name ?? id;
  const offline = (id: string) => hosts.find((host) => host.id === id)?.state === "offline";
  const move = (index: number, by: number) => {
    const next = [...value];
    const [item] = next.splice(index, 1);
    next.splice(index + by, 0, item!);
    setHostList(next);
  };
  const available = hosts.filter((host) => !value.includes(host.id));
  const modes = (
    <AutoField label={t("hostMode")}>
      {readOnly ? (
        <p className="text-sm">{t(mode === "fixed" ? "hostModeFixed" : "hostModeDynamic")}</p>
      ) : (
        <Tabs
          value={mode}
          onValueChange={(next) => {
            if (next === mode) return;
            // Fixed keeps only the first preferred host; dynamic has no directory.
            onChange(next === "fixed" ? { host_mode: "fixed", hosts: value.slice(0, 1) } : { host_mode: "dynamic", cwd: "" });
          }}
          className="min-w-0 gap-0"
        >
          <TabsList variant="choice" aria-label={t("hostMode")} className="w-full flex-wrap justify-start sm:w-fit">
            {(["dynamic", "fixed"] as const).map((item) => (
              <TabsTrigger key={item} value={item} className="min-h-11 flex-none px-3">
                {t(item === "fixed" ? "hostModeFixed" : "hostModeDynamic")}
              </TabsTrigger>
            ))}
          </TabsList>
        </Tabs>
      )}
    </AutoField>
  );
  if (mode === "fixed") {
    const chosen = value[0] ?? "";
    return (
      <div className="space-y-4">
        {modes}
        <AutoField label={t("fixedHost")} help={t("fixedHostHelp")} required={!readOnly}>
          <div className="space-y-2">
            {readOnly ? (
              <p className="break-words text-sm">
                {chosen ? name(chosen) : "\u2014"}
                {chosen && offline(chosen) ? ` (${t("executionHostsOffline")})` : ""}
              </p>
            ) : (
              <select
                aria-label={t("fixedHost")}
                className="h-11 w-full rounded-md border bg-background px-2 text-sm"
                value={chosen}
                required
                onChange={(event) => setHostList(event.target.value ? [event.target.value] : [])}
              >
                <option value="">{t("fixedHostChoose")}</option>
                {/* A stored host the list no longer returns stays visible. */}
                {chosen && !hosts.some((host) => host.id === chosen) && <option value={chosen}>{chosen}</option>}
                {hosts.map((host) => (
                  <option key={host.id} value={host.id}>
                    {host.name}{host.state === "offline" ? ` (${t("executionHostsOffline")})` : ""}
                  </option>
                ))}
              </select>
            )}
            {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
          </div>
        </AutoField>
        <AutoField label={t("fixedCwd")} help={t("fixedCwdHelp")}>
          {readOnly ? (
            <p className="break-all text-sm">{cwd || t("fixedCwdManaged")}</p>
          ) : (
            <Input
              aria-label={t("fixedCwd")}
              className="min-h-11 min-w-0 font-mono"
              maxLength={1024}
              placeholder={t("fixedCwdPlaceholder")}
              value={cwd}
              onChange={(event) => onChange({ cwd: event.target.value })}
            />
          )}
        </AutoField>
      </div>
    );
  }
  return (
    <div className="space-y-4">
    {modes}
    <AutoField label={t("executionHosts")} help={t("executionHostsHelp")}>
      <div className="space-y-2">
        {value.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t("executionHostsAuto")}</p>
        ) : (
          <ol aria-label={t("executionHosts")} className="space-y-1">
            {value.map((id, index) => (
              <li key={id} className="flex min-h-9 items-center gap-2 rounded-md border px-2 py-1 text-sm">
                <span className="w-5 shrink-0 text-right text-muted-foreground">{index + 1}.</span>
                <span className="min-w-0 flex-1 truncate">{name(id)}</span>
                {offline(id) && <span className="shrink-0 text-xs text-muted-foreground">{t("executionHostsOffline")}</span>}
                {!readOnly && (
                  <span className="flex shrink-0 gap-1">
                    <Button type="button" variant="ghost" size="icon" className="size-7" disabled={index === 0} aria-label={t("executionHostsUp", { host: name(id) })} onClick={() => move(index, -1)}><ArrowUp className="size-4" /></Button>
                    <Button type="button" variant="ghost" size="icon" className="size-7" disabled={index === value.length - 1} aria-label={t("executionHostsDown", { host: name(id) })} onClick={() => move(index, 1)}><ArrowDown className="size-4" /></Button>
                    <Button type="button" variant="ghost" size="icon" className="size-7" aria-label={t("executionHostsRemove", { host: name(id) })} onClick={() => setHostList(value.filter((host) => host !== id))}><X className="size-4" /></Button>
                  </span>
                )}
              </li>
            ))}
          </ol>
        )}
        {!readOnly && available.length > 0 && (
          <select
            aria-label={t("executionHostsAdd")}
            className="h-9 w-full rounded-md border bg-background px-2 text-sm"
            value=""
            onChange={(event) => event.target.value && setHostList([...value, event.target.value])}
          >
            <option value="">{t("executionHostsAdd")}</option>
            {available.map((host) => (
              <option key={host.id} value={host.id}>
                {host.name}{host.state === "offline" ? ` (${t("executionHostsOffline")})` : ""}
              </option>
            ))}
          </select>
        )}
        {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
      </div>
    </AutoField>
    </div>
  );
}
