import { useUpdateGuard } from "../shared/api/updateSafety";
import { WorkspaceTimezoneContext } from "../shared/timezone";
import { useInbox } from "../features/conversations/use-inbox";
import { InboxBadge, inboxTarget } from "../features/conversations/InboxBadge";
import { useWaiting } from "../features/collaboration/use-waiting";
import { ct as collaborationText } from "../features/collaboration/types";
import { IdentityAvatar } from "../shared/ui/identity-avatar";
import { installIntegrationCatalog, type IntegrationManifest } from "../features/workflows/integrations";
import { TypedValueList } from "./pages/TypedValueList";
import { ConversationsWorkspace, type ConversationsSession } from "./pages/ConversationsWorkspace";
import { forgetDrafts, markDraftLogout } from "../features/conversations/draft-storage";
import { forgetPlaces } from "../features/conversations/reading-place";
import { cn } from "cn";
import { AppHeader } from "./AppHeader";
import { ClientConnection } from "./ClientConnection";
import { MobileNavigation } from "./MobileNavigation";
import { ArrowLeft, ChevronDown, ChevronRight, LogOut, ShieldCheck } from "lucide-react";
import { LoadingSkeleton } from "../shared/ui/loading-skeleton";
import { lazy,Suspense,useCallback,useEffect,useMemo,useRef,useState } from "react";
import { toast } from "sonner";
import { useTranslation } from "react-i18next";
import { Dashboard } from "../features/dashboard/Dashboard";
import { CollaborationPage } from "../features/collaboration/CollaborationPage";
import { GoalsPage } from "../features/collaboration/goals/GoalsPage";
import { OkrTeamsSettings } from "../features/collaboration/goals/OkrTeamsSettings";
import { SECTION_KEYS, sectionOf } from "../features/collaboration/types";
import { Invitation } from "../features/workspaces/Invitation";
import { api,ApiError,errorText,type Identity } from "../shared/api/api";
import { SERVICE_RECOVERED } from "../shared/api/availability";
import { watchSessionActivity } from "../shared/api/session";
import { commonText,workflowText,useCommonTranslation } from "../shared/i18n/i18n";
import { LanguageSwitcher } from "../shared/i18n/LanguageSwitcher";
import { stripLocalePrefix } from "../shared/i18n/locale";
import { ThemeSwitcher } from "../shared/theme/ThemeSwitcher";
import { useAccountPreferences } from "../shared/theme/useAccountPreferences";
import { Button } from "../shared/ui/button";
import {
DropdownMenu,
DropdownMenuContent,
DropdownMenuItem,
DropdownMenuRadioGroup,
DropdownMenuRadioItem,
DropdownMenuSeparator,
DropdownMenuTrigger,
} from "../shared/ui/dropdown-menu";
import { Account,accountRoute } from "./Account";
import { Entry } from "./Entry";
import { findGroup,findItem,nav,type NavGroup,type NavItem } from "./nav";
import { CodeInsightDetail } from "./pages/CodeInsight";
import { DeploymentDetail } from "./pages/DeploymentDetail";
import { ApplicationCreate } from "./pages/ApplicationCreate";
import { HostDetail } from "./pages/HostDetailPage";
import { HostList } from "./pages/HostListPage";
import { HostWorkspace } from "./pages/HostWorkspace";
import { PipelineDetail,PipelineList } from "./pages/PipelinePages";
import { WorkflowList } from "./pages/WorkflowList";
import { PipelineRunDetail } from "./pages/PipelineRunDetail";
import { RepositoryConnectionDetail } from "./pages/RepositoryConnectionPage";
import { Platform,myRole } from "./Platform";
import { formConfigs,listConfigs } from "./resources";
import { ResourceForm } from "./resources/ResourceForm";
import { NotificationCenter } from "./pages/NotificationCenter";
import { ResourceTable } from "./resources/ResourceTable";
import { href,isLoginPath,isPublicEntryPath,navigate,navigateToLogin,replacePath,safeLoginRedirect,useRoute,useInternalNavigation } from "./router";
import { useDocumentTitle } from "./document-title";
import { isRootPath,lastPage,rememberPage } from "./last-page";

const ResultReview = lazy(() => import("../features/result-review/ResultReview").then(module => ({ default: module.ResultReview })));

export function App() {
  useInternalNavigation();
  useCommonTranslation();
  const route = useRoute();
  useDocumentTitle(route);
  const [identity, setIdentity] = useState<Identity>();
  const conversationSessions = useMemo(() => new Map<string, ConversationsSession>(), [identity?.user.id]);
  useEffect(() => {
    for (const workspace of conversationSessions.keys()) {
      if (!identity?.workspaces.some(value => value.id === workspace && value.permissions.includes("conversations.read"))) {
        if (identity) forgetDrafts(identity.user.id, workspace);
        conversationSessions.delete(workspace);
      }
    }
  }, [identity, conversationSessions]);
  // A conversation may still own a draft after its composer has unmounted.
  useUpdateGuard(() => {
    for (const session of conversationSessions.values()) {
      for (const snapshot of session.snapshots?.values() ?? []) {
        const data = snapshot?.data;
        if (data?.turns.some(turn => turn.owner_id === data.viewer_id && ["queued", "running", "stopping", "waiting"].includes(turn.state))) return true;
      }
      for (const draft of session.drafts.values()) {
        if (draft.prompt || draft.attachments.length || draft.reply_to || draft.mentions?.length || draft.targets?.length) return true;
      }
    }
    return false;
  });
  useAccountPreferences(identity?.user.id);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);
  const [setupRequired, setSetupRequired] = useState(false);
  const [deferredSetup, setDeferredSetup] = useState(false);
  useEffect(() => {
    if (!identity?.user.id || isLoginPath()) return;
    void api("/monitor/pageview", {method:"POST", body:JSON.stringify({path:location.pathname})}).catch(() => {});
  }, [identity?.user.id, route.workspace, route.group, route.item, route.mode, route.id]);
  useEffect(() => {
    if (!identity) return;
    const root = isRootPath();
    if (root ? !setupRequired || deferredSetup : isPublicEntryPath() && !(route.workspace === "_initialize" && setupRequired && !deferredSetup)) {
      const target = root ? undefined : safeLoginRedirect(new URLSearchParams(location.search).get("redirect"));
      replacePath(target ?? lastPage(identity) ?? href(identity.workspaces[0] ? landing(identity.workspaces[0].id) : {workspace:identity.user.is_superadmin?"_platform":"_workspaces",group:"platform",item:"workspaces",mode:"list"}, {}));
      return;
    }
    const current = identity.workspaces.find(workspace => workspace.id === route.workspace)
      ?? identity.workspaces.find(workspace => workspace.slug === route.workspace);
    if (!current && route.workspace !== "_platform") return;
    const query = Object.fromEntries(new URLSearchParams(location.search));
    if (route.item === "ai-models" && (query.scope === "ai" || /\/workflow\/credentials(?:\/|$)/.test(stripLocalePrefix(location.pathname)))) {
      delete query.scope;
      navigate({ ...route, workspace: current?.id ?? route.workspace }, query, { replace: true });
    } else if ((route.item === "host-groups" || route.item === "pipeline-groups") && (route.mode === "list" || route.mode === "view")) {
      if (route.id) query.group_id = route.id;
      navigate({ ...route, workspace: current?.id ?? route.workspace, item: route.item === "host-groups" ? "hosts" : "pipelines", mode: "list" }, query, { replace: true });
    } else if (!stripLocalePrefix(location.pathname).startsWith("/platform/") && !stripLocalePrefix(location.pathname).startsWith(`/workspaces/${current?.id}/`)) {
      navigate({ ...route, workspace: current?.id ?? route.workspace }, query, { replace: true });
    }
  }, [identity, route, setupRequired, deferredSetup]);
  const url = location.pathname + location.search;
  useEffect(() => { if (identity) rememberPage(identity); }, [identity, url]);

  const identityRequest = useRef(0);
  const identityNeedsRecovery = useRef(false);
  const reload = useCallback(() => {
    const request = ++identityRequest.current;
    Promise.all([api<Identity>("/me", { cache: "no-store" }), api<{ required: boolean }>("/setup", { cache: "no-store" })])
      .then(([value, setup]) => {
        if (request !== identityRequest.current) return;
        identityNeedsRecovery.current = false;
        setIdentity(value);
        setSetupRequired(setup.required);
        setError("");
      })
      .catch((cause: unknown) => {
        if (request !== identityRequest.current) return;
        identityNeedsRecovery.current = cause instanceof ApiError && cause.recovering;
        if (identityNeedsRecovery.current) return;
        const unauthorized = cause instanceof Error && "status" in cause && cause.status === 401;
        if (unauthorized) {
          forgetDrafts();
          setIdentity(undefined);
        }
        else toast.error(errorText(cause));
        // 401 is the normal unauthenticated state, not an error to show.
        setError(cause instanceof Error && "status" in cause && cause.status === 401 ? "" : errorText(cause));
      })
      .finally(() => { if (request === identityRequest.current && !identityNeedsRecovery.current) setLoading(false); });
  }, []);
  useEffect(reload, []);
  useEffect(watchSessionActivity, []);
  useEffect(() => {
    const recover = () => { if (identityNeedsRecovery.current) reload(); };
    window.addEventListener("session:renewed", reload);
    window.addEventListener(SERVICE_RECOVERED, recover);
    return () => {
      window.removeEventListener("session:renewed", reload);
      window.removeEventListener(SERVICE_RECOVERED, recover);
    };
  }, [reload]);
  useEffect(() => {
    if (!loading && !identity && !error && !isPublicEntryPath()) navigateToLogin();
  }, [loading, identity, error, route]);
  useEffect(() => {
    const query = new URLSearchParams(location.search);
    if (query.get("oauth_popup") === "1") {
      const message = { type: "repository-authorized", provider: query.get("provider"), status: query.get("authorization"), connection_id: query.get("connection_id") };
      if (window.opener) window.opener.postMessage(message, location.origin);
      const key = query.get("oauth_channel");
      if (key && /^[a-zA-Z0-9-]{1,64}$/.test(key)) {
        const channel = new BroadcastChannel(`repository-authorized-${key}`);
        channel.postMessage(message); channel.close();
      }
      window.close();
    }
  }, []);
  useEffect(() => {
    const onUnauthorized = () => {
      forgetDrafts(identity?.user.id);
      identityRequest.current++; setIdentity(undefined); setLoading(false); setError(""); navigateToLogin();
    };
    window.addEventListener("ferry:unauthorized", onUnauthorized);
    return () => window.removeEventListener("ferry:unauthorized", onUnauthorized);
  }, []);

  // The site root only forwards; rendering a page there would let it redirect first.
  if (loading || (identity && (isLoginPath() || (isRootPath() && (!setupRequired || deferredSetup)))))
    return (
      <div className="h-full overflow-auto">
        <AppearanceActions floating />
        <LoadingSkeleton variant={isLoginPath() ? "form" : "page"} className={isLoginPath() ? "mx-auto max-w-md pt-24" : "pt-10"} />
      </div>
    );

  const signedOut = () => {
    if (identity) {
      markDraftLogout(identity.user.id);
      window.dispatchEvent(new Event("ferry:draft-logout"));
      forgetPlaces(([account]) => account === identity.user.id);
    }
    setIdentity(undefined);
    navigateToLogin(false);
    reload();
  };
  if (!identity?.workspaces) return <><AppearanceActions floating /><Entry onReady={reload} error={error} /></>;
  if (setupRequired && !deferredSetup)
    return <><AppearanceActions floating /><Entry signedIn initialize onReady={() => { setDeferredSetup(true); reload(); }} error={error} /></>;
  if (route.workspace === "_workspaces") return <div className="h-full overflow-auto"><AppearanceActions floating />{(identity.workspaces.length > 0 || identity.user.is_superadmin) && <Button className="absolute top-4 left-4" variant="outline" onClick={() => navigate(identity.workspaces.length ? landing(identity.workspaces[0]!.id) : {workspace:"_platform",group:"platform",item:"workspaces",mode:"list"}, {})}>{commonText("shell.backWorkspace")}</Button>}<Entry signedIn onReady={reload} error={error} /></div>;
  if (route.workspace === "_account") return <Account identity={identity} reload={reload} headerActions={<WorkspaceHeaderActions identity={identity} onRefresh={reload} onWorkspaces={() => navigate({workspace:"_workspaces"}, {})} onSignedOut={signedOut} />} />;
  if (route.workspace === "_platform" || (identity.user.is_superadmin && !route.workspace))
    return <Platform identity={identity} reload={reload} onSignedOut={signedOut} headerActions={<WorkspaceHeaderActions identity={identity} onRefresh={reload} onWorkspaces={() => navigate({workspace:"_workspaces"}, {})} onSignedOut={signedOut} />} />;
  if (route.group === "ops" && route.item === "hosts" && route.mode === "workspace" && route.id) {
    const current = identity.workspaces.find(workspace => workspace.id === route.workspace)
      ?? identity.workspaces.find(workspace => workspace.slug === route.workspace);
    if (current) return <WorkspaceTimezoneContext.Provider value={current.timezone ?? null}><HostWorkspace key={`${route.workspace}/${route.id}`} workspace={current.id} hostId={route.id} permissions={new Set(current.permissions)} headerActions={<AppearanceActions />} /></WorkspaceTimezoneContext.Provider>;
  }
  const active = identity.workspaces.find(w => w.id === route.workspace || w.slug === route.workspace) ?? (!route.workspace ? identity.workspaces[0] : undefined);
  return <WorkspaceTimezoneContext.Provider value={active?.timezone ?? null}><Workspace key={identity.user.id} identity={identity} reload={reload} onSignedOut={signedOut} conversationSessions={conversationSessions} /></WorkspaceTimezoneContext.Provider>;
}

function Workspace({ identity, reload, onSignedOut, conversationSessions }: { identity: Identity; reload: () => void; onSignedOut: () => void; conversationSessions: Map<string, ConversationsSession> }) {
  useCommonTranslation();
  const { t } = useTranslation();
  const route = useRoute();

  const current =
    identity.workspaces.find((w) => w.id === route.workspace)
      ?? identity.workspaces.find((w) => w.slug === route.workspace) ?? (!route.workspace ? identity.workspaces[0] : undefined);
  const workspaceId = current?.id ?? "";
  const conversationSession = useMemo(() => {
    let session = conversationSessions.get(workspaceId);
    if (!session) {
      session = { drafts: new Map() };
      conversationSessions.set(workspaceId, session);
    }
    return session;
  }, [workspaceId, conversationSessions]);
  const needsNodeCatalog = route.item === "workflows" || route.item === "workflow-templates" || route.item === "integration-credentials" || (route.group === "workflow" && route.item === "credentials");
  const [nodeCatalogWorkspace, setNodeCatalogWorkspace] = useState("");
  const [nodeCatalogError, setNodeCatalogError] = useState("");
  const [nodeCatalogRetry, setNodeCatalogRetry] = useState(0);
  useEffect(() => {
    if (!workspaceId || !needsNodeCatalog || nodeCatalogWorkspace === workspaceId) return;
    const controller = new AbortController();
    setNodeCatalogError("");
    void api<{ nodes: IntegrationManifest[] }>(`/workspaces/${workspaceId}/workflow-node-catalog`, { signal: controller.signal })
      .then(value => {
        if (controller.signal.aborted) return;
        installIntegrationCatalog(value.nodes);
        setNodeCatalogWorkspace(workspaceId);
      }).catch(cause => { if (!controller.signal.aborted) setNodeCatalogError(errorText(cause)); });
    return () => controller.abort();
  }, [workspaceId, needsNodeCatalog, nodeCatalogWorkspace, nodeCatalogRetry]);

  // A URL naming a workspace the account cannot open is corrected once, in
  // place, rather than showing a dead page. Every hook runs before the early
  // return below, so the hook order never depends on the data.
  useEffect(() => {
    if (workspaceId && route.workspace !== workspaceId)
      navigate({ ...route, workspace: workspaceId }, Object.fromEntries(new URLSearchParams(location.search)), { replace: true });
  }, [route.workspace, workspaceId]);

  const [loadedPreferences, setPreferences] = useState<{workspace:string;value:{default_page_size:number;dictionaries:Record<string,{value:string;label:string;color?:string}[]>}}>();
  const preferences = loadedPreferences?.workspace === workspaceId ? loadedPreferences.value : undefined;
  const [preferencesError, setPreferencesError] = useState("");
  // Configuration edits/imports/deletions refresh preferences on returning to a list
  // or leaving maintenance. Ordinary navigation reuses this workspace's data.
  const preferencesPage = ["settings", "dictionaries"].includes(route.item) ? `${route.item}/${route.mode}` : "";
  useEffect(() => {
    let live=true; setPreferencesError("");
    const controller = new AbortController();
    if (workspaceId) void api<{default_page_size:number;dictionaries:Record<string,{value:string;label:string;color?:string}[]>}>(`/workspaces/${workspaceId}/preferences`, { signal: controller.signal }).then(value=>{if(live)setPreferences({workspace:workspaceId,value});}).catch(()=>{if(live)setPreferencesError(commonText("shell.preferencesFailed"));});
    return ()=>{live=false;controller.abort();};
  },[workspaceId,preferencesPage]);
  // Identity reloads produce new arrays even when authorization is unchanged.
  // Keep form configs stable so renewal cannot reset unsaved workspace drafts.
  const permissionKey = JSON.stringify(current?.permissions ?? []);
  const permissions = useMemo(() => new Set<string>(JSON.parse(permissionKey)), [permissionKey]);
  // Work items waiting for this user: a badge on Collaboration and a toast as they arrive.
  const waiting = useWaiting(workspaceId, identity.user.id, permissions, item => navigate({ workspace: workspaceId, group: "collaboration", item: "overview", mode: "list" }, { view: "overview", item: item.id }));
  const inbox = useInbox(workspaceId, identity.user.id, permissions);
  const inboxBadge = <InboxBadge inbox={inbox} open={item => navigate(
    { workspace: workspaceId, group: "conversations", item: "conversations", mode: "view", id: item.conversation_id },
    { inbox: inboxTarget(item) },
  )} />;
  const lists = useMemo(() => listConfigs(workspaceId, permissions, reload, undefined, preferences?.dictionaries), [workspaceId, permissions, reload, preferences]);
  const forms = useMemo(() => formConfigs(workspaceId, permissions), [workspaceId, permissions, nodeCatalogWorkspace]);
  const [collapsedSections, setCollapsedSections] = useState<Record<string, boolean>>({});
  useEffect(() => {
    const section = findItem(route.group, route.item)?.section;
    if (section) setCollapsedSections(previous => previous[section] ? { ...previous, [section]: false } : previous);
  }, [route.group, route.item, route.workspace]);

  // Keep the form configuration stable while background preferences refresh.
  // ResourceForm reloads its draft when its configuration changes.
  const formConfig = useMemo(() => {
    const item = findItem(route.group, route.item);
    const config = item && (forms[item.key] ?? forms[item.resource]);
    return config ? { ...config, blank: { ...config.blank, ...(route.group === "workflow" && item?.key === "credentials" ? {scope:"integration",kind:"token"} : {}), ...item?.params } } : undefined;
  }, [forms, route.group, route.item]);

  // Nothing to show yet: send the user through workspace creation/joining.
  if (!current) return <><AppearanceActions floating />{identity.workspaces.length ? <UnavailablePage onBack={()=>navigate({workspace:identity.workspaces[0]!.id,group:"ops",item:"hosts",mode:"list"}, {})} /> : <Entry onReady={reload} error="" signedIn />}</>;

  const reviewRoute = (id: string) => ({ workspace: current.id, group: "collaboration", item: "result-reviews", mode: "view" as const, id });
  const reviewHref = (id: string) => href(reviewRoute(id), {});
  const conversationHref = (id: string) => href({ workspace: current.id, group: "conversations", item: "conversations", id, mode: "view" }, {});
  if (route.group === "collaboration" && route.item === "result-reviews") {
    const canReadDocs = permissions.has("collaboration.read");
    const canRead = canReadDocs || permissions.has("conversations.read");
    const back = () => {
      // The page may hold unsaved text; it answers by cancelling this.
      if (!window.dispatchEvent(new Event("ferry:confirm-leave", { cancelable: true }))) return;
      if (history.state?.resultReviewBack) {
        window.dispatchEvent(new Event("ferry:before-navigate"));
        history.back();
      } else {
        navigate(canReadDocs ? { workspace: current.id, group: "collaboration", item: "knowledge", mode: "list" }
          : landing(current.id), {}, { replace: true });
      }
    };
    return <main className="flex h-full min-h-0 min-w-0 flex-col">
      <header className="flex shrink-0 items-center justify-between gap-2 border-b px-3 py-1">
        <Button variant="ghost" className="min-h-11 min-w-11" onClick={back}><ArrowLeft />{commonText("resultReview:back")}</Button>
        <AppearanceActions />
      </header>
      <div className="min-h-0 min-w-0 flex-1 overflow-auto p-3 min-[1200px]:p-4">
        {!canRead ? <p role="alert" className="p-4">{commonText("shell.forbidden")}</p> : !route.id ?
          <p role="alert" className="p-4">{commonText("shell.unavailable")}</p> :
          <Suspense fallback={<LoadingSkeleton variant="editor" />}>
            <ResultReview key={`${current.id}/${route.id}`} workspace={current.id} id={route.id} me={identity.user.id}
              docHref={id => href({ workspace: current.id, group: "collaboration", item: "knowledge", mode: "list" }, { doc: id })}
              conversationHref={conversationHref} reviewHref={reviewHref} />
          </Suspense>}
      </div>
    </main>;
  }

  const group = findGroup(route.group)!;
  const item = findItem(route.group, route.item)!;

  const cloning = route.mode === "new" && new URLSearchParams(location.search).has("copy");

  const canVisit = (i: NavItem) => (i.resource !== "notification-inbox" || current.relation === "owner" || current.relation === "member") && (!i.permission || permissions.has(i.permission)) && (i.requires ?? []).every(permission => permissions.has(permission));
  const menuTarget = (g: NavGroup, i: NavItem) => canVisit(i) ? i : g.items.find(child => child.parent === i.key && canVisit(child)) ?? i;
  const menuVisible = (g: NavGroup, i: NavItem) => !i.hidden && (canVisit(i) || g.items.some(child => child.parent === i.key && canVisit(child)));
  const groups = nav
    .map((g) => ({
      ...g,
      items: g.items.filter((i) => menuVisible(g, i)),
    }))
    .filter((g) => g.items.length);

  // Bottom-navigation tabs replace the history entry: like app tabs, Back does not hop between them.
  const tab = (groupKey: string, itemKey: string) => ({
    href: href({ workspace: current.id, group: groupKey, item: itemKey, mode: "list" }, {}),
    onClick: (event: React.MouseEvent) => {
      if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
      event.preventDefault();
      navigate({ workspace: current.id, group: groupKey, item: itemKey, mode: "list" }, {}, { replace: true });
    },
  });
  const to = (groupKey: string, itemKey: string, params?: Record<string, string>) => ({
    href: href({ workspace: current.id, group: groupKey, item: itemKey, mode: "list" }, params ?? {}),
    onClick: (event: React.MouseEvent) => {
      if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
      event.preventDefault();
      navigate({ workspace: current.id, group: groupKey, item: itemKey, mode: "list" }, params ?? {});
    },
  });

  // Notification templates and send records are shared by the email, SMS and
  // platform channel menus; the page remembers which one it was opened from
  // (?scope=…) so the sidebar and tabs stay on that menu.
  const notificationMenus: Record<string, string> = { "notification-channels": "email", "notification-sms": "sms", "notification-platforms": "platforms" };
  const notificationScope = new URLSearchParams(location.search).get("scope");
  const notificationMenu = item.resource === "notification-channels" ? item.key
    : ["notification-templates", "notification-deliveries"].includes(item.resource) ? Object.keys(notificationMenus).find(key => notificationMenus[key] === notificationScope) ?? "notification-channels"
    : undefined;
  const parentItem = notificationMenu && item.resource !== "notification-channels" ? findItem(group.key, notificationMenu)! : item.parent ? findItem(group.key, item.parent)! : item;
  const visibleMenu = group.items.filter(i => menuVisible(group, i));
  const menuSections = [...new Set(visibleMenu.map(i => i.section ?? ""))].map(section => ({ section, items: visibleMenu.filter(i => (i.section ?? "") === section) }));
  const notificationArea = !!notificationMenu;
  const relatedItems = group.items.filter(i => i.resource !== "pipeline-groups" && i.resource !== "host-groups" && i.resource !== "holes" && (notificationArea ? (i.key === notificationMenu || ["notification-templates", "notification-deliveries"].includes(i.key)) : (i.key === parentItem.key || i.parent === parentItem.key)) && canVisit(i));
  const listConfig = (lists[item.key] ?? lists[item.resource]);
  const nodeCatalogPending = needsNodeCatalog && nodeCatalogWorkspace !== workspaceId;
  const nodeCatalogFeedback = nodeCatalogError
    ? <div className="space-y-3 p-4"><p role="alert">{nodeCatalogError}</p><Button variant="outline" onClick={() => setNodeCatalogRetry(value => value + 1)}>{commonText("common.retry")}</Button></div>
    : <LoadingSkeleton variant="editor" />;

  const creationList = route.mode === "new" && !cloning && listConfig && (item.resource === "pipelines" || item.resource === "workflows")
    ? <div className="flex h-full min-h-0 min-w-0 flex-col overflow-auto p-3 sm:p-5">
        {item.resource === "pipelines" ? <PipelineList config={listConfig} workspace={current.id} permissions={permissions} />
          : <WorkflowList config={listConfig} workspace={current.id} permissions={permissions} />}
      </div>
    : undefined;

  if ((formConfig?.editor && route.mode !== "list") || (item.resource === "pipelines" && (route.mode === "new" || route.mode === "edit")) ||
      (item.resource === "pipeline-templates" && ["new", "edit", "view"].includes(route.mode)))
    return <div className="h-full min-h-0 min-w-0">
      {!canVisit(item) ? <><AppearanceActions floating /><p role="alert">{commonText("shell.forbidden")}</p></> : nodeCatalogPending ? <><AppearanceActions floating />{nodeCatalogFeedback}</> : formConfig ? (
        <ResourceForm key={`${current.id}/${item.resource}/${route.id ?? "new"}/${route.mode}`} config={formConfig} workspace={current.id} permissions={permissions} pipelineWorkspace creationBackdrop={creationList} headerActions={<AppearanceActions />} />
      ) : <><AppearanceActions floating /><UnavailablePage onBack={() => navigate({ mode: "list" }, {})} /></>}
    </div>;

  const appActions = <>
        <div className="flex min-w-0 max-w-full items-center gap-1 max-sm:min-w-11 max-sm:flex-1 max-sm:basis-0">
          <WorkspaceSwitcher identity={identity} current={current} onRefresh={reload} onWorkspaces={() => navigate({workspace:"_workspaces"}, {})} />
          {identity.user.is_superadmin && <Button variant="ghost" className="min-h-11 min-w-11 max-sm:hidden" title={t("app.platform")} onClick={() => navigate({ workspace: "_platform", group: "platform", item: "workspaces", mode: "list" }, {})}><ShieldCheck aria-hidden data-header-icon /><span data-header-label>{t("app.platform")}</span></Button>}
        </div>
        <WorkspaceHeaderActions identity={identity} onRefresh={reload} onSignedOut={onSignedOut} />

  </>;

  return (
    <div data-workspace-shell data-conversation-page={item.resource === "conversations" || undefined} data-conversation-open={(item.resource === "conversations" && !!route.id && route.mode === "view") || undefined} className="grid h-full min-h-0 min-w-0 grid-cols-1 grid-rows-[auto_minmax(0,1fr)_auto] max-md:overflow-hidden md:grid-rows-[auto_minmax(0,1fr)]">
      <AppHeader home={to(nav[0]!.key, nav[0]!.items[0]!.key)} menu={{ label: t("app.modules"), items: groups.map(g => ({
        key: g.key,
        label: g.label,
        active: g.key === group.key,
        link: to(g.key, menuTarget(findGroup(g.key)!, g.items[0]!).key),
        mark: g.key === "collaboration" && waiting > 0 && <WaitingBadge count={waiting} />,
        after: g.key === "conversations" && inbox?.items?.length ? inboxBadge : undefined,
      })) }} actions={appActions} />

      {item.resource === "conversations" ? <ConversationsWorkspace key={current.id} account={identity.user.id} workspace={current.id} permissions={permissions} form={formConfig} session={conversationSession} inboxBadge={inboxBadge} appActions={<><ClientConnection />{appActions}</>} /> : <div className="grid min-h-0 min-w-0 grid-cols-1 md:grid-cols-[180px_minmax(0,1fr)]">
        <nav
          data-menu
          className="hidden flex-col gap-0.5 overflow-y-auto border-r border-sidebar-border bg-sidebar text-sidebar-foreground p-3 md:flex"
          aria-label={group.label}
        >
          {menuSections.map(({ section, items }) => <div key={section} role={section ? "group" : undefined} aria-label={section ? commonText(section) : undefined} className={cn("flex flex-col gap-1", section && "mb-3 shrink-0 last:mb-0 max-sm:mr-4 max-sm:mb-0")}>
            {section && <button type="button" aria-expanded={!collapsedSections[section]} aria-controls={`menu-${section}`} onClick={() => setCollapsedSections(previous => ({ ...previous, [section]: !previous[section] }))} className="flex min-h-11 w-full items-center justify-between gap-2 rounded-md px-2.5 py-2 text-left text-sm font-semibold text-sidebar-foreground hover:bg-sidebar-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sidebar-ring max-sm:min-w-32">{commonText(section)}{collapsedSections[section] ? <ChevronRight className="size-4 shrink-0" /> : <ChevronDown className="size-4 shrink-0" />}</button>}
            <div id={section ? `menu-${section}` : undefined} hidden={!!section && !!collapsedSections[section]} className={cn("flex flex-col gap-0.5 max-sm:flex-row", section && "pl-2 max-sm:pl-0", section && collapsedSections[section] && "hidden")}>
            {items.map((i) => (
              <a
                key={i.key}
                {...to(group.key, menuTarget(group, i).key, menuTarget(group, i).params)}
                aria-current={i.key === parentItem.key ? "page" : undefined}
                className={cn(
                  "rounded-md px-2.5 py-1.5 text-sm whitespace-nowrap transition-colors",
                  section && "max-sm:inline-flex max-sm:min-h-11 max-sm:items-center",
                  i.key === parentItem.key ? "sidebar-active-item bg-sidebar-primary font-medium text-sidebar-primary-foreground" : "text-sidebar-foreground/90 hover:bg-sidebar-accent hover:text-sidebar-accent-foreground",
                )}
              >
                {i.label}
                {group.key === "collaboration" && i.key === "overview" && waiting > 0 && <WaitingBadge count={waiting} />}
              </a>
            ))}
            </div>
          </div>)}
        </nav>

        {/* Content scrolls inside the mobile shell while navigation stays reachable. */}
        <main className={cn("grid min-h-0 min-w-0 grid-cols-1 overflow-y-auto px-4 pt-3", route.mode === "list" ? "grid-rows-[auto_minmax(min-content,1fr)] overflow-x-hidden" : "grid-rows-[auto_minmax(0,1fr)]")}>
          <div>
          {route.mode === "list" && visibleMenu.length > 1 && <div className="mb-2 md:hidden"><DropdownMenu key={route.item}><DropdownMenuTrigger asChild><Button variant="outline" className="min-h-11 w-full justify-between"><span className="min-w-0 truncate">{group.label} · {parentItem.label}</span><ChevronDown className="size-4 shrink-0" /></Button></DropdownMenuTrigger><DropdownMenuContent align="start" collisionPadding={8} className="max-h-[60dvh] w-[min(24rem,calc(100vw-2rem))] overflow-y-auto">{visibleMenu.map(entry => <DropdownMenuItem asChild key={entry.key}><a {...to(group.key, menuTarget(group, entry).key, menuTarget(group, entry).params)} aria-current={entry.key === parentItem.key ? "page" : undefined} className="min-h-11 whitespace-normal break-words">{entry.section ? `${commonText(entry.section)} · ` : ""}{entry.label}</a></DropdownMenuItem>)}</DropdownMenuContent></DropdownMenu></div>}
          <nav aria-label={commonText("shell.breadcrumbs")} className="max-sm:hidden">
            <ol className="flex min-w-0 flex-wrap gap-1.5 text-sm break-words text-muted-foreground">
              <li>
                <a className="hover:text-foreground" {...to(nav[0]!.key, nav[0]!.items[0]!.key)}>
                  {current.name}
                </a>
              </li>
              <li aria-hidden>/</li>
              <li>
                <a className="hover:text-foreground" {...to(group.key, group.items[0]!.key)}>
                  {group.label}
                </a>
              </li>
              <li aria-hidden>/</li>
              {item.parent && <>
                <li><a className="hover:text-foreground" {...to(group.key, parentItem.key, parentItem.params)}>{parentItem.label}</a></li>
                <li aria-hidden>/</li>
              </>}
              <li>
                {route.mode === "list" ? (
                  <span aria-current="page" className="text-foreground">
                    {item.label}
                  </span>
                ) : (
                  <a className="hover:text-foreground" {...to(group.key, item.key, item.params)}>
                    {item.label}
                  </a>
                )}
              </li>
              {route.mode !== "list" && (
                <>
                  <li aria-hidden>/</li>
                  <li aria-current="page" className="text-foreground">
                    {route.mode === "new" ? cloning ? commonText("common.clone") : item.resource === "hosts" ? commonText("common.add") : commonText("common.create") : route.mode === "edit" ? commonText("common.edit") : commonText("common.details")}
                  </li>
                </>
              )}
            </ol>
          </nav>
          <div className="mt-1.5 mb-3 flex flex-wrap items-baseline gap-x-3 gap-y-1">
            <h1 className="text-xl font-semibold">
            {item.label}
            {route.mode === "new" && (cloning ? commonText("shell.cloneSuffix") : item.resource === "hosts" ? commonText("shell.addSuffix") : commonText("shell.createSuffix"))}
            {route.mode === "edit" && commonText("shell.editSuffix")}
            </h1>
            {!current.timezone && permissions.has("settings.update") && <a className="text-sm font-normal text-muted-foreground underline max-sm:hidden" title={commonText("resource-domain:workspace.unconfirmedNotice")} aria-label={`${commonText("resource-domain:workspace.settings")}: ${commonText("resource-domain:workspace.unconfirmedNotice")}`} href={href({ workspace: current.id, group: "ops", item: "workspace-settings", id: "1", mode: "edit" }, {})}>{commonText("resource-domain:workspace.timezone")} · {commonText("resource-domain:workspace.unconfirmed")}</a>}
          </div>

          {relatedItems.length > 1 && !["pipelines", "workflows", "credentials"].includes(parentItem.key) && <nav aria-label={commonText("shell.relatedPages", { name: notificationArea ? commonText("notifications:notification-channels") : parentItem.label })} className="mb-3 flex flex-wrap gap-3">
            {relatedItems.map(i => <a key={i.key} {...to(group.key, i.key, notificationMenu && ["notification-templates", "notification-deliveries"].includes(i.key) ? { ...i.params, scope: notificationMenus[notificationMenu]! } : i.params)} aria-current={i.key === item.key ? "page" : undefined} className={cn("border-b-2 px-1 py-2 text-sm", i.key === item.key ? "border-primary text-primary" : "border-transparent text-muted-foreground hover:text-foreground")}>{i.label}</a>)}
          </nav>}
          {item.description && <p className="mb-3 max-w-4xl text-sm text-muted-foreground">{item.description}</p>}
          {route.mode === "list" && group.key === "workflow" && ["pipelines","workflows"].includes(parentItem.key) && <nav aria-label={workflowText("libraryTabs")} className="mb-3 flex gap-3">{[findItem("workflow",parentItem.key),findItem("workflow",parentItem.key==="workflows"?"workflow-templates":"pipeline-templates")].filter((entry):entry is NavItem=>!!entry&&canVisit(entry)).map(entry=><a key={entry.key} {...to("workflow",entry.key,entry.params)} aria-current={entry.key===item.key?"page":undefined} className={cn("border-b-2 px-1 py-2 text-sm",entry.key===item.key?"border-primary text-primary":"border-transparent text-muted-foreground hover:text-foreground")}>{entry.key===parentItem.key?workflowText("workflows"):workflowText("templates")}</a>)}</nav>}
          {preferencesError && <p role="alert">{preferencesError}</p>}
          </div>
          {!canVisit(item) ? <p role="alert">{commonText("shell.forbidden")}</p> : nodeCatalogPending ? nodeCatalogFeedback : route.mode === "list" ? (
            item.resource === "dashboard" ? <Dashboard key={current.id} workspace={current.id} /> :
            item.resource === "notification-inbox" || item.resource === "notification-push-deliveries" ?
              <NotificationCenter key={`${current.id}/${item.resource}`} workspace={current.id} inbox={item.resource === "notification-inbox"} permissions={permissions} machineAlerts={identity.cluster_machine_alerts} /> :
            item.resource === "okr-teams" ? <OkrTeamsSettings key={current.id} workspace={current.id} me={identity.user.id} canListPeople={permissions.has("collaboration.read")} /> :
            item.resource === "okr-objectives" ? <GoalsPage key={current.id} workspace={current.id} permissions={permissions} me={identity?.user.id ?? "0"}
              teamsSettingsHref={href({ workspace: current.id, group: "ops", item: "okr-teams", mode: "list" }, {})}
              renderTable={(config, refreshKey) => <ResourceTable config={config} workspace={current.id} permissions={permissions} refreshKey={refreshKey} />} /> :
            item.resource === "work-items" ? <CollaborationPage
              key={current.id}
              workspace={current.id}
              permissions={permissions}
              section={sectionOf(item.key)}
              me={identity?.user.id}
              goTo={(section, query) => navigate({ workspace: current.id, group: "collaboration", item: SECTION_KEYS[section], mode: "list" }, { view: SECTION_KEYS[section], ...query })}
              conversationHref={conversationHref}
              reviewHref={reviewHref}
              openReview={id => navigate(reviewRoute(id), {})}
              sectionHref={(section, query) => href({ workspace: current.id, group: "collaboration", item: SECTION_KEYS[section], mode: "list" }, { view: SECTION_KEYS[section], ...query })}
              table={(config, refreshKey) => <ResourceTable config={{ ...config, defaultPageSize: preferences?.default_page_size ?? 20 }} workspace={current.id} permissions={permissions} refreshKey={refreshKey} />}
            /> : listConfig ? (
              <div className={item.resource === "members" && permissions.has("members.create") ? "grid min-h-min min-w-0 grid-rows-[auto_minmax(min-content,1fr)]" : "flex min-h-min min-w-0 flex-col"}>
              {item.resource === "members" && permissions.has("members.create") && <Invitation key={current.id} workspace={current.id} />}
              {(preferences || preferencesError) ? item.resource === "pipelines" ? <PipelineList
                key={current.id}
                config={{ ...listConfig, defaultPageSize: preferences?.default_page_size ?? 20 }}
                workspace={current.id}
                permissions={permissions}
              /> : item.resource === "workflows" ? <WorkflowList
                key={current.id}
                config={{ ...listConfig, defaultPageSize: preferences?.default_page_size ?? 20 }}
                workspace={current.id}
                permissions={permissions}
              /> : item.resource === "hosts" ? <HostList
                key={current.id}
                config={{ ...listConfig, defaultPageSize: preferences?.default_page_size ?? 20 }}
                workspace={current.id}
                permissions={permissions}
              /> : ["settings", "dictionaries"].includes(item.resource) ? <TypedValueList key={`${current.id}/${item.resource}`} config={{ ...listConfig, defaultPageSize: preferences?.default_page_size ?? 20 }} workspace={current.id} permissions={permissions} /> : <ResourceTable
                key={`${current.id}/${item.resource}/${JSON.stringify(item.params ?? {})}`}
                config={{ ...listConfig, defaultPageSize: preferences?.default_page_size ?? 20, ...(notificationArea ? { fixed: listConfig.fixed } : item.params ? { fixed: item.params } : {}) }}
                workspace={current.id}
                permissions={permissions}
              /> : <LoadingSkeleton label={commonText("shell.loadingPreferences")} />}
              </div>
            ) : (
              <UnavailablePage onBack={() => navigate({ mode: "list" }, {})} />
            )
          ) : (route.mode === "view" || route.mode === "edit") && item.resource === "code-insights" && route.id ? (
            <CodeInsightDetail key={`${current.id}/${route.id}`} workspace={current.id} insightId={route.id} permissions={permissions} />
          ) : (route.mode === "view" || (route.mode === "edit" && new URLSearchParams(location.search).get("tab") === "monitoring")) && item.resource === "code-connections" && route.id && formConfig ? (
            <RepositoryConnectionDetail key={`${current.id}/${route.id}`} workspace={current.id} connectionId={route.id} permissions={permissions} form={formConfig} />
          ) : route.mode === "new" && item.resource === "deployments" && formConfig ? (
            <div className="min-h-0 overflow-auto">
              <ApplicationCreate key={current.id} workspace={current.id} permissions={permissions} config={formConfig} navigation={{ href, navigate }} />
            </div>
          ) : route.mode === "view" && (item.resource === "deployments" || item.resource === "deployment-revisions") && route.id ? (
            <DeploymentDetail key={`${current.id}/${item.resource}/${route.id}`} workspace={current.id} {...(item.resource === "deployments" ? { deploymentId: route.id } : { revisionId: route.id })} permissions={permissions} />
          ) : route.mode === "view" && item.resource === "pipeline-runs" && route.id ? (
            <PipelineRunDetail key={`${current.id}/${route.id}`} workspace={current.id} runId={route.id} permissions={permissions} />
          ) : route.mode === "view" && item.resource === "pipelines" && route.id && formConfig && lists["pipeline-runs"] ? (
            <PipelineDetail key={`${current.id}/${route.id}`} workspace={current.id} pipelineId={route.id} permissions={permissions} form={formConfig} runs={lists["pipeline-runs"]} />
          ) : route.mode === "view" && item.resource === "hosts" && route.id ? (
            // A host's detail page is the form plus the two live panes; the
            // tab is in the URL so a terminal link can be shared directly.
            <HostDetail
              workspace={current.id}
              hostId={route.id}
              permissions={permissions}
              form={formConfig}
              alerts={lists["alert-rules"]}
              alertForm={forms["alert-rules"]}
              alertEvents={lists["alert-events"]}
              holes={lists.holes}
              holeForm={forms.holes}
            />
          ) : formConfig ? (
            <div className="min-h-96 overflow-auto">
              <ResourceForm
                key={`${current.id}/${route.group}/${item.resource}/${route.id ?? "new"}/${route.mode}`}
                {...(item.resource === "roles" || item.resource === "members" || item.resource === "workspace-settings" ? { onSaved: reload } : {})}
                config={formConfig}
                workspace={current.id}
                permissions={permissions}
              />
            </div>
          ) : (
            <UnavailablePage onBack={() => navigate({ mode: "list" }, {})} />
          )}
        </main>
      </div>}
      <MobileNavigation active={group.key} items={groups.map(entry => ({key:entry.key,label:entry.label,...tab(entry.key,menuTarget(findGroup(entry.key)!,entry.items[0]!).key)}))} />
    </div>
  );
}

/** Where a workspace opens: phones start in Conversations, like a messaging app; desktop keeps Hosts. */
const landing = (workspace: string) =>
  typeof window.matchMedia === "function" && window.matchMedia("(max-width: 767px)").matches
    ? { workspace, group: "conversations", item: "conversations", mode: "list" as const }
    : { workspace, group: "ops", item: "hosts", mode: "list" as const };

const UnavailablePage = ({ onBack }: { onBack: () => void }) => (
  <div role="alert"><p>{commonText("shell.unavailable")}</p><Button variant="outline" onClick={onBack}>{commonText("common.backList")}</Button></div>
);

function AppearanceActions({ floating = false }: { floating?: boolean }) {
  return <div className={floating ? "fixed end-3 top-2 z-40 flex items-center gap-1 rounded-md bg-card" : "flex shrink-0 items-center gap-1 max-sm:hidden"}>{floating && <ClientConnection />}<LanguageSwitcher /><ThemeSwitcher /></div>;
}

function WorkspaceHeaderActions({ identity, onRefresh, onWorkspaces, onSignedOut }: { identity: Identity; onRefresh: () => void; onWorkspaces?: () => void; onSignedOut: () => void }) {
  const { t } = useTranslation();
  // Only a workspace name gives way in a full bar; without one here, nothing in this group may shrink.
  return <div className={cn("flex min-w-0 max-w-full flex-nowrap items-center gap-2 max-sm:gap-1", !onWorkspaces && "sm:shrink-0")}>
        {onWorkspaces && <WorkspaceSwitcher identity={identity} onRefresh={onRefresh} onWorkspaces={onWorkspaces} />}
        <AppearanceActions />

        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button variant="ghost" size="sm" title={identity.user.name} className="min-h-11 min-w-11 max-w-[min(16rem,calc(100vw-2rem))] max-sm:px-1.5">
              <IdentityAvatar id={identity.user.id} name={identity.user.name} kind="user" value={identity.user.avatar} className="size-7" />
              <span data-header-label className="truncate max-sm:sr-only">{identity.user.name}</span>
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end">
            <DropdownMenuItem onClick={() => navigate(accountRoute, {})}>{t("app.account")}</DropdownMenuItem>
            {/* On phones the header has no room for the platform button; offer it here. */}
            {identity.user.is_superadmin && <DropdownMenuItem className="sm:hidden" onClick={() => navigate({ workspace: "_platform", group: "platform", item: "workspaces", mode: "list" }, {})}>{t("app.platform")}</DropdownMenuItem>}
            <DropdownMenuItem
              onClick={() => void api("/sessions", { method: "DELETE" }).then(onSignedOut)}
            >
              <LogOut /> {t("app.signOut")}
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
  </div>;
}

function WorkspaceSwitcher({ identity, current, onRefresh, onWorkspaces }: { identity: Identity; current?: Identity["workspaces"][number]; onRefresh: () => void; onWorkspaces: () => void }) {
  const { t } = useTranslation();
  const route = useRoute();
  return (
        <DropdownMenu onOpenChange={open => { if (open) onRefresh(); }}>
          <DropdownMenuTrigger asChild>
            <Button variant="ghost" size="sm" className="min-h-11 min-w-0 max-w-[min(18rem,calc(100vw-2rem))] shrink gap-1.5 max-sm:max-w-[38vw] max-sm:px-2" aria-label={workflowText("switchWorkspace")}>
              {current && <IdentityAvatar id={current.id} name={current.name} kind="workspace" value={current.avatar} className="size-6 shrink-0" />}
              <span data-header-name className="truncate">{current?.name ?? workflowText("switchWorkspace")}</span>
              <ChevronDown className="size-4 shrink-0" />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" collisionPadding={8} className="flex max-h-[min(60dvh,var(--radix-dropdown-menu-content-available-height),28rem)] w-[min(22rem,var(--radix-dropdown-menu-content-available-width))] flex-col overflow-hidden">
            <DropdownMenuRadioGroup
              className="min-h-0 overflow-y-auto overscroll-contain"
              value={current?.id}
              onValueChange={(workspace) => {
                if (workspace !== current?.id)
                  navigate({ workspace, group: current ? route.group : nav[0]!.key, item: current ? route.item : nav[0]!.items[0]!.key, mode: "list" }, {});
              }}
            >
              {identity.workspaces.map((w) => (
                <DropdownMenuRadioItem key={w.id} value={w.id} className="flex-wrap">
                  <IdentityAvatar id={w.id} name={w.name} kind="workspace" value={w.avatar} className="size-6 shrink-0" />
                  <span className="min-w-0 flex-1 basis-32 break-words">{w.name}</span>
                  <span className="min-w-0 break-words text-xs text-muted-foreground">{myRole(w.relation, w.role_name)}</span>
                </DropdownMenuRadioItem>
              ))}
            </DropdownMenuRadioGroup>
            <DropdownMenuSeparator className="shrink-0" />
            <DropdownMenuItem className="min-h-11 shrink-0 justify-center whitespace-normal text-center" onClick={() => onWorkspaces()}>{t("app.workspaces")}</DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
  );
}

/** How many work items wait for the user, next to a navigation entry. */
function WaitingBadge({ count }: { count: number }) {
  const label = collaborationText("attention.waitingYou", { count });
  return <span data-waiting-badge title={label} aria-label={label} className="ml-1.5 inline-flex min-w-5 items-center justify-center rounded-full bg-amber-500 px-1.5 text-[11px] font-semibold leading-5 text-white tabular-nums">{count > 99 ? "99+" : count}</span>;
}
