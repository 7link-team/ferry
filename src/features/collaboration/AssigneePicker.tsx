import { ct, type Assignee } from "./types";

export const assigneeValue = (kind: string, id: string) => (kind && id && id !== "0" ? `${kind}:${id}` : "");
export const parseAssignee = (value: string): { assignee_kind: "" | "user" | "agent"; assignee_id: string } => {
  const [kind, id] = value.split(":");
  return kind === "user" || kind === "agent" ? { assignee_kind: kind, assignee_id: id ?? "0" } : { assignee_kind: "", assignee_id: "0" };
};

/** Members and Agents in one list; goals are owned by members only. */
export function AssigneePicker({ id, value, options, membersOnly = false, includeAll = false, disabled, onChange, label }: {
  id: string;
  value: string;
  options: Assignee[];
  membersOnly?: boolean;
  /** Filter mode: an empty value means "anyone". */
  includeAll?: boolean;
  disabled?: boolean;
  label: string;
  onChange: (value: string) => void;
}) {
  const people = options.filter(o => o.kind === "user");
  const agents = membersOnly ? [] : options.filter(o => o.kind === "agent");
  return <select id={id} aria-label={label} className="min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm" value={value} disabled={disabled} onChange={event => onChange(event.target.value)}>
    <option value="">{includeAll ? ct("filter.all") : ct("unassigned")}</option>
    {!!people.length && <optgroup label={ct("owner")}>{people.map(o => <option key={`user:${o.id}`} value={`user:${o.id}`}>{o.name}</option>)}</optgroup>}
    {!!agents.length && <optgroup label="Agent">{agents.map(o => <option key={`agent:${o.id}`} value={`agent:${o.id}`}>{o.name}</option>)}</optgroup>}
  </select>;
}
