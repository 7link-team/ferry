import 'dart:async';

import '../../contracts/api.dart';
import '../../contracts/json.dart';
import '../../contracts/storage.dart';
import '../../core/network/api_client.dart';
import '../../core/network/protocol_names.dart';

bool isRecoveryCode(String value) => RegExp(
  r'^[a-fA-F0-9]{32}$',
).hasMatch(value.replaceAll(RegExp(r'[-\s]'), ''));

class NetworkAuthRepository implements AuthRepository {
  NetworkAuthRepository(this._lookup, this._cache);
  final ApiClient Function(String) _lookup;
  final LocalStore _cache;
  final _states = <String, SessionState>{};
  final _changes = StreamController<String>.broadcast();

  ApiClient _client(String id) {
    final client = _lookup(id);
    if (client.server.id != id) throw const ApiException(ApiErrorKind.invalid);
    if (client is DioApiClient) {
      client.onExpired = () =>
          _publish(id, const SessionSignedOut(expired: true));
    }
    return client;
  }

  void _publish(String id, SessionState state) {
    if (_changes.isClosed) return;
    _states[id] = state;
    _changes.add(id);
  }

  @override
  SessionState current(String serverId) =>
      _states[serverId] ?? const SessionUnknown();
  @override
  Stream<SessionState> watch(String serverId) => Stream.multi((controller) {
    final sub = _changes.stream
        .where((id) => id == serverId)
        .listen((id) => controller.add(current(id)), onDone: controller.close);
    controller.onCancel = sub.cancel;
    controller.add(current(serverId));
  });

  @override
  Future<void> reload(String serverId) async {
    final client = _client(serverId);
    final data = await client.get('/me', userInitiated: true);
    final identity = Identity(data);
    if (identity.userId.isEmpty) throw const ApiException(ApiErrorKind.server);
    _publish(serverId, SessionActive(identity));
  }

  @override
  Future<LoginResult> login(
    String serverId, {
    required String email,
    required String password,
    String? challengeToken,
  }) async {
    final address = email.trim();
    Json data;
    try {
      data = await _client(serverId).send(
        'POST',
        sessions,
        body: {
          'email': address,
          'password': password,
          'login_verification_token': ?challengeToken,
        },
      );
    } on ApiException catch (e) {
      if (e.status != 428) rethrow;
      final detail = await requestChallenge(serverId, {'email': address});
      if (detail['required'] != true) rethrow;
      return LoginResult(LoginStep.challenge, detail: detail);
    }
    if (data['otp_required'] == true) {
      if (!validToken(data['otp_token'])) {
        throw const ApiException(ApiErrorKind.server);
      }
      return LoginResult(LoginStep.otp, detail: data);
    }
    await reload(serverId);
    return const LoginResult(LoginStep.done);
  }

  static bool validToken(Object? value) => value is String && value.isNotEmpty;
  @override
  Future<Json> requestChallenge(String serverId, Json body) =>
      _client(serverId).send('POST', challengePath, body: body);
  @override
  Future<LoginResult> verifyChallenge(String serverId, Json body) async {
    final data = await _client(serverId).send('POST', verifyPath, body: body);
    if (!validToken(data['login_verification_token'])) {
      throw const ApiException(ApiErrorKind.server);
    }
    // Verification only completes the proof. Credentials stay with the caller.
    return LoginResult(LoginStep.challenge, detail: data);
  }

  @override
  Future<LoginResult> submitOtp(
    String serverId, {
    required String otpToken,
    required String code,
  }) async {
    final value = code.trim();
    final recovery = isRecoveryCode(value);
    await _client(serverId).send(
      'POST',
      otpPath,
      body: {'token': otpToken, 'code': value, 'use_recovery': recovery},
    );
    await reload(serverId);
    return const LoginResult(LoginStep.done);
  }

  @override
  Future<void> logout(String serverId) async {
    final client = _client(serverId);
    try {
      await client.send('DELETE', sessions);
    } finally {
      try {
        if (client is DioApiClient) await client.clearCredentials();
      } finally {
        _publish(serverId, const SessionSignedOut());
        await _cache.clearScope('$serverId/');
      }
    }
  }

  Future<void> dispose() => _changes.close();
}
