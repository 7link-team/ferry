import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'api.dart';
import 'conversations.dart';
import 'storage.dart';

Never _unbound(String name) =>
    throw StateError('$name is not bound; override it in app/bootstrap.dart');

final localStoreProvider = Provider<LocalStore>(
  (ref) => _unbound('localStore'),
);
final secretStoreProvider = Provider<SecretStore>(
  (ref) => _unbound('secretStore'),
);
final serverRepositoryProvider = Provider<ServerRepository>(
  (ref) => _unbound('serverRepository'),
);
final authRepositoryProvider = Provider<AuthRepository>(
  (ref) => _unbound('authRepository'),
);

/// Client for a server id.
final apiClientProvider = Provider.family<ApiClient, String>(
  (ref, serverId) => _unbound('apiClient'),
);

/// The server, user and workspace on screen; null before sign-in.
final activeScopeProvider = Provider<ServerScope?>(
  (ref) => _unbound('activeScope'),
);
final activeWorkspaceProvider = Provider<Workspace?>(
  (ref) => _unbound('activeWorkspace'),
);
final onlineProvider = StreamProvider<bool>((ref) => _unbound('online'));

final conversationRepositoryProvider =
    Provider.family<ConversationRepository, ServerScope>(
      (ref, scope) => _unbound('conversationRepository'),
    );
final draftStoreProvider = Provider.family<DraftStore, ServerScope>(
  (ref, scope) => _unbound('draftStore'),
);
final inboxRepositoryProvider = Provider.family<InboxRepository, ServerScope>(
  (ref, scope) => _unbound('inboxRepository'),
);

/// Asked right before an approval is sent; false sends nothing.
final approvalGateProvider = Provider<Future<bool> Function()?>((ref) => null);
