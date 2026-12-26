import 'dart:async';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import '../../contracts/api.dart';
import '../../contracts/providers.dart';
import '../../core/design/design.dart';
import 'ops.dart';

String label(BuildContext context, String key) => AppStrings.of(context).t(key);
String stateLabel(BuildContext context, String state) {
  final key = switch (state) {
    'queued' ||
    'cancelling' ||
    'running' ||
    'approved' ||
    'succeeded' ||
    'failed' ||
    'cancelled' ||
    'skipped' => 'common-domain.state.$state',
    'timed_out' => 'common-domain.state.timedOut',
    'waiting' => 'common-domain.state.waitingApproval',
    'pending' => 'common-domain.state.waitingConcurrency',
    'firing' || 'recovered' => 'common-domain.dashboard.$state',
    'online' || 'offline' => 'mobile.$state',
    _ => null,
  };
  return key == null ? state : label(context, key);
}

String age(BuildContext context, DateTime at) {
  final elapsed = at.isAfter(DateTime.now())
      ? Duration.zero
      : DateTime.now().difference(at);
  return AppStrings.of(context).t('common-domain.duration.hours', {
    'hours': elapsed.inHours,
    'minutes': elapsed.inMinutes % 60,
    'seconds': elapsed.inSeconds % 60,
  });
}

class OpsShell extends ConsumerStatefulWidget {
  const OpsShell({
    super.key,
    required this.title,
    required this.permissions,
    required this.body,
    this.root = false,
  });
  final String title;
  final bool root;
  final Set<String> permissions;
  final Widget Function(OpsRepository, Set<String>, bool, String) body;
  @override
  ConsumerState<OpsShell> createState() => _OpsShellState();
}

class _OpsShellState extends ConsumerState<OpsShell> {
  ServerScope? origin;
  @override
  Widget build(BuildContext context) {
    final scope = ref.watch(activeScopeProvider);
    origin ??= scope;
    final workspace = ref.watch(activeWorkspaceProvider);
    final rights = workspace?.permissions ?? <String>{};
    final online = ref.watch(onlineProvider);
    Widget content;
    if (scope == null ||
        workspace == null ||
        workspace.id != scope.workspaceId ||
        (!widget.root && origin != scope) ||
        !widget.permissions.any(rights.contains)) {
      content = EmptyState(title: label(context, 'mobile.forbidden'));
    } else if (online.isLoading && !online.hasValue) {
      content = const Center(child: CircularProgressIndicator());
    } else {
      final client = ref.watch(apiClientProvider(scope.serverId));
      final store = ref.watch(localStoreProvider);
      return KeyedSubtree(
        key: ValueKey((scope, client, (rights.toList()..sort()).join(','))),
        child: widget.body(
          OpsRepository(
            client,
            store,
            scope,
            beforeAllow: ref.read(approvalGateProvider),
          ),
          rights,
          online.value == true,
          widget.title,
        ),
      );
    }
    return AppScaffold(
      appBar: pageHeader(
        context,
        !widget.root && origin != scope
            ? label(context, 'mobile.forbidden')
            : widget.title,
      ),
      body: content,
    );
  }
}

typedef Loader<T> =
    Future<T> Function(OpsRepository repo, int page, bool Function() visible);

class OpsView<T extends Object> extends StatefulWidget {
  const OpsView({
    super.key,
    required this.repo,
    required this.online,
    required this.load,
    required this.render,
    this.poll,
    this.compact,
    this.title,
    this.filters,
    this.canCache = false,
  }) : assert(compact != null || title != null);
  final String? title;
  final Widget? filters;
  final Widget Function(T?)? compact;
  final OpsRepository repo;
  final bool online, canCache;
  final Loader<T> load;
  final Duration? Function(T)? poll;
  final Widget Function(BuildContext, T, OpsViewState<T>) render;
  @override
  State<OpsView<T>> createState() => OpsViewState<T>();
}

class OpsViewState<T extends Object> extends State<OpsView<T>>
    with WidgetsBindingObserver {
  late final repo = widget.repo;
  int page = 1;
  bool busy = false, reading = false, _current = false, _queued = false;
  bool _foreground =
      WidgetsBinding.instance.lifecycleState == null ||
      WidgetsBinding.instance.lifecycleState == AppLifecycleState.resumed;
  Timer? timer;
  T? data;
  String? error, notice;
  bool get visible => mounted && _current && _foreground;
  bool get writable =>
      widget.online &&
      !busy &&
      !repo.locked &&
      error == null &&
      !(data is OpsPage && (data as OpsPage).cachedAt != null);
  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final next =
        TickerMode.valuesOf(context).enabled &&
        (ModalRoute.isCurrentOf(context) ?? true);
    if (next == _current) return;
    _current = next;
    _wake();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    _foreground = state == AppLifecycleState.resumed;
    _wake();
  }

  @override
  void didUpdateWidget(covariant OpsView<T> oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.online != widget.online) {
      data = null;
      _wake();
    }
  }

  void _wake() {
    timer?.cancel();
    if (visible && !busy) scheduleMicrotask(refresh);
  }

  @override
  void dispose() {
    timer?.cancel();
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  Future<void> refresh() async {
    if (!visible || busy) return;
    if (reading) {
      _queued = true;
      return;
    }
    timer?.cancel();
    final online = widget.online;
    reading = true;
    try {
      if (!online && !widget.canCache) {
        throw const ApiException(ApiErrorKind.network);
      }
      final next = await widget.load(
        repo,
        page,
        () => visible && widget.online == online,
      );
      if (!visible || widget.online != online) return;
      data = next;
      error = null;
      final interval = widget.poll?.call(next);
      if (visible && online && interval != null) {
        timer = Timer(interval, refresh);
      }
    } catch (e) {
      if (mounted) {
        error = errorLabel(e);
        data = null;
      }
    } finally {
      reading = false;
      if (mounted) setState(() {});
      if (_queued) {
        _queued = false;
        scheduleMicrotask(refresh);
      }
    }
  }

  void move(int value) {
    if (reading || busy) return;
    setState(() {
      page = value;
      data = null;
      notice = null;
    });
    refresh();
  }

  Future<void> confirm({
    required String title,
    required String summary,
    required OpsAction action,
    void Function(OpsRow)? onSuccess,
    VoidCallback? onUncertain,
  }) async {
    if (!writable || !visible) return;
    setState(() {
      busy = true;
      notice = null;
    });
    timer?.cancel();
    try {
      final yes = await showDialog<bool>(
        context: context,
        useRootNavigator: false,
        builder: (ctx) => AlertDialog(
          scrollable: true,
          title: Text(title),
          content: Text(summary),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(ctx, false),
              child: Text(label(ctx, 'common.cancel')),
            ),
            AppButton(
              label: label(ctx, 'mobile.confirm'),
              onPressed: () => Navigator.pop(ctx, true),
            ),
          ],
        ),
      );
      if (!mounted || yes != true || !widget.online || !_foreground) return;
      final result = await repo.submit(action);
      if (mounted && result != null) onSuccess?.call(result);
    } catch (e) {
      if (e is ApiException &&
          !e.maybeDelivered &&
          !{ApiErrorKind.network, ApiErrorKind.timeout}.contains(e.kind)) {
        notice = errorLabel(e);
      } else {
        notice = 'mobile.unknownResult';
        onUncertain?.call();
      }
    } finally {
      if (mounted) {
        setState(() {
          busy = false;
        });
        await refresh();
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final value = data;
    if (widget.compact != null) return widget.compact!(value);
    final list = value is OpsPage ? value : null;
    final cached = list?.cachedAt;
    final message = notice;
    final t = AppStrings.of(context).t;
    final controls = <Widget>[
      if (cached != null)
        Text(
          '${t('mobile.offline')} · ${t('mobile.readOnly')} · ${age(context, cached)}',
        ),
      if (message != null) Semantics(liveRegion: true, child: Text(t(message))),
      if (list != null && list.total > 25) ...[
        IconButton(
          tooltip: t('common-domain.table.previous'),
          onPressed: page > 1 ? () => move(page - 1) : null,
          icon: const Icon(Icons.chevron_left),
        ),
        Text('$page / ${(list.total / 25).ceil()}'),
        IconButton(
          tooltip: t('common-domain.table.next'),
          onPressed: page * 25 < list.total ? () => move(page + 1) : null,
          icon: const Icon(Icons.chevron_right),
        ),
      ],
    ];
    return AppScaffold(
      appBar: pageHeader(
        context,
        widget.title!,
        showRefresh: true,
        onRefresh: busy ? null : refresh,
      ),
      body: Column(
        children: [
          if (controls.isNotEmpty || widget.filters != null)
            ConstrainedBox(
              constraints: BoxConstraints(
                maxHeight: MediaQuery.sizeOf(context).height * .28,
              ),
              child: SingleChildScrollView(
                padding: const EdgeInsets.symmetric(
                  horizontal: 12,
                  vertical: 8,
                ),
                child: Column(
                  children: [
                    ?widget.filters,
                    if (controls.isNotEmpty)
                      Wrap(
                        crossAxisAlignment: WrapCrossAlignment.center,
                        children: controls,
                      ),
                  ],
                ),
              ),
            ),
          Expanded(
            child: RefreshIndicator(
              onRefresh: refresh,
              child: value != null
                  ? widget.render(context, value, this)
                  : error != null
                  ? SingleChildScrollView(
                      physics: const AlwaysScrollableScrollPhysics(),
                      child: ErrorState(message: t(error!), onRetry: refresh),
                    )
                  : const Center(child: CircularProgressIndicator()),
            ),
          ),
        ],
      ),
    );
  }
}

Widget opsList(
  BuildContext context,
  OpsPage page,
  Widget Function(OpsRow) row, {
  List<Widget> header = const [],
}) {
  final items = page.items;
  return ListView.builder(
    key: ValueKey(page.page),
    physics: const AlwaysScrollableScrollPhysics(),
    padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
    itemCount: header.length + (items.isEmpty ? 1 : items.length),
    itemBuilder: (ctx, i) => i < header.length
        ? header[i]
        : items.isEmpty
        ? EmptyState(title: label(ctx, 'mobile.empty'))
        : row(items[i - header.length]),
  );
}
