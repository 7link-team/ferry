import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../contracts/api.dart';
import '../../contracts/json.dart';
import '../../contracts/providers.dart';
import '../../core/design/design.dart';
import 'push.dart';
export 'push.dart';
part 'settings.dart';

String _label(BuildContext context, String key) =>
    AppStrings.of(context).t('mobile.notify.$key');
String _error(Object e) => switch (e) {
  ApiException(code: 'permission') => 'mobile.notify.denied',
  ApiException(kind: ApiErrorKind.network || ApiErrorKind.timeout) =>
    'mobile.offline',
  ApiException(kind: ApiErrorKind.unauthorized) => 'mobile.expired',
  ApiException(kind: ApiErrorKind.forbidden) => 'mobile.forbidden',
  ApiException(kind: ApiErrorKind.notFound) => 'mobile.notify.expired',
  ApiException(kind: ApiErrorKind.conflict) => 'mobile.notify.changed',
  ApiException(kind: ApiErrorKind.invalid) => 'mobile.notify.invalid',
  ApiException(kind: ApiErrorKind.unavailable) => 'mobile.notify.unavailable',
  _ => 'mobile.failed',
};

final notificationUnreadProvider = FutureProvider.autoDispose
    .family<int, ServerScope>((ref, scope) async {
      final count = await ref
          .watch(apiClientProvider(scope.serverId))
          .get('/workspaces/${scope.workspaceId}/notification-inbox-count/1');
      return count['unread'] as int;
    });

final _pageProvider = FutureProvider.autoDispose
    .family<
      Json,
      ({ServerScope scope, int page, bool unread, String? category})
    >((ref, filter) {
      return ref
          .watch(apiClientProvider(filter.scope.serverId))
          .get(
            '/workspaces/${filter.scope.workspaceId}/notification-inbox',
            query: {
              'page': '${filter.page}',
              'page_size': '20',
              if (filter.unread) 'unread': 'true',
              if (filter.category != null) 'category': filter.category!,
            },
          );
    });

final _sessionProvider = StreamProvider.autoDispose.family<SessionState, String>(
  (ref, id) => ref.watch(authRepositoryProvider).watch(id),
);
final _machineJoinProvider = FutureProvider.autoDispose
    .family<List<Json>, ServerScope>((ref, scope) async {
      final data = await ref
          .watch(apiClientProvider(scope.serverId))
          .get('/platform/machine-join-alerts');
      return asJsonList(data['items']);
    });

void _invalidate(WidgetRef ref, ServerScope scope) {
  ref.invalidate(notificationUnreadProvider(scope));
  ref.invalidate(_pageProvider);
  ref.invalidate(_machineJoinProvider(scope));
}

class NotificationHost extends ConsumerStatefulWidget {
  const NotificationHost({
    super.key,
    required this.child,
    required this.unlock,
    required this.onOpen,
    required this.refreshBusiness,
  });
  final Widget child;
  final UnlockNotification unlock;
  final OpenNotification onOpen;
  final VoidCallback refreshBusiness;
  @override
  ConsumerState<NotificationHost> createState() => _HostState();
}

class _HostState extends ConsumerState<NotificationHost> {
  late final AppLifecycleListener lifecycle;
  late final StreamSubscription<Json> taps;
  @override
  void initState() {
    super.initState();
    lifecycle = AppLifecycleListener(onResume: _refresh);
    final manager = ref.read(pushManagerProvider);
    taps = manager.channel.taps.listen((packet) async {
      try {
        await manager.open(
          packet,
          (scope) async {
            if (!await widget.unlock(scope) || !mounted) return false;
            final session = ref
                .read(authRepositoryProvider)
                .current(scope.serverId);
            return session is SessionActive &&
                session.identity.userId == scope.userId &&
                session.identity.workspaces.any(
                  (w) => w.id == scope.workspaceId,
                );
          },
          widget.onOpen,
          onStale: _refresh,
        );
      } catch (_) {
        _refresh();
      }
    });
    ref.listenManual(
      activeScopeProvider,
      (_, scope) => scheduleMicrotask(_refresh),
      fireImmediately: true,
    );
    ref.listenManual(onlineProvider, (prev, next) {
      if (next.value == true && prev?.value == false) _refresh();
    });
  }

  void _refresh() {
    if (!mounted) return;
    final scope = ref.read(activeScopeProvider);
    if (scope == null || ref.read(onlineProvider).value == false) return;
    _invalidate(ref, scope);
    widget.refreshBusiness();
    final push = ref.read(pushManagerProvider);
    if (!push.busy) unawaited(push.refresh().catchError((Object _) {}));
  }

  @override
  void dispose() {
    lifecycle.dispose();
    taps.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => widget.child;
}

class NotificationInboxScreen extends ConsumerWidget {
  const NotificationInboxScreen({super.key, required this.onOpen});
  final OpenNotification onOpen;
  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final scope = ref.watch(activeScopeProvider);
    if (scope == null) {
      return AppScaffold(
        body: Text(AppStrings.of(context).t('mobile.expired')),
      );
    }
    return _Inbox(key: ValueKey(scope), scope: scope, onOpen: onOpen);
  }
}

class _Inbox extends ConsumerStatefulWidget {
  const _Inbox({super.key, required this.scope, required this.onOpen});
  final ServerScope scope;
  final OpenNotification onOpen;
  @override
  ConsumerState<_Inbox> createState() => _InboxState();
}

class _InboxState extends ConsumerState<_Inbox> {
  int page = 1;
  // [busy] blocks a second action; [asking] is the part spent in a dialog,
  // where nothing runs yet and no progress may show.
  bool unread = false, busy = false, asking = false;
  String? category;
  Json? detail;
  ServerScope get scope => widget.scope;
  String get path => '/workspaces/${scope.workspaceId}/notification-inbox';
  ApiClient get api => ref.read(apiClientProvider(scope.serverId));
  bool get current => mounted && ref.read(activeScopeProvider) == scope;
  void reload() {
    if (current) {
      setState(() => detail = null);
      _invalidate(ref, scope);
    }
  }

  Future<void> execute(Future<void> Function() task) async {
    if (busy || !current) return;
    setState(() => busy = true);
    try {
      await task();
    } catch (e) {
      if (mounted && current) {
        if (e is ApiException &&
            [ApiErrorKind.forbidden, ApiErrorKind.notFound].contains(e.kind)) {
          reload();
        }
        Toast.show(context, AppStrings.of(context).t(_error(e)));
      }
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Future<bool> confirm(bool all) async {
    final t = AppStrings.of(context).t;
    setState(() => asking = true);
    final answer = await showDialog<bool>(
      context: context,
      builder: (c) => AlertDialog(
        scrollable: true,
        title: Text(_label(c, all ? 'confirmReadAll' : 'confirmDelete')),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(c, false),
            child: Text(t('common.cancel')),
          ),
          AppButton(
            label: all ? _label(c, 'readAll') : t('common.delete'),
            onPressed: () => Navigator.pop(c, true),
          ),
        ],
      ),
    );
    if (mounted) setState(() => asking = false);
    return answer == true;
  }

  Future<void> mark([String? id]) async {
    if (id == null && !await confirm(true)) return;
    if (!current) return;
    await api.send(
      'POST',
      '$path-reads',
      body: id == null
          ? {'all': true}
          : {
              'ids': [id],
            },
    );
    if (current) {
      _invalidate(ref, scope);
      if (id == null) setState(() => page = 1);
    }
  }

  Future<void> remove(String id) async {
    if (!await confirm(false) || !current) return;
    await api.send('DELETE', '$path/$id');
    if (current) reload();
  }

  Future<void> select(String id) async {
    final item = await api.get('$path/$id');
    if (!current || item['id'] != id) return;
    setState(() => detail = item);
    if (item['read_at'] == null) await mark(id);
  }

  Future<void> openTarget(String id) async {
    final latest = await api.get('$path/$id');
    if (!current || latest['id'] != id) return;
    final destination = notificationRoute(latest);
    if (destination == null) {
      reload();
      return;
    }
    widget.onOpen(scope, destination);
  }

  Widget actions(Json item, {bool expanded = false}) {
    final t = AppStrings.of(context).t;
    final id = item['id'] as String;
    final route = notificationRoute(item);
    return Wrap(
      children: [
        if (expanded && route != null)
          AppButton(
            label: _label(context, 'open'),
            onPressed: busy ? null : () => execute(() => openTarget(id)),
          ),
        if (!expanded && item['read_at'] == null)
          IconButton(
            tooltip: _label(context, 'markRead'),
            onPressed: busy ? null : () => execute(() => mark(id)),
            icon: const Icon(Icons.done),
          ),
        IconButton(
          tooltip: t('common.delete'),
          onPressed: busy ? null : () => execute(() => remove(id)),
          icon: const Icon(Icons.delete_outline),
        ),
      ],
    );
  }

  Widget row(Json item) {
    final date = DateTime.fromMillisecondsSinceEpoch(
      item['created_at'] as int,
    ).toLocal();
    final isNew = item['read_at'] == null;
    return AppCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Semantics(
            button: true,
            child: InkWell(
              onTap: busy ? null : () => execute(() => select(item['id'])),
              child: ConstrainedBox(
                constraints: const BoxConstraints(minHeight: 48),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    if (isNew)
                      Text(
                        _label(context, 'unread'),
                        style: TextStyle(color: AppTokens.of(context).primary),
                      ),
                    Text(
                      item['title'],
                      style: AppType.title,
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                    ),
                    Text(
                      item['body'],
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                      style: AppType.subtitle,
                    ),
                    Text(formatMoment(context, date), style: AppType.time),
                  ],
                ),
              ),
            ),
          ),
          Align(alignment: Alignment.centerRight, child: actions(item)),
        ],
      ),
    );
  }

  Widget selected(Json item) => ListView(
    padding: const EdgeInsets.all(16),
    children: [
      Align(
        alignment: Alignment.centerLeft,
        child: BackButton(onPressed: () => setState(() => detail = null)),
      ),
      Text(item['title'], style: AppType.title),
      const SizedBox(height: 12),
      Text(item['body']),
      const SizedBox(height: 16),
      actions(item, expanded: true),
    ],
  );
  Widget machineJoins(AsyncValue<List<Json>> result) {
    final t = AppStrings.of(context).t;
    final title = t('common-domain.cluster.machineJoined');
    return result.when(
      loading: () => LinearProgressIndicator(semanticsLabel: t('common.loading')),
      error: (error, _) => error is ApiException &&
              [ApiErrorKind.unauthorized, ApiErrorKind.forbidden].contains(error.kind)
          ? const SizedBox.shrink()
          : ErrorState(message: t(_error(error)), onRetry: reload),
      data: (items) => items.isEmpty
          ? const SizedBox.shrink()
          : ExpansionTile(
              title: Text(title),
              initiallyExpanded: true,
              children: [
                for (final item in items)
                  ListTile(
                    title: Text(item['name']?.toString() ?? ''),
                    subtitle: Text(
                      [
                        if (item['created_at'] case final int timestamp)
                          formatMoment(
                            context,
                            DateTime.fromMillisecondsSinceEpoch(timestamp).toLocal(),
                          ),
                        if (item['fingerprint'] case final String fingerprint)
                          fingerprint,
                      ].join(' · '),
                    ),
                  ),
              ],
            ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final offline = ref.watch(onlineProvider).value == false;
    final filter = (
      scope: scope,
      page: page,
      unread: unread,
      category: category,
    );
    final result = ref.watch(_pageProvider(filter));
    ref.listen(onlineProvider, (old, next) {
      if (old?.value == false && next.value == true) reload();
    });
    final count = ref.watch(notificationUnreadProvider(scope));
    final session = ref.watch(_sessionProvider(scope.serverId)).value;
    final joins = !offline &&
            session is SessionActive &&
            session.identity.userId == scope.userId &&
            session.identity.clusterMachineAlerts
        ? ref.watch(_machineJoinProvider(scope))
        : null;
    final denied = [result.error, count.error].any(
      (e) =>
          e is ApiException &&
          [ApiErrorKind.forbidden, ApiErrorKind.unauthorized].contains(e.kind),
    );
    final wide = MediaQuery.sizeOf(context).width >= 1200;
    final rows = asJsonList(result.value?['items']);
    final total = result.value?['total'] as int? ?? 0;
    final pages = ((total + 19) ~/ 20).clamp(1, 1 << 60);
    if (result.hasValue && !result.isLoading && page > pages) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && page > pages) setState(() => page = pages);
      });
    }
    final local = MaterialLocalizations.of(context);
    final list = Column(
      children: [
        if (busy && !asking || result.isLoading)
          LinearProgressIndicator(semanticsLabel: t('common.loading')),
        Expanded(
          child: ListView.builder(
            key: PageStorageKey(filter),
            padding: const EdgeInsets.all(12),
            itemCount: rows.length + 1,
            itemBuilder: (c, i) {
              if (i > 0) {
                return Padding(
                  padding: const EdgeInsets.only(bottom: 8),
                  child: row(rows[i - 1]),
                );
              }
              return Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    _label(context, 'inbox'),
                    style: Theme.of(context).textTheme.headlineSmall,
                  ),
                  if (joins != null) machineJoins(joins),
                  if (count.hasValue)
                    Text(
                      '${_label(context, 'unread')} · ${count.value}',
                      style: AppType.title,
                    ),
                  if (count.hasError) Text(t(_error(count.error!))),
                  Wrap(
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      FilterChip(
                        label: Text(_label(context, 'unread')),
                        selected: unread,
                        onSelected: busy
                            ? null
                            : (v) => setState(() {
                                unread = v;
                                page = 1;
                                detail = null;
                              }),
                      ),
                      PopupMenuButton<String>(
                        tooltip: _label(context, 'categories'),
                        icon: const Icon(Icons.filter_list),
                        onSelected: busy
                            ? null
                            : (v) => setState(() {
                                category = v == 'all' ? null : v;
                                page = 1;
                                detail = null;
                              }),
                        enabled: !busy,
                        itemBuilder: (c) => [
                          for (final k in ['all', ...categories])
                            PopupMenuItem(value: k, child: Text(_label(c, k))),
                        ],
                      ),
                      IconButton(
                        tooltip: _label(context, 'readAll'),
                        icon: const Icon(Icons.done_all),
                        onPressed: busy || count.value == 0
                            ? null
                            : () => execute(() => mark()),
                      ),
                    ],
                  ),
                  if (category != null) Text(_label(context, category!)),
                  if (rows.isEmpty && !result.isLoading)
                    EmptyState(title: t('mobile.empty')),
                ],
              );
            },
          ),
        ),
        Row(
          mainAxisAlignment: MainAxisAlignment.center,
          children: [
            IconButton(
              tooltip: local.previousPageTooltip,
              icon: const Icon(Icons.chevron_left),
              onPressed: busy || page <= 1
                  ? null
                  : () => setState(() {
                      page--;
                      detail = null;
                    }),
            ),
            Flexible(child: Text('$page / $pages')),
            IconButton(
              tooltip: local.nextPageTooltip,
              icon: const Icon(Icons.chevron_right),
              onPressed: busy || page >= pages
                  ? null
                  : () => setState(() {
                      page++;
                      detail = null;
                    }),
            ),
          ],
        ),
      ],
    );
    final failure = offline
        ? 'mobile.offline'
        : denied
        ? _error(result.error ?? count.error!)
        : result.hasError
        ? (result.error is ApiException &&
                  (result.error as ApiException).kind == ApiErrorKind.notFound
              ? 'mobile.notify.oldServer'
              : _error(result.error!))
        : null;
    final show = detail != null && failure == null;
    return PopScope(
      canPop: !show || wide,
      onPopInvokedWithResult: (popped, _) {
        if (!popped && mounted) setState(() => detail = null);
      },
      child: Scaffold(
        appBar: AppBar(
          centerTitle: false,
          title: Text(t('mobile.notifications'), style: AppType.title),
          leading: show && !wide
              ? BackButton(onPressed: () => setState(() => detail = null))
              : null,
          actions: [
            IconButton(
              tooltip: t('common.refresh'),
              onPressed: busy ? null : reload,
              icon: const Icon(Icons.refresh),
            ),
            if (!denied)
              IconButton(
                tooltip: _label(context, 'settings'),
                onPressed: busy
                    ? null
                    : () => Navigator.push(
                        context,
                        MaterialPageRoute<void>(
                          builder: (_) => const NotificationSettingsScreen(),
                        ),
                      ),
                icon: const Icon(Icons.settings_outlined),
              ),
          ],
        ),
        body: SafeArea(
          child: Center(
            child: ConstrainedBox(
              constraints: BoxConstraints(maxWidth: wide ? 1120 : 720),
              child: failure != null
                  ? ListView(
                      children: [
                        if (joins != null) machineJoins(joins),
                        ErrorState(message: t(failure), onRetry: reload),
                      ],
                    )
                  : wide
                  ? Row(
                      children: [
                        Expanded(child: list),
                        const VerticalDivider(),
                        Expanded(
                          child: show
                              ? selected(detail!)
                              : EmptyState(title: _label(context, 'inbox')),
                        ),
                      ],
                    )
                  : IndexedStack(
                      index: show ? 1 : 0,
                      children: [list, if (show) selected(detail!)],
                    ),
            ),
          ),
        ),
      ),
    );
  }
}
