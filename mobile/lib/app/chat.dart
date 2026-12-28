import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart' hide Page;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:path/path.dart' as p;
import 'package:path_provider/path_provider.dart';
import 'package:share_plus/share_plus.dart';
import 'package:url_launcher/url_launcher.dart';

import '../contracts/api.dart';
import '../contracts/conversations.dart';
import '../contracts/json.dart';
import '../contracts/providers.dart';
import '../contracts/routes.dart';
import '../core/design/design.dart';
import '../features/conversations/composer/composer.dart';
import '../features/conversations/composer/media.dart';
import '../features/conversations/data/conversation_repository.dart';
import '../features/conversations/data/timeline.dart';
import '../features/conversations/terminal/screen.dart';
import '../features/conversations/ui/conversation_list_screen.dart';
import '../features/conversations/ui/conversation_screen.dart';
import '../features/conversations/worktrees/worktrees.dart';
import '../rendering/rendering.dart';

/// Agents the user may start a private chat with. Hosts are offered only to
/// people who may place a conversation on one.
final _agents =
    FutureProvider.autoDispose<
      ({Map<String, ChatAgent> agents, Set<(String, String)> trees})
    >((ref) async {
      final scope = ref.watch(activeScopeProvider);
      final permissions = ref.watch(activeWorkspaceProvider)?.permissions;
      if (scope == null ||
          permissions == null ||
          !permissions.contains('conversations.create') ||
          !permissions.contains('ai-agents.read')) {
        return (
          agents: const <String, ChatAgent>{},
          trees: const <(String, String)>{},
        );
      }
      final api = ref.watch(apiClientProvider(scope.serverId));
      final base = '/workspaces/${scope.workspaceId}';
      const page = {'page': '1', 'page_size': '100'};
      final agents = await api.get('$base/ai-agents', query: page);
      final nodes =
          permissions.contains('hosts.read') &&
              permissions.contains('hosts.update')
          ? await api.get('$base/nodes', query: page)
          : const <String, dynamic>{};
      final trees = <(String, String)>{};
      if (permissions.containsAll(createPermissions)) {
        for (final node in asJsonList(nodes['items'])) {
          if (!supportsTrees(node) || node['state'] != 'online') continue;
          for (final agent in asJsonList(agents['items'])) {
            final runtime = agent['runtime'];
            final host = agent['host_id']?.toString();
            if (runtime is String &&
                runtime.isNotEmpty &&
                runtime != 'api' &&
                (host == null ||
                    host == '0' ||
                    host == '' ||
                    host == node['id'])) {
              trees.add((agent['id'].toString(), node['id'].toString()));
            }
          }
        }
      }
      return (agents: chatAgents(agents, nodes), trees: trees);
    });

/// Enabled agents and online hosts out of the server's list answers.
@visibleForTesting
Map<String, ChatAgent> chatAgents(Json agents, Json nodes) {
  final hosts = {
    for (final node in asJsonList(nodes['items']))
      if (node['state'] == 'online')
        node['id'].toString(): node['name'].toString(),
  };
  return {
    for (final agent in asJsonList(agents['items']))
      if (agent['state'] == 'enabled')
        agent['id'].toString(): (
          name: agent['name'].toString(),
          hosts: hosts,
          projects: const <String, String>{},
        ),
  };
}

class ChatListPage extends ConsumerWidget {
  const ChatListPage({super.key});
  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final scope = ref.watch(activeScopeProvider);
    final permissions = ref.watch(activeWorkspaceProvider)?.permissions;
    final available =
        scope != null &&
        permissions?.contains('hosts.terminal') == true &&
        ref.watch(terminalCapabilityProvider(scope)).value == true;
    final canCreate =
        available &&
        permissions?.containsAll(const {
              'conversations.create',
              'conversations.run',
              'ai-agents.read',
              'ai-agents.use',
            }) ==
            true;
    final agents = ref.watch(_agents).value;
    return ConversationListScreen(
      agents: agents?.agents ?? const {},
      treeHosts: agents?.trees ?? const {},
      terminalAvailable: available,
      onOpen: (id) => context.push(Routes.conversation(id)),
      onCreateTerminal: canCreate
          ? () async {
              final api = ref.read(apiClientProvider(scope.serverId));
              final id = await AppSheet.show<String>(
                context,
                initialSize: .8,
                child: CreateTerminalConversation(api: api, scope: scope),
              );
              if (id != null &&
                  context.mounted &&
                  ref.read(activeScopeProvider) == scope) {
                context.push(Routes.conversationTerminal(id));
              }
            }
          : null,
    );
  }
}

/// Pops with true once a new message was sent, so a caller can record that an
/// ended approval was really continued.
class ChatPage extends ConsumerStatefulWidget {
  const ChatPage({super.key, required this.id});
  final String id;
  @override
  ConsumerState<ChatPage> createState() => _ChatPageState();
}

class _ChatPageState extends ConsumerState<ChatPage> {
  ChatMessage? reply;
  bool sent = false;

  @override
  Widget build(BuildContext context) {
    final scope = ref.watch(activeScopeProvider);
    final workspace = ref.watch(activeWorkspaceProvider);
    if (scope == null || workspace == null) {
      return const AppScaffold(body: Skeleton());
    }
    final repository =
        ref.watch(conversationRepositoryProvider(scope))
            as LiveConversationRepository;
    final api = ref.watch(apiClientProvider(scope.serverId));
    final roomId = widget.id;
    final base = '/workspaces/${scope.workspaceId}/conversations/$roomId';
    return PopScope<Object?>(
      canPop: false,
      onPopInvokedWithResult: (popped, _) {
        if (popped) return;
        context.canPop() ? context.pop(sent) : context.go(Routes.conversations);
      },
      child: ConversationScreen(
        conversationId: roomId,
        rowBuilder: (context, row) =>
            _row(context, row, repository, scope, roomId),
        messageBuilder: (context, message) => _message(message, api, base),
        onReply: (message) => setState(() => reply = message),
        edit: repository.edit,
        retract: repository.retract,
        continueDecision: repository.continueDecision,
        continueMissingSession: (room, turn) async {
          await repository.continueMissingSession(room, turn);
          sent = true;
        },
        composerBuilder: (context, view, online) => Composer(
          scope: scope,
          view: view,
          store: ref.watch(draftStoreProvider(scope)),
          repository: _Tracked(repository, () => sent = true),
          online: online,
          canSend: workspace.permissions.contains('conversations.run'),
          hasApproval: view.detail.turns.any(
            (turn) => turn.active && turn.decisions.any(_open),
          ),
          pick: pickComposerMedia,
          startRecording: startComposerRecording,
          upload: (file, progress) =>
              repository.uploadAttachment(widget.id, file, progress),
          cancelUpload: (file) => repository.cancelAttachment(widget.id, file),
          reply: reply,
          onReplyCleared: () => setState(() => reply = null),
          targets: [
            for (final agent in view.detail.list('agents'))
              MentionTarget(
                agent['id'].toString(),
                agent['name'].toString(),
                agent: true,
              ),
            for (final member in view.detail.list('members'))
              MentionTarget(
                (member['user_id'] ?? member['id']).toString(),
                member['name'].toString(),
              ),
          ],
        ),
      ),
    );
  }

  static bool _open(Decision d) =>
      d.allowed == null && d.resolved == null && !d.endedUndecided;

  Widget _message(ChatMessage message, ApiClient api, String base) =>
      ChatMessageContent(
        message: message,
        endpoint: base,
        onLink: _link,
        imageLoader: (id, name) => _RemoteImage(
          key: ValueKey('$base/files/$id'),
          api: api,
          path: '$base/files/$id',
          id: id,
        ),
        onOpen: (file) => _share(api, base, file),
      );

  Widget _row(
    BuildContext context,
    TimelineRow row,
    LiveConversationRepository repository,
    ServerScope scope,
    String roomId,
  ) => switch (row) {
    TextRow() => ChatMarkdown(row.text, onLink: _link),
    SteerRow() => StatusLabel(icon: Icons.bolt_outlined, label: row.text),
    ApprovalRow() => StatusLabel(
      icon: Icons.verified_user_outlined,
      label: row.event['tool']?.toString() ?? '',
    ),
    ExecutionToolRow() => ToolRunStep(
      name: row.name,
      title: row.title,
      state: row.state,
      rawState: row.rawState,
      input: row.input,
      output: row.output,
      duration: row.durationMs,
      sequence: row.outputSequence,
      loadFull: (sequence) => repository.fullEvent(roomId, sequence),
      wrapDetail: (child) {
        final owner = GoRouterState.of(context);
        return _ChatToolSheet(
          pageKey: owner.pageKey,
          matchedLocation: owner.matchedLocation,
          scope: scope,
          child: child,
        );
      },
    ),
    ToolGroupRow() => ToolRunGroup(
      events: row.events,
      loadFull: (sequence) => repository.fullEvent(roomId, sequence),
    ),
  };

  Future<void> _link(Uri uri) async {
    if (!await launchUrl(uri, mode: LaunchMode.externalApplication) &&
        mounted) {
      Toast.show(context, AppStrings.of(context).t('mobile.failed'));
    }
  }

  Future<void> _share(ApiClient api, String base, Json file) async {
    final id = file['file_id']?.toString() ?? '';
    if (id.isEmpty) return;
    try {
      await exportFile(
        api,
        '$base/files/$id',
        file['name']?.toString() ?? id,
        share: true,
      );
    } catch (_) {
      if (mounted) {
        Toast.show(context, AppStrings.of(context).t('mobile.unavailable'));
      }
    }
  }
}

/// Downloads into the private preview folder and opens the system sheet, which
/// offers both saving and sharing.
Future<void> exportFile(
  ApiClient client,
  String apiPath,
  String name, {
  required bool share,
}) async {
  final path = await _fetch(client, apiPath, 'file');
  await SharePlus.instance.share(
    ShareParams(files: [XFile(path)], fileNameOverrides: [p.basename(name)]),
  );
}

class _ChatToolSheet extends ConsumerWidget {
  const _ChatToolSheet({
    required this.pageKey,
    required this.matchedLocation,
    required this.scope,
    required this.child,
  });

  final ValueKey<String> pageKey;
  final String matchedLocation;
  final ServerScope scope;
  final Widget child;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final sameScope = ref.watch(activeScopeProvider) == scope;
    final delegate = GoRouter.of(context).routerDelegate;
    return ListenableBuilder(
      listenable: delegate,
      builder: (context, _) {
        final location = delegate.currentConfiguration;
        if (sameScope &&
            location.isNotEmpty &&
            location.last.pageKey == pageKey &&
            location.last.matchedLocation == matchedLocation) {
          return child;
        }
        final sheet = ModalRoute.of(context);
        // A root sheet can stay under a newly pushed page. Remove only this
        // route so Back cannot reveal the previous room's output.
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (context.mounted && sheet != null && sheet.isActive) {
            sheet.navigator?.removeRoute(sheet);
          }
        });
        return const SizedBox.shrink();
      },
    );
  }
}

/// Reports a successful send; everything else goes straight through.
class _Tracked implements ConversationRepository {
  _Tracked(this._inner, this._onSent);
  final ConversationRepository _inner;
  final VoidCallback _onSent;

  @override
  Future<void> send(String conversationId, Draft draft) async {
    await _inner.send(conversationId, draft);
    _onSent();
  }

  @override
  Future<void> retry(String conversationId, String clientId) async {
    await _inner.retry(conversationId, clientId);
    _onSent();
  }

  @override
  Future<Page<ConversationSummary>> list({
    int page = 1,
    String search = '',
    Map<String, String> filters = const {},
  }) => _inner.list(page: page, search: search, filters: filters);
  @override
  Stream<ConversationView> watch(String id) => _inner.watch(id);
  @override
  Future<void> refresh(String id) => _inner.refresh(id);
  @override
  Future<void> loadEarlier(String id) => _inner.loadEarlier(id);
  @override
  Future<Json> create(Json body) => _inner.create(body);
  @override
  Future<void> discard(String id, String clientId) =>
      _inner.discard(id, clientId);
  @override
  Future<void> steer(String id, String turnId, String text) =>
      _inner.steer(id, turnId, text);
  @override
  Future<void> cancel(String id, {String? turnId}) =>
      _inner.cancel(id, turnId: turnId);
  @override
  Future<Json> fullEvent(String id, int sequence) =>
      _inner.fullEvent(id, sequence);
  @override
  Future<void> decide(
    String id,
    String turnId,
    String requestId, {
    required bool allow,
    String instruction = '',
  }) => _inner.decide(
    id,
    turnId,
    requestId,
    allow: allow,
    instruction: instruction,
  );
  @override
  Future<void> resolveDecision(
    String id,
    String turnId,
    String requestId, {
    required String action,
  }) => _inner.resolveDecision(id, turnId, requestId, action: action);
  @override
  Future<void> answer(
    String id,
    String turnId,
    String requestId, {
    required String action,
    String answer = '',
    String? optionId,
    List<Json>? nativeAnswers,
  }) => _inner.answer(
    id,
    turnId,
    requestId,
    action: action,
    answer: answer,
    optionId: optionId,
    nativeAnswers: nativeAnswers,
  );
}

Future<Directory> _previews() async =>
    Directory(p.join((await getTemporaryDirectory()).path, 'previews'));

/// Downloaded previews are readable files, so none outlives the app run.
Future<void> clearPreviews() async {
  final dir = await _previews();
  if (await dir.exists()) await dir.delete(recursive: true);
}

final _downloads = <String, Future<String>>{};

Future<String> _fetch(ApiClient api, String path, String id) {
  final key = '${api.server.id}$path';
  return _downloads.putIfAbsent(key, () async {
    try {
      final dir = await (await _previews()).create(recursive: true);
      final target = p.join(dir.path, '${key.hashCode}-$id');
      if (!await File(target).exists()) await api.download(path, target);
      return target;
    } catch (_) {
      unawaited(_downloads.remove(key));
      rethrow;
    }
  });
}

class _RemoteImage extends StatefulWidget {
  const _RemoteImage({
    super.key,
    required this.api,
    required this.path,
    required this.id,
  });
  final ApiClient api;
  final String path, id;
  @override
  State<_RemoteImage> createState() => _RemoteImageState();
}

class _RemoteImageState extends State<_RemoteImage> {
  late final file = _fetch(widget.api, widget.path, widget.id);
  @override
  Widget build(BuildContext context) => FutureBuilder<String>(
    future: file,
    builder: (context, state) {
      final failed = Text(
        AppStrings.of(context).t('mobile.previewUnavailable'),
      );
      if (state.hasError) return failed;
      if (!state.hasData) return const Skeleton(height: 120);
      return Image.file(
        File(state.requireData),
        fit: BoxFit.contain,
        cacheWidth: 1080,
        errorBuilder: (_, _, _) => failed,
      );
    },
  );
}
