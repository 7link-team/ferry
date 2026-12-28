import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';

import 'package:dio/dio.dart';

import '../../contracts/api.dart';
import '../../contracts/json.dart';
import '../../contracts/storage.dart';
import 'protocol_names.dart';
import 'session.dart';
import 'transport.dart';

const injectedVersion = String.fromEnvironment('CLIENT_VERSION');
String? clientVersion(Object? input) {
  if (input is! String || input.length > 39) return null;
  final m = RegExp(
    r'^v?((0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})(?:-alpha|-beta)?)$',
  ).firstMatch(input);
  if (m == null || m.groups([2, 3, 4]).any((v) => int.parse(v!) > 2147483647)) {
    return null;
  }
  return m[1];
}

String? get mobileKind => Platform.isAndroid
    ? 'android'
    : Platform.isIOS
    ? 'ios'
    : null;
String? get mobileArch => switch (Abi.current()) {
  Abi.androidArm64 || Abi.iosArm64 => 'aarch64',
  Abi.androidX64 || Abi.iosX64 => 'x86_64',
  _ => null,
};

String? clientInfo({
  required String version,
  required String? kind,
  String? arch,
  String? language,
  String? build,
}) {
  final v = clientVersion(version);
  if (v == null || !{'android', 'ios'}.contains(kind)) return null;
  final cpu = switch (arch) {
    'arm64' || 'arm64-v8a' => 'aarch64',
    _ => arch,
  };
  // Only public values. The native OS description can include a kernel hostname.
  final bytes = utf8.encode(
    jsonEncode({
      'kind': kind,
      'version': v,
      if (build != null && RegExp(r'^[A-Za-z0-9._-]{1,64}$').hasMatch(build))
        'build': build,
      'os': kind == 'ios' ? 'iOS' : 'Android',
      if ({'aarch64', 'x86_64'}.contains(cpu)) 'arch': cpu,
      if ({
        'en-US',
        'zh-CN',
        'zh-TW',
        'ja-JP',
        'ko-KR',
        'ms-MY',
      }.contains(language))
        'language': language,
    }),
  );
  return bytes.length > 768
      ? null
      : base64Url.encode(bytes).replaceAll('=', '');
}

class DioApiClient implements ApiClient, TerminalConnectionApi {
  DioApiClient(
    this.server,
    this._secrets, {
    String Function()? language,
    this.agent,
    this.buildNumber,
  }) : _language = language ?? _locale;
  static String _locale() =>
      Platform.localeName.split('.').first.replaceAll('_', '-');
  @override
  final ServerProfile server;
  final SecretStore _secrets;
  final String Function() _language;

  /// Shown in the list of signed-in devices, so people recognise this one.
  final String? agent;
  final String? buildNumber;
  int _reportEpoch = 0;
  bool _reported = false;
  bool _reporting = false;
  void resetReport() {
    _reportEpoch++;
    _reported = false;
    _reporting = false;
  }

  // No session headers, cookie lookup, renewal or redirects on this path.
  Future<Response<String>> checkUpdates(Map<String, String> query) async {
    _check();
    final cancel = CancelToken();
    try {
      return await _dio
          .getUri<String>(
            _uri('/client-updates', query),
            options: Options(responseType: ResponseType.plain),
            cancelToken: cancel,
          )
          .timeout(const Duration(seconds: 15));
    } finally {
      cancel.cancel();
    }
  }

  final _dio = Dio(
    BaseOptions(
      followRedirects: false,
      connectTimeout: _limit,
      receiveTimeout: _limit,
      sendTimeout: _limit,
      validateStatus: (_) => true,
    ),
  );
  static const _limit = Duration(seconds: 25);
  final _clock = Stopwatch()..start();
  int get _now => _clock.elapsedMilliseconds;
  final _sockets = <WebSocket>{};
  final _connecting = <HttpClient>{};
  final _requests = <CancelToken>{};
  bool _closed = false, _rejected = false;
  int _revision = 0;
  int _account = 0;
  Future<void>? _rotation;
  SessionWindow? _window;
  void Function()? onExpired;
  String get _key => 'session.${server.id}';

  void _check() {
    if (_closed) throw const ApiException(ApiErrorKind.cancelled);
  }

  Uri _uri(String path, Map<String, String>? query) {
    final base = server.baseUrl;
    if (!path.startsWith('/') ||
        path.startsWith('//') ||
        path.contains(RegExp(r'[?#\\]')) ||
        !{'http', 'https'}.contains(base.scheme) ||
        base.host.isEmpty ||
        base.userInfo.isNotEmpty ||
        base.hasQuery ||
        base.hasFragment) {
      throw const ApiException(ApiErrorKind.invalid);
    }
    final uri = Uri.tryParse('$base/api$path');
    if (uri == null) throw const ApiException(ApiErrorKind.invalid);
    if (uri.origin != base.origin ||
        uri.path != '${base.path}/api$path' ||
        uri.pathSegments.any(
          (s) => s == '..' || s == '.' || s.contains('/') || s.contains('\\'),
        )) {
      throw const ApiException(ApiErrorKind.invalid);
    }
    return query == null ? uri : uri.replace(queryParameters: query);
  }

  Future<Map<String, String>> _headers(String path) async {
    String? raw;
    try {
      raw = await _secrets.read(_key);
    } catch (_) {
      throw const ApiException(ApiErrorKind.unavailable);
    }
    _check();
    Json pair;
    try {
      pair = raw == null ? <String, dynamic>{} : asJson(jsonDecode(raw));
    } on FormatException {
      throw const ApiException(ApiErrorKind.invalid);
    }
    final cookies = <String>[];
    if (pair['base'] == server.baseUrl.toString()) {
      for (final name in [
        accessCookie,
        if (path == sessions || path.startsWith('$sessions/')) refreshCookie,
      ]) {
        final value = pair[name];
        if (value is String && value.isNotEmpty) cookies.add('$name=$value');
      }
    }
    return {
      requestHeader: '1',
      'Accept-Language': _language(),
      'User-Agent': ?agent,
      if (cookies.isNotEmpty) 'Cookie': cookies.join('; '),
    };
  }

  Future<void> _acceptPair(Headers headers) async {
    final pair = <String, String>{'base': server.baseUrl.toString()};
    for (final line in headers['set-cookie'] ?? const <String>[]) {
      final c = Cookie.fromSetCookieValue(line);
      if (c.name != accessCookie && c.name != refreshCookie) continue;
      if (c.secure && server.baseUrl.scheme != 'https') {
        throw const ApiException(ApiErrorKind.forbidden);
      }
      if (c.value.isNotEmpty && c.maxAge != 0) pair[c.name] = c.value;
    }
    if (pair.length != 3) {
      throw const ApiException(ApiErrorKind.server, maybeDelivered: true);
    }
    _check();
    try {
      await _secrets.write(_key, jsonEncode(pair));
    } catch (_) {
      throw const ApiException(ApiErrorKind.unavailable, maybeDelivered: true);
    }
    _check();
    _revision++;
    _rejected = false;
    _window = null;
  }

  Future<void> clearCredentials() async {
    _revision++;
    _window = null;
    _rejected = false;
    await Future.wait<void>([_secrets.delete(_key), _disconnect()]);
  }

  Future<void> _expire() async {
    await clearCredentials();
    onExpired?.call();
  }

  Future<Response<dynamic>> _request(
    String method,
    String path, {
    Object? body,
    Map<String, String>? query,
    ProgressCallback? progress,
    CancelToken? cancel,
    bool stream = false,
    bool restore = false,
    String? terminalConnection,
  }) async {
    _check();
    final token = cancel ?? CancelToken();
    final uri = _uri(path, query);
    final account = _account;
    final headers = await _headers(path);
    if (terminalConnection != null) {
      headers['X-Terminal-Connection'] = terminalConnection;
    }
    if (account != _account) throw const ApiException(ApiErrorKind.cancelled);
    if ((method == 'POST' &&
            {sessions, otpPath, renewal, '/setup', '/users'}.contains(path)) ||
        (restore && !_reported && headers.containsKey('Cookie'))) {
      final info = clientInfo(
        version: injectedVersion,
        kind: mobileKind,
        arch: mobileArch,
        language: headers['Accept-Language'],
        build: buildNumber,
      );
      if (info != null) headers['X-Client-Info'] = info;
    }
    if (cancel != null) headers['Accept'] = 'text/event-stream';
    final write = method != 'GET';
    _requests.add(token);
    try {
      final response = await _dio.requestUri<dynamic>(
        uri,
        data: body,
        cancelToken: token,
        onSendProgress: progress,
        options: Options(
          method: method,
          headers: headers,
          responseType: stream ? ResponseType.stream : ResponseType.bytes,
          receiveTimeout: cancel == null ? _limit : Duration.zero,
        ),
      );
      _check();
      if (account != _account) {
        throw ApiException(ApiErrorKind.cancelled, maybeDelivered: write);
      }
      final status = response.statusCode!;
      if (status < 200 || status >= 300) {
        String message = '';
        try {
          final bytes = stream
              ? await (response.data as ResponseBody).stream
                    .expand<int>((chunk) => chunk)
                    .toList()
                    .timeout(_limit)
              : response.data as List<int>;
          message =
              asJson(jsonDecode(utf8.decode(bytes)))['error']?.toString() ?? '';
        } catch (_) {
          /* Status and code remain authoritative for non-JSON errors. */
        }
        throw responseError(
          status,
          response.headers[errorHeader]?.firstOrNull,
          message: message,
          write: write,
        );
      }
      return response;
    } catch (e) {
      throw transportError(e, write: write);
    } finally {
      _requests.remove(token);
    }
  }

  Future<Json> _json(
    String method,
    String path, {
    Object? body,
    Map<String, String>? query,
    ProgressCallback? progress,
    bool restore = false,
    String? terminalConnection,
  }) async {
    final revision = _revision;
    final epoch = _reportEpoch;
    final response = await _request(
      method,
      path,
      restore: restore,
      terminalConnection: terminalConnection,
      body: body,
      query: query,
      progress: progress,
    );
    final bytes = response.data as List<int>?;
    Json data;
    try {
      data = bytes == null || bytes.isEmpty
          ? <String, dynamic>{}
          : jsonDecode(utf8.decode(bytes)) as Json;
    } catch (_) {
      throw ApiException(ApiErrorKind.server, maybeDelivered: method != 'GET');
    }
    if (path == '/me' &&
        epoch == _reportEpoch &&
        response.requestOptions.headers.containsKey('X-Client-Info') &&
        Identity(data).userId.isNotEmpty) {
      _reported = true;
    }
    if (method == 'POST' &&
        (path == renewal ||
            path == otpPath ||
            (path == sessions && data['otp_required'] != true))) {
      if (path != renewal) await _disconnect();
      await _acceptPair(response.headers);
    }
    if (path == renewal || path == '/me' && revision == _revision) {
      _window = SessionWindow.observe(
        path == renewal ? data : asJson(data['session']),
        _now,
      );
      _rejected = false;
    }
    return data;
  }

  Future<void> _rotate() async {
    var valid = false;
    try {
      await _json('GET', '/me');
      valid = true;
      if (_window?.due(_now) != true) return;
    } on ApiException catch (e) {
      if (e.status != 401) rethrow;
    }
    try {
      await _json('POST', renewal);
    } on ApiException catch (e) {
      if (e.status == 403) {
        _window?.enabled = false;
        if (valid) return;
      }
      if (e.status == 401 || e.status == 403) {
        await _expire();
      }
      rethrow;
    }
  }

  Future<void> _renew() => _rotation ??= _rotate()
      .catchError((Object error) {
        // Only the rotation may have reached the server. Never attribute
        // uncertain delivery of that POST to a business action waiting on it.
        if (error is ApiException && error.maybeDelivered) {
          throw ApiException(
            error.kind,
            status: error.status,
            code: error.code,
            message: error.message,
          );
        }
        throw error;
      })
      .whenComplete(() {
        _rotation = null;
      });

  /// Call on real foreground interaction, never on a polling timer.
  Future<void> activity() async {
    _check();
    if (_rotation != null) {
      await _rotation;
      return;
    }
    if (_rejected && _window != null && !_window!.resumable(_now)) {
      await _expire();
      throw const ApiException(ApiErrorKind.unauthorized, status: 401);
    }
    if (_rejected || _window?.due(_now) == true) await _renew();
  }

  /// The newest call a person caused. It may renew the sign-in, so a poll that
  /// is rejected meanwhile waits for it instead of reporting an ended session.
  Future<void>? _interactive;

  Future<T> _authorized<T>(
    Future<T> Function() action, {
    bool foreground = false,
    bool write = false,
  }) {
    final call = _attempt(action, foreground: foreground, write: write);
    if (foreground) {
      late final Future<void> settled;
      settled = call.then<void>((_) {}, onError: (Object _) {}).whenComplete(
        () {
          if (_interactive == settled) _interactive = null;
        },
      );
      _interactive = settled;
    }
    return call;
  }

  Future<T> _attempt<T>(
    Future<T> Function() action, {
    required bool foreground,
    required bool write,
  }) async {
    _check();
    final account = _account;
    if (foreground) {
      await activity();
    } else {
      await _rotation;
    }
    if (account != _account) throw const ApiException(ApiErrorKind.cancelled);
    final revision = _revision;
    try {
      return await action();
    } on ApiException catch (e) {
      if (e.status != 401 || account != _account) rethrow;
      if (revision == _revision) {
        if (_window != null && !_window!.resumable(_now)) {
          await _expire();
          rethrow;
        }
        if (!foreground) {
          _rejected = true;
          await _interactive;
          if (_rejected || account != _account) rethrow;
          return action();
        }
        await _renew();
      }
      if (write || account != _account) rethrow;
      return action();
    }
  }

  Future<Json> _restoreIdentity(Map<String, String>? query) async {
    if (_reported || _reporting) return _json('GET', '/me', query: query);
    final epoch = _reportEpoch;
    _reporting = true;
    try {
      return await _json('GET', '/me', query: query, restore: true);
    } finally {
      if (epoch == _reportEpoch) _reporting = false;
    }
  }

  @override
  Future<Json> get(
    String path, {
    Map<String, String>? query,
    bool userInitiated = false,
  }) => _authorized(
    () => path == '/me' && userInitiated
        ? _restoreIdentity(query)
        : _json('GET', path, query: query),
    foreground: userInitiated,
  );
  @override
  Future<Json> send(
    String method,
    String path, {
    Object? body,
    Map<String, String>? query,
  }) async {
    final verb = method.toUpperCase();
    Future<Json> action() => _json(verb, path, body: body, query: query);
    if (path == sessions || path.startsWith('$sessions/')) {
      await _rotation;
      if (path == renewal) {
        throw const ApiException(ApiErrorKind.invalid);
      }
      return action();
    }
    return _authorized(action, foreground: true, write: true);
  }

  @override
  Future<Json> upload(
    String path, {
    required String filePath,
    required String fileName,
    void Function(int sent, int total)? onProgress,
  }) async {
    try {
      final file = await MultipartFile.fromFile(filePath, filename: fileName);
      return await _authorized(
        () => _json(
          'POST',
          path,
          body: FormData.fromMap({'file': file}),
          progress: onProgress,
        ),
        foreground: true,
        write: true,
      );
    } on FileSystemException {
      throw const ApiException(ApiErrorKind.invalid);
    }
  }

  @override
  Future<void> download(
    String path,
    String toFile, {
    void Function(int received, int total)? onProgress,
  }) async {
    final account = _account;
    final response = await _authorized(
      () => _request('GET', path, stream: true),
    );
    final body = response.data as ResponseBody;
    final file = File(toFile);
    File? partial;
    try {
      partial = await File('$toFile.part').create(exclusive: true);
      final sink = partial.openWrite();
      var received = 0;
      final total =
          int.tryParse(response.headers.value('content-length') ?? '') ?? -1;
      try {
        await sink.addStream(
          body.stream.map((List<int> chunk) {
            _check();
            if (account != _account) {
              throw const ApiException(ApiErrorKind.cancelled);
            }
            received += chunk.length;
            onProgress?.call(received, total);
            return chunk;
          }),
        );
      } finally {
        await sink.close();
      }
      _check();
      if (account != _account) throw const ApiException(ApiErrorKind.cancelled);
      await partial.rename(file.path);
      partial = null;
    } catch (e) {
      throw transportError(e);
    } finally {
      if (partial != null && await partial.exists()) await partial.delete();
    }
  }

  @override
  Stream<ServerSentEvent> events(String path) {
    final token = CancelToken();
    StreamSubscription<ServerSentEvent>? sub;
    late StreamController<ServerSentEvent> controller;
    Future<void> listen() async {
      try {
        final response = await _authorized(
          () => _request('GET', path, stream: true, cancel: token),
        );
        if (token.isCancelled) return;
        final body = response.data as ResponseBody;
        _requests.add(token);
        sub = parseEvents(body.stream).listen(
          (event) {
            if (!_closed && !token.isCancelled) controller.add(event);
          },
          onError: (Object e) => controller.addError(transportError(e)),
          onDone: () {
            _requests.remove(token);
            controller.close();
          },
        );
        if (controller.isPaused) sub!.pause();
      } catch (e) {
        if (!token.isCancelled) controller.addError(transportError(e));
        await controller.close();
      }
    }

    controller = StreamController(
      onListen: listen,
      onPause: () => sub?.pause(),
      onResume: () => sub?.resume(),
      onCancel: () async {
        _requests.remove(token);
        token.cancel();
        await sub?.cancel();
      },
    );
    return controller.stream;
  }

  @override
  Future<ByteSocket> socket(String path, {Map<String, String>? query}) =>
      _socket(path, query: query);

  @override
  Future<Json> terminalMessage(String path, String connection, Json body) =>
      _authorized(
        () => _json('POST', path, body: body, terminalConnection: connection),
        foreground: true,
        write: true,
      );

  @override
  Future<ByteSocket> terminalSocket(String path) =>
      _socket(path, withOrigin: true);

  Future<ByteSocket> _socket(
    String path, {
    Map<String, String>? query,
    bool withOrigin = false,
  }) => _authorized(() async {
    final account = _account;
    final http = HttpClient()..connectionTimeout = _limit;
    _connecting.add(http);
    try {
      final uri = _uri(path, query);
      final headers = await _headers(path);
      if (withOrigin) headers['Origin'] = uri.origin;
      final ws = await upgrade(http, uri, headers).timeout(_limit);
      if (_closed || account != _account) {
        await ws.close();
        throw const ApiException(ApiErrorKind.cancelled);
      }
      _sockets.add(ws);
      ws.done.then<void>(
        (_) => _sockets.remove(ws),
        onError: (Object _) {
          _sockets.remove(ws);
        },
      );
      return ConnectedSocket(ws);
    } catch (e) {
      throw transportError(e);
    } finally {
      _connecting.remove(http);
      http.close(force: true);
    }
  });

  // A change of account invalidates old responses. A cookie rotation
  // keeps the same account and permits outstanding reads to finish.
  Future<void> _disconnect() async {
    _account++;
    resetReport();
    for (final token in _requests.toList()) {
      token.cancel();
    }
    for (final client in _connecting) {
      client.close(force: true);
    }
    final sockets = _sockets.toList();
    _sockets.clear();
    await Future.wait(
      sockets.map((s) async {
        try {
          await s.close();
        } on IOException {
          /* Peer has already disconnected. */
        }
      }),
    );
  }

  @override
  Future<void> close() async {
    _closed = true;
    _dio.close(force: true);
    await _disconnect();
  }
}
