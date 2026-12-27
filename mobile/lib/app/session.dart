import 'dart:async';

import 'package:flutter/foundation.dart';

import '../contracts/api.dart';
import '../contracts/json.dart';
import '../contracts/storage.dart';
import '../features/servers/server_repository.dart';

/// Which server, user and workspace are on screen. The choice and the last known
/// identity are stored, so a cold start without a network opens the cached data.
class AppSession extends ChangeNotifier {
  AppSession(this._store, this.servers, this._auth);
  final LocalStore _store;
  final AppServers servers;
  final AuthRepository _auth;

  static const _scope = 'client.session';
  static const _collection = 'active';
  static const _id = 'current';

  String? _serverId;
  Identity? _identity;
  String? _workspaceId;
  StreamSubscription<SessionState>? _watch;
  bool _disposed = false;

  String? get serverId => _serverId;
  Identity? get identity => _identity;
  Workspace? get workspace =>
      _identity?.workspaces.where((w) => w.id == _workspaceId).firstOrNull;
  ServerScope? get scope {
    final current = workspace;
    return _serverId == null || current == null
        ? null
        : ServerScope(
            serverId: _serverId!,
            userId: _identity!.userId,
            workspaceId: current.id,
          );
  }

  Future<void> restore() async {
    await servers.load();
    final saved = await _store.readDocument(_scope, _collection, _id);
    final id = saved?['server_id']?.toString();
    if (id == null || servers.byId(id) == null) return;
    _serverId = id;
    final identity = Identity(asJson(saved!['identity']));
    if (identity.userId.isNotEmpty) {
      _identity = identity;
      _workspaceId = saved['workspace_id']?.toString();
      _pickWorkspace();
    }
    _follow();
    // The cached identity stays on screen until the server answers.
    unawaited(revalidate());
  }

  /// A network failure keeps the cached identity; only the server ends a session.
  Future<void> revalidate() async {
    final id = _serverId;
    if (id == null || _identity == null) return;
    try {
      await _auth.reload(id);
    } on ApiException {
      // An expired session arrives through the auth stream.
    }
  }

  /// Call after a successful sign-in, or to open a server that is still signed in.
  /// Returns false when that server needs a sign-in first.
  Future<bool> activate(String serverId) async {
    if (servers.byId(serverId) == null) return false;
    var state = _auth.current(serverId);
    if (state is SessionUnknown) {
      try {
        await _auth.reload(serverId);
      } on ApiException catch (e) {
        if (e.kind != ApiErrorKind.unauthorized) rethrow;
      }
      state = _auth.current(serverId);
    }
    if (state is! SessionActive || _disposed) return false;
    if (_serverId != serverId) _workspaceId = null;
    _serverId = serverId;
    _identity = state.identity;
    _pickWorkspace();
    _follow();
    notifyListeners();
    await _save();
    return true;
  }

  Future<void> selectWorkspace(String id) async {
    if (_identity?.workspaces.any((w) => w.id == id) != true ||
        id == _workspaceId) {
      return;
    }
    _workspaceId = id;
    notifyListeners();
    await _save();
  }

  void _follow() {
    unawaited(_watch?.cancel());
    final id = _serverId!;
    _watch = _auth.watch(id).listen((state) => _apply(id, state));
  }

  void _apply(String id, SessionState state) {
    if (_disposed || id != _serverId) return;
    switch (state) {
      case SessionUnknown():
        return;
      case SessionSignedOut():
        if (_identity == null) return;
        _identity = null;
        _workspaceId = null;
      case SessionActive(:final identity):
        final previous = _identity;
        _identity = identity;
        if (previous != null && previous.userId == identity.userId) {
          final kept = {for (final w in identity.workspaces) w.id};
          for (final gone in previous.workspaces) {
            if (!kept.contains(gone.id)) {
              unawaited(_store.clearScope('$id/${identity.userId}/${gone.id}'));
            }
          }
        }
        _pickWorkspace();
    }
    notifyListeners();
    unawaited(_save());
  }

  void _pickWorkspace() {
    final all = _identity?.workspaces ?? const <Workspace>[];
    if (!all.any((w) => w.id == _workspaceId)) {
      _workspaceId = all.firstOrNull?.id;
    }
  }

  Future<void> _save() => _store.writeDocument(_scope, _collection, _id, {
    'server_id': _serverId,
    'workspace_id': _workspaceId,
    'identity': _identity?.raw,
  });

  @override
  void dispose() {
    _disposed = true;
    unawaited(_watch?.cancel());
    super.dispose();
  }
}

/// Saved servers, also readable without waiting: network clients are created
/// synchronously from a server id.
class AppServers extends StoredServerRepository {
  AppServers(super.store, {super.language});
  final _known = <String, ServerProfile>{};

  /// Runs before a server is forgotten: close its client, drop its credentials.
  Future<void> Function(String serverId)? onRemove;

  ServerProfile? byId(String id) => _known[id];

  Future<void> load() async {
    final all = await watch().first;
    _known
      ..clear()
      ..addEntries(all.map((s) => MapEntry(s.id, s)));
  }

  @override
  Future<void> save(ServerProfile profile) async {
    _known[profile.id] = profile;
    try {
      await super.save(profile);
    } catch (_) {
      _known.remove(profile.id);
      rethrow;
    }
  }

  @override
  Future<void> remove(String serverId) async {
    await onRemove?.call(serverId);
    await super.remove(serverId);
    _known.remove(serverId);
  }
}
