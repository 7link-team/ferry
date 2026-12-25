import { deleteResource } from "../../shared/api/resource";
import { commonText } from "../../shared/i18n/i18n";
import type { ResourceConfigContext } from "../../shared/resources/config";
import { type AnyRow, form, list, cronDate } from "../../shared/resources/config";
import type { FormConfig, ListConfig } from "../../shared/resources/types";
import {
  repositoryEventForm,
  repositoryEventList,
} from "../repositories/event-config";

export interface CodeConnection {
  id: string;
  name: string;
  provider: string;
  credential_id: string;
  account: string;
  state: string;
  authorization: string;
  description: string;
  base_url: string;
  api_url: string;
  organization: string;
  url?: string;
  version: number;
  recent_commit_event?: { repository: string; reference: string; summary: string; created_at: number } | null;
}

export function repositoriesLists({
  workspace,
}: ResourceConfigContext): Record<string, ListConfig<AnyRow>> {
  return {
    "repository-events": repositoryEventList(workspace),
    "code-connections": list<CodeConnection>({
      resource: "code-connections",
      permissionResource: "repositories",
      rowKey: (row) => row.id,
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
          label: "连接名称",
          labelKey: "resource-domain:repository.connectionName",
        },
        {
          key: "provider",
          label: "平台",
          labelKey: "resource-domain:repository.provider",
        },
        {
          key: "account",
          label: "账号",
          labelKey: "resource-domain:credential.account",
        },
        {
          key: "state",
          label: "连接状态",
          labelKey: "resource-domain:repository.connectionState",
          render: (row) =>
            ({
              connected: commonText("resource-domain:runner.connected"),
              refreshing: commonText("state.refreshingAuthorization"),
              reauthorize: commonText("state.reauthorizationRequired"),
              expired: commonText("resource-domain:repository.authExpired"),
              refreshable: commonText(
                "resource-domain:repository.authRefreshable",
              ),
              failed: commonText("resource-domain:repository.connectionFailed"),
            })[row.state] ?? row.state,
        },
        {
          key: "recent_commit_event",
          label: "最近提交事件",
          labelKey: "resource-domain:repository.recentCommitEvent",
          render: row => row.recent_commit_event ? <div className="space-y-0.5"><div className="truncate" title={row.recent_commit_event.summary}>{row.recent_commit_event.summary || row.recent_commit_event.repository}</div><div className="text-xs text-muted-foreground">{row.recent_commit_event.reference} · {cronDate(row.recent_commit_event.created_at)}</div></div> : "—",
        },
        {
          key: "description",
          label: "备注",
          labelKey: "resource-domain:resource.notes",
        },
      ],
      actions: [
        {
          kind: "view",
          label: "查看",
          labelKey: "common-domain:common.view",
          permission: "repositories.read",
          to: (row) => ({ id: row.id, mode: "view" }),
        },
        {
          kind: "edit",
          label: "编辑",
          labelKey: "common-domain:common.edit",
          permission: "repositories.update",
          to: (row) => ({ id: row.id, mode: "edit" }),
        },
        {
          kind: "delete",
          label: "删除",
          labelKey: "common-domain:common.delete",
          permission: "repositories.delete",
          destructive: true,
          action: (row) =>
            deleteResource(workspace, "code-connections", row.id),
        },
      ],
      toolbar: {
        create: {
          label: "创建连接",
          labelKey: "resource-domain:repository.createConnection",
        },
      },
      empty: "尚无仓库连接。创建连接后，在流水线的拉取代码节点选择仓库和分支。",
      emptyKey: "resource-domain:repository.noConnections",
    }),
  };
}

export function repositoriesForms({}: ResourceConfigContext): Record<
  string,
  FormConfig<AnyRow>
> {
  return {
    "repository-events": repositoryEventForm(),
    "code-connections": form<CodeConnection>({
      resource: "code-connections",
      permissionResource: "repositories",
      heading: (row) => row.name,
      blank: {
        name: "",
        provider: "",
        credential_id: "0",
        base_url: "",
        api_url: "",
        organization: "",
        description: "",
      },
      sections: [
        {
          fields: [
            {
              key: "name",
              label: "连接名称",
              labelKey: "resource-domain:repository.connectionName",
              type: "text",
              required: true,
            },
            {
              key: "source",
              label: "连接平台",
              labelKey: "resource-domain:repository.connectProvider",
              type: "repository-source",
              span: 2,
            },
            {
              key: "description",
              label: "备注",
              labelKey: "resource-domain:resource.notes",
              type: "textarea",
              span: 2,
            },
          ],
        },
      ],
    }),
  };
}
