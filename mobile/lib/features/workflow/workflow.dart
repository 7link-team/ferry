import 'dart:convert';
import 'package:flutter/material.dart';
import 'package:go_router/go_router.dart';
import '../../contracts/json.dart';
import '../../contracts/routes.dart';
import '../../core/design/design.dart';
import 'ops.dart';
import 'view.dart';

part 'run.dart';

class WorkflowScreen extends StatefulWidget {
  const WorkflowScreen({super.key});
  @override
  State<WorkflowScreen> createState() => _WorkflowScreenState();
}

class _WorkflowScreenState extends State<WorkflowScreen> {
  String selected = 'workflows';
  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    return OpsShell(
      title: t('mobile.workflow'),
      root: true,
      permissions: const {'workflows.read', 'pipelines.read'},
      body: (repo, rights, online, pageTitle) {
        final options = {
          if (rights.contains('workflows.read'))
            'workflows': t('mobile.workflows'),
          if (rights.contains('pipelines.read')) ...{
            'pipelines': t('mobile.pipelines'),
            'pipeline-runs': t('common-domain.nav.runHistory'),
          },
        };
        final path = options.containsKey(selected)
            ? selected
            : options.keys.first;
        return OpsView<OpsPage>(
          title: pageTitle,
          filters: SegmentedControl<String>(
            options: options,
            value: path,
            onChanged: (v) => setState(() => selected = v),
          ),
          key: ValueKey(path),
          repo: repo,
          online: online,
          canCache: true,
          load: (repo, page, visible) => repo.page(path, page, online: online),
          render: (ctx, page, view) => opsList(ctx, page, (row) {
            if (path == 'pipeline-runs') {
              return _runRow(ctx, row, false, view.writable);
            }
            return ListRow(
              title: row.name,
              subtitle: [
                if (row.str('lifecycle') == 'archived') t('mobile.archived'),
                row.str('description'),
                t('common-domain.nav.runHistory'),
              ].where((s) => s.isNotEmpty).join(' · '),
              onTap: () => _open(
                ctx,
                _History(item: row, workflow: path == 'workflows'),
              ),
            );
          }),
        );
      },
    );
  }
}

void _open(BuildContext context, Widget child) =>
    Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => child));
Widget _runRow(BuildContext context, OpsRow row, bool workflow, bool enabled) {
  final date = (row.time('created_at') ?? row.time('started_at'))?.toLocal();
  return ListRow(
    title: '${row.str('pipeline_name')} #${row.str('number')}'.trim(),
    subtitle: [
      _status(context, row, workflow),
      if (date != null) date.toString(),
    ].join(' · '),
    onTap: !enabled
        ? null
        : () => context.push(
            workflow
                ? Routes.workflowExecution(row.id)
                : Routes.pipelineRun(row.id),
          ),
  );
}

String _status(BuildContext context, OpsRow row, bool workflow) =>
    workflow &&
        const {
          'waiting',
          'running',
          'queued',
          'failed',
          'cancelled',
          'cancelling',
          'skipped',
          'succeeded',
          'not_started',
          'bypassed',
          'cached',
          'reused',
          'pinned',
        }.contains(row.state)
    ? label(context, 'workflow-domain.execution.state.${row.state}')
    : stateLabel(context, row.state);

class _History extends StatelessWidget {
  const _History({required this.item, required this.workflow});
  final OpsRow item;
  final bool workflow;
  @override
  Widget build(BuildContext context) {
    final domain = workflow ? 'workflows' : 'pipelines';
    return OpsShell(
      title: item.name,
      permissions: {'$domain.read'},
      body: (repo, rights, online, pageTitle) => OpsView<OpsPage>(
        title: pageTitle,
        repo: repo,
        online: online,
        canCache: true,
        load: (repo, page, visible) => repo.page(
          workflow
              ? 'workflows/${segment(item.id)}/executions'
              : 'pipeline-runs',
          page,
          online: online,
          filters: workflow ? const {} : {'pipeline_id': item.id},
        ),
        render: (ctx, page, view) => opsList(
          ctx,
          page,
          (row) => _runRow(ctx, row, workflow, view.writable),
          header: [
            Text(item.name, style: AppType.title),
            if (rights.contains('$domain.run') &&
                (!workflow || item.str('lifecycle') == 'active'))
              AppButton(
                label: label(ctx, 'resource-domain.pipeline.trigger'),
                onPressed: !view.writable
                    ? null
                    : () =>
                          _open(ctx, _Trigger(id: item.id, workflow: workflow)),
              ),
          ],
        ),
      ),
    );
  }
}

String _targets(
  BuildContext context,
  OpsRow row, {
  String env = '',
  String job = '',
  OpsRow? graph,
}) {
  final t = AppStrings.of(context).t;
  final unspecified = t('execution-domain.run.unspecified');
  final environments = <String>{
    if (env.isNotEmpty) env,
    row.str('environment_name'),
    for (final e in row.map('environments').entries)
      if (job.isEmpty || job == e.key) OpsRow(asJson(e.value)).name,
  }..remove('');
  final hosts = <String>{
    row.host,
    for (final j in row.rows('jobs'))
      if (job.isEmpty || job == j.str('key')) j.host,
    for (final binding in [
      ...row.rows('executor_bindings'),
      ...OpsRow(row.map('definition_snapshot')).rows('executor_bindings'),
    ])
      if (binding.host.isNotEmpty)
        '${binding.str('target_kind')} ${binding.host}',
    if (graph != null)
      for (final node in graph.rows('nodes')) OpsRow(node.map('settings')).host,
  }..remove('');
  return '${t('mobile.environment')} · ${environments.isEmpty ? unspecified : environments.join(', ')}\n${t('mobile.host')} · ${hosts.isEmpty ? unspecified : hosts.join(', ')}';
}

class _Trigger extends StatefulWidget {
  const _Trigger({required this.id, required this.workflow, this.previous});
  final String id;
  final bool workflow;
  final OpsRow? previous;
  @override
  State<_Trigger> createState() => _TriggerState();
}

class _TriggerState extends State<_Trigger> {
  late final input = TextEditingController(
    text: jsonEncode(widget.previous?.map('inputs') ?? {}),
  );
  late final branch = TextEditingController(
    text: widget.previous?.str('branch'),
  );
  late final commit = TextEditingController(
    text: widget.previous?.str('commit'),
  );
  bool invalid = false;
  bool checkHistory = false;
  OpsRow? latest;
  @override
  void dispose() {
    input.dispose();
    branch.dispose();
    commit.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final wf = widget.workflow;
    final domain = wf ? 'workflows' : 'pipelines';
    final path = '$domain/${segment(widget.id)}';
    final title = t(
      widget.previous == null
          ? 'resource-domain.pipeline.trigger'
          : 'common.retry',
    );
    return OpsShell(
      title: title,
      permissions: {'$domain.read'},
      body: (repo, rights, online, pageTitle) {
        if (!rights.contains('$domain.run')) {
          return AppScaffold(
            appBar: pageHeader(context, pageTitle),
            body: EmptyState(title: t('mobile.forbidden')),
          );
        }
        return OpsView<(OpsRow, OpsRow?)>(
          title: pageTitle,
          repo: repo,
          online: online,
          load: (repo, page, visible) async {
            // A definition read alone cannot reveal a trigger whose response was lost.
            if (checkHistory) {
              final history = await repo.detail(
                wf ? '$path/executions' : 'pipeline-runs',
                query: {'page_size': '1', if (!wf) 'pipeline_id': widget.id},
              );
              latest = history.rows('items').firstOrNull;
              if (!visible()) return (const OpsRow({}), null);
            }
            final row = await repo.detail(path);
            final published = row.str('published_revision_id');
            final revision = wf && published.isNotEmpty && visible()
                ? await repo.detail('$path/revisions/${segment(published)}')
                : null;
            return (row, revision);
          },
          render: (ctx, pair, view) {
            final (item, published) = pair;
            final options =
                <
                  ({
                    String name,
                    Json params,
                    OpsRow? graph,
                    String environment,
                  })
                >[];
            if (wf && item.str('lifecycle') == 'active') {
              for (final entry in {
                'draft': item,
                'published': ?published,
              }.entries) {
                final graph = entry.value.definition;
                for (final node
                    in graph
                        .rows('nodes')
                        .where((n) => n.str('type') == 'core.trigger.manual')) {
                  options.add((
                    name:
                        '${t(entry.key == 'draft' ? 'workflow-domain.runCurrent' : 'workflow-domain.runPublished')} · ${node.id}',
                    params: {
                      'mode': 'manual',
                      'version': item.integer('version'),
                      'revision': entry.key,
                      'entry_node_id': node.id,
                    },
                    graph: graph,
                    environment: '',
                  ));
                }
              }
            } else if (!wf) {
              for (final e in item.rows('environments')) {
                options.add((
                  name: e.name,
                  params: {'environment_id': e.id},
                  graph: null,
                  environment: e.name,
                ));
              }
              if (options.isEmpty &&
                  (item.raw['environment_ids'] as List?)?.isNotEmpty != true) {
                options.add((
                  name: t('resource-domain.reference.noEnvironment'),
                  params: {},
                  graph: null,
                  environment: '',
                ));
              }
            }
            return ListView(
              physics: const AlwaysScrollableScrollPhysics(),
              padding: const EdgeInsets.all(12),
              children: [
                Text(item.name, style: AppType.title),
                if (checkHistory) ...[
                  Text(t('workflow-domain.history.lastRun')),
                  if (latest case final run?)
                    _runRow(ctx, run, wf, true)
                  else
                    Text(t('mobile.empty')),
                ],
                if (options.isEmpty)
                  EmptyState(title: t('mobile.empty'))
                else ...[
                  if (!wf) ...[
                    TextInput(label: t('mobile.branch'), controller: branch),
                    TextInput(
                      label: t('execution-domain.run.commit'),
                      controller: commit,
                    ),
                  ],
                  TextInput(
                    label: t('execution-domain.run.inputs'),
                    controller: input,
                    maxLines: 6,
                    error: invalid ? t('workflow-domain.jsonError') : null,
                  ),
                  for (final option in options)
                    AppButton(
                      label: '$title · ${option.name}',
                      onPressed: !view.writable
                          ? null
                          : () {
                              Json inputs;
                              try {
                                inputs = jsonDecode(input.text) as Json;
                              } catch (_) {
                                setState(() => invalid = true);
                                return;
                              }
                              setState(() => invalid = false);
                              final params = {
                                ...option.params,
                                'inputs': inputs,
                                if (!wf && branch.text.isNotEmpty)
                                  'branch': branch.text,
                                if (!wf && commit.text.isNotEmpty)
                                  'commit': commit.text,
                              };
                              final target = _targets(
                                ctx,
                                item,
                                env: option.environment,
                                graph: option.graph,
                              );
                              view.confirm(
                                title: title,
                                onUncertain: () => checkHistory = true,
                                summary:
                                    '${item.name} · ${option.name}\n$target\n${jsonEncode(params)}',
                                action: OpsAction(
                                  '$path/${wf ? 'executions' : 'runs'}',
                                  params,
                                ),
                                onSuccess: (row) {
                                  if (row.id.isNotEmpty) {
                                    ctx.push(
                                      wf
                                          ? Routes.workflowExecution(row.id)
                                          : Routes.pipelineRun(row.id),
                                    );
                                  }
                                },
                              );
                            },
                    ),
                ],
              ],
            );
          },
        );
      },
    );
  }
}
