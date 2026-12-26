import 'dart:async';
import '../../../contracts/api.dart';
import '../../../contracts/conversations.dart';
import '../../../contracts/json.dart';
import '../../../contracts/storage.dart';
import '../../../core/storage/local_store.dart';

class LiveInboxRepository implements InboxRepository {
  LiveInboxRepository(this.api, this.store, this.scope) {
    if (api.server.id != scope.serverId) throw ArgumentError('Server mismatch');
  }
  final ApiClient api;
  final LocalStore store;
  final ServerScope scope;
  final _updates = StreamController<Inbox>.broadcast();
  final _actions = <String>{};
  Future<void>? _fetching;
  Timer? _timer;
  bool _foreground = true;
  String get _base => '/workspaces/${Uri.encodeComponent(scope.workspaceId)}';
  int get _epoch => store is DriftLocalStore
      ? (store as DriftLocalStore).epoch(scope.key)
      : 0;
  void dispose() {
    _timer?.cancel();
    unawaited(_updates.close());
  }

  void setForeground(bool value) {
    _foreground = value;
    _timer?.cancel();
    if (value && _updates.hasListener) unawaited(_poll());
  }

  void _schedule() {
    _timer?.cancel();
    if (_foreground && _updates.hasListener && !_updates.isClosed) {
      _timer = Timer(const Duration(seconds: 20), _poll);
    }
  }

  Future<void> _poll() async {
    try {
      await refresh();
    } catch (_) {
      /* Forwarded through the watch stream. */
    }
  }

  @override
  Stream<Inbox> watch() {
    late StreamController<Inbox> output;
    StreamSubscription<Inbox>? sub;
    output = StreamController(
      onListen: () async {
        try {
          final epoch = _epoch;
          final cached = await store.readDocument(
            scope.key,
            'inbox',
            'current',
          );
          if (!output.hasListener) return;
          if (_updates.isClosed || epoch != _epoch) {
            throw const ApiException(ApiErrorKind.cancelled);
          }
          if (cached != null) {
            output.add(
              Inbox({
                ...cached,
                'stale': true,
                'items': [
                  for (final item in asJsonList(cached['items']))
                    {...item, 'actions': []},
                ],
              }),
            );
          }
          sub = _updates.stream.listen(
            output.add,
            onError: output.addError,
            onDone: output.close,
          );
          if (_foreground) await _poll();
        } catch (e, stack) {
          if (output.hasListener) output.addError(e, stack);
        }
      },
      onCancel: () async {
        await sub?.cancel();
        if (!_updates.hasListener) _timer?.cancel();
      },
    );
    return output.stream;
  }

  @override
  Future<void> refresh() => _fetching ??= _load().whenComplete(() {
    _fetching = null;
  });
  Future<Json> _fetch() async {
    try {
      return await api.get('$_base/inbox');
    } on ApiException catch (e) {
      if (e.status != 404 && e.kind != ApiErrorKind.notFound) rethrow;
    }
    final rooms = <String, Json>{};
    var count = 0;
    for (var page = 1; ; page++) {
      final result = await api.get(
        '$_base/conversations',
        query: {'page': '$page', 'page_size': '200'},
      );
      final items = asJsonList(result['items']);
      for (final item in items) {
        final room = ConversationSummary(item);
        if (room.pendingInRoom > 0) rooms[room.id] = item;
      }
      count += items.length;
      if (items.isEmpty || count >= (result['total'] as int)) break;
    }
    return {
      'legacy': true,
      'conversations': rooms.values.toList(),
      'items': [],
      'running': [],
      'failed': [],
      'truncated': false,
    };
  }

  Future<void> _load() async {
    final epoch = _epoch;
    var retry = true;
    try {
      final data = await _fetch();
      if (_updates.isClosed || epoch != _epoch) {
        throw const ApiException(ApiErrorKind.cancelled);
      }
      await store.writeDocument(scope.key, 'inbox', 'current', data);
      if (!_updates.isClosed && epoch == _epoch) _updates.add(Inbox(data));
    } catch (e, stack) {
      if (e is ApiException) {
        if (_updates.isClosed || epoch != _epoch) {
          retry = false;
        } else if (e.kind == ApiErrorKind.forbidden || e.status == 403) {
          retry = false;
          await store.clearScope(scope.key);
        } else if (e.kind == ApiErrorKind.unauthorized ||
            e.status == 401 ||
            e.kind == ApiErrorKind.cancelled) {
          retry = false;
        }
      }
      if (!_updates.isClosed) _updates.addError(e, stack);
      rethrow;
    } finally {
      if (retry) {
        _schedule();
      } else {
        _timer?.cancel();
      }
    }
  }

  Future<Json> _act(
    InboxItem item,
    String action,
    String method,
    String path,
    Json body,
  ) async {
    final epoch = _epoch;
    if (_updates.isClosed) throw const ApiException(ApiErrorKind.cancelled);
    if (!item.actions.contains(action)) {
      throw const ApiException(ApiErrorKind.forbidden);
    }
    if (!_actions.add(path)) throw const ApiException(ApiErrorKind.conflict);
    try {
      return await api.send(
        method,
        '$_base/conversations/${item.conversationId}/$path',
        body: body,
      );
    } finally {
      try {
        // A read started before this decision cannot confirm its outcome.
        try {
          await _fetching;
        } catch (_) {
          /* Already reported to observers. */
        }
        if (!_updates.isClosed && epoch == _epoch) await _poll();
      } finally {
        _actions.remove(path);
      }
    }
  }

  Future<Json> decideCard(InboxItem item, {required bool submit}) {
    final id = item.str('card_id');
    if (item.kind != InboxKind.actionCard || id.isEmpty) {
      throw const ApiException(ApiErrorKind.invalid);
    }
    return _act(
      item,
      submit ? 'submit' : 'reject',
      'POST',
      'action-cards/$id/decisions',
      {'submit': submit},
    );
  }

  Future<Json> changeReminder(InboxItem item, String operation) {
    final id = item.str('reminder_id');
    if (item.kind != InboxKind.reminder ||
        id.isEmpty ||
        item.raw['version'] is! int) {
      throw const ApiException(ApiErrorKind.invalid);
    }
    return _act(item, operation, 'PATCH', 'reminders/$id', {
      'operation': operation,
      'version': item.integer('version'),
    });
  }
}
