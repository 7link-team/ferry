import 'dart:async';
import 'dart:convert';
import 'package:path/path.dart' as path;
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
  String _uploadPath(String room, DraftAttachment attachment) =>
      '${_room(room)}/file-uploads/${path.basenameWithoutExtension(attachment.localPath)}';

  /// Staging assigns a unique UUID to each encrypted copy before it is persisted.
  /// The same UUID survives draft to outbox handoff and app restarts.
  Future<Json> uploadAttachment(
    String room,
    DraftAttachment file,
    void Function(int, int)? onProgress,
  ) async {
    final epoch = _epoch;
    final receiptPath = _uploadPath(room, file);
    var endpoint = receiptPath;
    try {
      final receipt = await api.get(receiptPath, userInitiated: true);
      _check(epoch);
      switch (receipt['state']) {
        case 'uploaded':
          final attachment = asJson(receipt['attachment']);
          if (attachment['file_id'] == null)
            throw const FormatException('Missing file id');
          return attachment;
        case 'cancelled':
          throw const ApiException(ApiErrorKind.cancelled);
        case 'missing':
          break;
        default:
          throw const FormatException('Invalid upload receipt');
      }
    } on ApiException catch (error) {
      if (error.status != 404 && error.status != 405) rethrow;
      endpoint = '${_room(room)}/files';
    }
    _check(epoch);
    return drafts.staging.withUploadFile(file, (filePath) {
      _check(epoch);
      return api.upload(
        endpoint,
        filePath: filePath,
        fileName: file.name,
        onProgress: onProgress,
      );
    });
  }

  Future<void> cancelAttachment(String room, DraftAttachment file) async {
    final epoch = _epoch;
    try {
      await api.send('DELETE', _uploadPath(room, file));
    } on ApiException catch (error) {
      if (error.status != 404 && error.status != 405) rethrow;
      _check(epoch);
      final id = file.uploaded?['file_id'];
      if (id != null) {
        await api.send(
          'DELETE',
          '${_room(room)}/files/${Uri.encodeComponent(id.toString())}',
        );
      }
    }
    _check(epoch);
  }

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
                : switch (item['state']) {
                    'failed' => OutboxState.failed,
                    'discarding' => OutboxState.discarding,
                    _ => OutboxState.maybeDelivered,
                  },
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
    if (!_sending.add(clientId)) {
      throw const ApiException(ApiErrorKind.conflict);
    }
    final epoch = _epoch;
    try {
      final row = await _find(conversationId, clientId);
      if (row == null) return;
      final files = decodeDraft(
        row,
      ).attachments.where((file) => file.localPath.endsWith('.stage'));
      if (files.isNotEmpty &&
          (row['state'] == 'failed' || row['state'] == 'discarding')) {
        row['state'] = 'discarding';
        _check(epoch);
        await store.writeDocument(scope.key, 'outbox', clientId, row);
        for (final file in files) {
          _check(epoch);
          await cancelAttachment(conversationId, file);
        }
      }
      _check(epoch);
      await _remove(row);
    } finally {
      _sending.remove(clientId);
      if (!_disposed && epoch == _epoch) await _publish(conversationId);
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
    Future<void> Function(int epoch)? beforeSend,
  }) async {
    final epoch = _epoch;
    final lock = key ?? '$id/$path';
    if (!_actions.add(lock)) throw const ApiException(ApiErrorKind.conflict);
    try {
      _check(epoch);
      if (beforeSend != null) await beforeSend(epoch);
      _check(epoch);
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
    String instruction = '',
  }) => _once(
    conversationId,
    'turns/$turnId/decisions',
    {'request_id': requestId, 'allow': allow},
    key: '$conversationId/$turnId/$requestId',
    beforeSend: allow && beforeAllow != null || instruction.isNotEmpty
        ? (epoch) async {
            if (!validApprovalInstruction(instruction)) {
              throw const ApiException(ApiErrorKind.invalid);
            }
            if (allow && beforeAllow != null && !await beforeAllow!()) {
              throw const ApiException(ApiErrorKind.cancelled);
            }
            final text = instruction.trim();
            if (text.isEmpty) return;
            try {
              await _sendApprovalInstruction(
                conversationId,
                turnId,
                requestId,
                text,
                epoch,
              );
            } on ApiException catch (error) {
              // The decision has not been sent. The receipt resolves the
              // instruction's delivery state on an explicit retry.
              throw ApiException(
                error.kind,
                status: error.status,
                code: error.code,
                message: error.message,
              );
            }
          }
        : null,
  );

  Future<void> _sendApprovalInstruction(
    String id,
    String turnId,
    String requestId,
    String text,
    int epoch,
  ) async {
    final base = _room(id);
    // Same FNV-1a key as the web client, so changing clients can still find
    // an instruction already accepted on another route.
    var hash = BigInt.parse('6c62272e07bb014262b821756295c58d', radix: 16);
    final prime = BigInt.parse('1000000000000000000013b', radix: 16);
    for (final byte in utf8.encode(jsonEncode([turnId, requestId, text]))) {
      hash = ((hash ^ BigInt.from(byte)) * prime).toUnsigned(128);
    }
    final clientId = 'approval-${hash.toRadixString(16).padLeft(32, '0')}';

    _check(epoch);
    final receipt = await api.get('$base/send-receipts/$clientId');
    _check(epoch);
    if (receipt['client_id'] != clientId || !receipt.containsKey('id')) {
      throw const ApiException(ApiErrorKind.unavailable);
    }
    if (receipt['id'] case final String id when id.isNotEmpty) return;
    if (receipt['id'] != null) {
      throw const ApiException(ApiErrorKind.unavailable);
    }

    final room = ConversationDetail(await api.get(base));
    final turn = room.turns.where((turn) => turn.id == turnId).firstOrNull;
    if (turn == null ||
        turn.state != 'running' ||
        turn.ownerId != scope.userId) {
      throw const ApiException(ApiErrorKind.conflict, code: 'approval_expired');
    }
    if (!turn.decisions.any(
      (decision) =>
          decision.requestId == requestId &&
          decision.allowed == null &&
          decision.resolved == null &&
          !decision.endedUndecided &&
          !decision.flag('dispatching') &&
          !decision.isQuestion,
    )) {
      throw const ApiException(ApiErrorKind.conflict, code: 'approval_expired');
    }
    _check(epoch);
    final live = await api.get('$base/live', query: {'after': '0'});
    if (asJsonList(
      live['nodes'],
    ).map(RunNode.new).any((node) => node.turnId == turnId && node.canSteer)) {
      try {
        _check(epoch);
        await api.send(
          'POST',
          '$base/turns/${Uri.encodeComponent(turnId)}/steers',
          body: {'text': text, 'client_id': clientId},
        );
        return;
      } on ApiException catch (error) {
        if (error.status != 409 || error.maybeDelivered) rethrow;
      }
    }

    final body = {'client_id': clientId, 'prompt': text, 'attachments': []};
    _check(epoch);
    if (room.str('kind') == 'group') {
      final agent = turn.str('agent_id');
      await api.send(
        'POST',
        '$base/messages',
        body: {
          ...body,
          'agents': [if (agent.isNotEmpty) agent],
          'mentions': [],
        },
      );
      return;
    }
    // The server checks whether all live nodes can consume the queue. If it
    // refuses, keep the explanation in the UI and leave the approval open.
    await api.send('POST', '$base/queue', body: body);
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
  Future<void> continueMissingSession(String conversationId, String turnId) =>
      _once(
        conversationId,
        'turns/${Uri.encodeComponent(turnId)}/continuations',
        {'client_id': 'native-continuation-$turnId'},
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
