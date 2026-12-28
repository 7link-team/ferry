import 'dart:async';
import 'dart:convert';
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import '../../../contracts/api.dart';
import '../../../contracts/conversations.dart';
import '../../../contracts/json.dart';
import '../../../core/design/design.dart';
import '../../../rendering/rendering.dart'
    show commandText, executionStatusLabel, hasInlineGeneratedImage, toolLabel;
import '../data/execution_view.dart';
import '../data/native_questions.dart';
import '../data/timeline.dart';
import 'approval_fields.dart';
import 'chat_common.dart';
import 'question_fields.dart';
import '../worktrees/panel.dart';
import '../worktrees/worktrees.dart';

part 'requests.dart';
part 'history.dart';
part 'execution_history.dart';

class _RoomDisclosures {
  final messages = <String, bool>{};
  final execution = <String, bool>{};
}

final _roomDisclosuresProvider = Provider(
  (ref) => <(ServerScope, String, bool), _RoomDisclosures>{},
);
const _maxRememberedRooms = 32;

class ConversationScreen extends ConsumerWidget {
  const ConversationScreen({
    super.key,
    required this.conversationId,
    this.composer,
    this.composerBuilder,
    required this.rowBuilder,
    required this.messageBuilder,
    this.onReply,
    this.edit,
    this.retract,
    this.continueDecision,
    this.continueMissingSession,
    this.shared = false,
  }) : assert((composer == null) != (composerBuilder == null));
  final String conversationId;
  final Widget? composer;
  final Widget Function(BuildContext, ConversationView, bool online)?
  composerBuilder;
  final Widget Function(BuildContext, TimelineRow) rowBuilder;
  final Widget Function(BuildContext, ChatMessage) messageBuilder;
  final ValueChanged<ChatMessage>? onReply;
  final Future<void> Function(String, String, String, int)? edit;
  final Future<void> Function(String, String, int)? retract;
  final Future<void> Function(String, String, String, Draft)? continueDecision;
  final Future<void> Function(String, String)? continueMissingSession;

  /// Guest channel adapters must also supply a chat-only composer and repository.
  final bool shared;
  @override
  Widget build(BuildContext context, WidgetRef ref) => ChatAccess.gate(
    context,
    ref,
    (access) => _Room(
      key: ValueKey((conversationId, access.repository, shared)),
      access: access,
      options: this,
      rememberedDisclosures: ref.watch(_roomDisclosuresProvider),
    ),
  );
}

class _Room extends StatefulWidget {
  const _Room({
    super.key,
    required this.access,
    required this.options,
    required this.rememberedDisclosures,
  });
  final ChatAccess access;
  final ConversationScreen options;
  final Map<(ServerScope, String, bool), _RoomDisclosures>
  rememberedDisclosures;
  @override
  State<_Room> createState() => _RoomState();
}

class _RoomState extends State<_Room> {
  StreamSubscription<ConversationView>? subscription;
  ConversationView? view;
  int snapshot = 0;
  Object? failure;
  bool typing = false, loadingEarlier = false, continuingMissingSession = false;
  Map<String, bool> sentDecisions = const {};
  Map<String, _TurnExecution> runs = const {};
  String get id => widget.options.conversationId;
  ConversationRepository get repo => widget.access.repository;
  bool get shared =>
      widget.options.shared || view?.detail.str('kind') == 'shared';
  bool get writable =>
      view?.detail.str('state') == 'active' &&
      widget.access.permissions.contains('conversations.run');
  bool get live =>
      widget.access.online == true && view?.stale == false && failure == null;
  bool get actions => !shared && live && writable;

  _RoomDisclosures _disclosures() {
    final remembered = widget.rememberedDisclosures;
    final key = (widget.access.scope, id, shared);
    final room = remembered.remove(key) ?? _RoomDisclosures();
    remembered[key] = room;
    if (remembered.length > _maxRememberedRooms) {
      remembered.remove(remembered.keys.first);
    }
    return room;
  }

  @override
  void initState() {
    super.initState();
    subscribe();
  }

  void subscribe() {
    subscription?.cancel();
    subscription = repo
        .watch(id)
        .listen(
          (next) {
            if (!mounted || next.detail.id != id) return;
            setState(() {
              snapshot++;
              view = next;
              sentDecisions = {
                for (final e in next.events)
                  if (e.type == 'decision_sent' && e.event['allowed'] is bool)
                    '${e.turnId}/${e.event['request_id']}':
                        e.event['allowed'] as bool,
              };
              failure = null;
              runs = shared ? const {} : _projectTurns(next);
            });
          },
          onError: (Object e) {
            if (!mounted) return;
            setState(() {
              failure = e;
              if (!{
                'mobile.offline',
                'mobile.timeout',
                'mobile.unavailable',
              }.contains(chatError(e))) {
                view = null;
                runs = const {};
              }
            });
          },
        );
  }

  @override
  void didUpdateWidget(_Room old) {
    super.didUpdateWidget(old);
    if (old.access.online == false && widget.access.online == true) {
      failure = const ApiException(ApiErrorKind.unavailable);
      subscribe();
    }
  }

  @override
  void dispose() {
    subscription?.cancel();
    super.dispose();
  }

  Future<void> run(Future<void> Function() task) async {
    try {
      await task();
    } catch (e) {
      if (mounted) Toast.show(context, AppStrings.of(context).t(chatError(e)));
    }
  }

  bool canContinueMissingSession(Turn turn) {
    final detail = view?.detail;
    final owner = widget.access.scope.userId;
    final permissions = widget.access.permissions;
    return !shared &&
        widget.options.continueMissingSession != null &&
        detail?.str('kind') == 'private' &&
        detail?.str('state') == 'interrupted' &&
        detail?.str('owner_id') == owner &&
        detail?.turns.lastOrNull?.id == turn.id &&
        turn.ownerId == owner &&
        turn.state == 'failed' &&
        turn.canContinueMissingSession &&
        permissions.contains('conversations.run') &&
        permissions.contains('conversations.update');
  }

  Future<void> continueMissingSession(Turn turn) async {
    final submit = widget.options.continueMissingSession;
    if (submit == null ||
        !live ||
        continuingMissingSession ||
        !canContinueMissingSession(turn)) {
      return;
    }
    setState(() => continuingMissingSession = true);
    await run(() => submit(id, turn.id));
    if (mounted) setState(() => continuingMissingSession = false);
  }

  Future<void> earlier() async {
    if (loadingEarlier || !live) return;
    setState(() => loadingEarlier = true);
    await run(() => repo.loadEarlier(id));
    if (mounted) setState(() => loadingEarlier = false);
  }

  bool editable(ChatMessage m) =>
      actions &&
      m.role == 'user' &&
      m.ownerId == widget.access.scope.userId &&
      m.integer('version') > 0 &&
      !m.retracted &&
      !view!.detail.turns.any((t) => t.active || t.state == 'stopping');
  Future<void> messageActions(ChatMessage m) async {
    final t = AppStrings.of(context).t;
    final options = widget.options;
    final choice = await AppSheet.show<String>(
      context,
      child: Builder(
        builder: (sheet) => Column(
          children: [
            for (final key in [
              if (m.text.isNotEmpty) 'mobile.copy',
              if (!shared && writable && options.onReply != null)
                'conversations.reply',
              if (editable(m) && options.edit != null)
                'conversations.editMessage',
              if (editable(m) && options.retract != null)
                'conversations.retractMessage',
            ])
              ListRow(title: t(key), onTap: () => Navigator.pop(sheet, key)),
          ],
        ),
      ),
    );
    if (!mounted || choice == null || view == null) return;
    bool current() =>
        view?.detail.messages.any(
          (other) =>
              other.id == m.id &&
              !other.retracted &&
              other.integer('version') == m.integer('version'),
        ) ==
        true;
    if (!current()) return;
    if (choice == 'mobile.copy') {
      await run(() => Clipboard.setData(ClipboardData(text: m.text)));
      return;
    }
    if (choice == 'conversations.reply') {
      if (!shared && writable) widget.options.onReply?.call(m);
      return;
    }
    if (!editable(m)) return;
    final edit = choice == 'conversations.editMessage';
    String text = m.text;
    final confirmed = await AppSheet.show<bool>(
      context,
      child: Builder(
        builder: (sheet) => Padding(
          padding: const EdgeInsets.all(16),
          child: Column(
            spacing: 12,
            children: [
              if (edit)
                TextFormField(
                  initialValue: text,
                  minLines: 1,
                  maxLines: 7,
                  decoration: InputDecoration(labelText: t(choice)),
                  onChanged: (v) => text = v,
                )
              else
                Text(t('conversations.retractConfirm')),
              AppButton(
                label: t(edit ? 'common.save' : choice),
                onPressed: () {
                  if (!edit || text.trim().isNotEmpty) {
                    Navigator.pop(sheet, true);
                  }
                },
              ),
              AppButton(
                label: t('common.cancel'),
                onPressed: () => Navigator.pop(sheet, false),
              ),
            ],
          ),
        ),
      ),
    );
    if (!mounted || confirmed != true || !current() || !editable(m)) return;
    final version = m.integer('version');
    await run(
      () => edit
          ? options.edit!(id, m.id, text, version)
          : options.retract!(id, m.id, version),
    );
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final current = view;
    final disclosures = current == null ? null : _disclosures();
    final status = chatError(failure) == 'mobile.expired'
        ? ConnectionStatus.expired
        : widget.access.online == false ||
              chatError(failure) == 'mobile.offline'
        ? ConnectionStatus.offline
        : widget.access.online == null || current == null
        ? ConnectionStatus.connecting
        : live
        ? ConnectionStatus.online
        : ConnectionStatus.reconnecting;
    final title = current?.detail.title ?? t('mobile.conversations');
    final host = current == null ? '' : chatHost(current.detail);
    final info = [
      host,
      if (status != ConnectionStatus.offline) t('mobile.${status.name}'),
    ].where((s) => s.isNotEmpty).join(' · ');
    final hasSubagents = runs.values.any((run) => run.subagents.isNotEmpty);
    final supported =
        !shared && current != null && supportsTrees(current.detail.map('host'));
    final goals = current?.detail.nativeGoals ?? const <NativeGoal>[];
    final chat = AppScaffold(
      appBar: pageHeader(
        context,
        title,
        subtitle: info,
        actions: [
          if (!shared && goals.isNotEmpty)
            IconButton(
              tooltip: t('conversations.nativeGoal'),
              icon: const Icon(Icons.flag_outlined),
              onPressed: () => showDialog<void>(
                context: context,
                builder: (dialog) => AlertDialog(
                  scrollable: true,
                  title: Text(t('conversations.nativeGoal')),
                  content: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      for (final goal in goals) ...[
                        Text(
                          [
                            if (goal.agent.isNotEmpty) goal.agent,
                            t('conversations.nativeGoal_${goal.status}'),
                          ].join(' · '),
                        ),
                        SelectableText(goal.objective),
                        const SizedBox(height: 12),
                      ],
                    ],
                  ),
                  actions: [
                    TextButton(
                      onPressed: () => Navigator.of(dialog).pop(),
                      child: Text(t('common.close')),
                    ),
                  ],
                ),
              ),
            ),
          if (supported)
            IconButton(
              tooltip: t('mobile.worktree.tree'),
              icon: const Icon(Icons.fork_right),
              onPressed: showTrees,
            ),
          if (!shared && hasSubagents)
            IconButton(
              tooltip: t('mobile.execution'),
              icon: const Icon(Icons.account_tree_outlined),
              onPressed: () => setState(() => execution = !execution),
            ),
        ],
      ),
      body: current == null
          ? failure == null
                ? ConnectionBanner(status: status)
                : ErrorState(
                    message: t(chatError(failure)),
                    onRetry: () {
                      setState(() => failure = null);
                      subscribe();
                    },
                  )
          : LayoutBuilder(
              builder: (context, size) => Column(
                children: [
                  if (!live)
                    ConstrainedBox(
                      constraints: BoxConstraints(
                        maxHeight: size.maxHeight * .2,
                      ),
                      child: SingleChildScrollView(
                        primary: false,
                        child: ConnectionBanner(
                          status: status,
                          onRetry: () => run(() => repo.refresh(id)),
                        ),
                      ),
                    ),
                  Expanded(
                    child: Column(
                      children: [
                        if (execution && hasSubagents)
                          Expanded(
                            key: const ValueKey('execution'),
                            flex: 2,
                            child: Material(
                              color: AppTokens.of(context).card,
                              child: _History(
                                room: this,
                                view: current,
                                openRows: disclosures!.execution,
                                execution: true,
                                canEdit: false,
                                loading: false,
                              ),
                            ),
                          ),
                        Expanded(
                          key: const ValueKey('messages'),
                          flex: 3,
                          child: _History(
                            room: this,
                            view: current,
                            openRows: disclosures!.messages,
                            execution: false,
                            canEdit: actions,
                            loading: loadingEarlier,
                          ),
                        ),
                      ],
                    ),
                  ),
                  if (!shared)
                    ConstrainedBox(
                      constraints: BoxConstraints(
                        maxHeight: size.maxHeight * (live ? .60 : .48),
                      ),
                      child: _Requests(
                        room: this,
                        view: current,
                        typing: typing,
                      ),
                    ),
                  ConstrainedBox(
                    constraints: BoxConstraints(
                      maxHeight: size.maxHeight * .32,
                    ),
                    child: SingleChildScrollView(
                      primary: false,
                      child: writable
                          ? Focus(
                              canRequestFocus: false,
                              onFocusChange: (value) {
                                if (mounted && typing != value) {
                                  setState(() => typing = value);
                                }
                              },
                              child:
                                  widget.options.composerBuilder?.call(
                                    context,
                                    current,
                                    live,
                                  ) ??
                                  widget.options.composer!,
                            )
                          : Text(
                              t(
                                current.detail.str('state') == 'archived'
                                    ? 'mobile.archived'
                                    : 'mobile.readOnly',
                              ),
                              textAlign: TextAlign.center,
                            ),
                    ),
                  ),
                ],
              ),
            ),
    );
    if (!supported) return chat;
    return Stack(
      fit: StackFit.expand,
      children: [
        Offstage(offstage: trees != null, child: chat),
        Offstage(
          offstage: trees == null,
          child: WorktreePanel(
            scope: widget.access.scope,
            detail: current.detail,
            live: trees != null && live,
            onClose: () => trees?.remove(),
          ),
        ),
      ],
    );
  }

  bool execution = false;
  LocalHistoryEntry? trees;

  void showTrees() {
    if (trees != null) return;
    FocusScope.of(context).unfocus();
    final entry = LocalHistoryEntry(
      onRemove: () {
        if (mounted) {
          FocusScope.of(context).unfocus();
          setState(() => trees = null);
        }
      },
    );
    ModalRoute.of(context)!.addLocalHistoryEntry(entry);
    setState(() => trees = entry);
  }
}
