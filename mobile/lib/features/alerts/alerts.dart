import 'package:flutter/material.dart';
import '../../core/design/design.dart';
import '../workflow/ops.dart';
import '../workflow/view.dart';

class AlertsScreen extends StatelessWidget {
  const AlertsScreen({super.key});
  @override
  Widget build(BuildContext context) => OpsShell(
    title: label(context, 'common-domain.nav.alertEvents'),
    root: true,
    permissions: const {'alerts.read'},
    body: (repo, rights, online, pageTitle) => OpsView<OpsPage>(
      title: pageTitle,
      repo: repo,
      online: online,
      canCache: true,
      load: (repo, page, visible) =>
          repo.page('alert-events', page, online: online),
      render: (context, page, view) => opsList(
        context,
        page,
        (item) => ListRow(
          title: item.str('rule_name'),
          subtitle:
              '${stateLabel(context, item.state)} · ${item.str('message')}',
          onTap: page.cachedAt != null
              ? null
              : () => Navigator.of(context).push(
                  MaterialPageRoute<void>(
                    builder: (_) => AlertDetailScreen(id: item.id),
                  ),
                ),
        ),
      ),
    ),
  );
}

class AlertDetailScreen extends StatelessWidget {
  const AlertDetailScreen({super.key, required this.id});
  final String id;
  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    return OpsShell(
      title: t('mobile.alerts'),
      permissions: const {'alerts.read'},
      body: (repo, rights, online, pageTitle) => OpsView<OpsRow>(
        title: pageTitle,
        key: ValueKey(id),
        repo: repo,
        online: online,
        load: (repo, page, visible) =>
            repo.detail('alert-events/${segment(id)}'),
        render: (context, event, view) {
          if (event.id.isEmpty) return EmptyState(title: t('mobile.empty'));
          final fields = {
            'rule':
                '${event.str('rule_name')} · ${stateLabel(context, event.state)}',
            'message': event.str('message'),
            'triggeredAt': event.time('triggered_at')?.toLocal().toString(),
            'recoveredAt': event.time('recovered_at')?.toLocal().toString(),
            'triggerDelivery': event.str('trigger_delivery'),
            'recoveryDelivery': event.str('recovery_delivery'),
          };
          return ListView(
            physics: const AlwaysScrollableScrollPhysics(),
            padding: const EdgeInsets.all(16),
            children: [
              Text(
                '${event.str('target_kind')} · ${event.str('target_ref')}',
                style: AppType.title,
              ),
              for (final field in fields.entries)
                if (field.value?.isNotEmpty == true)
                  Padding(
                    padding: const EdgeInsets.symmetric(vertical: 10),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          t('resource-domain.alert.${field.key}'),
                          style: AppType.subtitle,
                        ),
                        SelectableText(field.value!),
                      ],
                    ),
                  ),
            ],
          );
        },
      ),
    );
  }
}
