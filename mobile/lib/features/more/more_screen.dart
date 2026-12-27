import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import '../../contracts/api.dart';
import '../../contracts/providers.dart';
import '../../contracts/routes.dart';
import '../../core/design/design.dart';

final _session = StreamProvider.autoDispose.family<SessionState, String>(
  (ref, id) => ref.watch(authRepositoryProvider).watch(id),
);

class MoreScreen extends ConsumerStatefulWidget {
  const MoreScreen({
    super.key,
    required this.overflow,
    required this.onSelected,
    required this.onSwitchWorkspace,
    required this.version,
    this.onLanguage,
    this.onVersion,
    this.hidden = const {},
  });
  final List<AppTab> overflow;
  final ValueChanged<String> onSelected;
  final VoidCallback onSwitchWorkspace;
  final VoidCallback? onLanguage;
  final VoidCallback? onVersion;
  final String version;

  /// Routes of settings pages that must not be offered.
  final Set<String> hidden;
  @override
  ConsumerState<MoreScreen> createState() => _MoreScreenState();
}

class _MoreScreenState extends ConsumerState<MoreScreen> {
  bool busy = false;
  bool current(ServerScope scope) =>
      mounted && ref.read(activeScopeProvider) == scope;

  Future<void> signOut(ServerScope scope, Identity identity) async {
    if (busy || !current(scope)) return;
    setState(() => busy = true);
    try {
      // Logout clears the whole server, including workspaces not on screen.
      var drafts = false;
      for (final id in {
        scope.workspaceId,
        ...identity.workspaces.map((w) => w.id),
      }) {
        final other = ServerScope(
          serverId: scope.serverId,
          userId: scope.userId,
          workspaceId: id,
        );
        final count = await ref.read(draftStoreProvider(other)).unsentCount();
        if (!current(scope)) return;
        if (count > 0) {
          drafts = true;
          break;
        }
      }
      if (!mounted) return;
      final t = AppStrings.of(context).t;
      final confirmed = await AppSheet.show<bool>(
        context,
        child: Padding(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 12,
            children: [
              Text(t('mobile.signOut'), style: AppType.title),
              Text(identity.email.isEmpty ? identity.name : identity.email),
              if (drafts) Text(t('mobile.signOutDrafts')),
              Builder(
                builder: (sheet) => AppButton(
                  label: t('mobile.confirm'),
                  onPressed: () => Navigator.pop(sheet, true),
                ),
              ),
              Builder(
                builder: (sheet) => AppButton(
                  label: t('common.cancel'),
                  onPressed: () => Navigator.pop(sheet, false),
                ),
              ),
            ],
          ),
        ),
      );
      if (confirmed == true && current(scope)) {
        await ref.read(authRepositoryProvider).logout(scope.serverId);
      }
    } catch (e) {
      if (mounted && current(scope)) {
        Toast.show(
          context,
          AppStrings.of(context).t(
            e is ApiException && e.kind == ApiErrorKind.forbidden
                ? 'mobile.forbidden'
                : 'mobile.unavailable',
          ),
        );
      }
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final scope = ref.watch(activeScopeProvider);
    final workspace = ref.watch(activeWorkspaceProvider);
    final online = ref.watch(onlineProvider);
    final session = scope == null ? null : ref.watch(_session(scope.serverId));
    final state =
        session?.value ??
        (scope == null
            ? const SessionUnknown()
            : ref.watch(authRepositoryProvider).current(scope.serverId));
    final identity =
        state is SessionActive && state.identity.userId == scope?.userId
        ? state.identity
        : null;
    final overflow = widget.overflow
        .where((tab) => tab.available && tab.permitted)
        .toList();
    Widget entry(
      String label,
      IconData icon,
      VoidCallback? tap, [
      String? subtitle,
    ]) => Semantics(
      button: tap != null,
      child: ListRow(
        title: label,
        subtitle: subtitle,
        leading: Icon(
          icon,
          size: 21,
          color: Theme.of(context).colorScheme.onSurfaceVariant,
        ),
        trailing: tap == null ? null : const Icon(Icons.chevron_right),
        onTap: tap,
      ),
    );
    Widget group(List<Widget> items) => Padding(
      padding: const EdgeInsets.only(bottom: 8),
      child: AppCard(
        padding: EdgeInsets.zero,
        child: Column(
          children: [
            for (final (index, item) in items.indexed) ...[
              if (index > 0) const Divider(indent: 44),
              item,
            ],
          ],
        ),
      ),
    );
    final rows = <Widget>[
      if (online.value != true)
        ConnectionBanner(
          status: online.isLoading
              ? ConnectionStatus.connecting
              : ConnectionStatus.offline,
        ),
      if (overflow.isNotEmpty)
        group([
          for (final tab in overflow)
            entry(tab.label, tab.icon, () => widget.onSelected(tab.id)),
        ]),
      group([
        if (session?.hasError == true && scope != null)
          ErrorState(
            message: t(
              session!.error is ApiException &&
                      (session.error as ApiException).kind ==
                          ApiErrorKind.forbidden
                  ? 'mobile.forbidden'
                  : 'mobile.unavailable',
            ),
            onRetry: () => ref.invalidate(_session(scope.serverId)),
          )
        else if (state is SessionUnknown)
          const Skeleton()
        else if (state is SessionSignedOut && scope != null)
          entry(
            t('mobile.signIn'),
            Icons.login,
            () => context.push(Routes.login(scope.serverId)),
            state.expired ? t('mobile.expired') : null,
          )
        else if (identity != null) ...[
          entry(
            t('mobile.account'),
            Icons.person_outline,
            widget.hidden.contains(Routes.account)
                ? null
                : () => context.push(Routes.account),
            identity.name.isEmpty ? identity.email : identity.name,
          ),
          if (workspace != null && workspace.id == scope?.workspaceId)
            entry(
              t('mobile.switchWorkspace'),
              Icons.workspaces_outline,
              widget.onSwitchWorkspace,
              workspace.name,
            )
          else
            EmptyState(title: t('mobile.forbidden')),
        ],
        entry(
          t('mobile.servers'),
          Icons.dns_outlined,
          () => context.push(Routes.servers),
        ),
      ]),
      group([
        entry(
          t('mobile.appearance'),
          Icons.palette_outlined,
          () => context.push(Routes.appearance),
        ),
        entry(
          t('mobile.language'),
          Icons.language,
          widget.onLanguage ?? () => context.push(Routes.appearance),
        ),
        if (!widget.hidden.contains(Routes.notifications))
          entry(
            t('mobile.notifications'),
            Icons.notifications_outlined,
            () => context.push(Routes.notifications),
          ),
        if (!widget.hidden.contains(Routes.security))
          entry(
            t('mobile.security'),
            Icons.lock_outline,
            () => context.push(Routes.security),
          ),
        entry(
          t('mobile.version'),
          Icons.info_outline,
          widget.onVersion,
          widget.version,
        ),
      ]),
      if (identity != null && scope != null)
        Padding(
          padding: const EdgeInsets.all(12),
          child: AppButton(
            label: t('mobile.signOut'),
            icon: Icons.logout,
            loading: busy,
            onPressed: busy ? null : () => signOut(scope, identity),
          ),
        ),
    ];
    return AppScaffold(
      appBar: pageHeader(context, t('mobile.more')),
      body: ListView.builder(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
        itemCount: rows.length,
        itemBuilder: (_, i) => rows[i],
      ),
    );
  }
}
