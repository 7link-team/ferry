import { ct, type Assignee } from "./types";
export { parseAssignee } from "./types";

export const assigneeValue = (kind: string, id: string) => (kind && id && id !== "0" ? `${kind}:${id}` : "");
/** Members and Agents in one list; goals are owned by members only. */
export function AssigneePicker({ id, value, options, membersOnly = false, includeAll = false, disabled, onChange, label, placeholder }: {
  id: string;
  value: string;
  options: Assignee[];
  membersOnly?: boolean;
  /** Filter mode: an empty value means "anyone". */
  includeAll?: boolean;
  disabled?: boolean;
  label: string;
  /** The empty choice's text, when it is not "unassigned" or "all". */
  placeholder?: string | undefined;
  onChange: (value: string) => void;
}) {
  const people = options.filter(o => o.kind === "user");
  const agents = membersOnly ? [] : options.filter(o => o.kind === "agent");
  return <select id={id} aria-label={label} className="min-h-11 w-full min-w-0 rounded-md border bg-background px-2 text-base sm:min-h-9 sm:text-sm" value={value} disabled={disabled} onChange={event => onChange(event.target.value)}>
    <option value="">{placeholder ?? (includeAll ? ct("filter.all") : ct("unassigned"))}</option>
    {!!people.length && <optgroup label={ct("assigneeGroup.people")}>{people.map(o => <option key={`user:${o.id}`} value={`user:${o.id}`}>{o.name}</option>)}</optgroup>}
    {!!agents.length && <optgroup label={ct("assigneeGroup.agents")}>{agents.map(o => <option key={`agent:${o.id}`} value={`agent:${o.id}`}>{o.name}</option>)}</optgroup>}
  </select>;
}
