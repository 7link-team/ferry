import 'dart:typed_data';

import 'json.dart';

/// One saved server. [baseUrl] is normalized: no trailing slash, may carry a path prefix.
class ServerProfile {
  const ServerProfile({
    required this.id,
    required this.baseUrl,
    required this.name,
  });
  final String id;
  final Uri baseUrl;
  final String name;
}

/// Isolation key for every cache row, draft and subscription.
class ServerScope {
  const ServerScope({
    required this.serverId,
    required this.userId,
    required this.workspaceId,
  });
  final String serverId;
  final String userId;
  final String workspaceId;
  String get key => '$serverId/$userId/$workspaceId';

  @override
  bool operator ==(Object other) => other is ServerScope && other.key == key;
  @override
  int get hashCode => key.hashCode;
}

class Workspace extends Model {
  const Workspace(super.raw);
  String get id => str('id');
  String get name => str('name');
  Set<String> get permissions => {
    for (final p in (raw['permissions'] as List? ?? const [])) p.toString(),
  };
}

class Identity extends Model {
  const Identity(super.raw);
  String get userId => map('user')['id']?.toString() ?? '';
  String get name => map('user')['name']?.toString() ?? '';
  String get email => map('user')['email']?.toString() ?? '';
  bool get clusterMachineAlerts => flag('cluster_machine_alerts');
  List<Workspace> get workspaces => [
    for (final w in list('workspaces')) Workspace(w),
  ];
}

sealed class SessionState {
  const SessionState();
}

class SessionUnknown extends SessionState {
  const SessionUnknown();
}

/// Sign-in required. [expired]: caches stay locked and drafts are kept.
class SessionSignedOut extends SessionState {
  const SessionSignedOut({this.expired = false});
  final bool expired;
}

class SessionActive extends SessionState {
  const SessionActive(this.identity);
  final Identity identity;
}

enum ApiErrorKind {
  network,
  timeout,
  unauthorized,
  forbidden,
  notFound,
  conflict,
  invalid,
  tooLarge,
  unavailable,
  server,
  cancelled,
}

class ApiException implements Exception {
  const ApiException(
    this.kind, {
    this.status,
    this.code,
    this.message = '',
    this.maybeDelivered = false,
  });
  final ApiErrorKind kind;
  final int? status;

  /// `X-Error-Code`, when the server publishes one.
  final String? code;
  final String message;

  /// The request may have reached the server: never repeat an approval or deployment on this.
  final bool maybeDelivered;
  @override
  String toString() => 'ApiException($kind, $status, $code)';
}

class ServerSentEvent {
  const ServerSentEvent(this.event, this.data);
  final String event;
  final String data;
}

abstract interface class ByteSocket {
  /// Binary frames as [Uint8List], control frames as [String].
  Stream<Object> get frames;
  void sendBytes(Uint8List bytes);
  void sendText(String text);
  Future<void> close();
}

/// One client per server. Paths are relative to `/api`, e.g. `/workspaces/1/conversations`.
/// Implementations refresh once on 401, never replay writes, and never leave [server]'s origin.
abstract interface class ApiClient {
  ServerProfile get server;
  Future<Json> get(
    String path, {
    Map<String, String>? query,
    bool userInitiated = false,
  });
  Future<Json> send(
    String method,
    String path, {
    Object? body,
    Map<String, String>? query,
  });
  Future<Json> upload(
    String path, {
    required String filePath,
    required String fileName,
    void Function(int sent, int total)? onProgress,
  });
  Future<void> download(
    String path,
    String toFile, {
    void Function(int received, int total)? onProgress,
  });
  Stream<ServerSentEvent> events(String path);
  Future<ByteSocket> socket(String path, {Map<String, String>? query});
  Future<void> close();
}

/// Transport for a terminal conversation's live connection.
abstract interface class TerminalConnectionApi {
  Future<ByteSocket> terminalSocket(String path);
  Future<Json> terminalMessage(String path, String connection, Json body);
}

enum LoginStep { done, challenge, otp }

class LoginResult {
  const LoginResult(this.step, {this.detail = const {}});
  final LoginStep step;
  final Json detail;
}

abstract interface class AuthRepository {
  Stream<SessionState> watch(String serverId);
  SessionState current(String serverId);
  Future<LoginResult> login(
    String serverId, {
    required String email,
    required String password,
    String? challengeToken,
  });
  Future<LoginResult> submitOtp(
    String serverId, {
    required String otpToken,
    required String code,
  });
  Future<Json> requestChallenge(String serverId, Json body);
  Future<LoginResult> verifyChallenge(String serverId, Json body);
  Future<void> reload(String serverId);

  /// Clears credentials, cache and drafts of this server.
  Future<void> logout(String serverId);
}

abstract interface class ServerRepository {
  Stream<List<ServerProfile>> watch();
  Future<ServerProfile> probe(String input, {bool allowHttp = false});
  Future<void> save(ServerProfile profile);
  Future<void> remove(String serverId);
}
