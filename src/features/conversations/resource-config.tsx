import { commonText } from "../../shared/i18n/i18n";
import {
  form,
  list,
  cronDate,
  type AnyRow,
  type ResourceConfigContext,
} from "../../shared/resources/config";
import type { FormConfig, ListConfig, Option } from "../../shared/resources/types";
import { listResource } from "../../shared/api/resource";
import { NativeSessionPicker } from "./NativeSessionPicker";
import { WorktreeField } from "./WorktreeField";
import { AgentRoster, KindChoice, PeoplePicker } from "./RosterFields";
export const conversationText = (key: string) =>
  commonText(`conversations:${key}`);
const key = (value: string) => `conversations:${value}`;
/** The server applies Agent visibility and use permissions for API and CLI models. */
export const conversationAgentOptions = (workspace: string, conditions: Record<string, string>) =>
  async (): Promise<Option[]> => {
    const items: Option[] = [];
    for (let page = 1; ; page += 1) {
      const result = await listResource<{ id: string; name: string; runtime?: string }>(
        workspace, "ai-agents", { ...conditions, page, page_size: 200 });
      items.push(...result.items.map(row => ({ value: row.id, label: row.name })));
      if (!result.items.length || page * result.page_size >= result.total) return items;
    }
  };
export function conversationLists(
  _: ResourceConfigContext,
): Record<string, ListConfig<AnyRow>> {
  return {
    conversations: list<AnyRow>({
      resource: "conversations",
      rowKey: (r) => r.id,
      filters: [
        { key: "q", label: "Title", labelKey: key("title"), type: "text" },
      ],
      columns: [
        {
          key: "title",
          label: "Title",
          labelKey: key("title"),
          sortable: true,
        },
        { key: "agent_name", label: "Agent" },
        {
          key: "state",
          label: "State",
          labelKey: "agents:state",
          render: (r) => conversationText(r.state),
        },
        {
          key: "updated_at",
          label: "Updated",
          labelKey: key("updated"),
          render: (r) => cronDate(r.updated_at),
        },
      ],
      actions: [
        {
          kind: "view",
          label: "View",
          labelKey: "common-domain:common.view",
          to: (r) => ({ id: r.id, mode: "view" }),
        },
        {
          kind: "edit",
          label: "Edit",
          labelKey: "common-domain:common.edit",
          permission: "conversations.update",
          to: (r) => ({ id: r.id, mode: "edit" }),
        },
      ],
      toolbar: { import: false, export: false },
      empty: "",
      emptyKey: key("empty"),
    }),
  };
}
export function conversationForms({
  workspace,
  permissions,
  navigate,
  onChanged,
}: ResourceConfigContext): Record<string, FormConfig<AnyRow>> {
  return {
    conversations: form<AnyRow>({
      resource: "conversations",
      heading: (r) => r.title,
      // A conversation is its history; starting another one is "new", not a clone.
      clone: false,
      blank: {
        title: "",
        kind: "private",
        member_ids: [],
        agent_ids: [],
        agent_modes: {},
        agent_id: "",
        state: "active",
      },
      sections: [
        {
          fields: [
            {
              key: "kind",
              label: "Conversation type",
              labelKey: key("kind"),
              type: "custom",
              required: true,
              width: "full",
              span: 2,
              when: (r) => !r.id,
              // Two types: one choice, and switching clears what the other type picked.
              render: ({ draft, readOnly, onPatch }) => (
                <KindChoice value={String(draft.kind ?? "private")} disabled={readOnly}
                  onChange={(kind) => onPatch({ kind, agent_id: "", member_ids: [], agent_ids: [], agent_modes: {}, native_session_id: "" })} />
              ),
            },
            {
              key: "title",
              label: "Title",
              labelKey: key("title"),
              type: "text",
            },
            {
              key: "approval_mode",
              label: "Approval mode",
              labelKey: key("approvalMode"),
              type: "select",
              width: "full",
              span: 2,
              emptyLabelKey: key("approvalPlatformDefault"),
              helpKey: key("approvalCreateHelp"),
              when: (r) => !r.id && !!permissions?.has("conversations.update"),
              options: [
                { value: "request", label: "Ask every time", labelKey: key("approvalRequest") },
                { value: "assisted", label: "Assisted", labelKey: key("approvalAssisted") },
                { value: "yolo", label: "Automatic", labelKey: key("approvalYolo") },
              ],
            },
            {
              key: "agent_id",
              label: "Agent",
              labelKey: key("agent"),
              type: "select",
              required: true,
              immutable: true,
              when: (r) => r.kind !== "group",
              options: conversationAgentOptions(workspace, { for_use: "true" }),
              display: (r) => r.agent_name,
              resetOnChange: ["native_session_id"],
            },
            {
              key: "native_session_id",
              label: "Import a CLI session",
              labelKey: key("importSession"),
              type: "custom",
              width: "full",
              span: 2,
              // Only a new private conversation continues a host's CLI session.
              when: (r) => !r.id && r.kind !== "group" && !!r.agent_id,
              render: ({ workspace, draft, onPatch }) => (
                <NativeSessionPicker
                  workspace={workspace}
                  agentId={String(draft.agent_id)}
                  value={String(draft.native_session_id ?? "")}
                  onChange={(native_session_id) => onPatch({ native_session_id })}
                />
              ),
            },
            {
              key: "agent_ids",
              label: "Agents",
              labelKey: "agents:title",
              type: "custom",
              required: true,
              width: "full",
              span: 2,
              helpKey: key("approvalAgentHelp"),
              when: (r) => !r.id && r.kind === "group",
              render: ({ workspace, draft, onPatch }) => (
                <AgentRoster workspace={workspace}
                  value={(draft.agent_ids as string[] | undefined) ?? []}
                  modes={(draft.agent_modes as Record<string, string> | undefined) ?? {}}
                  canSetModes={!!permissions?.has("conversations.update")}
                  onChange={onPatch} />
              ),
            },
            {
              key: "member_ids",
              label: "People",
              labelKey: key("people"),
              type: "custom",
              width: "full",
              span: 2,
              when: (r) => !r.id && r.kind === "group",
              render: ({ workspace, draft, onPatch }) => (
                <PeoplePicker workspace={workspace} value={(draft.member_ids as string[] | undefined) ?? []}
                  onChange={(member_ids) => onPatch({ member_ids })} />
              ),
            },
            {
              key: "worktree",
              label: "Isolated worktree",
              labelKey: key("conversationExecution.tree"),
              type: "custom",
              width: "full",
              span: 2,
              when: r => !r.id && ["conversations.create","ai-agents.read","ai-agents.use","hosts.update","hosts.files"]
                .every(permission => permissions?.has(permission)),
              render: ({ draft, readOnly, onValidityChange }) => (
                <WorktreeField key={workspace} workspace={workspace} draft={draft} readOnly={readOnly}
                  onValidityChange={onValidityChange} onCreated={id => {
                    onChanged?.();
                    navigate({ workspace, group: "conversations", item: "conversations", mode: "view", id }, {});
                  }} />
              ),
            },
            {
              key: "state",
              label: "State",
              labelKey: "agents:state",
              type: "select",
              when: (r) => !!r.id,
              disabled: (r) => r.state === "interrupted",
              options: [
                { value: "active", label: "Active", labelKey: key("active") },
                {
                  value: "interrupted",
                  label: "Interrupted",
                  labelKey: key("interrupted"),
                  disabled: true,
                },
                {
                  value: "archived",
                  label: "Archived",
                  labelKey: key("archived"),
                },
              ],
            },
          ],
        },
      ],
    }),
  };
}
