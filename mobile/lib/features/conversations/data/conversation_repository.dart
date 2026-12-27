import 'dart:async';
import 'dart:convert';
import 'package:uuid/uuid.dart';
import '../../../contracts/api.dart';
import '../../../contracts/conversations.dart';
import '../../../contracts/json.dart';
import '../../../contracts/storage.dart';
import '../../../core/storage/local_store.dart';
import 'draft_store.dart';
part 'sync.dart';
part 'outbox.dart';

class LiveConversationRepository implements ConversationRepository {
  LiveConversationRepository(
    this.api,
    this.store,
    this.scope, {
    this.onProgress,
    this.onInboxChanged,
    this.beforeAllow,
  }) : drafts = LocalDraftStore(store, scope) {
    if (api.server.id != scope.serverId) throw ArgumentError('Server mismatch');
  }
  final ApiClient api;
  final LocalStore store;
  final ServerScope scope;
  final LocalDraftStore drafts;
  final void Function(String clientId, int index, int sent, int total)?
  onProgress;
  final Future<void> Function()? onInboxChanged;

  /// Asked before an approval is sent; false sends nothing.
  final Future<bool> Function()? beforeAllow;
  final _rooms = <String, _RoomFeed>{};
  final _busy = <String>{};
  final _sending = <String>{};
  final _actions = <String>{};
  final _queues = <String, Future<void>>{};
  bool _foreground = true, _disposed = false;
  String get _base =>
      '/workspaces/${Uri.encodeComponent(scope.workspaceId)}/conversations';
  String _room(String id) => '$_base/${Uri.encodeComponent(id)}';
  int get _epoch => store is DriftLocalStore
      ? (store as DriftLocalStore).epoch(scope.key)
      : 0;
  void _check(int epoch) {
    if (_disposed || epoch != _epoch) {
      throw const ApiException(ApiErrorKind.cancelled);
    }
  }

  void setForeground(bool value) {
    if (_foreground == value) return;
    _foreground = value;
    for (final f in _rooms.values) {
      if (value) {
        f.start();
      } else {
        f.stop();
      }
    }
  }

  void dispose() {
    _disposed = true;
    for (final feed in _rooms.values.toList()) {
      feed.stop();
      unawaited(feed.updates.close());
    }
    _rooms.clear();
  }

  @override
  Future<Page<ConversationSummary>> list({
    int page = 1,
    String search = '',
    Map<String, String> filters = const {},
  }) async {
    final epoch = _epoch;
    final query = {
      ...filters,
      'page': '$page',
      if (search.isNotEmpty) 'q': search,
    };
    final key = jsonEncode(query);
    Json data;
    try {
      data = await api.get(_base, query: query, userInitiated: true);
      _check(epoch);
      await store.writeDocument(scope.key, 'lists', key, {
        ...data,
        '_key': key,
      });
      await store.trim(maxBytesPerServer: 200 * 1024 * 1024);
    } on ApiException catch (e) {
      if (e.kind == ApiErrorKind.forbidden) await store.clearScope(scope.key);
      if (!const {
        ApiErrorKind.network,
        ApiErrorKind.timeout,
        ApiErrorKind.unavailable,
      }.contains(e.kind)) {
        rethrow;
      }
      _check(epoch);
      final cached = await store.readDocument(scope.key, 'lists', key);
      if (cached == null) rethrow;
      data = cached;
    }
    _check(epoch);
    return Page(
      items: asJsonList(data['items']).map(ConversationSummary.new).toList(),
      total: data['total'] as int,
      page: data['page'] as int? ?? page,
    );
  }

  @override
  Future<Json> create(Json body) => api.send('POST', _base, body: body);

  @override
  Stream<ConversationView> watch(String conversationId) {
    final id = conversationId;
    late StreamController<ConversationView> output;
    StreamSubscription<ConversationView>? listener;
    _RoomFeed? feed;
    output = StreamController(
      onListen: () async {
        try {
          final epoch = _epoch;
          _check(epoch);
          final cached = await _view(id, true);
          if (!output.hasListener || _disposed) return;
          _check(epoch);
          if (cached != null) output.add(cached);
          final room = _rooms.putIfAbsent(id, () => _RoomFeed(this, id));
          feed = room;
          listener = room.updates.stream.listen(
            output.add,
            onError: output.addError,
            onDone: output.close,
          );
          if (!room.active && _foreground) room.start();
        } catch (e, stack) {
          if (output.hasListener) {
            output.addError(e, stack);
            unawaited(output.close());
          }
        }
      },
      onCancel: () async {
        await listener?.cancel();
        final room = feed;
        if (room != null && !room.updates.hasListener) {
          room.stop();
          if (_rooms[id] == room) _rooms.remove(id);
          unawaited(room.updates.close());
        }
      },
    );
    return output.stream;
  }

  Future<ConversationView?> _view(String id, bool stale) async {
    final row = await store.readDocument(scope.key, 'rooms', id);
    if (row == null) return null;
    final pending = await _outbox(id);
    return ConversationView(
      detail: ConversationDetail(asJson(row['detail'])),
      nodes: asJsonList(row['nodes']).map(RunNode.new).toList(),
      events: (await store.events(scope.key, id)).map(LiveEvent.new).toList(),
      outbox: [
        for (final item in pending)
          OutboxMessage(
            clientId: item['client_id'] as String,
            draft: decodeDraft(item),
            state: _sending.contains(item['client_id'])
                ? OutboxState.sending
                : item['state'] == 'failed'
                ? OutboxState.failed
                : OutboxState.maybeDelivered,
            error: item['error'] as String?,
          ),
      ],
      stale: stale,
      cachedAt: DateTime.fromMillisecondsSinceEpoch(
        row['cached_at'] as int,
        isUtc: true,
      ),
    );
  }

  Future<bool> _publish(String id, {bool stale = false}) async {
    final feed = _rooms[id];
    if (feed == null || !feed.running) return false;
    final epoch = _epoch;
    final view = await _view(id, stale);
    if (view == null || !feed.running || _epoch != epoch) return false;
    feed.updates.add(view);
    return true;
  }

  Future<void> _queued(String id, Future<void> Function() work) {
    final epoch = _epoch;
    final task = (_queues[id] ?? Future<void>.value()).then((_) async {
      _check(epoch);
      try {
        await work();
      } on ApiException catch (e) {
        if (_lost(e) && epoch == _epoch && !_disposed) {
          if (e.status != 401 && e.kind != ApiErrorKind.unauthorized) {
            await _purge(id);
          }
          final feed = _rooms.remove(id);
          if (feed != null) {
            feed.stop();
            feed.updates.addError(e, StackTrace.current);
            unawaited(feed.updates.close());
          }
        }
        rethrow;
      }
    });
    late Future<void> tail;
    tail = task.catchError((Object _) {}).whenComplete(() {
      if (_queues[id] == tail) _queues.remove(id);
    });
    _queues[id] = tail;
    return task;
  }

  Future<void> _purge(String id) async {
    await store.deleteDocument(scope.key, 'rooms', id);
    await drafts.write(id, const Draft());
    for (final item in await _outbox(id)) {
      await _remove(item);
    }
    await store.deleteDocument(scope.key, 'inbox', 'current');
    // Search and list previews can retain the room's last message.
    for (final row in await store.documents(scope.key, 'lists')) {
      if (asJsonList(row['items']).any((r) => r['id'] == id) &&
          row['_key'] is String) {
        await store.deleteDocument(scope.key, 'lists', row['_key'] as String);
      }
    }
  }

  @override
  Future<void> refresh(String conversationId) =>
      _queued(conversationId, () => _sync(conversationId));
  @override
  Future<void> loadEarlier(String conversationId) =>
      _queued(conversationId, () => _sync(conversationId, earlier: true));
  @override
  Future<Json> fullEvent(String conversationId, int sequence) =>
      api.get('${_room(conversationId)}/events/$sequence', userInitiated: true);
  @override
  Future<void> send(String conversationId, Draft draft) =>
      _enqueue(conversationId, draft);
  @override
  Future<void> retry(String conversationId, String clientId) =>
      _retry(conversationId, clientId);
  @override
  Future<void> discard(String conversationId, String clientId) async {
    if (_sending.contains(clientId)) {
      throw const ApiException(ApiErrorKind.conflict);
    }
    final row = await _find(conversationId, clientId);
    if (row != null) {
      await _remove(row);
      await _publish(conversationId);
    }
  }

  Future<void> _reconcile(String id) async {
    try {
      await _queued(id, () => _sync(id, force: true));
    } catch (e, stack) {
      final feed = _rooms[id];
      if (feed != null && feed.running) feed.updates.addError(e, stack);
    }
    try {
      await onInboxChanged?.call();
    } catch (_) {
      /* Inbox reports its own refresh errors. */
    }
  }

  Future<void> _once(
    String id,
    String path,
    Json? body, {
    String method = 'POST',
    String? key,
  }) async {
    final epoch = _epoch;
    final lock = key ?? '$id/$path';
    if (!_actions.add(lock)) throw const ApiException(ApiErrorKind.conflict);
    try {
      _check(_epoch);
      await api.send(method, '${_room(id)}/$path', body: body);
    } finally {
      try {
        if (!_disposed && epoch == _epoch) await _reconcile(id);
      } finally {
        _actions.remove(lock);
      }
    }
  }

  @override
  Future<void> steer(String conversationId, String turnId, String text) =>
      _once(conversationId, 'turns/$turnId/steers', {'text': text.trim()});
  @override
  Future<void> cancel(String conversationId, {String? turnId}) => _once(
    conversationId,
    turnId == null ? 'cancellations' : 'turns/$turnId/cancellations',
    null,
  );
  @override
  Future<void> decide(
    String conversationId,
    String turnId,
    String requestId, {
    required bool allow,
  }) async {
    if (allow && beforeAllow != null && !await beforeAllow!()) {
      throw const ApiException(ApiErrorKind.cancelled);
    }
    await _once(
      conversationId,
      'turns/$turnId/decisions',
      {'request_id': requestId, 'allow': allow},
      key: '$conversationId/$turnId/$requestId',
    );
  }

  @override
  Future<void> answer(
    String conversationId,
    String turnId,
    String requestId, {
    required String action,
    String answer = '',
    String? optionId,
    List<Json>? nativeAnswers,
  }) => _once(
    conversationId,
    'turns/$turnId/question-answers',
    {
      'request_id': requestId,
      'action': action,
      if (answer.isNotEmpty) 'answer': answer,
      if (optionId != null) 'option_id': optionId,
      if (nativeAnswers != null) 'answers': nativeAnswers,
    },
    key: '$conversationId/$turnId/$requestId',
  );

  /// 'resumed' is only the receipt. Use continueDecision for a new continuation.
  @override
  Future<void> resolveDecision(
    String conversationId,
    String turnId,
    String requestId, {
    required String action,
  }) => _once(
    conversationId,
    'turns/$turnId/decision-resolutions',
    {'request_id': requestId, 'action': action},
    key: '$conversationId/$turnId/$requestId',
  );
  Future<void> continueDecision(
    String id,
    String turnId,
    String requestId,
    Draft continuation,
  ) async {
    final key = 'continue/$id/$turnId/$requestId';
    if (!_actions.add(key)) throw const ApiException(ApiErrorKind.conflict);
    try {
      await send(id, continuation);
      await resolveDecision(id, turnId, requestId, action: 'resumed');
    } finally {
      _actions.remove(key);
    }
  }

  Future<void> edit(String id, String messageId, String prompt, int version) =>
      _once(id, 'messages/$messageId', {
        'prompt': prompt,
        'version': version,
      }, method: 'PATCH');
  Future<void> retract(String id, String messageId, int version) =>
      _once(id, 'messages/$messageId', {'version': version}, method: 'DELETE');
}
