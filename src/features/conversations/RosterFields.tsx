import { Search } from "lucide-react";
import { useEffect, useMemo, useState, type ReactNode } from "react";
import { errorText, type AvatarValue } from "../../shared/api/api";
import { listResource } from "../../shared/api/resource";
import { IdentityAvatar } from "../../shared/ui/identity-avatar";
import { Input } from "../../shared/ui/input";
import { commonText } from "../../shared/i18n/i18n";

const t = (key: string) => commonText(`conversations:${key}`);
import { cn } from "cn";

/** The two conversation types as one choice, not a dropdown. */
export function KindChoice({ value, onChange, disabled }: { value: string; onChange: (kind: "private" | "group") => void; disabled?: boolean }) {
  return <div role="radiogroup" aria-label={t("kind")} className="grid min-w-0 grid-cols-2 gap-1 rounded-md border p-1">
    {(["private", "group"] as const).map(kind => <button key={kind} type="button" role="radio" aria-checked={value === kind} disabled={disabled}
      onClick={() => onChange(kind)}
      className={cn("min-h-11 rounded px-3 text-sm sm:min-h-9", value === kind ? "bg-primary font-medium text-primary-foreground" : "text-muted-foreground hover:bg-accent hover:text-accent-foreground")}>
      {t(kind === "private" ? "direct" : "group")}
    </button>)}
  </div>;
}

interface Row { id: string; name: string; avatar?: AvatarValue | null; runtime?: string; model?: string; role?: string; host_id?: string; state?: string }

/** Every page of a list, for pickers that show the whole roster. */
async function everything(workspace: string, resource: string, conditions: Record<string, string>) {
  const rows: Row[] = [];
  for (let page = 1; ; page += 1) {
    const result = await listResource<Row>(workspace, resource, { ...conditions, page, page_size: 200 });
    rows.push(...result.items);
    if (!result.items.length || page * result.page_size >= result.total) return rows;
  }
}

export function useRoster(workspace: string, resource: string, conditions: Record<string, string>) {
  const [rows, setRows] = useState<Row[] | null>(null);
  const [error, setError] = useState("");
  const key = JSON.stringify(conditions);
  useEffect(() => {
    let live = true;
    everything(workspace, resource, conditions).then(found => { if (live) { setRows(found); setError(""); } }, failure => { if (live) setError(errorText(failure)); });
    return () => { live = false; };
  }, [workspace, resource, key]); // eslint-disable-line react-hooks/exhaustive-deps
  return { rows, error };
}

/** A searchable list that scrolls inside the dialog; each row is checked in place. */
function RosterList({ label, required = false, help, empty, rows, error, selected, onToggle, aside, kind }: {
  label: string;
  required?: boolean;
  help?: string | undefined;
  /** Shown when there is nothing to pick at all. */
  empty: string;
  rows: Row[] | null;
  error: string;
  selected: string[];
  onToggle: (id: string) => void;
  /** Per-row settings shown on the right of a selected row. */
  aside?: ((row: Row) => ReactNode) | undefined;
  kind: "user" | "agent";
}) {
  const [query, setQuery] = useState("");
  const shown = useMemo(() => (rows ?? []).filter(row => !query.trim() || row.name.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase())), [rows, query]);
  return <div className="flex min-w-0 flex-col gap-2">
    <div className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-3">
      <span className="text-sm font-medium">{label}{required && <span className="ml-0.5 text-destructive">*</span>}</span>
      {!!selected.length && <span className="text-xs text-muted-foreground">{t("selectedCount").replace("{{count}}", String(selected.length))}</span>}
    </div>
    {help && <p className="text-xs text-muted-foreground">{help}</p>}
    <div className="relative">
      <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
      <Input type="search" aria-label={`${label} · ${t("search")}`} placeholder={t("search")} value={query} onChange={event => setQuery(event.target.value)} className="min-h-11 pl-8 sm:min-h-9" />
    </div>
    <ul role="list" aria-label={label} data-roster={kind} className="max-h-60 min-w-0 overflow-y-auto overscroll-contain rounded-md border">
      {error ? <li role="alert" className="p-3 text-sm text-destructive">{error}</li>
        : !rows ? <li className="p-3 text-sm text-muted-foreground">{t("loading")}</li>
        : !rows.length ? <li className="p-3 text-sm text-muted-foreground">{empty}</li>
        : !shown.length ? <li className="p-3 text-sm text-muted-foreground">{t("noMatches")}</li>
        : shown.map(row => {
          const checked = selected.includes(row.id);
          const detail = [row.runtime, row.model, row.role].filter(Boolean).join(" · ");
          return <li key={row.id} className={cn("flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2 border-b px-3 py-2 last:border-b-0", checked && "bg-accent/40")}>
            <label className="flex min-h-11 min-w-0 flex-1 basis-48 cursor-pointer items-center gap-3 sm:min-h-9">
              <input type="checkbox" className="size-4 shrink-0" checked={checked} onChange={() => onToggle(row.id)} />
              <IdentityAvatar id={row.id} name={row.name} kind={kind} value={row.avatar ?? null} className="size-8 shrink-0" />
              <span className="flex min-w-0 flex-col">
                <span className="truncate text-sm font-medium">{row.name}</span>
                {detail && <span className="truncate text-xs text-muted-foreground">{detail}</span>}
              </span>
            </label>
            {checked && aside?.(row)}
          </li>;
        })}
    </ul>
  </div>;
}

const toggle = (list: string[], id: string) => list.includes(id) ? list.filter(value => value !== id) : [...list, id];

/** People who join a group, chosen from a scrolling list. */
export function PeoplePicker({ workspace, value, onChange }: { workspace: string; value: string[]; onChange: (ids: string[]) => void }) {
  const { rows, error } = useRoster(workspace, "conversation-participants", {});
  return <RosterList label={t("people")} empty={t("noPeople")} kind="user" rows={rows} error={error} selected={value} onToggle={id => onChange(toggle(value, id))} />;
}

export const APPROVAL_MODES = ["request", "assisted", "yolo"] as const;
const modeLabel = { request: "approvalRequest", assisted: "approvalAssisted", yolo: "approvalYolo" } as const;

/**
 * A group's Agents: who each is on the left, and on the right its own
 * approval mode, which by default follows the conversation's.
 */
export function AgentRoster({ workspace, value, modes, canSetModes, onChange }: {
  workspace: string;
  value: string[];
  modes: Record<string, string>;
  canSetModes: boolean;
  onChange: (next: { agent_ids: string[]; agent_modes: Record<string, string> }) => void;
}) {
  const { rows, error } = useRoster(workspace, "ai-agents", { for_use: "true", visibility: "workspace" });
  const pick = (id: string) => {
    const agent_ids = toggle(value, id);
    // A removed Agent drops its own setting.
    const agent_modes = Object.fromEntries(Object.entries(modes).filter(([agent]) => agent_ids.includes(agent)));
    onChange({ agent_ids, agent_modes });
  };
  return <RosterList label={t("agentsLabel")} required help={canSetModes ? t("approvalAgentHelp") : undefined} empty={t("noAgents")} kind="agent" rows={rows} error={error} selected={value} onToggle={pick}
    aside={canSetModes ? row => <select aria-label={`${row.name} · ${t("approvalMode")}`} value={modes[row.id] ?? ""}
      className="min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-8 sm:w-40 sm:text-sm"
      onChange={event => {
        const agent_modes = { ...modes };
        if (event.target.value) agent_modes[row.id] = event.target.value; else delete agent_modes[row.id];
        onChange({ agent_ids: value, agent_modes });
      }}>
      <option value="">{t("approvalFollowRoom")}</option>
      {APPROVAL_MODES.map(mode => <option key={mode} value={mode}>{t(modeLabel[mode])}</option>)}
    </select> : undefined} />;
}
