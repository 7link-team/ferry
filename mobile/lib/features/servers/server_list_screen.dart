import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import '../../contracts/api.dart';
import '../../contracts/providers.dart';
import '../../contracts/routes.dart';
import '../../core/design/design.dart' show AppStrings, pageHeader, EmptyState;
import 'server_text.dart';

final _servers = StreamProvider.autoDispose<List<ServerProfile>>(
  (ref) => ref.watch(serverRepositoryProvider).watch(),
);
final _session = StreamProvider.autoDispose.family<SessionState, String>(
  (ref, id) => ref.watch(authRepositoryProvider).watch(id),
);

class ServerListScreen extends ConsumerWidget {
  const ServerListScreen({super.key, this.onUpdates, this.onSelected});
  final ValueChanged<ServerProfile>? onSelected;
  final VoidCallback? onUpdates;
  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final t = AppStrings.of(context).t;
    return Scaffold(
      appBar: pageHeader(
        context,
        t('mobile.servers'),
        actions: [
          if (onUpdates != null)
            IconButton(
              tooltip: t('mobile.updates.check'),
              onPressed: onUpdates,
              icon: const Icon(Icons.system_update),
            ),
          IconButton(
            tooltip: t('mobile.addServer'),
            icon: const Icon(Icons.add),
            onPressed: () => context.push(Routes.addServer),
          ),
        ],
      ),
      body: SafeArea(
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 720),
            child: ref
                .watch(_servers)
                .when(
                  loading: () =>
                      const Center(child: CircularProgressIndicator()),
                  error: (error, _) => ListView(
                    padding: const EdgeInsets.all(20),
                    children: [
                      Text(requestFailure(context, error)),
                      FilledButton(
                        onPressed: () => ref.invalidate(_servers),
                        child: Text(t('common.retry')),
                      ),
                    ],
                  ),
                  data: (list) => list.isEmpty
                      ? EmptyState(
                          title: t('mobile.noServers'),
                          icon: Icons.dns_outlined,
                          action: FilledButton.icon(
                            onPressed: () => context.push(Routes.addServer),
                            icon: const Icon(Icons.add),
                            label: Text(t('mobile.addServer')),
                          ),
                        )
                      : ListView.builder(
                          itemCount: list.length,
                          itemBuilder: (context, index) {
                            final server = list[index];
                            return Consumer(
                              builder: (context, ref, _) {
                                final session = ref.watch(_session(server.id));
                                final label = session.when(
                                  loading: () => t('common.loading'),
                                  error: (e, _) => requestFailure(context, e),
                                  data: (SessionState value) => switch (value) {
                                    SessionActive(:final identity) =>
                                      identity.email,
                                    SessionSignedOut(:final expired) =>
                                      expired
                                          ? t('mobile.expired')
                                          : t('common-domain.auth.signIn'),
                                    SessionUnknown() => null,
                                  },
                                );
                                return ListTile(
                                  title: Text(server.name),
                                  subtitle: Text(
                                    [
                                      server.baseUrl.toString(),
                                      ?label,
                                    ].join('\n'),
                                  ),
                                  trailing: const Icon(Icons.chevron_right),
                                  onTap: () {
                                    if (onSelected != null) {
                                      onSelected!(server);
                                    } else {
                                      context.push(Routes.login(server.id));
                                    }
                                  },
                                );
                              },
                            );
                          },
                        ),
                ),
          ),
        ),
      ),
    );
  }
}
