import { TimezoneField } from "../../shared/forms/TimezoneField";
import type { FormField } from "../../shared/resources/types";
import { detectedTimezone } from "../../shared/timezone";
import { api } from "../../shared/api/api";
import type { AvatarValue } from "../../shared/api/api";
import { AvatarEditor, IdentityAvatar } from "../../shared/ui/identity-avatar";
import { deleteResource } from "../../shared/api/resource";
import { commonText } from "../../shared/i18n/i18n";
import type { ResourceConfigContext } from "../../shared/resources/config";
import { type AnyRow, form, list } from "../../shared/resources/config";
import type { FormConfig, ListConfig } from "../../shared/resources/types";

export function workspaceTimezoneField(): FormField<AnyRow> {
  return { key: "timezone", label: "", labelKey: "resource-domain:workspace.timezone", type: "custom", render: ({ draft, readOnly, onPatch, onValidityChange }) => <TimezoneField label={commonText("resource-domain:workspace.timezone")} value={String(draft.timezone ?? "")} required={!readOnly} emptyLabel={commonText("resource-domain:workspace.unconfirmed")} help={<>{commonText("resource-domain:workspace.timezoneHelp")} {commonText("resource-domain:workspace.detected", { zone: detectedTimezone() || "—" })}</>} readOnly={readOnly} onChange={timezone => onPatch({ timezone })} onValidityChange={onValidityChange} /> };
}

export interface Role {
  id: string;
  name: string;
  builtin: boolean;
  permissions: string[];
  version: number;
}

export interface Member {
  id: string;
  user_id: string;
  avatar?: AvatarValue | null;
  name: string;
  email: string;
  role_id: string;
  role_name: string;
  owner: boolean;
  active: boolean;
  state: string;
  version: number;
}

export function workspacesLists({
  workspace,
  onChanged,
}: ResourceConfigContext): Record<string, ListConfig<AnyRow>> {
  return {
    members: list({
      resource: "members",
      minDataHeight: 160,
      rowKey: (r: Member) => r.id,
      filters: [
        {
          key: "q",
          label: "姓名或邮箱",
          labelKey: "resource-domain:platform.nameEmail",
          type: "text",
        },
      ],
      columns: [
        { key: "name", label: "姓名", labelKey: "common-domain:auth.name", render: (r: Member) => <span className="flex min-w-0 items-center gap-2"><IdentityAvatar id={r.user_id} name={r.name} kind="user" value={r.avatar} className="size-8 shrink-0" /><span className="min-w-0 break-words">{r.name}</span></span> },
        { key: "email", label: "邮箱", labelKey: "common-domain:auth.email" },
        { key: "gender", label: "性别", labelKey: "common-domain:account.gender", render: (r: Member) => <span className="whitespace-nowrap">{commonText(`identity:${r.avatar?.gender ?? "neutral"}`)}</span> },
        {
          key: "role_name",
          label: "角色",
          labelKey: "common-domain:dashboard.roles",
        },
        {
          key: "state",
          label: "状态",
          labelKey: "resource-domain:status.title",
          render: (r) =>
            r.owner
              ? commonText("resource-domain:member.owner")
              : !r.active
                ? commonText("resource-domain:member.disabled")
                : r.state === "active"
                  ? commonText("resource-domain:member.active")
                  : r.state,
        },
      ],
      actions: [
        {
          kind: "view",
          label: "查看",
          labelKey: "common-domain:common.view",
          to: (r) => ({ id: r.id, mode: "view" }),
        },
        {
          kind: "edit",
          label: "调整角色",
          labelKey: "resource-domain:member.changeRole",
          permission: "members.update",
          when: (r) => !r.owner,
          disabledReason: () => commonText("unavailable.owner"),
          to: (r) => ({ id: r.id, mode: "edit" }),
        },
        {
          kind: "delete",
          label: "移除",
          labelKey: "resource-domain:member.remove",
          permission: "members.delete",
          when: (r) => !r.owner,
          disabledReason: () => commonText("unavailable.owner"),
          destructive: true,
          action: async (r) => {
            await deleteResource(workspace, "members", r.id);
            onChanged?.();
          },
        },
      ],
      toolbar: {
        create: false,
        import: false,
        export: false,
      },
    }),
    roles: list({
      resource: "roles",
      rowKey: (r: Role) => r.id,
      filters: [
        {
          key: "q",
          label: "名称",
          labelKey: "common-domain:common.name",
          type: "text",
        },
      ],
      columns: [
        {
          key: "name",
          label: "名称",
          labelKey: "common-domain:common.name",
          sortable: true,
        },
        {
          key: "builtin",
          label: "类型",
          labelKey: "resource-domain:resource.type",
          render: (r) =>
            r.builtin
              ? commonText("resource-domain:role.builtin")
              : commonText("resource-domain:role.custom"),
        },
        {
          key: "permissions",
          label: "权限数",
          labelKey: "resource-domain:role.permissionCount",
          render: (r) => r.permissions.length,
        },
      ],
      actions: [
        {
          kind: "view",
          label: "查看",
          labelKey: "common-domain:common.view",
          to: (r) => ({ id: r.id, mode: "view" }),
        },
        {
          kind: "edit",
          label: "编辑",
          labelKey: "common-domain:common.edit",
          permission: "roles.update",
          when: (r) => !r.builtin,
          disabledReason: () => commonText("unavailable.builtin"),
          to: (r) => ({ id: r.id, mode: "edit" }),
        },
        {
          kind: "delete",
          label: "删除",
          labelKey: "common-domain:common.delete",
          permission: "roles.delete",
          when: (r) => !r.builtin,
          disabledReason: () => commonText("unavailable.builtin"),
          destructive: true,
          action: async (r) => {
            await deleteResource(workspace, "roles", r.id);
            onChanged?.();
          },
        },
      ],
      toolbar: { create: true, import: false, export: false },
    }),
  };
}

export function workspacesForms({
  workspace,
  permissions,
}: ResourceConfigContext): Record<string, FormConfig<AnyRow>> {
  return {
    "workspace-settings": form({ resource: "workspace-settings", permissionResource: "settings", blank: {}, heading: () => commonText("resource-domain:workspace.settings"), sections: [{ fields: [
      {key:"name",label:"Name",labelKey:"common-domain:common.name",type:"text",required:true},
      {key:"avatar",label:"Avatar",labelKey:"identity:avatar",type:"custom",span:2,
        render:({draft,readOnly,onPatch,onValidityChange})=><AvatarEditor id={workspace} name={String(draft.name??"")} kind="workspace" value={draft.avatar} readOnly={readOnly} onBusyChange={onValidityChange} onChange={avatar=>onPatch({avatar})}/>},
      workspaceTimezoneField()
    ] }] }),
    members: form({
      resource: "members",
      heading: (r: Member) => r.name,
      blank: {},
      readOnly: (r) => !!r.owner,
      sections: [
        {
          fields: [
            {
              key: "name",
              label: "姓名",
              labelKey: "common-domain:auth.name",
              type: "text",
              immutable: true,
            },
            {
              key: "email",
              label: "邮箱",
              labelKey: "common-domain:auth.email",
              type: "text",
              immutable: true,
            },
            {
              key: "role_name",
              label: "当前角色",
              labelKey: "resource-domain:member.currentRole",
              type: "text",
              immutable: true,
            },
            {
              key: "role_id",
              label: "角色",
              labelKey: "common-domain:dashboard.roles",
              type: "select",
              required: true,
              when: (r) => !r.owner,
              options: async () => {
                if (permissions && !permissions.has("members.update"))
                  return [];
                const result = await api<{ items: Role[] }>(
                  `/workspaces/${workspace}/members/role-options`,
                );
                return result.items.map((r) => ({
                  value: r.id,
                  label: r.name,
                }));
              },
            },
          ],
        },
      ],
    }),
    roles: form({
      resource: "roles",
      heading: (r: Role) => r.name,
      blank: { name: "", permissions: [] },
      readOnly: (r) => !!r.builtin,
      // A role can only be handed on by someone who holds everything it grants.
      clone: { when: (r) => r.permissions.every((p: string) => permissions?.has(p) ?? true), reason: () => commonText("unavailable.roleClone") },
      copy: (r) => ({
        name: commonText("resource-domain:resource.copyName", { name: r.name }),
        permissions: [...r.permissions],
      }),
      sections: [
        {
          fields: [
            {
              key: "name",
              label: "名称",
              labelKey: "common-domain:common.name",
              type: "text",
              required: true,
            },
            {
              key: "permissions",
              label: "权限",
              labelKey: "resource-domain:role.permissions",
              type: "multiselect",
              span: 2,
              help: "勾选操作会自动包含依赖权限；取消依赖权限会同时取消依赖它的操作。",
              helpKey: "resource-domain:role.permissionsHelp",
              options: async () => {
                const result = await api<{
                  items: {
                    key: string;
                    group: string;
                    action: string;
                    requires: string[];
                  }[];
                }>("/permissions");
                return result.items.map((p) => ({
                  value: p.key,
                  label: p.action,
                  group: p.group,
                  requires: p.requires,
                  disabled: permissions ? !permissions.has(p.key) : false,
                }));
              },
            },
          ],
        },
      ],
    }),
  };
}
