import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import '../core/network/api_client.dart' show clientVersion, injectedVersion;

import '../contracts/api.dart';
import '../contracts/providers.dart';
import '../contracts/routes.dart';
import '../core/design/design.dart';
import '../features/account/account.dart';
import '../features/alerts/alerts.dart';
import '../features/auth/login_screen.dart';
import '../features/collaboration/collaboration.dart';
import '../features/files/files.dart';
import '../features/hosts/hosts.dart';
import '../features/hosts/terminal.dart';
import '../features/knowledge/knowledge.dart';
import '../features/more/more_screen.dart';
import '../features/notifications/notifications.dart';
import '../features/pending/inbox_screen.dart';
import '../features/security/security.dart';
import '../features/servers/add_server_screen.dart';
import '../features/servers/server_list_screen.dart';
import '../features/servers/server_text.dart';
import '../features/settings/appearance.dart';
import '../features/workflow/workflow.dart';
import 'bootstrap.dart';
import 'chat.dart';
import '../features/conversations/terminal/screen.dart';
import 'terminal_view.dart';

typedef _Destination = ({
  String label,
  IconData icon,
  String permission,
  Widget Function(BuildContext)? screen,
});

/// Every sortable destination. One without a screen is not offered.
final Map<String, _Destination> _destinations = {
  Routes.inbox: (
    label: 'mobile.inbox',
    icon: Icons.inbox_outlined,
    permission: 'conversations.read',
    screen: (context) => InboxScreen(
      onResume: (id) async =>
          await context.push<bool>(Routes.conversation(id)) ?? false,
    ),
  ),
  Routes.conversations: (
    label: 'mobile.conversations',
    icon: Icons.chat_bubble_outline,
    permission: 'conversations.read',
    screen: (context) => const ChatListPage(),
  ),
  Routes.collaboration: (
    label: 'mobile.collaboration',
    icon: Icons.checklist,
    permission: 'collaboration.read',
    screen: (context) => const CollaborationScreen(),
  ),
  Routes.workflow: (
    label: 'mobile.workflow',
    icon: Icons.account_tree_outlined,
    permission: 'workflows.read',
    screen: (context) => const WorkflowScreen(),
  ),
  Routes.hosts: (
    label: 'mobile.hosts',
    icon: Icons.dns_outlined,
    permission: 'hosts.read',
    screen: (context) => const HostsScreen(),
  ),
  Routes.files: (
    label: 'mobile.files',
    icon: Icons.folder_outlined,
    permission: 'collaboration.read',
    screen: (context) => const FilesScreen(exportFile: exportFile),
  ),
  Routes.knowledge: (
    label: 'mobile.knowledge',
    icon: Icons.menu_book_outlined,
    permission: 'collaboration.read',
    screen: (context) => const KnowledgeScreen(exportFile: exportFile),
  ),
  Routes.alerts: (
    label: 'mobile.alerts',
    icon: Icons.warning_amber_outlined,
    permission: 'alerts.read',
    screen: (context) => const AlertsScreen(),
  ),
};

List<AppTab> destinations(BuildContext context, Workspace? workspace) {
  final t = AppStrings.of(context).t;
  return [
    for (final MapEntry(key: id, value: d) in _destinations.entries)
      AppTab(
        id: id,
        label: t(d.label),
        icon: d.icon,
        available: d.screen != null,
        permitted: workspace?.permissions.contains(d.permission) ?? false,
      ),
  ];
}

GoRouter buildRouter(AppServices services) {
  final session = services.session;
  final branches = [
    for (final MapEntry(key: id, value: d) in _destinations.entries)
      if (d.screen != null) id,
    Routes.more,
  ];

  return GoRouter(
    initialLocation: Routes.inbox,
    refreshListenable: session,
    redirect: (context, state) {
      final path = state.uri.path;
      // Server and sign-in pages work without a session.
      if (path == Routes.servers || path.startsWith('${Routes.servers}/')) {
        return null;
      }
      if (session.identity == null) {
        final id = session.serverId;
        return id == null ? Routes.servers : Routes.login(id);
      }
      return path == '/' ? Routes.inbox : null;
    },
    routes: [
      GoRoute(
        path: Routes.servers,
        builder: (context, state) => ServerListScreen(
          onUpdates: () => services.updates.show(context),
          onSelected: (server) async {
            services.updates.select(services.client(server.id));
            try {
              final open = await session.activate(server.id);
              if (!context.mounted) return;
              if (open) {
                context.go(Routes.inbox);
              } else {
                await context.push(Routes.login(server.id));
              }
            } on ApiException catch (e) {
              if (context.mounted) {
                Toast.show(context, requestFailure(context, e));
              }
            }
          },
        ),
        routes: [
          GoRoute(
            path: 'add',
            builder: (context, state) => AddServerScreen(
              onUpdates: () => services.updates.show(context),
              onSaved: (server) {
                services.updates.select(services.client(server.id));
                context.go(Routes.login(server.id));
              },
            ),
          ),
          GoRoute(
            path: ':server/login',
            redirect: (context, state) =>
                services.servers.byId(state.pathParameters['server']!) == null
                ? Routes.servers
                : null,
            builder: (context, state) {
              final id = state.pathParameters['server']!;
              return LoginScreen(
                key: ValueKey(id),
                serverId: id,
                onSignedIn: () async {
                  await session.activate(id);
                  if (context.mounted) context.go(Routes.inbox);
                },
              );
            },
          ),
        ],
      ),
      StatefulShellRoute.indexedStack(
        builder: (context, state, shell) =>
            _Shell(services: services, branches: branches, shell: shell),
        branches: [
          for (final id in branches)
            StatefulShellBranch(
              routes: [
                GoRoute(
                  path: id,
                  builder: (context, state) => id == Routes.more
                      ? _More(services: services)
                      : Builder(builder: _destinations[id]!.screen!),
                ),
              ],
            ),
        ],
      ),
      GoRoute(
        path: '${Routes.conversations}/:id/terminal',
        builder: (context, state) {
          final id = state.pathParameters['id']!;
          return TerminalConversationPage(key: ValueKey(id), id: id);
        },
      ),
      GoRoute(
        path: '${Routes.conversations}/:id',
        builder: (context, state) {
          final id = state.pathParameters['id']!;
          return ChatPage(key: ValueKey(id), id: id);
        },
      ),
      GoRoute(
        path: '${Routes.collaboration}/items/:id',
        builder: (context, state) {
          final id = state.pathParameters['id']!;
          return WorkItemScreen(
            key: ValueKey(id),
            id: id,
            exportFile: exportFile,
          );
        },
      ),
      GoRoute(
        path: '${Routes.workflow}/pipeline-runs/:id',
        builder: (context, state) {
          final id = state.pathParameters['id']!;
          return PipelineRunScreen(key: ValueKey(id), id: id);
        },
      ),
      GoRoute(
        path: '${Routes.workflow}/executions/:id',
        builder: (context, state) {
          final id = state.pathParameters['id']!;
          return WorkflowExecutionScreen(key: ValueKey(id), id: id);
        },
      ),
      GoRoute(
        path: '${Routes.hosts}/:id',
        builder: (context, state) {
          final id = state.pathParameters['id']!;
          return HostDetailScreen(key: ValueKey(id), id: id);
        },
      ),
      GoRoute(
        path: '${Routes.hosts}/:id/terminal',
        builder: (context, state) {
          final id = state.pathParameters['id']!;
          return HostTerminalScreen(
            key: ValueKey(id),
            id: id,
            terminalBuilder: (context, port) => LiveTerminal(port: port),
          );
        },
      ),
      GoRoute(
        path: Routes.notifications,
        builder: (context, state) =>
            NotificationInboxScreen(onOpen: (_, route) => context.push(route)),
      ),
      GoRoute(
        path: Routes.account,
        builder: (context, state) => const AccountScreen(),
      ),
      GoRoute(
        path: Routes.security,
        builder: (context, state) => const SecurityScreen(),
      ),
      GoRoute(
        path: Routes.appearance,
        builder: (context, state) => Consumer(
          builder: (context, ref, _) => AppearanceScreen(
            controller: services.theme,
            tabs: destinations(context, ref.watch(activeWorkspaceProvider)),
          ),
        ),
      ),
    ],
  );
}

NavigationLayout _layout(AppServices services, List<AppTab> tabs) =>
    navigationLayout(
      services.theme.order,
      tabs.where((t) => t.available && t.permitted).map((t) => t.id),
    );

class _Shell extends ConsumerWidget {
  const _Shell({
    required this.services,
    required this.branches,
    required this.shell,
  });
  final AppServices services;
  final List<String> branches;
  final StatefulNavigationShell shell;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final tabs = destinations(context, ref.watch(activeWorkspaceProvider));
    return ListenableBuilder(
      listenable: services.theme,
      builder: (context, _) {
        final byId = {for (final tab in tabs) tab.id: tab};
        final layout = _layout(services, tabs);
        final current = branches[shell.currentIndex];
        final visible = [
          for (final id in layout.bottom)
            id == Routes.more
                ? AppTab(
                    id: id,
                    label: AppStrings.of(context).t('mobile.more'),
                    icon: Icons.more_horiz,
                    available: true,
                    permitted: true,
                  )
                : byId[id]!,
        ];
        if (services.session.workspace == null && current != Routes.more) {
          final t = AppStrings.of(context).t;
          return AppScaffold(
            body: Center(
              child: SingleChildScrollView(
                padding: const EdgeInsets.all(24),
                child: Column(
                  spacing: 16,
                  children: [
                    EmptyState(
                      title: t('mobile.noWorkspace'),
                      message: t('mobile.noWorkspaceHint'),
                    ),
                    AppButton(
                      label: t('common.retry'),
                      onPressed: services.session.revalidate,
                    ),
                  ],
                ),
              ),
            ),
            tabs: visible,
            selectedTab: current,
            onTabSelected: (id) => shell.goBranch(branches.indexOf(id)),
          );
        }
        final first = layout.bottom.first;
        final parent = layout.bottom.contains(current)
            ? (current == first ? null : first)
            : Routes.more;
        final page = AppScaffold(
          body: shell,
          tabs: visible,
          // A page reached through More keeps More highlighted.
          selectedTab: layout.bottom.contains(current) ? current : Routes.more,
          onTabSelected: (id) {
            final index = branches.indexOf(id);
            shell.goBranch(index, initialLocation: index == shell.currentIndex);
          },
        );
        // Back walks up to the tab a page came from before it leaves the app.
        return PopScope<Object?>(
          canPop: parent == null,
          onPopInvokedWithResult: (popped, _) {
            if (!popped) shell.goBranch(branches.indexOf(parent!));
          },
          child: page,
        );
      },
    );
  }
}

class _More extends ConsumerWidget {
  const _More({required this.services});
  final AppServices services;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final tabs = destinations(context, ref.watch(activeWorkspaceProvider));
    return ListenableBuilder(
      listenable: services.theme,
      builder: (context, _) {
        final byId = {for (final tab in tabs) tab.id: tab};
        return MoreScreen(
          overflow: [
            for (final id in _layout(services, tabs).overflow) byId[id]!,
          ],
          onSelected: (id) => context.go(id),
          onSwitchWorkspace: () => _chooseWorkspace(context),
          onLanguage: () => _chooseLanguage(context),
          version:
              clientVersion(injectedVersion) ??
              AppStrings.of(context).t('mobile.updates.unknown'),
          onVersion: () {
            final id = services.session.serverId;
            services.updates.select(id == null ? null : services.client(id));
            services.updates.show(context);
          },
        );
      },
    );
  }

  Future<void> _chooseWorkspace(BuildContext context) async {
    final session = services.session;
    final id = await _choose<String>(
      context,
      title: 'mobile.switchWorkspace',
      options: {
        for (final w in session.identity?.workspaces ?? const <Workspace>[])
          w.id: w.name,
      },
      selected: session.workspace?.id,
    );
    if (id != null) await session.selectWorkspace(id.$1);
  }

  Future<void> _chooseLanguage(BuildContext context) async {
    const names = {
      'en-US': 'English',
      'zh-CN': '简体中文',
      'zh-TW': '繁體中文',
      'ja-JP': '日本語',
      'ko-KR': '한국어',
      'ms-MY': 'Bahasa Melayu',
    };
    final locale = await _choose<Locale?>(
      context,
      title: 'mobile.language',
      options: {
        null: AppStrings.of(context).t('mobile.system'),
        for (final l in AppStrings.supportedLocales)
          l: names[l.toLanguageTag()]!,
      },
      selected: services.locale.locale,
    );
    if (locale != null) await services.locale.choose(locale.$1);
  }
}

/// Null when dismissed; the record tells a chosen null value apart from that.
Future<(T,)?> _choose<T>(
  BuildContext context, {
  required String title,
  required Map<T, String> options,
  required T? selected,
}) => AppSheet.show<(T,)>(
  context,
  child: Builder(
    builder: (sheet) => Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.all(12),
          child: Text(AppStrings.of(sheet).t(title), style: AppType.title),
        ),
        for (final MapEntry(:key, :value) in options.entries)
          Semantics(
            selected: key == selected,
            button: true,
            child: ListRow(
              title: value,
              trailing: key == selected ? const Icon(Icons.check) : null,
              onTap: () => Navigator.pop(sheet, (key,)),
            ),
          ),
      ],
    ),
  ),
);
