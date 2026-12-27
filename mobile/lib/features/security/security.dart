import 'dart:convert';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import '../../contracts/api.dart';
import '../../contracts/json.dart';
import '../../contracts/providers.dart';
import '../../core/design/design.dart';
import '../account/profile.dart';
import 'app_lock.dart';

final _sessions = FutureProvider.autoDispose.family<List<Json>, ServerScope>(
  (ref, scope) => ref.watch(profileProvider(scope)).sessions(),
  retry: (_, _) => null,
);
final _otp = FutureProvider.autoDispose.family<bool, ServerScope>(
  (ref, scope) => ref.watch(profileProvider(scope)).otp(),
  retry: (_, _) => null,
);

class SecurityScreen extends ConsumerWidget {
  const SecurityScreen({super.key});
  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final scope = ref.watch(activeScopeProvider);
    return AppScaffold(
      appBar: AppBar(title: Text(AppStrings.of(context).t('mobile.security'))),
      body: _Security(key: ValueKey(scope), scope: scope),
    );
  }
}

class _Security extends ConsumerStatefulWidget {
  const _Security({super.key, required this.scope});
  final ServerScope? scope;
  @override
  ConsumerState<_Security> createState() => _SecurityState();
}

class _SecurityState extends ConsumerState<_Security> {
  bool busy = false;
  Future<void> run({bool password = false, Json? item}) async {
    final scope = widget.scope;
    if (scope == null || busy) return;
    setState(() => busy = true);
    final t = AppStrings.of(context).t;
    try {
      final repository = ref.read(profileProvider(scope));
      final secret = password
          ? await showDialog<(String, String)>(
              context: context,
              builder: (_) => const _Password(),
            )
          : null;
      if (!mounted || password && secret == null) return;
      if (!password) {
        if (item != null && !_other(item)) return;
        final key = item == null
            ? 'security.revokeOthers'
            : 'security.revokeSession';
        final confirmed = await _confirm(
          context,
          t(key),
          [
            if (item != null) ...[item['user_agent'], item['ip']],
            t('${key}Help'),
          ].whereType<String>().join('\n'),
        );
        if (!confirmed) return;
      }
      if (!mounted ||
          ref.read(activeScopeProvider) != scope ||
          ref.read(onlineProvider).value == false) {
        return;
      }
      if (secret != null) {
        await repository.password(secret.$1, secret.$2);
      } else {
        await repository.revoke(item?['id']?.toString());
      }
      if (mounted) {
        ref.invalidate(_sessions(scope));
        Toast.show(context, t('mobile.succeeded'));
      }
    } catch (error) {
      if (mounted) {
        Toast.show(
          context,
          error is ApiException && error.message.isNotEmpty
              ? error.message
              : t(profileError(error)),
        );
      }
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  bool _other(Json row) =>
      row['current'] == false &&
      RegExp(r'^[0-9]+$').hasMatch(row['id']?.toString() ?? '');
  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final scope = widget.scope;
    final online = ref.watch(onlineProvider).value != false;
    final otp = scope != null && online ? ref.watch(_otp(scope)) : null;
    final sessions = scope != null && online
        ? ref.watch(_sessions(scope))
        : null;
    final items = sessions?.asData?.value ?? const <Json>[];
    return ListView.builder(
      padding: const EdgeInsets.all(16),
      itemCount: 1 + items.length,
      itemBuilder: (context, index) {
        if (index == 0) {
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              const _Settings(),
              const SizedBox(height: 16),
              if (scope == null)
                Text(t('mobile.forbidden'))
              else if (!online)
                const ConnectionBanner(status: ConnectionStatus.offline)
              else ...[
                Text(t('otp.title'), style: AppType.title),
                if (otp!.asData == null)
                  profileStatus(context, otp, () => ref.invalidate(_otp(scope)))
                else
                  Text(t(otp.requireValue ? 'otp.enabled' : 'otp.disabled')),
                const SizedBox(height: 12),
                AppButton(
                  label: t('common-domain.account.changePassword'),
                  onPressed: busy ? null : () => run(password: true),
                ),
                const SizedBox(height: 20),
                Text(
                  t('security.sessionsTitle'),
                  style: Theme.of(context).textTheme.titleMedium,
                ),
                if (sessions!.asData == null)
                  profileStatus(
                    context,
                    sessions,
                    () => ref.invalidate(_sessions(scope)),
                  )
                else if (items.isEmpty)
                  Text(t('security.noSessions'))
                else if (items.any(_other))
                  TextButton(
                    onPressed: busy ? null : () => run(),
                    child: Text(t('security.revokeOthers')),
                  ),
              ],
            ],
          );
        }
        final item = items[index - 1];
        return AppCard(
          key: ValueKey(item['id']),
          padding: EdgeInsets.zero,
          child: DeviceRecord(
            item,
            action: _other(item)
                ? TextButton(
                    onPressed: busy ? null : () => run(item: item),
                    child: Text(t('security.revokeSession')),
                  )
                : null,
          ),
        );
      },
    );
  }
}

Future<bool> _confirm(
  BuildContext context,
  String title,
  String message,
) async {
  final t = AppStrings.of(context).t;
  return await showDialog<bool>(
        context: context,
        builder: (context) => AlertDialog(
          scrollable: true,
          title: Text(title),
          content: Text(message),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(context, false),
              child: Text(t('common.cancel')),
            ),
            AppButton(
              label: t('mobile.confirm'),
              onPressed: () => Navigator.pop(context, true),
            ),
          ],
        ),
      ) ??
      false;
}

class _Settings extends ConsumerWidget {
  const _Settings();
  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final t = AppStrings.of(context).t;
    final lock = ref.watch(appLockProvider);
    final controller = ref.read(appLockProvider.notifier);
    Widget toggle(String key, bool value, ValueChanged<bool> change) =>
        MergeSemantics(
          child: InkWell(
            onTap: lock.busy ? null : () => change(!value),
            child: Row(
              children: [
                Expanded(child: Text(t(key), style: AppType.title)),
                Switch(value: value, onChanged: lock.busy ? null : change),
              ],
            ),
          ),
        );
    return AppCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          toggle('mobile.appLock', lock.enabled, (value) async {
            if (!value &&
                !await _confirm(
                  context,
                  t('mobile.lockOff'),
                  t('mobile.appLock'),
                )) {
              return;
            }
            if (context.mounted) {
              await controller.configure(
                value ? 0 : null,
                false,
                t('mobile.appLock'),
              );
            }
          }),
          if (lock.enabled) ...[
            Text(t('mobile.lockDelay')),
            SegmentedControl<int>(
              value: lock.minutes!,
              options: {
                for (final minutes in delays)
                  minutes: minutes == 0
                      ? t('mobile.lockNow')
                      : t('mobile.lockMinutes', {'n': minutes}),
              },
              onChanged: lock.busy
                  ? null
                  : (m) => controller.configure(
                      m,
                      lock.approvals,
                      t('mobile.appLock'),
                    ),
            ),
            toggle(
              'mobile.approvalCheck',
              lock.approvals,
              (value) => controller.configure(
                lock.minutes,
                value,
                t('mobile.approvalCheck'),
              ),
            ),
          ],
          if (lock.error != null)
            Semantics(
              liveRegion: true,
              child: Text(
                t(lock.error!),
                style: TextStyle(color: AppTokens.of(context).destructive),
              ),
            ),
        ],
      ),
    );
  }
}

class _Password extends StatefulWidget {
  const _Password();
  @override
  State<_Password> createState() => _PasswordState();
}

class _PasswordState extends State<_Password> {
  final inputs = List.generate(3, (_) => TextEditingController());
  @override
  void dispose() {
    for (final input in inputs) {
      input.dispose();
    }
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final next = inputs[1].text;
    final mismatch = inputs[2].text.isNotEmpty && next != inputs[2].text;
    final valid =
        inputs[0].text.isNotEmpty &&
        next.runes.length >= 8 &&
        utf8.encode(next).length <= 1024 &&
        next == inputs[2].text;
    return Dialog(
      insetPadding: const EdgeInsets.all(12),
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(16),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(
              t('common-domain.account.changePassword'),
              style: AppType.title,
            ),
            Text(t('mobile.passwordUpdateHint')),
            for (final (i, key) in [
              'common-domain.account.currentPassword',
              'common-domain.account.newPassword',
              'security.confirmPassword',
            ].indexed) ...[
              const SizedBox(height: 12),
              Text(t(key)),
              Semantics(
                label: t(key),
                child: TextField(
                  controller: inputs[i],
                  obscureText: true,
                  autocorrect: false,
                  enableSuggestions: false,
                  onChanged: (_) => setState(() {}),
                ),
              ),
            ],
            if (mismatch) Text(t('security.passwordMismatch')),
            const SizedBox(height: 12),
            AppButton(
              label: t('mobile.confirm'),
              onPressed: valid
                  ? () => Navigator.pop(context, (inputs[0].text, next))
                  : null,
            ),
            TextButton(
              onPressed: () => Navigator.pop(context),
              child: Text(t('common.cancel')),
            ),
          ],
        ),
      ),
    );
  }
}
