import 'dart:async';
import 'dart:convert';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import '../../contracts/api.dart';
import '../../contracts/conversations.dart';
import '../../contracts/json.dart';
import '../../contracts/providers.dart';
import '../../contracts/routes.dart';
import '../../core/design/design.dart';
import '../../rendering/rendering.dart' show commandText, toolLabel;
import '../conversations/data/native_questions.dart';
import '../conversations/ui/approval_fields.dart';
import '../conversations/ui/question_fields.dart';
import 'inbox_actions.dart';

part 'request_sheet.dart';

String _kind(BuildContext context, InboxItem item) => AppStrings.of(context).t(
  item.kind == InboxKind.unknown
      ? 'mobile.readOnly'
      : 'mobile.${item.kind.name}',
);

String _time(BuildContext context, DateTime date) {
  final local = date.toLocal();
  final strings = MaterialLocalizations.of(context);
  final clock = strings.formatTimeOfDay(
    TimeOfDay.fromDateTime(local),
    alwaysUse24HourFormat: MediaQuery.alwaysUse24HourFormatOf(context),
  );
  return DateUtils.isSameDay(local, DateTime.now())
      ? clock
      : '${strings.formatShortDate(local)} $clock';
}

final _servers = StreamProvider.autoDispose(
  (ref) => ref.watch(serverRepositoryProvider).watch(),
);
final _session = StreamProvider.autoDispose.family<SessionState, String>(
  (ref, id) => ref.watch(authRepositoryProvider).watch(id),
);

class InboxScreen extends ConsumerWidget {
  const InboxScreen({super.key, required this.onResume});

  /// Open the conversation. Return true only after a new message was sent.
  final Future<bool> Function(String conversationId) onResume;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final scope = ref.watch(activeScopeProvider);
    final workspace = ref.watch(activeWorkspaceProvider);
    final t = AppStrings.of(context).t;
    if (scope == null ||
        workspace == null ||
        workspace.id != scope.workspaceId) {
      return AppScaffold(
        appBar: pageHeader(context, t('mobile.inbox')),
        body: const Skeleton(),
      );
    }
    if (!workspace.permissions.contains('conversations.read')) {
      final connection = ref.watch(onlineProvider);
      return AppScaffold(
        appBar: pageHeader(context, t('mobile.inbox')),
        body: ListView(
          children: [
            if (connection.hasError || connection.value == false)
              const ConnectionBanner(status: ConnectionStatus.offline),
            EmptyState(title: t('mobile.forbidden')),
            _ServerList(scope),
          ],
        ),
      );
    }
    return _Inbox(
      key: ValueKey(scope),
      scope: scope,
      workspace: workspace,
      onResume: onResume,
    );
  }
}

class _Inbox extends ConsumerStatefulWidget {
  const _Inbox({
    super.key,
    required this.scope,
    required this.workspace,
    required this.onResume,
  });
  final ServerScope scope;
  final Workspace workspace;
  final Future<bool> Function(String) onResume;
  @override
  ConsumerState<_Inbox> createState() => _InboxState();
}

class _InboxState extends ConsumerState<_Inbox> {
  late final InboxRepository repository;
  late final StreamSubscription<Inbox> subscription;
  final revision = ValueNotifier(0);
  final expanded = <String>{};
  Inbox? data;
  List<ConversationSummary>? legacy;
  Object? error;
  String? notice;
  bool refreshing = false, submitting = false, verified = false;
  bool awaitingUpdate = false;
  bool get current =>
      mounted &&
      ref.read(activeScopeProvider) == widget.scope &&
      ref
              .read(activeWorkspaceProvider)
              ?.permissions
              .contains('conversations.read') ==
          true;
  bool get online => ref.read(onlineProvider).value == true;

  @override
  void initState() {
    super.initState();
    repository = ref.read(inboxRepositoryProvider(widget.scope));
    subscription = repository.watch().listen(
      (value) {
        final old = value.raw['legacy'] == true;
        if (!current ||
            legacy != null && !old ||
            (_blocked(error) && !refreshing)) {
          return;
        }
        setState(() {
          // A server without the inbox: list rooms that wait for someone.
          legacy = old
              ? [
                  for (final room in asJsonList(value.raw['conversations']))
                    ConversationSummary(room),
                ]
              : null;
          // The regular poll mostly repeats what is known. Only a real change
          // may invalidate a request somebody is reading right now.
          final same =
              !awaitingUpdate &&
              data != null &&
              !old &&
              jsonEncode(data!.raw['items']) == jsonEncode(value.raw['items']);
          data = old ? null : value;
          awaitingUpdate = false;
          if (!same) revision.value++;
        });
      },
      onError: (Object e) {
        if (!current) return;
        setState(() {
          error = e;
          verified = false;
          revision.value++;
        });
      },
    );
    if (online) unawaited(refresh());
  }

  @override
  void dispose() {
    subscription.cancel();
    revision.dispose();
    super.dispose();
  }

  bool _blocked(Object? e) =>
      e is ApiException &&
      (e.kind == ApiErrorKind.forbidden ||
          e.kind == ApiErrorKind.unauthorized ||
          e.status == 403 ||
          e.status == 401);
  Future<void> refresh() async {
    if (refreshing || !current || !online) return;
    setState(() {
      refreshing = true;
      verified = false;
      revision.value++;
      legacy = null;
    });
    try {
      await repository.refresh();
      if (current) {
        error = null;
        verified = online && legacy == null;
      }
    } catch (e) {
      if (!current) return;
      error = e;
      if (e is ApiException &&
          (e.status == 404 || e.kind == ApiErrorKind.notFound)) {
        data = null;
        try {
          final ConversationRepository chats = ref.read(
            conversationRepositoryProvider(widget.scope),
          );
          final rows = <ConversationSummary>[];
          var loaded = 0;
          for (var page = 1; current; page++) {
            final result = await chats.list(page: page);
            loaded += result.items.length;
            rows.addAll(result.items.where((c) => c.pendingInRoom > 0));
            if (result.items.isEmpty || loaded >= result.total) break;
          }
          legacy = rows;
          error = null;
        } catch (failure) {
          error = failure;
        }
      }
    } finally {
      if (mounted) {
        setState(() {
          refreshing = false;
          if (_blocked(error)) data = null;
        });
      }
    }
  }

  Future<void> open(List<InboxItem> items) async {
    if (submitting || refreshing) return;
    final at = revision.value;
    if (items.length == 1 && _canAnswer(items.single)) {
      await answerQuestion(items.single);
      return;
    }
    final choice = await AppSheet.show<InboxChoice>(
      context,
      // Tall enough to show a usual request together with its buttons.
      initialSize: .85,
      child: _RequestSheet(
        widget.scope,
        items,
        revision,
        verified && !awaitingUpdate,
        approvalListed: _listsApproval,
        submitApproval: _submitApproval,
        submitFeedback: _submitFeedback,
      ),
    );
    if (!current) return;
    if (choice == null) {
      if (at != revision.value && online) await refresh();
      return;
    }
    if (!verified ||
        awaitingUpdate ||
        !online ||
        at != revision.value ||
        submitting) {
      return;
    }
    if (choice.action == 'edit_question') {
      await answerQuestion(choice.item);
      return;
    }
    if (choice.action == 'open_conversation') {
      if (mounted) {
        await context.push(Routes.conversation(choice.item.conversationId));
      }
      return;
    }
    setState(() {
      submitting = true;
      notice = null;
    });
    try {
      if (choice.action == 'resumed') {
        final sent = await widget.onResume(choice.item.conversationId);
        if (!sent || !current || !online || !verified) return;
        if (data?.items.any(
              (i) =>
                  i.conversationId == choice.item.conversationId &&
                  i.turnId == choice.item.turnId &&
                  i.requestId == choice.item.requestId &&
                  i.actions.contains('resumed'),
            ) !=
            true) {
          return;
        }
      }
      awaitingUpdate = true;
      await submitChoice(ref, widget.scope, choice);
    } catch (e) {
      notice = _choiceError(e);
    } finally {
      if (current) {
        setState(() {
          submitting = false;
          verified = false;
        });
        await refresh();
      }
    }
  }

  /// Other requests may come and go while somebody writes an answer.
  bool _lists(InboxItem item) =>
      data?.items.any(
        (other) =>
            other.kind == item.kind &&
            other.conversationId == item.conversationId &&
            other.turnId == item.turnId &&
            other.requestId == item.requestId,
      ) ==
      true;

  bool _listsApproval(InboxItem item) =>
      data?.items.any(
        (other) => jsonEncode(other.raw) == jsonEncode(item.raw),
      ) ??
      false;

  Future<void> _submitApproval(InboxChoice choice) async {
    if (submitting) throw const ApiException(ApiErrorKind.conflict);
    if (!verified || awaitingUpdate) await refresh();
    if (!current || !online || !verified || refreshing || submitting) {
      throw const ApiException(ApiErrorKind.network);
    }
    if (!_listsApproval(choice.item)) {
      throw const ApiException(ApiErrorKind.conflict, code: 'approval_expired');
    }
    setState(() {
      submitting = true;
      awaitingUpdate = true;
    });
    try {
      await submitChoice(ref, widget.scope, choice);
    } finally {
      if (current) {
        setState(() {
          submitting = false;
          verified = false;
        });
        await refresh();
      }
    }
  }

  Future<void> _submitFeedback(InboxChoice choice) async {
    if (!current || !online || !verified || awaitingUpdate || submitting) {
      throw const ApiException(ApiErrorKind.network);
    }
    final item = choice.item;
    final listed =
        data?.items.any(
          (other) =>
              other.kind == InboxKind.actionCard &&
              other.conversationId == item.conversationId &&
              other.turnId == item.turnId &&
              other.str('card_id') == item.str('card_id') &&
              other.actions.contains('feedback'),
        ) ??
        false;
    if (!listed) {
      throw const ApiException(ApiErrorKind.conflict);
    }
    setState(() => submitting = true);
    try {
      await submitChoice(ref, widget.scope, choice);
    } finally {
      if (current) setState(() => submitting = false);
    }
  }

  Future<void> answerQuestion(InboxItem item) async {
    var attempted = false;
    await showModalBottomSheet<void>(
      context: context,
      useRootNavigator: true,
      useSafeArea: true,
      isScrollControlled: true,
      enableDrag: false,
      constraints: const BoxConstraints(maxWidth: 720),
      builder: (context) => _QuestionAnswerSheet(
        item: item,
        revision: revision,
        scope: widget.scope,
        listed: () => data == null || _lists(item),
        submit: (choice) async {
          if (!verified || awaitingUpdate) await refresh();
          if (!current || !online || !verified) {
            throw const ApiException(ApiErrorKind.network);
          }
          if (!_lists(item)) {
            throw const ApiException(
              ApiErrorKind.conflict,
              code: 'question_answered',
            );
          }
          attempted = true;
          awaitingUpdate = true;
          await submitChoice(ref, widget.scope, choice);
        },
      ),
    );
    if (attempted && current) await refresh();
  }

  List<Widget> group(
    String key,
    List<List<InboxItem>> rows, {
    int? count,
    bool truncated = false,
  }) {
    final t = AppStrings.of(context).t;
    final all = expanded.contains(key);
    return [
      _Heading(t(key), count: truncated ? '100+' : '${count ?? rows.length}'),
      if (truncated) Text(t('mobile.truncated')),
      if (rows.isEmpty)
        Padding(
          padding: AppType.rowPadding,
          child: Text(
            t(
              key == 'mobile.needsAttention'
                  ? 'mobile.inboxEmpty'
                  : 'mobile.empty',
            ),
            style: AppType.subtitle.copyWith(
              color: Theme.of(context).colorScheme.onSurfaceVariant,
            ),
          ),
        ),
      for (final batch in rows.take(all ? rows.length : 3)) row(batch, key),
      if (rows.length > 3)
        AppButton(
          label: t(all ? 'mobile.collapse' : 'mobile.showMore'),
          onPressed: () => setState(() {
            if (!expanded.add(key)) expanded.remove(key);
          }),
        ),
    ];
  }

  Widget row(List<InboxItem> batch, String key) {
    final first = batch.first;
    final pending = key == 'mobile.needsAttention';
    final failed = key == 'mobile.recentFailures';
    final time = first.time(pending ? 'created_at' : 'updated_at');
    final tokens = AppTokens.of(context);
    final title = first.conversationTitle.isEmpty
        ? first.conversationId
        : first.conversationTitle;
    final subtitle = pending
        ? [
            _kind(context, first),
            first.str('title'),
            first.map('input')['question'],
            if (first.str('tool').isNotEmpty)
              toolLabel(context, first.str('tool')),
          ].where((v) => v != null && v != '').join(' · ')
        : failed && first.str('error').isNotEmpty
        ? first.str('error')
        : first.str('prompt');
    return Semantics(
      button: true,
      child: DefaultTextStyle.merge(
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        child: ListRow(
          leading: Icon(
            pending
                ? Icons.pending_actions_outlined
                : failed
                ? Icons.error_outline
                : Icons.play_circle_outline,
            color: pending
                ? tokens.warning
                : failed
                ? tokens.destructive
                : tokens.success,
          ),
          title: title,
          subtitle: subtitle,
          time: time == null
              ? null
              : '${first.flag('approximate') ? '≈' : ''}${_time(context, time)}',
          trailing: batch.length > 1
              ? Text('+${batch.length - 1}', style: AppType.title)
              : null,
          onTap: pending
              ? submitting || refreshing
                    ? null
                    : () => open(batch)
              : () => context.push(Routes.conversation(first.conversationId)),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final connection = ref.watch(onlineProvider);
    ref.listen(onlineProvider, (before, after) {
      if (after.value == true && before?.value != true && !submitting) {
        unawaited(refresh());
      }
      if (after.value != true) {
        verified = false;
        revision.value++;
      }
    });
    final inbox = data;
    final items = inbox?.items ?? [];
    final merged = <String, List<InboxItem>>{};
    for (final item in items) {
      (merged[item.conversationId] ??= []).add(item);
    }
    final servers = ref.watch(_servers).value;
    final server = servers
        ?.where((s) => s.id == widget.scope.serverId)
        .firstOrNull;
    final retry = connection.value == true && !refreshing && !submitting
        ? refresh
        : null;
    final entries = <Widget>[
      if (connection.value != true)
        ConnectionBanner(
          status: connection.isLoading
              ? ConnectionStatus.connecting
              : ConnectionStatus.offline,
        ),
      if (refreshing || submitting)
        LinearProgressIndicator(
          semanticsLabel: t(
            submitting ? 'mobile.submitting' : 'common.refresh',
          ),
        ),
      if (notice != null) Semantics(liveRegion: true, child: Text(t(notice!))),
      if (error != null)
        ErrorState(
          message: t(
            _blocked(error)
                ? error is ApiException &&
                          (error as ApiException).kind ==
                              ApiErrorKind.unauthorized
                      ? 'mobile.expired'
                      : 'mobile.forbidden'
                : 'mobile.unavailable',
          ),
          onRetry: retry,
        ),
      if (legacy != null) ...[
        Text(t('mobile.oldServer')),
        for (final room in legacy!)
          ListRow(
            title: room.title,
            onTap: () => context.push(Routes.conversation(room.id)),
          ),
      ] else if (inbox != null && !_blocked(error)) ...[
        ...group(
          'mobile.needsAttention',
          merged.values.toList(),
          count: items.length,
          truncated: inbox.truncated,
        ),
        ...group('mobile.running', [
          for (final r in inbox.running) [InboxItem(r)],
        ]),
        ...group('mobile.recentFailures', [
          for (final r in inbox.failed) [InboxItem(r)],
        ]),
      ] else if (error == null &&
          connection.value != false &&
          !connection.hasError)
        const Skeleton(),
      _ServerList(
        widget.scope,
        verified: verified || legacy != null,
        failed: error != null,
      ),
    ];
    return AppScaffold(
      appBar: pageHeader(
        context,
        t('mobile.inbox'),
        subtitle: [
          if (server != null) server.name,
          widget.workspace.name,
        ].join(' · '),
        showRefresh: true,
        onRefresh: retry,
      ),
      body: RefreshIndicator(
        onRefresh: () async {
          if (retry != null) await retry();
        },
        child: ListView.builder(
          physics: const AlwaysScrollableScrollPhysics(),
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
          itemCount: entries.length,
          itemBuilder: (_, i) => entries[i],
        ),
      ),
    );
  }
}

class _Heading extends StatelessWidget {
  const _Heading(this.text, {this.count});
  final String? count;
  final String text;
  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.fromLTRB(12, 18, 12, 6),
    child: Semantics(
      header: true,
      child: Row(
        children: [
          Expanded(
            child: Text(
              text,
              style: AppType.subtitle.copyWith(fontWeight: FontWeight.w700),
            ),
          ),
          if (count != null)
            Text(
              count!,
              style: AppType.time.copyWith(
                color: Theme.of(context).colorScheme.onSurfaceVariant,
              ),
            ),
        ],
      ),
    ),
  );
}

class _ServerList extends ConsumerWidget {
  const _ServerList(this.scope, {this.verified = false, this.failed = false});
  final ServerScope scope;
  final bool verified, failed;
  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final t = AppStrings.of(context).t;
    final profiles = ref.watch(_servers);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _Heading(t('mobile.servers')),
        ...profiles.when(
          loading: () => [const Skeleton()],
          error: (_, _) => [
            ErrorState(
              message: t('mobile.unavailable'),
              onRetry: () => ref.invalidate(_servers),
            ),
          ],
          data: (list) => [
            if (list.isEmpty)
              ListRow(
                title: t('mobile.noServers'),
                onTap: () => context.push(Routes.servers),
              ),
            for (final profile in list)
              _ServerRow(
                profile,
                profile.id == scope.serverId,
                verified,
                failed,
              ),
          ],
        ),
      ],
    );
  }
}

class _ServerRow extends ConsumerWidget {
  const _ServerRow(this.profile, this.active, this.verified, this.failed);
  final ServerProfile profile;
  final bool active;
  final bool verified, failed;
  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final t = AppStrings.of(context).t;
    final session = ref.watch(_session(profile.id));
    final online = ref.watch(onlineProvider);
    final state =
        session.value ?? ref.watch(authRepositoryProvider).current(profile.id);
    final status = switch (state) {
      SessionSignedOut(:final expired) => t(
        expired ? 'mobile.expired' : 'mobile.signIn',
      ),
      _ when online.hasError || online.value == false => null,
      _ when session.hasError => t('mobile.offline'),
      SessionActive() when active && failed => t('mobile.unavailable'),
      SessionActive() when active && verified && online.value == true => t(
        'mobile.online',
      ),
      SessionActive() => t('mobile.signedIn'),
      _ => t('mobile.connecting'),
    };
    return Semantics(
      selected: active,
      button: true,
      child: ListRow(
        title: profile.name,
        subtitle: status,
        leading: Icon(active ? Icons.check_circle_outline : Icons.dns_outlined),
        onTap: () => context.push(Routes.servers),
      ),
    );
  }
}
