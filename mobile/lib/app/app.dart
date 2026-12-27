import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../contracts/api.dart';
import '../contracts/providers.dart';
import '../core/design/design.dart';
import '../features/auth/login_screen.dart';
import '../features/notifications/notifications.dart';
import '../features/security/app_lock.dart';
import 'bootstrap.dart';
import 'router.dart';

class ClientApp extends ConsumerStatefulWidget {
  const ClientApp({super.key, required this.services});
  final AppServices services;
  @override
  ConsumerState<ClientApp> createState() => _ClientAppState();
}

class _ClientAppState extends ConsumerState<ClientApp>
    with WidgetsBindingObserver {
  late final GoRouter router = buildRouter(widget.services);

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    widget.services.session.addListener(_selectServer);
    widget.services.updates.prompt = () {
      final context = router.routerDelegate.navigatorKey.currentContext;
      if (context != null) unawaited(widget.services.updates.show(context));
    };
    _selectServer();
  }

  String? _selected;
  void _selectServer() {
    final services = widget.services;
    final id = services.session.serverId;
    if (_selected == id) return;
    if (_selected != null && services.servers.byId(_selected!) != null) {
      services.client(_selected!).resetReport();
    }
    _selected = id;
    services.updates.select(id == null ? null : services.client(id));
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    widget.services.session.removeListener(_selectServer);
    widget.services.updates.prompt = null;
    router.dispose();
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    switch (state) {
      case AppLifecycleState.resumed:
        // First renew a sign-in that ran out meanwhile, then let polls start.
        widget.services.touched();
        ref.read(foregroundProvider.notifier).set(true);
      case AppLifecycleState.hidden || AppLifecycleState.paused:
        ref.read(foregroundProvider.notifier).set(false);
      case AppLifecycleState.inactive || AppLifecycleState.detached:
        break;
    }
  }

  /// The way out when the device check no longer works: the same account signs
  /// in again. Nothing is cleared, so drafts survive.
  Future<bool> _signInAgain(BuildContext context) async {
    final session = widget.services.session;
    final server = session.serverId;
    if (server == null) return false;
    final before = session.identity?.userId;
    final done = await Navigator.of(context).push<bool>(
      MaterialPageRoute(
        builder: (context) => LoginScreen(
          serverId: server,
          onSignedIn: () => Navigator.of(context).pop(true),
        ),
      ),
    );
    if (done != true || !await session.activate(server)) return false;
    return before == null || session.identity?.userId == before;
  }

  /// Before a tapped notification is resolved: unlocked, and on the server,
  /// account and workspace it belongs to. Anything else opens nothing.
  Future<bool> _prepare(ServerScope scope) async {
    if (ref.read(appLockProvider).locked) {
      final opened = Completer<void>();
      final sub = ref.listenManual(appLockProvider, (_, lock) {
        if (!lock.locked && !opened.isCompleted) opened.complete();
      });
      try {
        await opened.future;
      } finally {
        sub.close();
      }
    }
    final session = widget.services.session;
    if (session.scope != scope) {
      if (session.serverId != scope.serverId &&
          !await session.activate(scope.serverId)) {
        return false;
      }
      if (session.identity?.userId != scope.userId) return false;
      await session.selectWorkspace(scope.workspaceId);
    }
    return mounted && session.scope == scope;
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: Listenable.merge([
      widget.services.theme,
      widget.services.locale,
    ]),
    builder: (context, _) => MaterialApp.router(
      routerConfig: router,
      // Android asks beforehand who handles back. A tab's own navigator answers
      // "nobody" for its first page and would close the app although the shell
      // still has a tab to return to. Unhandled back still leaves the app.
      onNavigationNotification: (_) {
        SystemNavigator.setFrameworkHandlesBack(true);
        return true;
      },
      onGenerateTitle: (context) => AppStrings.of(context).t('mobile.inbox'),
      debugShowCheckedModeBanner: false,
      theme: buildTheme(widget.services.theme.style, Brightness.light),
      darkTheme: buildTheme(widget.services.theme.style, Brightness.dark),
      themeMode: widget.services.theme.mode,
      locale: widget.services.locale.locale,
      supportedLocales: AppStrings.supportedLocales,
      localizationsDelegates: GlobalMaterialLocalizations.delegates,
      builder: (context, child) => Listener(
        behavior: HitTestBehavior.translucent,
        onPointerDown: (_) => widget.services.touched(),
        child: AppLock(
          onSignIn: _signInAgain,
          child: NotificationHost(
            unlock: _prepare,
            onOpen: (_, route) => router.push(route),
            refreshBusiness: () {
              final scope = widget.services.session.scope;
              if (scope == null) return;
              ref
                  .read(inboxRepositoryProvider(scope))
                  .refresh()
                  .catchError((Object _) {});
            },
            child: child!,
          ),
        ),
      ),
    ),
  );
}

class StartFailureApp extends StatelessWidget {
  const StartFailureApp({super.key, required this.onRetry});
  final VoidCallback onRetry;
  @override
  Widget build(BuildContext context) => MaterialApp(
    debugShowCheckedModeBanner: false,
    theme: buildTheme(AppStyle.modern, Brightness.light),
    darkTheme: buildTheme(AppStyle.modern, Brightness.dark),
    supportedLocales: AppStrings.supportedLocales,
    localizationsDelegates: GlobalMaterialLocalizations.delegates,
    home: Builder(
      builder: (context) => AppScaffold(
        body: Center(
          child: ErrorState(
            message: AppStrings.of(context).t('mobile.storageUnavailable'),
            onRetry: onRetry,
          ),
        ),
      ),
    ),
  );
}
