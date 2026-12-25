import { CopyPlus, Pencil } from "lucide-react";
import { useCallback, useMemo, useState } from "react";
import { CodeInsightStatus } from "../../features/code-insights/CodeInsightStatus";
import { useTranslation } from "react-i18next";
import {
  codeInsightForm,
  codeInsightList,
} from "../../features/code-insights/config";
import { withStandardActions } from "../../shared/resources/standard-actions";
import { Button } from "../../shared/ui/button";
import { commonText, insightText } from "../../shared/i18n/i18n";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "../../shared/ui/tabs";
import { RemoteResourceHeading } from "../../shared/ui/resource-heading";
import { ResourceForm } from "../resources/ResourceForm";
import { ResourceTable } from "../resources/ResourceTable";
import { href, useQueryValue, useRoute } from "../router";
import { analysisViews, RepositoryAnalysis } from "./RepositoryAnalysis";
export * from "../../features/code-insights/config";

export function CodeInsightDetail({
  workspace,
  insightId,
  permissions,
}: {
  workspace: string;
  insightId: string;
  permissions: Set<string>;
}) {
  useTranslation("insight-domain");
  const route = useRoute();
  const [tab, setTab] = useQueryValue("tab", "dashboard");
  const [report, setReport] = useQueryValue("analysis_report", "overview");
  const activeTab = tab === "settings" || tab === "authors" ? tab
    : report === "overview" || report === "contributors" ? report : "analyzer";
  const changeTab = (next: string) => {
    if (next === "settings" || next === "authors") {
      setTab(next);
      return;
    }
    setReport(next);
    setTab("dashboard");
  };
  const form = useMemo(() => codeInsightForm(workspace), [workspace]);
  const [published, setPublished] = useState(0);
  const onPublished = useCallback(() => setPublished(value => value + 1), []);
  const aliases = useMemo(
    () => ({
      ...form,
      description: "",
      sections: [
        {
          title: "作者昵称映射",
          titleKey: "insight-domain:作者昵称映射",
          fields: [
            {
              key: "aliases",
              label: "作者昵称映射",
              labelKey: "insight-domain:作者昵称映射",
              type: "author-aliases" as const,
              span: 2 as const,
            },
          ],
        },
      ],
      readOnly: () => !permissions.has("code-insights.update"),
      viewActions: [],
    }),
    [form, permissions],
  );
  const editHref = href({ ...route, mode: "edit" }, { tab: tab === "authors" ? tab : "settings", return_to: location.pathname + location.search });
  if (route.mode === "edit") return <div className="crud-config-page flex min-h-0 min-w-0 flex-1 flex-col"><ResourceForm config={tab === "authors" ? aliases : form} workspace={workspace} permissions={permissions} /></div>;
  return (
    <Tabs
      value={activeTab}
      onValueChange={changeTab}
      className="crud-config-page flex min-h-0 min-w-0 flex-1 flex-col gap-4"
    >
      <RemoteResourceHeading endpoint={`/workspaces/${encodeURIComponent(workspace)}/code-insights/${encodeURIComponent(insightId)}`} fallback={insightId} />
      <div className="flex flex-wrap justify-end gap-2">
        {permissions.has("code-insights.create") && <Button asChild variant="outline"><a href={href({ ...route, mode: "new" }, { copy: insightId })}><CopyPlus />{commonText("common.clone")}</a></Button>}
        {permissions.has("code-insights.update") && <Button asChild variant="outline"><a href={editHref}><Pencil />{commonText("common.edit")}</a></Button>}
      </div>
      <div className="tab-row min-w-0 overflow-x-auto overflow-y-hidden border-b pb-2">
        <TabsList aria-label={insightText("代码洞察详情")}>
          {analysisViews.map(([key, label]) => <TabsTrigger key={key} value={key}>{insightText(label)}</TabsTrigger>)}
          <TabsTrigger value="settings">
            {insightText("配置与同步")}
          </TabsTrigger>
          <TabsTrigger value="authors">
            {insightText("作者昵称映射")}
          </TabsTrigger>
        </TabsList>
      </div>
      {activeTab !== "settings" && activeTab !== "authors" && <TabsContent
        value={activeTab}
        className="flex min-h-0 flex-1 flex-col gap-4 overflow-auto"
      >
        <RepositoryAnalysis
          refreshVersion={published}
          workspace={workspace}
          connectionId={insightId}
          scope="insight"
          permissions={permissions}
        />
      </TabsContent>}
      {/* One mounted instance keeps polling, so the dashboard refreshes when a sync publishes; it is shown only with the configuration. */}
      <div hidden={tab !== "settings"} className="shrink-0">
        <CodeInsightStatus workspace={workspace} insightId={insightId} permissions={permissions} onPublished={onPublished} />
      </div>
      <TabsContent value="settings" className="min-h-0 flex-1 overflow-auto">
        <ResourceForm
          showHeading={false}
          showViewNavigation={false}
          config={form}
          workspace={workspace}
          permissions={permissions}
        />
      </TabsContent>
      <TabsContent value="authors" className="min-h-0 flex-1 overflow-auto">
        <ResourceForm
          showHeading={false}
          showViewNavigation={false}
          config={aliases}
          workspace={workspace}
          permissions={permissions}
        />
      </TabsContent>
    </Tabs>
  );
}

export function ConnectionInsights({
  workspace,
  connectionId,
  permissions,
}: {
  workspace: string;
  connectionId: string;
  permissions: Set<string>;
}) {
  useTranslation("insight-domain");
  const list = useMemo(
    () => withStandardActions(codeInsightList(workspace, connectionId), codeInsightForm(workspace)),
    [workspace, connectionId],
  );
  return (
    <section
      aria-label={insightText("相关代码洞察")}
      className="flex min-h-0 flex-1 flex-col gap-3"
    >
      <p className="text-sm text-muted-foreground">
        {insightText(
          "在代码洞察中选择本连接的仓库，独立配置作者映射并查看分析看板。",
        )}
      </p>
      {permissions.has("code-insights.read") ? (
        <>
          <a
            className="text-sm text-primary underline underline-offset-4"
            href={href(
              { group: "repository", item: "code-insights", mode: "list", id: "" },
              {},
            )}
          >
            {insightText("管理代码洞察")}
          </a>
          <ResourceTable
            config={list}
            workspace={workspace}
            permissions={permissions}
          />
        </>
      ) : (
        <p className="text-sm text-muted-foreground">
          {insightText("查看相关洞察需要代码洞察读取权限。")}
        </p>
      )}
    </section>
  );
}
