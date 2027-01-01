import { Dialog } from "radix-ui";
import { useState, type FormEvent, type ReactNode } from "react";
import { errorText } from "../../../shared/api/api";
import { AutoForm } from "../../../shared/forms/auto-form/auto-form";
import { commonText } from "../../../shared/i18n/i18n";
import { Button } from "../../../shared/ui/button";
import { InlineAlert } from "../../../shared/ui/inline-alert";
import { Input } from "../../../shared/ui/input";

const choice = "min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base xl:min-h-9 xl:text-sm";

export function Select({ name, label, options, value, initial, onChange, required }: {
  name: string; label: string; options: { value: string; label: string }[];
  value?: string | undefined; initial?: string | undefined; onChange?: ((value: string) => void) | undefined; required?: boolean;
}) {
  return <label className="grid min-w-0 gap-1 text-sm font-medium">
    {label}
    <select name={name} className={choice} value={value} defaultValue={initial} onChange={onChange && (event => onChange(event.currentTarget.value))} required={required}>
      {options.map(entry => <option key={entry.value} value={entry.value}>{entry.label}</option>)}
    </select>
  </label>;
}

export function Field({ name, label, value, limit, type = "text", required, min, max }: {
  name: string; label: string; value?: string | undefined; limit?: number; type?: string; required?: boolean; min?: string; max?: string;
}) {
  return <label className="grid min-w-0 gap-1 text-sm font-medium">
    {label}
    <Input name={name} type={type} className="min-h-11 xl:min-h-9" defaultValue={value} maxLength={limit} required={required} min={min} max={max} />
  </label>;
}

export function Panel({ title, close, actions, children }: { title: string; close: () => void; actions?: ReactNode; children: ReactNode }) {
  return <Dialog.Root open onOpenChange={open => { if (!open) close(); }}>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-40 bg-black/40" />
      <Dialog.Content aria-describedby={undefined} className="fixed inset-0 z-50 flex min-w-0 flex-col bg-background shadow-xl md:left-auto md:w-[min(48rem,calc(100vw-2rem))] md:border-l">
        <div className="flex min-w-0 items-center gap-3 border-b px-4 py-3">
          <Dialog.Title className="min-w-0 flex-1 font-semibold [overflow-wrap:anywhere]">{title}</Dialog.Title>
          {actions}
          <Dialog.Close asChild><Button type="button" variant="ghost" className="min-h-11 xl:min-h-9">{commonText("common.close")}</Button></Dialog.Close>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto px-4 pt-4 pb-[max(1rem,env(safe-area-inset-bottom))]">{children}</div>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

export function SubmitForm({ children, submit, label = commonText("common.save") }: {
  children: ReactNode; submit: (data: Record<string, string>) => Promise<unknown>; label?: string;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const run = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const data = Object.fromEntries(new FormData(event.currentTarget)) as Record<string, string>;
    setBusy(true);
    setError("");
    try { await submit(data); } catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };
  return <AutoForm columns={1} onSubmit={event => run(event)} className="space-y-3">
    {error && <InlineAlert>{error}</InlineAlert>}
    <fieldset disabled={busy} className="grid min-w-0 gap-3 sm:grid-cols-2">{children}</fieldset>
    <Button type="submit" className="min-h-11 xl:min-h-9" disabled={busy}>{label}</Button>
  </AutoForm>;
}
