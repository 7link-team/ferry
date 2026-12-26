import 'package:flutter/material.dart';
import 'package:go_router/go_router.dart';
import '../../contracts/routes.dart';
import '../../core/design/design.dart';
import '../workflow/ops.dart';
import '../workflow/view.dart';

class HostsScreen extends StatelessWidget {
  const HostsScreen({super.key});
  @override
  Widget build(BuildContext context) => OpsShell(
    title: label(context, 'mobile.hosts'),
    root: true,
    permissions: const {'hosts.read'},
    body: (repo, rights, online, pageTitle) => OpsView<OpsPage>(
      title: pageTitle,
      repo: repo,
      online: online,
      canCache: true,
      load: (repo, page, visible) => repo.page('nodes', page, online: online),
      poll: (data) =>
          data.cachedAt == null ? const Duration(seconds: 15) : null,
      render: (context, page, view) => opsList(context, page, (host) {
        Widget tile(OpsRow? metrics) => ListRow(
          title: host.name,
          subtitle: [
            stateLabel(context, host.state),
            host.str('connection'),
            if (metrics != null) ...[
              if (metrics.raw['load1'] is num)
                '${label(context, 'resource-domain.alert.load')} ${metrics.str('load1')}',
              if (metrics.raw['cpu_percent'] is num)
                '${label(context, 'mobile.cpu')} ${(num.tryParse(metrics.str('cpu_percent')) ?? 0).toStringAsFixed(1)}%',
            ],
          ].where((s) => s.isNotEmpty).join(' · '),
          leading: Icon(
            Icons.dns_outlined,
            color: host.state == 'online'
                ? AppTokens.of(context).success
                : AppTokens.of(context).mutedForeground,
          ),
          onTap: page.cachedAt == null
              ? () => context.push(Routes.host(host.id))
              : null,
        );
        if (page.cachedAt != null || host.state != 'online') return tile(null);
        return OpsView<OpsRow>(
          key: ValueKey(host.id),
          repo: repo,
          online: online,
          compact: tile,
          load: (repo, page, visible) =>
              repo.detail('nodes/${segment(host.id)}/metrics'),
          poll: (_) => const Duration(seconds: 10),
          render: (ctx, metrics, _) => tile(metrics),
        );
      }),
    ),
  );
}

class HostDetailScreen extends StatelessWidget {
  const HostDetailScreen({super.key, required this.id});
  final String id;
  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final path = 'nodes/${segment(id)}';
    return OpsShell(
      title: t('mobile.hostDetails'),
      permissions: const {'hosts.read'},
      body: (repo, rights, online, pageTitle) => OpsView<(OpsRow, OpsRow)>(
        title: pageTitle,
        key: ValueKey(id),
        repo: repo,
        online: online,
        load: (repo, page, visible) async {
          final host = await repo.detail(path);
          final metrics = visible()
              ? await repo.detail(
                  '$path/metrics',
                  query: {'window_seconds': '3600', 'step_seconds': '30'},
                )
              : const OpsRow({});
          return (host, metrics);
        },
        poll: (_) => const Duration(seconds: 10),
        render: (context, data, view) {
          final (host, metrics) = data;
          if (host.id.isEmpty) return EmptyState(title: t('mobile.empty'));
          final samples = metrics.rows('samples');
          return ListView(
            physics: const AlwaysScrollableScrollPhysics(),
            padding: const EdgeInsets.all(12),
            children: [
              Text(host.name, style: AppType.title),
              Text(
                [
                  stateLabel(context, host.state),
                  host.str('address'),
                  host.str('os'),
                ].join(' · '),
              ),
              if (host.str('connection') == 'runner')
                Text(
                  '${t('resource-domain.runner.currentVersion')} · ${host.str('agent_version').isEmpty ? t('execution-domain.run.unspecified') : host.str('agent_version')}',
                ),
              if (rights.contains('hosts.terminal'))
                AppButton(
                  label: t('mobile.terminal'),
                  onPressed:
                      host.str('connection') == 'runner' &&
                          host.state != 'online'
                      ? null
                      : () => context.push(Routes.hostTerminal(id)),
                ),
              if (host.state != 'offline' && metrics.str('status') == 'offline')
                Text(t('mobile.offline')),
              if (metrics.str('error').isNotEmpty) Text(metrics.str('error')),
              if (metrics.raw['load1'] is num)
                ListRow(
                  title: t('resource-domain.alert.load'),
                  subtitle: metrics.str('load1'),
                ),
              if (samples.isEmpty) EmptyState(title: t('mobile.empty')),
              for (final memory in [false, true])
                if (samples.isNotEmpty)
                  _Chart(
                    title: t(memory ? 'mobile.memory' : 'mobile.cpu'),
                    metrics: metrics,
                    memory: memory,
                    samples: samples,
                  ),
            ],
          );
        },
      ),
    );
  }
}

double? percent(OpsRow row, bool memory) {
  final used = row.raw[memory ? 'memory_used' : 'cpu_percent'];
  final total = memory ? row.raw['memory_total'] : 100;
  if (used is! num ||
      total is! num ||
      total <= 0 ||
      used < 0 ||
      !used.isFinite ||
      !total.isFinite) {
    return null;
  }
  return (100 * used / total).clamp(0, 100).toDouble();
}

class _Chart extends StatelessWidget {
  const _Chart({
    required this.title,
    required this.metrics,
    required this.memory,
    required this.samples,
  });
  final String title;
  final OpsRow metrics;
  final bool memory;
  final List<OpsRow> samples;
  @override
  Widget build(BuildContext context) {
    final end = metrics.integer('server_time');
    final value = percent(metrics, memory);
    final points = <Offset>[];
    for (final sample in samples) {
      final p = percent(OpsRow(sample.map('monitor')), memory);
      if (p != null) {
        points.add(
          Offset(
            1 - (end - sample.integer('sampled_at')) / 3600000,
            1 - p / 100,
          ),
        );
      }
    }
    final current = value == null
        ? label(context, 'mobile.empty')
        : '${value.toStringAsFixed(1)}%';
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 8),
      child: AppCard(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text('$title · $current', style: AppType.title),
            if (points.isEmpty)
              Text(label(context, 'mobile.empty'))
            else
              SizedBox(
                height: 112,
                width: double.infinity,
                child: CustomPaint(
                  painter: _Series(
                    points,
                    AppTokens.of(context).primary,
                    AppTokens.of(context).border,
                  ),
                ),
              ),
            Text(
              AppStrings.of(context).t('common-domain.duration.hours', {
                'hours': 1,
                'minutes': 0,
                'seconds': 0,
              }),
            ),
          ],
        ),
      ),
    );
  }
}

class _Series extends CustomPainter {
  const _Series(this.points, this.color, this.border);
  final List<Offset> points;
  final Color color, border;
  @override
  void paint(Canvas canvas, Size size) {
    final line = Paint()..color = border;
    for (final y in [0.0, size.height / 2, size.height]) {
      canvas.drawLine(Offset(0, y), Offset(size.width, y), line);
    }
    line
      ..color = color
      ..strokeWidth = 2;
    Offset? previous;
    for (final point in points) {
      final p = Offset(
        point.dx.clamp(0, 1) * size.width,
        point.dy * size.height,
      );
      if (previous != null && p.dx - previous.dx <= size.width * 60 / 3600) {
        canvas.drawLine(previous, p, line);
      }
      canvas.drawCircle(p, 1.5, line);
      previous = p;
    }
  }

  @override
  bool shouldRepaint(_Series old) =>
      old.points != points || old.color != color || old.border != border;
}
