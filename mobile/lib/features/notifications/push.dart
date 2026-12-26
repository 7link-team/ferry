import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:uuid/uuid.dart';

import '../../contracts/api.dart';
import '../../contracts/json.dart';
import '../../contracts/providers.dart';
import '../../contracts/routes.dart';
import '../../contracts/storage.dart';

const categories = [
  'approval',
  'question',
  'conversation',
  'pipeline_failure',
  'pipeline_approval',
  'workflow_failure',
  'alert',
];
typedef OpenNotification = void Function(ServerScope scope, String route);
typedef UnlockNotification = Future<bool> Function(ServerScope scope);

String? notificationRoute(Json value) {
  final target = asJson(value['target']);
  String? id(String key) {
    final v = target[key];
    return v is String && RegExp(r'^[1-9][0-9]*$').hasMatch(v) ? v : null;
  }

  final chat = id('conversation_id'), run = id('run_id');
  return switch (value['kind']) {
    'approval' ||
    'question' ||
    'conversation' when chat != null => Routes.conversation(chat),
    'pipeline_failure' ||
    'pipeline_approval' when run != null => Routes.pipelineRun(run),
    'workflow_failure' when run != null => Routes.workflowExecution(run),
    'alert_firing' ||
    'alert_recovered' when id('alert_event_id') != null => Routes.alerts,
    _ => null,
  };
}

abstract interface class PushChannel {
  String get provider;
  bool get configured;
  Future<bool> available();
  Future<bool> permission();
  Future<String> zone();
  Future<String?> start({required bool request});
  Future<void> stop({bool last = false});
  Future<bool> validZone(String zone);
  Stream<String> get tokens;
  Stream<Json> get taps;
}

class NativePushChannel implements PushChannel {
  NativePushChannel({
    this.firebaseOptions = const {},
    this.apnsEnabled = false,
  });
  final Map<String, String> firebaseOptions;
  final bool apnsEnabled;
  static const _bridge = MethodChannel('app.client/push');
  final _tokens = StreamController<String>.broadcast();
  final _taps = StreamController<Json>();
  bool _running = false;
  @override
  String get provider => Platform.isIOS ? 'apns' : 'fcm';
  @override
  bool get configured => Platform.isIOS
      ? apnsEnabled
      : Platform.isAndroid &&
            [
              'apiKey',
              'appId',
              'projectId',
              'messagingSenderId',
            ].every((k) => firebaseOptions[k]?.trim().isNotEmpty == true);
  @override
  Future<bool> available() async {
    if (!configured) return false;
    if (Platform.isIOS) return true;
    return await _bridge.invokeMethod<bool>('available') == true;
  }

  @override
  Future<String> zone() async =>
      await _bridge.invokeMethod<String>('zone') ?? '';
  @override
  Future<bool> validZone(String zone) async =>
      await _bridge.invokeMethod<bool>('validZone', zone) == true;
  @override
  Future<bool> permission() async =>
      await _bridge.invokeMethod<bool>('permission') == true;
  @override
  Future<String?> start({required bool request}) async {
    if (!configured) return null;
    _running = true;
    return _bridge.invokeMethod<String>('start', {
      'request': request,
      if (Platform.isAndroid)
        for (final key in ['apiKey', 'appId', 'projectId', 'messagingSenderId'])
          key: firebaseOptions[key],
    });
  }

  @override
  Future<void> stop({bool last = false}) async {
    if (!_running && !last) return;
    _running = false;
    await _bridge.invokeMethod<void>('stop', last);
  }

  @override
  Stream<String> get tokens => _tokens.stream;
  @override
  Stream<Json> get taps {
    _bridge.setMethodCallHandler((call) async {
      if (call.method == 'tap') _taps.add(asJson(call.arguments));
      if (call.method == 'token' && _running && call.arguments is String) {
        _tokens.add(call.arguments as String);
      }
    });
    unawaited(_bridge.invokeMethod<void>('ready').catchError((Object _) {}));
    return _taps.stream;
  }

  void dispose() {
    _bridge.setMethodCallHandler(null);
    _tokens.close();
    _taps.close();
  }
}

final pushChannelProvider = Provider<PushChannel>((ref) {
  final native = NativePushChannel();
  ref.onDispose(native.dispose);
  return native;
});
final pushManagerProvider = Provider<PushManager>((ref) {
  final manager = PushManager(
    ref.watch(secretStoreProvider),
    ref.watch(pushChannelProvider),
  );
  ref.onDispose(manager.dispose);
  ref.listen(activeScopeProvider, (_, scope) {
    manager.attach(
      scope,
      scope == null ? null : ref.read(apiClientProvider(scope.serverId)),
    );
  }, fireImmediately: true);
  return manager;
});

final _randomId = RegExp(r'^[a-f0-9]{32}$');
const _invalid = ApiException(ApiErrorKind.invalid);
const _conflict = ApiException(ApiErrorKind.conflict);
const _cancelled = ApiException(ApiErrorKind.cancelled);

class PushManager extends ChangeNotifier {
  PushManager(this._store, this.channel);
  final SecretStore _store;
  final PushChannel channel;
  ServerScope? _scope;
  ApiClient? _client;
  int _generation = 0;
  StreamSubscription<String>? _listener;
  String? _token;
  String? _nextToken;
  Completer<void>? _idle;
  Future<void> get idle => _idle?.future ?? Future.value();
  Future<void>? _loading;
  Future<void> _writing = Future.value();
  final _records = <String, Json>{};
  String _installation = '';
  Json device = const {};
  bool available = false;
  bool _busy = false;
  bool get busy => _busy;
  bool get active => device['state'] == 'active';
  Json get _record => _records[_scope?.key] ?? const {};
  bool get closing => _record['intent'] == 'close';
  bool get subscribed => _record['intent'] == 'on';
  bool get opening => _record['intent'] == 'opening';
  String get _base => '/workspaces/${_scope!.workspaceId}';
  String get _path => '$_base/push-devices/$_installation';
  static const _key = 'notification.installation.v1';
  void attach(ServerScope? scope, ApiClient? client) {
    if (_scope == scope && identical(_client, client)) return;
    _generation++;
    _stop();
    _scope = scope;
    _client = client;
    device = const {};
    available = false;
    _busy = false;
    _idle?.complete();
    _idle = null;
  }

  void _stop({bool removing = false}) {
    _listener?.cancel();
    _listener = null;
    _token = null;
    _nextToken = null;
    final last =
        removing &&
        !_records.entries.any(
          (entry) =>
              entry.key != _scope?.key &&
              const ['on', 'opening'].contains(entry.value['intent']),
        );
    unawaited(channel.stop(last: last).catchError((Object _) {}));
  }

  @override
  void dispose() {
    _generation++;
    _stop();
    super.dispose();
  }

  Future<void> _load() async {
    final raw = await _store.read(_key);
    if (raw == null) {
      _installation = const Uuid().v4();
      await _persist();
    } else {
      final data = asJson(jsonDecode(raw));
      _installation = data['id'] as String;
      if (!RegExp(
        r'^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$',
      ).hasMatch(_installation)) {
        throw _invalid;
      }
      _seen.addAll(asJson(data['seen']).cast<String, int>());
      for (final e in asJson(data['records']).entries) {
        _records[e.key] = asJson(e.value);
      }
    }
  }

  Future<void> _ready() async {
    try {
      await (_loading ??= _load());
    } catch (_) {
      _loading = null;
      rethrow;
    }
  }

  Future<void> _persist() {
    final value = jsonEncode({
      'id': _installation,
      'records': _records,
      'seen': _seen,
    });
    final next = _writing.then((_) => _store.write(_key, value));
    _writing = next.catchError((Object _) {});
    return next;
  }

  Future<void> _intent(
    int g,
    String intent, [
    String? binding,
    Json? desired,
  ]) async {
    _check(g);
    final s = _scope!;
    _records[s.key] = {
      'server': s.serverId,
      'user': s.userId,
      'workspace': s.workspaceId,
      'intent': intent,
      'binding': ?binding,
      'desired': ?desired,
    };
    await _persist();
    _check(g);
  }

  void _check(int g) {
    if (g != _generation || _client == null) throw _cancelled;
  }

  Future<Json> _get(int g) async {
    _check(g);
    final row = await _client!.get(_path);
    _check(g);
    if (!_version(row) || !['none', 'active'].contains(row['state'])) {
      throw _invalid;
    }
    if (row['state'] == 'active' &&
        (!_randomId.hasMatch(row['binding_id'] as String) ||
            !validOptions(row))) {
      throw _invalid;
    }
    return device = row;
  }

  bool _version(Json row) =>
      row['version'] is String &&
      RegExp(r'^[1-9][0-9]*$').hasMatch(row['version']);
  Future<void> _capabilities(int g) async {
    _check(g);
    available = false;
    final caps = await _client!.get('$_base/push-capabilities');
    _check(g);
    final enabled =
        caps['enabled'] == true &&
        caps['providers'] is List &&
        (caps['providers'] as List).contains(channel.provider) &&
        await channel.available();
    _check(g);
    available = enabled;
    if (!enabled) _stop();
  }

  Future<void> _run(
    Future<void> Function(int) action, {
    bool close = false,
  }) async {
    if (_scope == null || (_busy && !close)) throw _cancelled;
    final g = close ? ++_generation : _generation;
    _busy = true;
    _idle ??= Completer<void>();
    notifyListeners();
    try {
      await _ready();
      _check(g);
      await action(g);
    } finally {
      if (g == _generation) {
        _busy = false;
        _idle?.complete();
        _idle = null;
        notifyListeners();
        final pending = _nextToken;
        _nextToken = null;
        if (pending != null) unawaited(_rotation(g, pending));
      }
    }
  }

  Future<void> refresh() => _run((g) async {
    if (closing) {
      await _delete(g);
      return;
    }
    await _capabilities(g);
    await _get(g);
    if (active && _record['intent'] == 'off') {
      await _delete(g);
      return;
    }
    if (!active) {
      _stop();
      if (subscribed) await _intent(g, 'off');
    } else if (opening && _matches(device, asJson(_record['desired']))) {
      await _intent(g, 'on', device['binding_id']);
    }
    if (!active ||
        !available ||
        !subscribed ||
        device['binding_id'] != _record['binding'] ||
        device['provider'] != channel.provider ||
        (device['categories'] as List).isEmpty) {
      _stop();
      return;
    }
    if (_listener != null && await channel.permission()) return;
    _check(g);
    final token = await channel.start(request: false);
    _check(g);
    if (token == null) {
      _stop();
      return;
    }
    await _rotate(g, token);
  });
  Future<void> unsubscribe() => _run((g) async {
    _stop(removing: true);
    await _intent(g, 'close');
    await _delete(g);
  }, close: true);
  Future<void> _delete(int g) async {
    if (!closing) await _intent(g, 'close');
    for (var attempt = 0; attempt < 2; attempt++) {
      final row = await _get(g);
      _check(g);
      try {
        final result = await _client!.send(
          'DELETE',
          _path,
          query: {'version': row['version']},
        );
        _check(g);
        if (result['state'] != 'none' ||
            !_version(result) ||
            row['version'] == result['version']) {
          throw _invalid;
        }
        device = result;
        await _intent(g, 'off');
        return;
      } on ApiException catch (e) {
        if (attempt == 1 || !_uncertain(e)) {
          if (_uncertain(e)) await _get(g);
          rethrow;
        }
      }
    }
  }

  bool _uncertain(ApiException e) =>
      e.maybeDelivered ||
      [
        ApiErrorKind.conflict,
        ApiErrorKind.network,
        ApiErrorKind.timeout,
      ].contains(e.kind);
  Future<void> save(Json options) => _run((g) async {
    if (closing || !validOptions(options)) throw _invalid;
    final expected = device['binding_id'];
    await _capabilities(g);
    if (!available) throw const ApiException(ApiErrorKind.unavailable);
    final row = await _get(g);
    _check(g);
    if (expected != row['binding_id'] ||
        (active && row['provider'] != channel.provider)) {
      throw _conflict;
    }
    final empty = (options['categories'] as List).isEmpty;
    if (!active && empty) throw _invalid;
    if (!await channel.validZone(options['timezone'])) throw _invalid;
    _check(g);
    final token = empty ? _token : await channel.start(request: true);
    _check(g);
    if (token == null) {
      throw const ApiException(ApiErrorKind.forbidden, code: 'permission');
    }
    try {
      await _put(g, options, token);
    } catch (e) {
      if (g == _generation && !active) {
        _stop();
        if (e is ApiException && e.kind == ApiErrorKind.conflict) {
          await _intent(g, 'off');
        }
      }
      rethrow;
    }
  });
  void _listen(int g, String token) {
    _token = token;
    _listener ??= channel.tokens.listen((next) => _rotation(g, next));
  }

  Future<void> _rotation(int g, String next) async {
    if (g != _generation || !subscribed) return;
    if (_busy) {
      _nextToken = next;
      return;
    }
    if (next == _token) return;
    try {
      await _run((g) => _rotate(g, next));
    } catch (_) {
      if (g == _generation) _stop();
    }
  }

  Future<void> _rotate(int g, String token) async {
    final binding = _record['binding'];
    await _capabilities(g);
    if (!available) return;
    final row = await _get(g);
    _check(g);
    if (!active ||
        binding != row['binding_id'] ||
        row['provider'] != channel.provider ||
        (row['categories'] as List).isEmpty) {
      _stop();
      if (!active) await _intent(g, 'off');
      return;
    }
    await _put(g, row, token, rotation: true);
  }

  bool _matches(Json row, Json fields) =>
      fields.isNotEmpty &&
      fields.entries.every(
        (e) => e.key == 'categories'
            ? setEquals((row[e.key] as List).toSet(), (e.value as List).toSet())
            : row[e.key] == e.value,
      );

  Future<void> _put(
    int g,
    Json options,
    String token, {
    bool rotation = false,
  }) async {
    _check(g);
    if (token.isEmpty ||
        utf8.encode(token).length > 4096 ||
        RegExp(r'[\s\x00-\x1f\x7f]').hasMatch(token) ||
        (channel.provider == 'apns' &&
            !RegExp(r'^(?:[a-fA-F0-9]{2})+$').hasMatch(token))) {
      throw _invalid;
    }
    final binding = device['binding_id'];
    final fields = {
      'platform': channel.provider == 'apns' ? 'ios' : 'android',
      'provider': channel.provider,
      for (final key in [
        'timezone',
        'locale',
        'categories',
        'quiet_start',
        'quiet_end',
      ])
        key: options[key],
    };
    if (binding == null) await _intent(g, 'opening', null, fields);
    for (var attempt = 0; attempt < 2; attempt++) {
      _check(g);
      final version = device['version'];
      ApiException? failure;
      try {
        await _client!.send(
          'PUT',
          _path,
          body: {
            ...fields,
            'version': version,
            'binding_id': ?binding,
            'token': channel.provider == 'apns' ? token.toLowerCase() : token,
          },
        );
      } on ApiException catch (e) {
        if (!_uncertain(e)) rethrow;
        failure = e;
      }
      final row = await _get(g);
      _check(g);
      if (active &&
          (binding == null || binding == row['binding_id']) &&
          _matches(row, fields) &&
          (failure == null || row['version'] != version) &&
          failure?.kind != ApiErrorKind.conflict) {
        await _intent(g, 'on', row['binding_id']);
        if ((row['categories'] as List).isEmpty) {
          _stop();
        } else {
          _listen(g, token);
        }
        return;
      }
      if (rotation && active && !_matches(row, fields)) throw _conflict;
      if (attempt > 0 ||
          failure == null ||
          row['binding_id'] != binding ||
          (binding == null && failure.kind == ApiErrorKind.conflict)) {
        throw failure ?? _conflict;
      }
      await _capabilities(g);
      if (!available) throw const ApiException(ApiErrorKind.unavailable);
    }
  }

  final _opening = <String>{};
  Future<void> open(
    Json data,
    UnlockNotification unlock,
    OpenNotification navigate, {
    VoidCallback? onStale,
  }) async {
    if (data.length != 3 ||
        data['v'] != '1' ||
        ![
          'b',
          'e',
        ].every((k) => data[k] is String && _randomId.hasMatch(data[k]))) {
      return;
    }
    await _ready();
    final matches = _records.values.where(
      (r) => r['intent'] == 'on' && r['binding'] == data['b'],
    );
    if (matches.length != 1) return;
    final r = matches.single;
    final scope = ServerScope(
      serverId: r['server'],
      userId: r['user'],
      workspaceId: r['workspace'],
    );
    final key = '${scope.key}/${data['b']}/${data['e']}';
    if (!_opening.add(key)) return;
    try {
      if (_seen[key] != null ||
          !await unlock(scope) ||
          _scope != scope ||
          _record['binding'] != data['b']) {
        return;
      }
      final g = _generation;
      _check(g);
      final value = await _client!.get('$_base/push-events/${data['e']}');
      _check(g);
      if (_record['binding'] != data['b']) return;
      final route = notificationRoute(value);
      if (route == null) {
        onStale?.call();
        return;
      }
      final now = DateTime.now().millisecondsSinceEpoch;
      _seen.removeWhere((k, v) => now - v >= 86400000);
      _seen[key] = now;
      await _persist();
      _check(g);
      navigate(scope, route);
    } on ApiException catch (e) {
      if (e.kind == ApiErrorKind.notFound || e.kind == ApiErrorKind.forbidden) {
        onStale?.call();
      } else if (e.kind != ApiErrorKind.cancelled) {
        rethrow;
      }
    } finally {
      _opening.remove(key);
    }
  }

  final _seen = <String, int>{};
}

bool validOptions(Json data) {
  final c = data['categories'],
      zone = data['timezone'],
      a = data['quiet_start'],
      b = data['quiet_end'];
  return c is List &&
      c.every(categories.contains) &&
      c.toSet().length == c.length &&
      zone is String &&
      utf8.encode(zone).length <= 64 &&
      RegExp(r'^[A-Za-z0-9_+.-]+(?:/[A-Za-z0-9_+.-]+)*$').hasMatch(zone) &&
      [
        'zh-CN',
        'zh-TW',
        'en-US',
        'ja-JP',
        'ko-KR',
        'ms-MY',
      ].contains(data['locale']) &&
      ((a == null && b == null) ||
          (a is int &&
              b is int &&
              a >= 0 &&
              a < 1440 &&
              b >= 0 &&
              b < 1440 &&
              a != b));
}
