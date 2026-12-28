import { CopyPlus, Pencil } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { CodeInsightStatus } from "../../features/code-insights/CodeInsightStatus";
import { useTranslation } from "react-i18next";
import {
  codeInsightForm,
  codeInsightList,
} from "../../features/code-insights/config";
import { withStandardActions } from "../../shared/resources/standard-actions";
import { commonText, insightText } from "../../shared/i18n/i18n";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "../../shared/ui/tabs";
import { RemoteResourceHeading, ResourceHeadingLink } from "../../shared/ui/resource-heading";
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
  const showReport = activeTab !== "settings" && activeTab !== "authors";
  const tabScroll = useRef<HTMLDivElement>(null);
  const [refreshContainer, setRefreshContainer] = useState<HTMLDivElement | null>(null);
  useEffect(() => {
    const viewport = tabScroll.current;
    const selected = viewport?.querySelector('[role="tab"][aria-selected="true"]');
    if (!viewport || !selected) return;
    const reveal = () => {
      const bounds = viewport.getBoundingClientRect();
      const item = selected.getBoundingClientRect();
      if (item.left < bounds.left) viewport.scrollLeft += item.left - bounds.left;
      else if (item.right > bounds.right) viewport.scrollLeft += item.right - bounds.right;
    };
    reveal();
    const observer = new ResizeObserver(reveal);
    observer.observe(viewport);
    observer.observe(selected);
    return () => observer.disconnect();
  }, [activeTab, route.mode]);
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
  const canClone = permissions.has("code-insights.create");
  const canEdit = permissions.has("code-insights.update");
  const cloneLabel = commonText("common.clone");
  const editLabel = commonText("common.edit");
  return (
    <Tabs
      value={activeTab}
      onValueChange={changeTab}
      className="crud-config-page flex min-h-0 min-w-0 flex-1 flex-col gap-4"
    >
      <RemoteResourceHeading
        endpoint={`/workspaces/${encodeURIComponent(workspace)}/code-insights/${encodeURIComponent(insightId)}`}
        fallback={insightId}
        actions={(canClone || canEdit) && <>
          {canClone && <ResourceHeadingLink href={href({ ...route, mode: "new" }, { copy: insightId })}
            label={cloneLabel} icon={<CopyPlus aria-hidden="true" />} />}
          {canEdit && <ResourceHeadingLink href={editHref} label={editLabel} icon={<Pencil aria-hidden="true" />} />}
        </>}
      />
      <div role="group" aria-label={insightText("报告维度")} className="flex min-w-0 shrink-0 items-start justify-between gap-2 border-b pb-2">
        <div ref={tabScroll} className="min-w-0 overflow-x-auto overflow-y-hidden">
          <TabsList className="max-[75rem]:h-[3.125rem] max-[75rem]:[&>button]:min-h-11 pointer-coarse:h-[3.125rem] pointer-coarse:[&>button]:min-h-11" aria-label={insightText("代码洞察详情")}>
            {analysisViews.map(([key, label]) => <TabsTrigger key={key} value={key}>{insightText(label)}</TabsTrigger>)}
            <TabsTrigger value="settings">{insightText("配置与同步")}</TabsTrigger>
            <TabsTrigger value="authors">{insightText("作者昵称映射")}</TabsTrigger>
          </TabsList>
        </div>
        {showReport && <div ref={setRefreshContainer} className="flex h-9 shrink-0 items-center max-[75rem]:h-[3.125rem] pointer-coarse:h-[3.125rem]" />}
      </div>
      {showReport && <TabsContent
        value={activeTab}
        className="flex min-h-0 flex-1 flex-col gap-4 overflow-auto"
      >
        <RepositoryAnalysis
          refreshContainer={refreshContainer}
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
