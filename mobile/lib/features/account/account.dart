import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import '../../contracts/api.dart';
import '../../contracts/json.dart';
import '../../contracts/providers.dart';
import '../../core/design/design.dart';
import 'profile.dart';

final _version = FutureProvider.autoDispose.family<String, ServerScope>(
  (ref, scope) => ref.watch(profileProvider(scope)).version(),
  retry: (_, _) => null,
);
final _history = FutureProvider.autoDispose
    .family<({List<Json> items, bool more}), (ServerScope, int)>(
      (ref, key) => ref.watch(profileProvider(key.$1)).logins(key.$2),
      retry: (_, _) => null,
    );

class AccountScreen extends ConsumerWidget {
  const AccountScreen({super.key});
  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final scope = ref.watch(activeScopeProvider);
    final t = AppStrings.of(context).t;
    return AppScaffold(
      appBar: AppBar(title: Text(t('mobile.account'))),
      body: scope == null
          ? EmptyState(title: t('mobile.forbidden'))
          : _Account(key: ValueKey(scope), scope: scope),
    );
  }
}

class _Account extends ConsumerStatefulWidget {
  const _Account({super.key, required this.scope});
  final ServerScope scope;
  @override
  ConsumerState<_Account> createState() => _AccountState();
}

class _AccountState extends ConsumerState<_Account> {
  int page = 1;
  final scroll = ScrollController();
  @override
  void dispose() {
    scroll.dispose();
    super.dispose();
  }

  void change(int delta) {
    setState(() => page += delta);
    scroll.jumpTo(0);
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final scope = widget.scope;
    final session = ref.watch(authRepositoryProvider).current(scope.serverId);
    final workspace = ref.watch(activeWorkspaceProvider);
    if (session is! SessionActive ||
        session.identity.userId != scope.userId ||
        workspace?.id != scope.workspaceId) {
      return EmptyState(
        title: t(
          session is SessionUnknown ? 'security.loading' : 'mobile.forbidden',
        ),
      );
    }
    final online = ref.watch(onlineProvider).value != false;
    final version = online ? ref.watch(_version(scope)) : null;
    final history = online ? ref.watch(_history((scope, page))) : null;
    final items = history?.asData?.value.items ?? const <Json>[];
    final header = Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (!online) const ConnectionBanner(status: ConnectionStatus.offline),
        AppCard(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              for (final row in [
                ('common-domain.common.name', session.identity.name),
                ('mobile.email', session.identity.email),
                ('mobile.roleName', workspace!.str('role_name')),
                if (version != null)
                  ('mobile.serverVersion', version.asData?.value ?? ''),
              ]) ...[
                Text(
                  t(row.$1),
                  style: AppType.subtitle.copyWith(
                    color: AppTokens.of(context).mutedForeground,
                  ),
                ),
                if (row.$1 == 'mobile.serverVersion' && version?.asData == null)
                  profileStatus(
                    context,
                    version!,
                    () => ref.invalidate(_version(scope)),
                  )
                else
                  Text(
                    row.$2.isEmpty ? t('mobile.empty') : row.$2,
                    style: AppType.title,
                  ),
                const SizedBox(height: 10),
              ],
            ],
          ),
        ),
        const SizedBox(height: 16),
        Text(
          t('security.loginHistory'),
          style: Theme.of(context).textTheme.titleMedium,
        ),
        if (page > 1)
          AppButton(
            label: t('security.previousPage'),
            onPressed: () => change(-1),
          ),
        if (history != null && history.asData == null)
          profileStatus(
            context,
            history,
            () => ref.invalidate(_history((scope, page))),
          )
        else if (online && items.isEmpty)
          Text(t('mobile.empty')),
      ],
    );
    return ListView.builder(
      controller: scroll,
      padding: const EdgeInsets.all(16),
      itemCount: items.length + 2,
      itemBuilder: (context, index) {
        if (index == 0) return header;
        if (index > items.length) {
          if (items.isNotEmpty && history!.requireValue.more) {
            return AppButton(
              label: t('security.nextPage'),
              onPressed: () => change(1),
            );
          }
          return const SizedBox.shrink();
        }
        final item = items[index - 1];
        final method = item['method'];
        final reason = item['reason'];
        return DeviceRecord(
          item,
          result: [
            t(switch (item['result']) {
              'success' => 'security.loginSuccess',
              'failed' => 'security.loginFailed',
              _ => 'mobile.empty',
            }),
            if (const [
              'otp',
              'password',
              'recovery',
              'register',
              'setup',
            ].contains(method))
              t('security.loginMethod.$method'),
            if (const ['code', 'disabled', 'password'].contains(reason))
              t('security.loginReason.$reason'),
          ].join(' · '),
        );
      },
    );
  }
}
