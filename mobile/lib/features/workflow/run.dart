part of 'workflow.dart';

class PipelineRunScreen extends StatelessWidget {
  const PipelineRunScreen({super.key, required this.id});
  final String id;
  @override
  Widget build(BuildContext context) => _Run(id: id, workflow: false);
}

class WorkflowExecutionScreen extends StatelessWidget {
  const WorkflowExecutionScreen({super.key, required this.id});
  final String id;
  @override
  Widget build(BuildContext context) => _Run(id: id, workflow: true);
}

class _Run extends StatelessWidget {
  const _Run({required this.id, required this.workflow});
  final String id;
  final bool workflow;
  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final domain = workflow ? 'workflows' : 'pipelines';
    final path =
        '${workflow ? 'workflow-executions' : 'pipeline-runs'}/${segment(id)}';
    return OpsShell(
      title: t('mobile.runDetails'),
      permissions: {'$domain.read'},
      body: (repo, rights, online, pageTitle) => OpsView<OpsRow>(
        title: pageTitle,
        key: ValueKey(path),
        repo: repo,
        online: online,
        load: (repo, page, visible) async {
          final row = await repo.detail(path);
          if (!workflow || !visible() || row.id.isEmpty) return row;
          final nodes = await repo.detail('$path/node-runs');
          final revision = row.str('revision_id');
          final graph = revision.isNotEmpty && visible()
              ? await repo.detail(
                  'workflows/${segment(row.str('workflow_id'))}/revisions/${segment(revision)}',
                )
              : null;
          return OpsRow({
            ...row.raw,
            'nodes': nodes.list('items'),
            'definition': graph?.raw['definition'],
          });
        },
        poll: (run) =>
            _active(run, workflow) ? const Duration(seconds: 2) : null,
        render: (ctx, run, view) {
          if (run.id.isEmpty) return EmptyState(title: t('mobile.empty'));
          final canRun = rights.contains('$domain.run');
          final name = '${run.str('pipeline_name')} #${run.str('number')}'
              .trim();
          final graph = workflow ? run.definition : null;
          final target = _targets(ctx, run, graph: graph);
          final legacy = run.str('definition_format') == 'legacy';
          Widget action(
            String key,
            OpsAction request, {
            String job = '',
            String extra = '',
          }) => AppButton(
            label: t(key),
            onPressed: !view.writable
                ? null
                : () => view.confirm(
                    title: t(key),
                    summary:
                        '$name · $job\n${_targets(ctx, run, job: job, graph: graph)}\n$extra',
                    action: request,
                  ),
          );
          final children = <Widget>[
            Text(name, style: AppType.title),
            Text(_status(ctx, run, workflow)),
            Text(target),
            if (run.str('commit').isNotEmpty) Text(run.str('commit')),
            if (run.str('end_reason').isNotEmpty) Text(run.str('end_reason')),
            if (run.str('error').isNotEmpty) Text(run.str('error')),
            if (canRun && _active(run, workflow) && run.state != 'cancelling')
              action(
                legacy
                    ? 'execution-domain.run.stopWaiting'
                    : 'execution-domain.run.cancel',
                OpsAction('$path/cancellations'),
                extra: workflow
                    ? ''
                    : t(
                        legacy
                            ? 'execution-domain.run.stopNotice'
                            : 'execution-domain.run.cancelNotice',
                      ),
              ),
            if (canRun &&
                {'failed', 'cancelled', 'timed_out'}.contains(run.state) &&
                run.str(workflow ? 'workflow_id' : 'pipeline_id').isNotEmpty)
              AppButton(
                label: t('common.retry'),
                onPressed: !view.writable
                    ? null
                    : () => _open(
                        ctx,
                        _Trigger(
                          id: run.str(workflow ? 'workflow_id' : 'pipeline_id'),
                          workflow: workflow,
                          previous: run,
                        ),
                      ),
              ),
            if (!workflow)
              AppButton(
                label: t('mobile.logs'),
                onPressed: () => _open(ctx, _Logs(run: id)),
              ),
            for (final preview in run.rows('previews')) ...[
              ListRow(
                title: preview.name,
                subtitle: stateLabel(ctx, preview.str('review_state')),
              ),
              if (canRun &&
                  preview.state == 'active' &&
                  preview.str('review_state') == 'waiting')
                for (final accept in [true, false])
                  action(
                    accept
                        ? 'execution-domain.run.previewApprove'
                        : 'execution-domain.run.previewReject',
                    OpsAction.review(preview.id, accept),
                    job: preview.str('job'),
                    extra: preview.name,
                  ),
            ],
            for (final job in run.rows('jobs')) ...[
              ListRow(
                title: job.name.isEmpty ? job.str('key') : job.name,
                subtitle: '${stateLabel(ctx, job.state)} · ${job.host}',
              ),
              if (canRun && run.state == 'running' && job.state == 'waiting')
                action(
                  'execution-domain.run.approveDeployment',
                  OpsAction.approve(id, job.str('key')),
                  job: job.str('key'),
                ),
            ],
            Text(t('execution-domain.run.steps'), style: AppType.title),
            for (final step in run.rows(workflow ? 'nodes' : 'steps'))
              ListRow(
                title: workflow
                    ? step.str('node_id')
                    : '${step.str('index')} · ${step.name}',
                subtitle: [
                  _status(ctx, step, workflow),
                  if (workflow) t('mobile.logs'),
                ].join(' · '),
                onTap: workflow
                    ? () => _open(ctx, _Logs(run: id, node: step.id))
                    : null,
              ),
            if (!workflow) ...[
              Text(t('execution-domain.run.artifacts'), style: AppType.title),
              if (run.list('artifacts').isEmpty) Text(t('mobile.empty')),
              for (final file in run.rows('artifacts'))
                ListRow(
                  title: file.str('path'),
                  subtitle: '${file.str('size')} B · ${file.str('sha256')}',
                ),
            ],
          ];
          return ListView.builder(
            physics: const AlwaysScrollableScrollPhysics(),
            padding: const EdgeInsets.all(12),
            itemCount: children.length,
            itemBuilder: (_, i) => children[i],
          );
        },
      ),
    );
  }
}

bool _active(OpsRow row, bool workflow) => {
  'queued',
  'running',
  'cancelling',
  if (workflow) 'waiting',
}.contains(row.state);

class _Logs extends StatelessWidget {
  const _Logs({required this.run, this.node});
  final String run;
  final String? node;
  @override
  Widget build(BuildContext context) => OpsShell(
    title: label(context, 'mobile.logs'),
    permissions: {node == null ? 'pipelines.read' : 'workflows.read'},
    body: (repo, rights, online, pageTitle) => _LogReader(
      title: pageTitle,
      repo: repo,
      online: online,
      run: run,
      node: node,
    ),
  );
}

class _LogReader extends StatefulWidget {
  final String title;
  const _LogReader({
    required this.title,
    required this.repo,
    required this.online,
    required this.run,
    this.node,
  });
  final OpsRepository repo;
  final bool online;
  final String run;
  final String? node;
  @override
  State<_LogReader> createState() => _LogReaderState();
}

class _LogReaderState extends State<_LogReader> {
  final log = RunLog();
  final scroll = ScrollController();
  String search = '';
  bool follow = true;
  List<String> lines = [];
  @override
  void dispose() {
    scroll.dispose();
    super.dispose();
  }

  void latest() {
    if (!mounted || !follow || !scroll.hasClients) return;
    if (scroll.position.extentAfter > 1) {
      scroll.jumpTo(scroll.position.maxScrollExtent);
      WidgetsBinding.instance.addPostFrameCallback((_) => latest());
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final node = widget.node;
    final run = segment(widget.run);
    return OpsView<OpsRow>(
      title: widget.title,
      repo: widget.repo,
      online: widget.online,
      load: (repo, page, visible) async {
        if (node != null) {
          final row = await repo.detail(
            'workflow-executions/$run/node-runs/${segment(node)}/data',
          );
          lines = const LineSplitter().convert(row.str('logs'));
          return row;
        }
        final row = await repo.detail('pipeline-runs/$run');
        final before = log.cursor;
        await log.update(repo, widget.run, visible: visible);
        if (before != log.cursor || lines.isEmpty) {
          lines = const LineSplitter().convert(log.chunks.values.join());
        }
        return row;
      },
      poll: (row) =>
          _active(row, node != null) ? const Duration(seconds: 1) : null,
      render: (ctx, row, view) {
        final visible = search.isEmpty
            ? lines
            : lines.where((l) => l.toLowerCase().contains(search)).toList();
        if (follow) {
          WidgetsBinding.instance.addPostFrameCallback((_) => latest());
        }
        return LayoutBuilder(
          builder: (ctx, size) => Column(
            children: [
              ConstrainedBox(
                constraints: BoxConstraints(maxHeight: size.maxHeight * .48),
                child: SingleChildScrollView(
                  child: Column(
                    children: [
                      TextInput(
                        label: t('common.search'),
                        onChanged: (value) =>
                            setState(() => search = value.toLowerCase()),
                      ),
                      if (row.flag('logs_truncated'))
                        Text(t('workflow-domain.execution.logsTruncated')),
                      if (!follow)
                        AppButton(
                          label: t('mobile.latest'),
                          onPressed: () => setState(() => follow = true),
                        ),
                    ],
                  ),
                ),
              ),
              Expanded(
                child: visible.isEmpty
                    ? SingleChildScrollView(
                        child: EmptyState(
                          title: t(
                            search.isEmpty
                                ? 'mobile.empty'
                                : 'mobile.noResults',
                          ),
                        ),
                      )
                    : NotificationListener<ScrollUpdateNotification>(
                        onNotification: (n) {
                          if (n.depth == 0 && n.metrics.axis == Axis.vertical) {
                            final atEnd = n.metrics.extentAfter <= 1;
                            if (atEnd != follow &&
                                (atEnd || (n.scrollDelta ?? 0) < 0)) {
                              setState(() => follow = atEnd);
                            }
                          }
                          return false;
                        },
                        child: ListView.builder(
                          controller: scroll,
                          itemCount: visible.length,
                          itemBuilder: (_, i) => SelectableText(
                            visible[i],
                            style: const TextStyle(fontFamily: 'monospace'),
                          ),
                        ),
                      ),
              ),
            ],
          ),
        );
      },
    );
  }
}
