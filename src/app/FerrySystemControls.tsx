import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import { api } from "../shared/api/api";
import { AutoField, AutoForm } from "../shared/forms/auto-form";
import { commonText, type TextValues } from "../shared/i18n/i18n";
import { Button } from "../shared/ui/button";
import { Input } from "../shared/ui/input";
import { InlineAlert } from "../shared/ui/inline-alert";
import { href, navigate, type Route } from "./router";

export const systemText = (key: string, values?: TextValues) => commonText(`ferry-system:${key}`, values);
export const overviewRoute = { workspace: "_platform", item: "ferry-system", mode: "list" } as const;
export const machinesRoute = { ...overviewRoute, item: "ferry-system-machines" } as const;
export const backupsRoute = { ...overviewRoute, item: "ferry-system-backups" } as const;
export const statusCommand = "ferry cluster status";

export function SystemLink({ route, children, current }: { route: Partial<Route>; children: ReactNode; current?: boolean }) {
  return <a className="inline-flex min-h-11 max-w-full items-center break-words rounded-md px-3 py-2 hover:bg-accent focus-visible:outline focus-visible:outline-2 aria-[current=page]:bg-accent aria-[current=page]:font-semibold"
    href={href(route, {})} aria-current={current ? "page" : undefined}
    onClick={event => {
      if (event.button || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
      event.preventDefault();
      navigate(route, {});
    }}>{children}</a>;
}

export function useSystemRecord<T>(path?: string, interval?: number, revision?: number, keepLast = true) {
  const [record, setRecord] = useState<{ path?: string; value?: T; error?: string }>({});
  useEffect(() => {
    if (!path) return;
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const read = async () => {
      try {
        const value = await api<T>(path, { signal: controller.signal });
        if (!controller.signal.aborted) setRecord({ path, value });
      } catch (error) {
        if (!controller.signal.aborted) setRecord(previous => keepLast && previous.path === path && previous.value
          ? previous : { path, error: error instanceof Error ? error.message : systemText("loadError") });
      } finally {
        if (interval && !controller.signal.aborted) timer = setTimeout(read, interval);
      }
    };
    void read();
    return () => { controller.abort(); clearTimeout(timer); };
  }, [path, interval, revision, keepLast]);
  return record.path === path ? record : {};
}

export function SystemLoading({ error, retry }: { error?: string | undefined; retry?: (() => void) | undefined }) {
  return error ? <InlineAlert>{error} {retry && <Button variant="outline" onClick={retry}>{systemText("retry")}</Button>}</InlineAlert>
    : <p role="status" className="text-sm text-muted-foreground">{systemText("loading")}</p>;
}

export function CommandText({ command }: { command: string }) {
  const [copied, setCopied] = useState(false);
  const [failed, setFailed] = useState(false);
  return <div className="min-w-0 space-y-2">
    <pre className="whitespace-pre-wrap break-all rounded-md bg-muted p-3 text-sm"><code>{command}</code></pre>
    <Button type="button" variant="outline" className="min-h-11" onClick={() => {
      void navigator.clipboard.writeText(command).then(() => { setCopied(true); setFailed(false); }, () => setFailed(true));
    }}>{systemText(copied ? "copied" : "copy")}</Button>
    {failed && <span role="status" className="ms-2 text-sm">{systemText("failed")}</span>}
  </div>;
}

export function CommandDetails({ command }: { command: string }) {
  return <details><summary className="min-h-11 cursor-pointer py-2">{systemText("showCommand")}</summary>
    <CommandText key={command} command={command} />
  </details>;
}

export async function reauthenticate(operation: string, data: FormData, target_id?: string) {
  const { proof } = await api<{ proof: string }>("/platform/reauth", {
    method: "POST",
    body: JSON.stringify({ operation, target_id, password: data.get("password"), otp: data.get("otp") }),
  });
  return { "X-Ferry-Reauth": proof };
}

export function ConfirmationForm({ onSubmit, children, label }: {
  onSubmit: (data: FormData) => Promise<void>; children?: ReactNode; label: string;
}) {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (pending) return;
    setError("");
    setPending(true);
    try {
      await onSubmit(new FormData(event.currentTarget));
    } catch (error) {
      setError(error instanceof Error ? error.message : systemText("failed"));
    } finally {
      setPending(false);
    }
  }
  return <AutoForm columns={1} onSubmit={event => void submit(event)} noValidate={false} className="min-w-0 space-y-4">
    {children}
    <AutoField label={systemText("password")} required>
      <Input className="min-h-11" name="password" autoComplete="current-password" type="password" required />
    </AutoField>
    <AutoField label={systemText("otp")}>
      <Input className="min-h-11" name="otp" autoComplete="one-time-code" inputMode="numeric" />
    </AutoField>
    {error && <InlineAlert>{error}</InlineAlert>}
    <Button className="min-h-11 whitespace-normal" disabled={pending}>{pending ? systemText("pending") : label}</Button>
  </AutoForm>;
}
