part of 'conversation_repository.dart';

class _RoomFeed {
  _RoomFeed(this.repo, this.id);
  final LiveConversationRepository repo;
  final String id;
  final updates = StreamController<ConversationView>.broadcast();
  Timer? poll, reconnect;
  StreamSubscription<ServerSentEvent>? subscription;
  int failures = 0, generation = 0;
  bool connected = false, active = false, again = false, needsSnapshot = true;
  int? fetching;
  bool get running => active && repo._foreground && !updates.isClosed;
  void start() {
    if (running) return;
    active = true;
    if (repo._foreground) unawaited(tick());
  }

  void stop() {
    active = false;
    generation++;
    again = false;
    needsSnapshot = true;
    poll?.cancel();
    reconnect?.cancel();
    unawaited(subscription?.cancel());
    subscription = null;
    connected = false;
  }

  void signal() {
    if (!running) return;
    if (fetching == generation) {
      again = true;
    } else {
      unawaited(tick());
    }
  }

  Future<void> tick() async {
    if (!running) return;
    poll?.cancel();
    final current = generation;
    fetching = current;
    try {
      await repo._queued(
        id,
        () => repo._sync(
          id,
          valid: () => current == generation,
          snapshot: needsSnapshot,
        ),
      );
      if (!running || current != generation) return;
      needsSnapshot = false;
      if (subscription == null && reconnect?.isActive != true) listen();
    } catch (e, stack) {
      if (!running || current != generation) return;
      needsSnapshot = true;
      if (e is ApiException && (_lost(e) || e.kind == ApiErrorKind.cancelled)) {
        stop();
        updates.addError(e, stack);
        unawaited(updates.close());
        return;
      }
      try {
        if (!await repo._publish(id, stale: true) && running) {
          updates.addError(e, stack);
        }
      } catch (error, trace) {
        if (running) updates.addError(error, trace);
      }
    } finally {
      if (current == generation && running) {
        fetching = null;
        final delay = again
            ? 0
            : repo._busy.contains(id)
            ? 500
            : connected
            ? 20000
            : 3000;
        again = false;
        poll = Timer(Duration(milliseconds: delay), signal);
      }
    }
  }

  void listen() {
    final current = generation;
    void lost() {
      if (current != generation || !running || reconnect?.isActive == true) {
        return;
      }
      connected = false;
      unawaited(subscription?.cancel());
      subscription = null;
      final seconds = 1 << failures;
      if (failures < 5) failures++;
      reconnect = Timer(Duration(seconds: seconds), () {
        if (running) listen();
      });
      poll?.cancel();
      poll = Timer(const Duration(seconds: 3), signal);
    }

    try {
      subscription = repo.api
          .events('${repo._room(id)}/changes')
          .listen(
            (event) {
              if (current != generation || !running) return;
              if (event.event == 'ready' || event.event == 'changed') {
                connected = true;
                failures = 0;
                signal();
              }
            },
            onError: (Object _) => lost(),
            onDone: lost,
            cancelOnError: true,
          );
    } catch (_) {
      lost();
    }
  }
}

bool _lost(ApiException e) =>
    const {401, 403, 404}.contains(e.status) ||
    const {
      ApiErrorKind.forbidden,
      ApiErrorKind.notFound,
      ApiErrorKind.unauthorized,
    }.contains(e.kind);

Json _prepend(Json older, Json latest) {
  List<Json> combine(String key) {
    final newer = asJsonList(latest[key]);
    final seen = newer.map((e) => e['id']).toSet();
    return [
      for (final row in asJsonList(older[key]))
        if (seen.add(row['id'])) row,
      ...newer,
    ];
  }

  return {
    ...latest,
    'messages': combine('messages'),
    'turns': combine('turns'),
    'has_earlier': older['has_earlier'] == true,
  };
}

extension _Sync on LiveConversationRepository {
  Future<Json> _older(String id, Json latest) async {
    final before = asJsonList(latest['messages']).firstOrNull?['id'];
    if (before == null) throw const FormatException('Missing history anchor');
    final older = await api.get(
      '${_room(id)}/earlier',
      query: {'before': '$before'},
    );
    final merged = _prepend(older, latest);
    if (merged['has_earlier'] == true &&
        asJsonList(merged['messages']).first['id'] == before) {
      throw const FormatException('History did not advance');
    }
    return merged;
  }

  Future<List<Json>> _runs(String id, Json detail) async {
    if (asJsonList(detail['turns']).isEmpty) return [];
    final first = asJsonList(detail['messages']).firstOrNull?['id']?.toString();
    final result = <Json>[];
    final seen = <String>{};
    String? before;
    do {
      final page = await api.get(
        '${_room(id)}/runs',
        query: {if (before != null) 'before': before},
      );
      result.addAll(asJsonList(page['items']));
      before = page['next']?.toString();
      if (page['has_more'] != true ||
          before == null ||
          first == null ||
          BigInt.parse(before) <= BigInt.parse(first)) {
        break;
      }
      if (!seen.add(before)) throw const FormatException('Repeated run page');
    } while (true);
    return result;
  }

  Future<void> _sync(
    String id, {
    bool Function()? valid,
    bool force = false,
    bool earlier = false,
    bool snapshot = true,
  }) async {
    final epoch = _epoch;
    void check() {
      _check(epoch);
      if (valid?.call() == false) {
        throw const ApiException(ApiErrorKind.cancelled);
      }
    }

    check();
    final old = await store.readDocument(scope.key, 'rooms', id);
    var cursor = await store.cursor(scope.key, id);
    final live = await api.get(
      '${_room(id)}/live',
      query: {'after': '$cursor'},
    );
    check();
    final reload =
        force ||
        old == null ||
        old['revision'] != live['revision'] ||
        live['revision'] == null;
    var detail = reload ? await api.get(_room(id)) : asJson(old['detail']);
    check();
    if (detail['id']?.toString() != id) {
      throw const FormatException('Wrong conversation');
    }
    // Reload previously displayed pages on revision changes. A retraction can
    // affect an older page without producing any event.
    final anchor = asJsonList(
      asJson(old?['detail'])['messages'],
    ).firstOrNull?['id']?.toString();
    if (reload && anchor != null) {
      while (detail['has_earlier'] == true) {
        final first = asJsonList(detail['messages']).firstOrNull?['id'];
        if (first == null || BigInt.parse('$first') <= BigInt.parse(anchor)) {
          break;
        }
        detail = await _older(id, detail);
        check();
      }
    }
    if (earlier && detail['has_earlier'] == true) {
      detail = await _older(id, detail);
      check();
    }
    final history = reload || earlier
        ? await _runs(id, detail)
        : asJsonList(old['history']);
    check();
    var page = live;
    var target = cursor;
    var recovery = false;
    var changed = false;
    while (true) {
      final next = page['next'];
      if (next is! int || next < cursor) {
        throw const FormatException('Invalid cursor');
      }
      if (next > target) target = next;
      final fresh = <Json>[];
      final start = cursor;
      final items = asJsonList(page['items']).toList()
        ..sort(
          (a, b) => (a['sequence'] as int).compareTo(b['sequence'] as int),
        );
      for (final item in items) {
        final n = item['sequence'] as int;
        if (n <= cursor) continue;
        if (n > next) throw const FormatException('Event past cursor');
        if (n != cursor + 1) break;
        fresh.add(item);
        cursor = n;
      }
      if (fresh.isNotEmpty) {
        check();
        await store.appendEvents(scope.key, id, fresh, cursor);
        changed = true;
      }
      if (cursor >= target && page['has_more'] != true) break;
      if (start == cursor && recovery) throw const FormatException('Event gap');
      recovery = true;
      check();
      page = await api.get('${_room(id)}/events', query: {'after': '$cursor'});
      check();
    }
    final liveNodes = asJsonList(live['nodes']);
    final nodes = {
      for (final n in [...history, ...liveNodes]) n['id']: n,
    }.values.toList();
    if (liveNodes.any(
      (n) => const {'running', 'queued', 'stopping'}.contains(n['state']),
    )) {
      _busy.add(id);
    } else {
      _busy.remove(id);
    }
    check();
    final dirty =
        reload ||
        earlier ||
        changed ||
        jsonEncode(old['nodes']) != jsonEncode(nodes) ||
        old['truncated'] != live['truncated'];
    if (dirty) {
      await store.writeDocument(scope.key, 'rooms', id, {
        'detail': detail,
        'nodes': nodes,
        'history': history,
        'revision': live['revision'],
        'truncated': live['truncated'],
        'cached_at': DateTime.now().millisecondsSinceEpoch,
      });
      await store.trim(maxBytesPerServer: 200 * 1024 * 1024);
    }
    check();
    if (snapshot || dirty) await _publish(id);
  }
}
