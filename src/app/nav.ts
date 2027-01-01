import { commonText, workflowText } from "../shared/i18n/i18n";
/**
 * The whole menu tree as data. Moving an item between groups is an edit here
 * (plus the legacy group alias in the router). Routes are derived:
 * /workspaces/{workspaceId}/{resource}.
 */
/** Former top-level groups whose items now live in another group. */
export const movedGroups: Record<string, string> = { host: "ops" };
export interface NavItem {
  key: string;
  label: string;
  /** Detail/history routes available through resource actions, not extra menu entries. */
  hidden?: boolean;
  /** Related page shown inside this parent menu entry. */
  parent?: string;
  /** Optional translated sidebar section; empty sections are not rendered. */
  section?: string;
  description?: string;
  /** Resource page this item opens. Several items may share one resource. */
  resource: string;
  /** Preset query applied on entry, e.g. the scope of a shared resource. */
  params?: Record<string, string>;
  /** Permission required to see the item at all. */
  permission?: string;
  /** Additional permissions required together with permission. */
  requires?: string[];
}
export interface NavGroup {
  key: string;
  label: string;
  items: NavItem[];
}

export const nav: NavGroup[] = [
  {
    key: "dashboard",
    get label() { return commonText("nav.dashboard"); },
    items: [
      { key: "overview", get label() { return commonText("nav.dashboard"); }, resource: "dashboard", permission: "dashboard.read" },
    ],
  },
  {
    key: "conversations",
    get label() { return commonText("conversations:nav"); },
    items: [{key:"conversations",get label(){return commonText("conversations:nav");},resource:"conversations",permission:"conversations.read"}],
  },
  {
    key: "collaboration",
    get label() { return commonText("collaboration:nav"); },
    // Views of everything at a glance, then one managed list per type.
    items: [...(["overview", "board", "calendar", "reports", "roadmap", "milestones", "iterations", "requirements", "tasks", "defects", "knowledge", "files", "testing", "automation", "customize"] as const).map(view => ({
      key: view,
      get label() { return commonText(["overview", "board", "calendar", "reports"].includes(view) ? `collaboration:view.${view}` : `collaboration:nav.${view}`); },
      resource: "work-items",
      params: { view },
      permission: "collaboration.read",
      // Milestones and iterations are list tabs of the roadmap.
      ...(view === "milestones" || view === "iterations" ? { hidden: true, parent: "roadmap" } : {}),
      section: ["overview", "board", "calendar", "reports"].includes(view) ? "collaboration:section.views" : ["roadmap", "milestones", "iterations"].includes(view) ? "collaboration:section.planning" : view === "knowledge" || view === "files" ? "collaboration:section.knowledge" : view === "customize" ? "collaboration:section.settings" : "collaboration:section.items",
    })), {
      key: "okr-objectives",
      get label() { return commonText("collaboration:okr.title"); },
      resource: "okr-objectives",
      permission: "okr.read",
      section: "collaboration:section.planning",
    }],
  },
  {
    key: "deploy",
    get label() { return commonText("nav.applications"); },
    items: [
      { key: "apps", get label() { return commonText("nav.deployments"); }, resource: "deployments", permission: "deployments.read" },
      { key: "revisions", get label() { return commonText("nav.deploymentHistory"); }, resource: "deployment-revisions", hidden: true, parent: "apps", permission: "deployments.read" },
      { key: "config-templates", get label() { return commonText("nav.configTemplates"); }, resource: "config-templates", hidden: true, parent: "apps", get description() { return commonText("nav.configTemplatesHelp"); }, permission: "config-templates.read" },
      { key: "app-templates", get label() { return commonText("nav.appTemplates"); }, resource: "app-templates", permission: "app-templates.read" },
      { key: "marketplace", get label() { return commonText("nav.marketplace"); }, resource: "marketplace", permission: "marketplace.read" },
      { key: "marketplace-sources", get label() { return commonText("nav.marketplaceSources"); }, resource: "marketplace-sources", permission: "marketplace-sources.read" },
      { key: "credentials", get label() { return commonText("nav.credentials"); }, resource: "credentials", params: { scope: "deploy" }, permission: "credentials.read" },
      { key: "variables", get label() { return commonText("nav.variables"); }, resource: "variables", params: { scope: "deploy" }, permission: "variables.read" },
      { key: "health-checks", get label() { return commonText("monitoring:checks"); }, resource: "health-checks", permission: "alerts.read" },
      { key: "health-observations", get label() { return commonText("monitoring:history"); }, resource: "health-observations", hidden: true, parent: "health-checks", permission: "alerts.read" },
      { key: "alerts", get label() { return commonText("monitoring:policies"); }, resource: "alert-rules", permission: "alerts.read" },
      { key: "alert-events", get label() { return commonText("common-domain:nav.alertEvents"); }, resource: "alert-events", permission: "alerts.read" },
      { key: "cron-jobs", get label() { return commonText("nav.cronJobs"); }, resource: "cron-jobs", params: { scope: "deploy" }, permission: "cron-jobs.read" },
      { key: "cron-runs", get label() { return commonText("nav.cronRuns"); }, resource: "cron-runs", params: {scope:"deploy"}, permission:"cron-jobs.read", hidden:true },
    ],
  },
  {
    key: "workflow",
    get label() { return workflowText("workflows"); },
    items: [
      { key: "workflows", get label() { return workflowText("kind.nodes"); }, resource: "workflows", permission: "workflows.read" },
      { key: "pipelines", get label() { return workflowText("kind.actions"); }, resource: "pipelines", permission: "pipelines.read" },
      { key: "credentials", get label() { return commonText("nav.credentials"); }, resource: "credentials", permission: "credentials.read" },
      { key: "integration-credentials", get label() { return workflowText("integration.credentials"); }, resource: "credentials", params: { scope: "integration", kind: "token" }, hidden: true, parent: "credentials", permission: "credentials.read" },
      { key: "workflow-groups", get label() { return commonText("table.groups"); }, resource: "workflow-groups", permission: "workflow-groups.read", hidden: true, parent: "workflows" },
      {key:"pipeline-groups",get label() { return commonText("table.groups"); },resource:"pipeline-groups",permission:"pipeline-groups.read",hidden:true,parent:"pipelines"},
      {key:"pipeline-environments",get label() { return commonText("nav.environments"); },resource:"pipeline-environments",permission:"pipeline-environments.read",hidden:true,parent:"pipelines"},
      {key:"environment-variables",get label() { return commonText("nav.environmentVariables"); },resource:"variables",permission:"variables.read",params:{scope:"environment"},hidden:true,parent:"pipelines"},
      { key: "artifacts", get label() { return commonText("nav.artifacts"); }, resource: "pipeline-artifacts", permission: "pipelines.read" },
      { key: "runs", get label() { return commonText("nav.runHistory"); }, resource: "pipeline-runs", permission: "pipelines.read" },
      { key: "pipeline-templates", get label() { return workflowText("templates"); }, resource: "pipeline-templates", params:{workflow_kind:"actions"}, hidden:true,parent:"pipelines",permission: "pipeline-templates.read" },
      { key: "workflow-templates", get label() { return workflowText("templates"); }, resource: "pipeline-templates", params:{workflow_kind:"nodes"}, hidden:true,parent:"workflows",permission: "pipeline-templates.read" },
      { key: "variables", get label() { return commonText("nav.variables"); }, resource: "variables", params: { scope: "build" }, permission: "variables.read" },
      { key: "cron-jobs", get label() { return commonText("nav.cronJobs"); }, resource: "cron-jobs", params: { scope: "build" }, permission: "cron-jobs.read" },
      { key: "cron-runs", get label() { return commonText("nav.cronRuns"); }, resource: "cron-runs", params: {scope:"build"}, permission:"cron-jobs.read", hidden:true },
    ],
  },
  {
    key: "repository",
    get label() { return commonText("nav.repository"); },
    items: [
      { key: "repositories", get label() { return commonText("nav.repositories"); }, resource: "code-connections", permission: "repositories.read" },
      { key: "repository-events", get label() { return commonText("nav.repositoryEvents"); }, resource: "repository-events", permission: "repositories.read" },
      { key: "code-insights", get label() { return commonText("nav.insights"); }, resource: "code-insights", permission: "code-insights.read" },
      { key: "credentials", get label() { return commonText("nav.credentials"); }, resource: "credentials", params: { scope: "build" }, permission: "credentials.read" },
    ],
  },
  {
    key: "ops",
    get label() { return commonText("nav.maintenance"); },
    items: [
      { key: "workspace-settings", get label() { return commonText("resource-domain:workspace.settings"); }, resource: "workspace-settings", permission: "settings.update" },
      { key: "okr-teams", get label() { return commonText("collaboration:okr.teams"); }, resource: "okr-teams", permission: "okr.manage", section: "nav.sections.access" },
      { key: "notification-channels", get label() { return commonText("notifications:emailChannels"); }, resource: "notification-channels", permission: "notifications.read", params: {scope:"email"}, section:"nav.sections.notifications" },
      { key: "notification-sms", get label() { return commonText("notifications:smsChannels"); }, resource: "notification-channels", permission: "notifications.read", params: {scope:"sms"}, section:"nav.sections.notifications" },
      { key: "notification-platforms", get label() { return commonText("notifications:platformChannels"); }, resource: "notification-channels", permission: "notifications.read", params: {scope:"platforms"}, section:"nav.sections.notifications" },
      { key: "notification-templates", get label() { return commonText("notifications:notification-templates"); }, resource: "notification-templates", permission: "notifications.read", hidden: true, parent: "notification-channels", section:"nav.sections.notifications" },
      { key: "notification-deliveries", get label() { return commonText("notifications:notification-deliveries"); }, resource: "notification-deliveries", permission: "notifications.read", hidden: true, parent: "notification-channels", section:"nav.sections.notifications" },
      { key: "notification-inbox", get label() { return commonText("notifications:notification.inbox"); }, resource: "notification-inbox", section:"nav.sections.notifications" },
      { key: "notification-push-deliveries", get label() { return commonText("notifications:notification.delivery"); }, resource: "notification-push-deliveries", permission: "notifications.read", section:"nav.sections.notifications" },
      { key: "ai-agents", get label() { return commonText("agents:title"); }, resource: "ai-agents", permission: "ai-agents.read", section: "nav.sections.access" },
      { key: "members", get label() { return commonText("nav.members"); }, resource: "members", permission: "members.read", section: "nav.sections.access" },
      { key: "roles", get label() { return commonText("nav.roles"); }, resource: "roles", permission: "roles.read", section: "nav.sections.access" },
      { key: "ai-models", get label() { return commonText("models:title"); }, resource: "ai-models", permission: "ai-models.read", section: "nav.sections.models" },
      // Hosts are set up once and used by Agents, pipelines and deployments alike.
      { key: "hosts", get label() { return commonText("nav.nodes"); }, resource: "hosts", permission: "hosts.read", section: "nav.sections.hosts" },
      { key: "holes", get label() { return commonText("holes:title"); }, resource: "holes", permission: "holes.read", hidden: true, parent: "hosts", section: "nav.sections.hosts" },
      { key: "host-groups", get label() { return commonText("nav.hostGroups"); }, resource: "host-groups", permission: "host-groups.read", hidden: true, parent: "hosts", section: "nav.sections.hosts" },
      { key: "credentials", get label() { return commonText("nav.credentials"); }, resource: "credentials", params: { scope: "host" }, permission: "credentials.read", section: "nav.sections.hosts" },
      { key: "tags", get label() { return commonText("nav.tags"); }, resource: "tags", permission: "tags.read", section: "nav.sections.hosts" },
      { key: "cron-jobs", get label() { return commonText("nav.cronJobs"); }, resource: "cron-jobs", params: { scope: "host" }, permission: "cron-jobs.read", section: "nav.sections.hosts" },
      { key: "cron-runs", get label() { return commonText("nav.cronRuns"); }, resource: "cron-runs", params: {scope:"host"}, permission:"cron-jobs.read", hidden:true, section: "nav.sections.hosts" },
      { key: "variables", get label() { return commonText("nav.variables"); }, resource: "variables", params: { scope: "global" }, permission: "variables.read", section: "nav.sections.configuration" },
      { key: "settings", get label() { return commonText("nav.settings"); }, resource: "settings", permission: "settings.read", section: "nav.sections.configuration" },
      { key: "dictionaries", get label() { return commonText("nav.dictionaries"); }, resource: "dictionaries", permission: "dictionaries.read", section: "nav.sections.configuration" },
      { key: "activity", get label() { return commonText("nav.activity"); }, resource: "activity", permission: "activity.read", section: "nav.sections.configuration" },
    ],
  },
];

export const findGroup = (key: string) => nav.find((g) => g.key === (movedGroups[key] ?? key));
export const findItem = (group: string, key: string) =>
  findGroup(group)?.items.find((i) => i.key === key);
