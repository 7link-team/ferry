part of 'rendering.dart';

String toolLabel(BuildContext context, String name) {
  if (name == 'plan')
    return AppStrings.of(context).t('conversations.proposedPlan');
  if (name == 'WebSearch' || name == 'webSearch') {
    return AppStrings.of(context).t('conversations.webSearchTool');
  }
  final key = switch (name) {
    'commandExecution' || 'item/commandExecution/requestApproval' => 'command',
    'fileChange' || 'item/fileChange/requestApproval' => 'fileChange',
    'mcpToolCall' => 'mcpTool',
    'item/permissions/requestApproval' => 'approval',
    _ => null,
  };
  if (key != null) return AppStrings.of(context).t('mobile.$key');
  final mcp = RegExp(r'^mcp__(.+?)__(.+)$').firstMatch(name);
  return mcp == null ? name : '${mcp[1]}/${mcp[2]}';
}

String commandText(Object? value) {
  if (value is List) return value.whereType<String>().join(' ');
  if (value is! String) return '';
  // The runner quotes a Windows executable separately from its arguments.
  // Decode only that token (or a whole encoded string), never shell escapes.
  if (!value.startsWith('"')) return value;
  final exe = RegExp(r'^"([A-Za-z]:\\\\[^"]+)"(?=\s)').firstMatch(value);
  if (exe == null && !value.endsWith('"')) return value;
  try {
    final decoded = jsonDecode(exe?.group(0) ?? value);
    if (decoded is! String) return value;
    return exe == null ? decoded : '"$decoded"${value.substring(exe.end)}';
  } on FormatException {
    return value;
  }
}

String _plain(String text) =>
    text.replaceAll('\r\n', '\n').replaceAll('\r', '\n');

String _inputText(Object input) {
  if (input is String) return commandText(input);
  final data = asJson(input);
  if (data.length == 1) {
    if (data.containsKey('command')) return commandText(data['command']);
    if (data['text'] is String) return data['text'];
  }
  return const JsonEncoder.withIndent('  ').convert(input);
}

String _status(BuildContext context, String state) {
  final key = switch (state) {
    'finished' || 'completed' || 'succeeded' => 'succeeded',
    'failed' || 'error' => 'failed',
    'running' || 'queued' || 'cancelled' || 'approval' || 'question' => state,
    'waiting' => 'pending',
    _ => null,
  };
  return key == null
      ? _limit(state, 64)
      : AppStrings.of(context).t('mobile.$key');
}

class SubagentRow extends StatelessWidget {
  const SubagentRow({super.key, required this.node, this.onTap});
  final RunNode node;
  final ValueChanged<RunNode>? onTap;
  @override
  Widget build(BuildContext context) {
    final current = node.map('current');
    final name = _string(node.raw['agent_name']);
    final p = AppTokens.of(context);
    return ListRow(
      title: name.isEmpty
          ? AppStrings.of(context).t('mobile.agent')
          : _limit(name, 512),
      leading: Icon(
        node.kind == 'turn'
            ? Icons.account_tree_outlined
            : Icons.smart_toy_outlined,
        color: node.state == 'failed' ? p.destructive : p.mutedForeground,
      ),
      subtitle: [
        _status(context, node.waiting ?? node.state),
        if (node.steps > 0) '×${node.steps}',
        toolLabel(context, _limit(_string(current['tool']), 128)),
        _limit(_string(current['summary']), 512),
        _limit(_string(node.raw['approver']), 128),
      ].where((s) => s.isNotEmpty).join(' · '),
      onTap: onTap == null ? null : () => onTap!(node),
    );
  }
}

class SubagentTree extends StatelessWidget {
  const SubagentTree({super.key, required this.nodes, this.onTap});
  final List<RunNode> nodes;
  final ValueChanged<RunNode>? onTap;
  @override
  Widget build(BuildContext context) {
    if (nodes.isEmpty) return Text(AppStrings.of(context).t('mobile.empty'));
    final byId = {for (final n in nodes.take(1024)) n.id: n};
    final children = <String, List<RunNode>>{};
    final roots = <RunNode>[];
    for (final node in byId.values) {
      final parent = node.parent;
      if (parent != null && byId.containsKey(parent)) {
        (children[parent] ??= []).add(node);
      } else {
        roots.add(node);
      }
    }
    final seen = <String>{};
    final rows = <Widget>[];
    // Iterative traversal also handles detached components and cycles.
    for (final root in [...roots, ...byId.values]) {
      final stack = [(root, 0)];
      while (stack.isNotEmpty) {
        final (node, depth) = stack.removeLast();
        if (!seen.add(node.id)) continue;
        rows.add(
          Padding(
            key: ValueKey(node.id),
            padding: EdgeInsetsDirectional.only(
              start: depth.clamp(0, 6) * 12.0,
            ),
            child: SubagentRow(node: node, onTap: onTap),
          ),
        );
        for (final child in (children[node.id] ?? const <RunNode>[]).reversed) {
          stack.add((child, depth + 1));
        }
      }
    }
    if (nodes.length > 1024) rows.add(const Text('…'));
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: rows,
    );
  }
}

// Keep only bounded JSON values, excluding sealed fields at every depth.
Object? _input(Object? value) {
  int remaining = 256, characters = 32768;
  Object? visit(Object? item, int depth) {
    if (depth > 8 || remaining-- <= 0 || characters <= 0) return '…';
    if (item is String) {
      final result = _limit(item, characters);
      characters -= result.length;
      return result;
    }
    if (item is List) {
      final out = <Object?>[];
      for (final part in item) {
        if (remaining <= 0 || characters <= 0) {
          out.add('…');
          break;
        }
        out.add(visit(part, depth + 1));
      }
      return out;
    }
    if (item is Map) {
      final out = <String, Object?>{};
      for (final entry in item.entries.take(256)) {
        if (remaining <= 0 || characters <= 0) {
          out['…'] = '…';
          break;
        }
        if (entry.key is String && entry.key != '_sealed') {
          out[_limit(entry.key, 128)] = visit(entry.value, depth + 1);
        }
      }
      return out;
    }
    return item is bool || item is num && item.isFinite ? item : null;
  }

  return visit(value, 0);
}

class _Step {
  String name = '', state = '';
  Object? input;
  int? duration, sequence;
  Json output = {};
  bool get failed =>
      state == 'failed' ||
      state == 'error' ||
      (output['exit_code'] is int && output['exit_code'] != 0);
  String summary(BuildContext context) {
    final data = asJson(input);
    final value = input is String
        ? input
        : [
            data['command'],
            data['file_path'],
            data['path'],
            ...data.values,
          ].whereType<String>().firstOrNull;
    return [
      toolLabel(context, name),
      _limit(commandText(value).replaceAll(RegExp(r'\s+'), ' '), 80),
    ].where((s) => s.isNotEmpty).join(' ');
  }

  void merge(LiveEvent item) {
    final e = item.event;
    if (_string(e['name']).isNotEmpty) name = _limit(e['name'], 128);
    if (_string(e['state']).isNotEmpty) state = e['state'];
    if (e['input'] != null) input = _input(e['input']);
    if (e['duration_ms'] is int) duration = e['duration_ms'];
    if (e['output'] is Map) {
      output = asJson(e['output']);
      sequence = item.sequence;
    }
  }
}

typedef FullEventLoader = Future<Json> Function(int sequence);

String executionStatusLabel(BuildContext context, String state, [String? raw]) {
  if (state == 'unknown' && raw != null && raw.isNotEmpty) return raw;
  final key = switch (state) {
    'not_reported' => 'execBackgroundUnknown',
    'unknown' => 'execResultUnknown',
    'loading' => 'execLoading',
    'waiting' => 'waiting',
    'undecided' => 'decisionEnded',
    'finished' => 'completed',
    'running' || 'failed' || 'cancelled' || 'stopped' => state,
    _ => 'execResultUnknown',
  };
  return AppStrings.of(context).t('conversations.$key');
}

class ToolRunStep extends StatefulWidget {
  const ToolRunStep({
    super.key,
    required this.name,
    required this.title,
    required this.state,
    required this.rawState,
    required this.input,
    required this.output,
    required this.duration,
    required this.sequence,
    required this.loadFull,
    this.wrapDetail,
  });

  final String name, title, state;
  final String? rawState;
  final Object? input;
  final Json output;
  final int? duration, sequence;
  final FullEventLoader loadFull;
  final Widget Function(Widget)? wrapDetail;

  @override
  State<ToolRunStep> createState() => _ToolRunStepState();
}

class _ToolRunStepState extends State<ToolRunStep> {
  ValueNotifier<ToolRunStep>? _openDetail;

  @override
  void didUpdateWidget(ToolRunStep oldWidget) {
    super.didUpdateWidget(oldWidget);
    final detail = _openDetail;
    if (detail == null) return;
    // The modal lives in the navigator overlay, outside the row being built.
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && _openDetail == detail) detail.value = widget;
    });
  }

  Future<void> _showDetail() async {
    if (_openDetail != null) return;
    final detail = ValueNotifier(widget);
    _openDetail = detail;
    try {
      final content = Padding(
        padding: const EdgeInsets.all(12),
        child: ValueListenableBuilder<ToolRunStep>(
          valueListenable: detail,
          builder: (context, row, _) => _Detail(
            key: ValueKey(row.sequence),
            step: _Step()
              ..name = row.name.isEmpty
                  ? AppStrings.of(context).t('conversations.platformResult')
                  : row.name
              ..state = row.state
              ..input = _input(row.input)
              ..output = row.output
              ..duration = row.duration
              ..sequence = row.sequence,
            loadFull: row.sequence == null ? null : row.loadFull,
            status: executionStatusLabel(context, row.state, row.rawState),
          ),
        ),
      );
      await AppSheet.show<void>(
        context,
        child: widget.wrapDetail?.call(content) ?? content,
      );
    } finally {
      _openDetail = null;
      detail.dispose();
    }
  }

  @override
  Widget build(BuildContext context) {
    final ToolRunStep(:name, :title, :state, :rawState) = widget;
    final label = name.isEmpty
        ? AppStrings.of(context).t('conversations.platformResult')
        : toolLabel(context, name);
    final status = executionStatusLabel(context, state, rawState);
    final color = state == 'failed'
        ? AppTokens.of(context).destructive
        : AppTokens.of(context).mutedForeground;
    return Semantics(
      button: true,
      child: InkWell(
        onTap: _showDetail,
        child: ConstrainedBox(
          constraints: const BoxConstraints(minHeight: 48),
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 6, horizontal: 8),
            child: Row(
              children: [
                Icon(
                  state == 'failed' ? Icons.error_outline : Icons.chevron_right,
                  color: color,
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        [label, if (title.isNotEmpty) title].join(' · '),
                        maxLines: 3,
                        overflow: TextOverflow.ellipsis,
                      ),
                      Text(
                        status,
                        style: AppType.subtitle.copyWith(color: color),
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

/// Supply a consecutive run of ordered events. Key by scope and conversation.
class ToolRunGroup extends StatefulWidget {
  const ToolRunGroup({super.key, required this.events, this.loadFull});
  final List<LiveEvent> events;
  final FullEventLoader? loadFull;
  @override
  State<ToolRunGroup> createState() => _ToolRunGroupState();
}

class _ToolRunGroupState extends State<ToolRunGroup> {
  bool open = false;
  Set<Object> failures = {};
  Object? first;
  Map<Object, _Step> steps = {};
  _Step? latest;
  @override
  void initState() {
    super.initState();
    _read();
  }

  @override
  void didUpdateWidget(ToolRunGroup oldWidget) {
    super.didUpdateWidget(oldWidget);
    _read();
  }

  void _read() {
    steps = {};
    latest = null;
    final events = widget.events;
    for (final e in events.skip(
      (events.length - 2048).clamp(0, events.length),
    )) {
      if (e.type != 'tool') continue;
      final id = _string(e.event['item_id']);
      if (id.isEmpty) continue;
      final key = (e.turnId, _string(e.event['parent_item_id']), id);
      latest = steps.putIfAbsent(key, _Step.new)..merge(e);
    }
    final current = steps.keys.firstOrNull;
    if (current != first) {
      open = false;
      failures = {};
      first = current;
    }
    final failed = steps.keys.where((key) => steps[key]!.failed).toSet();
    if (failed.difference(failures).isNotEmpty) open = true;
    if (failed.isEmpty && failures.isNotEmpty) open = false;
    failures = failed;
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final p = AppTokens.of(context);
    if (latest == null) return Text(t('mobile.empty'));
    final summary = latest!.summary(context);
    final label = summary.isEmpty ? t('mobile.toolCalls') : summary;
    return AppCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Semantics(
            button: true,
            expanded: open,
            child: InkWell(
              onTap: () => setState(() => open = !open),
              child: ConstrainedBox(
                constraints: const BoxConstraints(minHeight: 44),
                child: Row(
                  children: [
                    Icon(
                      failures.isEmpty ? Icons.terminal : Icons.error_outline,
                      color: failures.isEmpty
                          ? p.mutedForeground
                          : p.destructive,
                      semanticLabel: failures.isEmpty
                          ? t('mobile.toolCalls')
                          : t('mobile.failed'),
                    ),
                    const SizedBox(width: 6),
                    Expanded(
                      child: Text(
                        label,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                    Text('×${steps.length}', style: AppType.time),
                    Icon(open ? Icons.expand_more : Icons.chevron_right),
                  ],
                ),
              ),
            ),
          ),
          if (open)
            for (final entry in steps.entries)
              _Detail(
                key: ValueKey((entry.key, entry.value.sequence)),
                step: entry.value,
                loadFull: widget.loadFull,
              ),
        ],
      ),
    );
  }
}

class _Detail extends StatefulWidget {
  const _Detail({
    super.key,
    required this.step,
    required this.loadFull,
    this.status,
  });
  final _Step step;
  final FullEventLoader? loadFull;
  final String? status;
  @override
  State<_Detail> createState() => _DetailState();
}

class _DetailState extends State<_Detail> {
  Json? full;
  String? error;
  bool busy = false;
  Future<void> _load() async {
    if (busy || widget.loadFull == null) return;
    setState(() {
      busy = true;
      error = null;
    });
    try {
      final seq = widget.step.sequence!;
      final response = await widget.loadFull!(seq);
      if (!mounted) return;
      final event = asJson(response['event'] ?? response);
      if ((response.containsKey('sequence') && response['sequence'] != seq) ||
          event['output'] is! Map) {
        throw const FormatException();
      }
      full = asJson(event['output']);
    } catch (e) {
      error = switch (e) {
        ApiException(
          kind: ApiErrorKind.forbidden || ApiErrorKind.unauthorized,
        ) =>
          'forbidden',
        ApiException(kind: ApiErrorKind.network) => 'offline',
        _ => 'unavailable',
      };
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final step = widget.step;
    final t = AppStrings.of(context).t;
    final out = full ?? step.output;
    final text = _string(out['text']), diff = _string(out['diff']);
    final input = step.input;
    final exit = out['exit_code'];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [
        const Divider(),
        Text(
          [
            toolLabel(context, step.name),
            widget.status ??
                _status(context, step.failed ? 'failed' : step.state),
            if (exit is int) '($exit)',
          ].where((v) => v.isNotEmpty).join(' · '),
          style: AppType.title.copyWith(
            color: step.failed ? AppTokens.of(context).destructive : null,
          ),
        ),
        if (step.duration case final int duration)
          Text('${t('mobile.duration')} $duration ms'),
        if (input != null) ...[
          Text(t('mobile.input')),
          CodeBlock(_plain(_inputText(input))),
        ],
        if (out.isNotEmpty) Text(t('mobile.output')),
        if (text.isNotEmpty) CodeBlock(_plain(text)),
        if (diff.isNotEmpty) UnifiedDiff(_plain(diff)),
        if (error != null) Text(t('mobile.$error')),
        if (out['truncated'] == true)
          if (full != null)
            const Text('…')
          else if (busy)
            Center(
              child: CircularProgressIndicator(
                semanticsLabel: t('mobile.fullOutput'),
              ),
            )
          else
            AppButton(
              label: t('mobile.fullOutput'),
              onPressed: widget.loadFull == null ? null : _load,
            ),
      ],
    );
  }
}
