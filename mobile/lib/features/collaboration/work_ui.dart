import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import '../../contracts/api.dart';
import '../../contracts/providers.dart';
import '../../core/design/design.dart';
import 'work_data.dart';

// Stay within the renderer's per-input limit without cutting surrogate pairs.
Iterable<String> readingBlocks(String text, {int limit = 131072}) sync* {
  for (int start = 0; start < text.length;) {
    var end = (start + limit).clamp(0, text.length);
    if (end < text.length) {
      final line = text.lastIndexOf('\n', end - 1);
      if (line > start + limit ~/ 2) {
        end = line + 1;
      } else if (text.codeUnitAt(end - 1) >> 10 == 0x36) {
        end--;
      }
    }
    yield text.substring(start, end);
    start = end;
  }
}

class WorkScope extends StatelessWidget {
  const WorkScope({
    super.key,
    required this.child,
    this.allowGoals = false,
    this.titleKey = 'collaboration.nav',
    this.origin,
  });
  final Widget Function(WorkRepository, Set<String>) child;
  final bool allowGoals;
  final String titleKey;
  final ServerScope? origin;
  @override
  Widget build(BuildContext context) => Consumer(
    builder: (context, ref, unused) {
      final scope = ref.watch(activeScopeProvider);
      final workspace = ref.watch(activeWorkspaceProvider);
      final p = workspace?.permissions ?? <String>{};
      if (scope == null ||
          workspace?.id != scope.workspaceId ||
          (origin != null && scope != origin) ||
          !(p.contains('collaboration.read') ||
              allowGoals && p.contains('okr.read'))) {
        return WorkPage(
          title: AppStrings.of(context).t(titleKey),
          children: [
            EmptyState(title: AppStrings.of(context).t('mobile.forbidden')),
          ],
        );
      }
      final connected = ref.watch(onlineProvider);
      final repo = WorkRepository(
        ref.watch(apiClientProvider(scope.serverId)),
        ref.watch(localStoreProvider),
        scope,
        online: connected.value ?? !connected.hasError,
      );
      return KeyedSubtree(
        key: ValueKey((scope.key, (p.toList()..sort()).join(','))),
        child: child(repo, p),
      );
    },
  );
}

class WorkPage extends StatelessWidget {
  const WorkPage({
    super.key,
    required this.children,
    this.title,
    this.actions = const [],
    this.pullToRefresh = false,
    this.count = 0,
    this.row,
    this.end,
    this.offline = false,
    this.refresh,
  });
  final String? title;
  final List<Widget> actions;
  final bool pullToRefresh;
  final List<Widget> children;
  final int count;
  final IndexedWidgetBuilder? row;
  final Widget? end;
  final bool offline;
  final RefreshCallback? refresh;
  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final header = [
      if (offline) const ConnectionBanner(status: ConnectionStatus.offline),
      ...children,
    ];
    final list = ListView.builder(
      physics: const AlwaysScrollableScrollPhysics(),
      padding: const EdgeInsets.fromLTRB(14, 8, 14, 24),
      itemCount: header.length + count + (end == null ? 0 : 1),
      itemBuilder: (context, i) {
        final n = i - header.length;
        return Padding(
          padding: const EdgeInsets.symmetric(vertical: 4),
          child: n < 0
              ? header[i]
              : n == count
              ? end
              : row!(context, n),
        );
      },
    );
    return AppScaffold(
      appBar: pageHeader(
        context,
        title ?? t('collaboration.nav'),
        actions: actions,
        onRefresh: refresh,
        showRefresh: pullToRefresh,
      ),
      body: pullToRefresh
          ? RefreshIndicator(
              onRefresh: () async {
                await refresh?.call();
              },
              child: list,
            )
          : list,
    );
  }
}

bool showsOfflineError(Object? error) => switch (error) {
  ApiException(kind: ApiErrorKind.network, maybeDelivered: false) => true,
  _ => false,
};

String errorLabel(BuildContext context, Object? error) {
  final t = AppStrings.of(context).t;
  if (error is ApiException) {
    if (error.maybeDelivered) return t('mobile.unknownResult');
    if (error.kind == ApiErrorKind.invalid && error.message.isNotEmpty) {
      return error.message;
    }
    return t(switch (error.kind) {
      ApiErrorKind.network => 'mobile.offline',
      ApiErrorKind.timeout => 'mobile.timeout',
      ApiErrorKind.unauthorized => 'mobile.expired',
      ApiErrorKind.forbidden => 'mobile.forbidden',
      ApiErrorKind.notFound => 'mobile.notFound',
      ApiErrorKind.tooLarge => 'mobile.tooLarge',
      _ => 'mobile.unavailable',
    });
  }
  return t('mobile.unavailable');
}

class WorkFeed<T> extends StatefulWidget {
  const WorkFeed({
    super.key,
    required this.online,
    required this.load,
    required this.header,
    required this.title,
    this.actions = const [],
    required this.row,
    this.visible,
  });
  final bool online;
  final Future<Batch<T>> Function(String?) load;
  final String title;
  final List<Widget> actions;
  final List<Widget> header;
  final Widget Function(T) row;
  final bool Function(T)? visible;
  @override
  State<WorkFeed<T>> createState() => _WorkFeedState<T>();
}

class _WorkFeedState<T> extends State<WorkFeed<T>> {
  final rows = <T>[];
  String? next;
  Object? error;
  bool busy = false;
  DateTime? oldest;
  int generation = 0;
  @override
  void initState() {
    super.initState();
    fetch();
  }

  @override
  void didUpdateWidget(WorkFeed<T> old) {
    super.didUpdateWidget(old);
    if (old.online != widget.online) fetch(reset: true);
  }

  Future<void> fetch({bool reset = false}) async {
    if (busy && !reset) return;
    final ticket = ++generation;
    setState(() {
      if (reset) {
        rows.clear();
        oldest = null;
        next = null;
      }
      busy = true;
      error = null;
    });
    try {
      final page = await widget.load(next);
      if (!mounted || ticket != generation) return;
      rows.addAll(page.rows);
      next = page.next;
      final at = page.cachedAt;
      if (at != null && (oldest == null || at.isBefore(oldest!))) oldest = at;
    } catch (e) {
      if (!mounted || ticket != generation) return;
      if (e is ApiException &&
          [
            ApiErrorKind.forbidden,
            ApiErrorKind.unauthorized,
          ].contains(e.kind)) {
        rows.clear();
        oldest = null;
        next = null;
      }
      error = e;
    } finally {
      if (mounted && ticket == generation) setState(() => busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final shown = widget.visible == null
        ? rows
        : rows.where(widget.visible!).toList();
    final seconds = oldest == null
        ? 0
        : DateTime.now().difference(oldest!).inSeconds.clamp(0, 1 << 52);
    final (unit, amount) = seconds < 60
        ? ('seconds', seconds)
        : seconds < 3600
        ? ('minutes', seconds ~/ 60)
        : seconds < 86400
        ? ('hours', seconds ~/ 3600)
        : ('days', seconds ~/ 86400);
    return WorkPage(
      title: widget.title,
      actions: widget.actions,
      offline: (!widget.online || oldest != null) && !showsOfflineError(error),
      pullToRefresh: true,
      refresh: busy ? null : () => fetch(reset: true),

      count: shown.length,
      row: (_, i) => widget.row(shown[i]),
      end: busy
          ? LinearProgressIndicator(semanticsLabel: t('mobile.connecting'))
          : error != null
          ? ErrorState(message: errorLabel(context, error), onRetry: fetch)
          : next != null
          ? TextButton(onPressed: fetch, child: Text(t('mobile.showMore')))
          : shown.isEmpty
          ? EmptyState(title: t('mobile.noResults'))
          : null,
      children: [
        ...widget.header,
        if (oldest != null)
          Text(
            "${t('mobile.readOnly')} · ${t('resource-domain.relative.$unit', {'count': amount})}",
            style: AppType.subtitle,
          ),
      ],
    );
  }
}

class WorkSearch extends StatefulWidget {
  const WorkSearch({
    super.key,
    required this.search,
    this.initial = '',
    this.label = 'common.search',
  });
  final String initial;
  final ValueChanged<String> search;
  final String label;
  @override
  State<WorkSearch> createState() => _WorkSearchState();
}

class _WorkSearchState extends State<WorkSearch> {
  late final text = TextEditingController(text: widget.initial);
  @override
  void dispose() {
    text.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    return Row(
      children: [
        Expanded(
          child: Semantics(
            label: t(widget.label),
            child: TextField(
              controller: text,
              textInputAction: TextInputAction.search,
              onSubmitted: (v) => widget.search(v.trim()),
              decoration: InputDecoration(
                isDense: true,
                contentPadding: const EdgeInsets.symmetric(
                  horizontal: 12,
                  vertical: 12,
                ),
                hintText: t(widget.label),
                hintMaxLines: 4,
              ),
            ),
          ),
        ),
        IconButton(
          tooltip: t('common.search'),
          onPressed: () => widget.search(text.text.trim()),
          icon: const Icon(Icons.search),
        ),
        IconButton(
          tooltip: MaterialLocalizations.of(context).clearButtonTooltip,
          onPressed: () {
            text.clear();
            widget.search('');
          },
          icon: const Icon(Icons.clear),
        ),
      ],
    );
  }
}

Widget heading(String text) => Semantics(
  header: true,
  child: Text(text, style: AppType.title.copyWith(fontWeight: FontWeight.bold)),
);
Future<T?> openWorkPage<T>(BuildContext context, Widget page) =>
    Navigator.of(context).push<T>(MaterialPageRoute(builder: (_) => page));
