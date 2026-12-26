import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import '../../../contracts/api.dart';
import '../../../contracts/conversations.dart';
import '../../../contracts/json.dart';
import '../../../contracts/providers.dart';
import '../../../core/design/design.dart';

String chatError(Object? e) => switch (e) {
  ApiException(kind: ApiErrorKind.forbidden) => 'mobile.forbidden',
  ApiException(kind: ApiErrorKind.unauthorized) => 'mobile.expired',
  ApiException(kind: ApiErrorKind.notFound) => 'mobile.notFound',
  ApiException(kind: ApiErrorKind.network) => 'mobile.offline',
  ApiException(kind: ApiErrorKind.timeout) => 'mobile.timeout',
  _ => 'mobile.unavailable',
};

String chatHost(Model room) {
  final config = room.map('config');
  for (final value in [
    room.map('host')['name'],
    config['host_name'],
    config['host_id'],
    config['requested_host'],
  ]) {
    if (value != null &&
        value.toString().isNotEmpty &&
        value.toString() != '0') {
      return value.toString();
    }
  }
  return '';
}

class ChatAccess {
  const ChatAccess(this.scope, this.repository, this.permissions, this.online);
  final ServerScope scope;
  final ConversationRepository repository;
  final Set<String> permissions;
  final bool? online;
  static Widget gate(
    BuildContext context,
    WidgetRef ref,
    Widget Function(ChatAccess) build,
  ) {
    final scope = ref.watch(activeScopeProvider);
    final workspace = ref.watch(activeWorkspaceProvider);
    final t = AppStrings.of(context).t;
    if (scope == null) {
      return AppScaffold(
        appBar: pageHeader(context, t('mobile.conversations')),
        body: EmptyState(title: t('mobile.expired')),
      );
    }
    if (workspace == null ||
        workspace.id != scope.workspaceId ||
        !workspace.permissions.contains('conversations.read')) {
      return AppScaffold(
        appBar: pageHeader(context, t('mobile.conversations')),
        body: EmptyState(title: t('mobile.forbidden')),
      );
    }
    final network = ref.watch(onlineProvider);
    return KeyedSubtree(
      key: ValueKey(scope.key),
      child: build(
        ChatAccess(
          scope,
          ref.watch(conversationRepositoryProvider(scope)),
          workspace.permissions,
          network.hasError ? false : network.value,
        ),
      ),
    );
  }
}
