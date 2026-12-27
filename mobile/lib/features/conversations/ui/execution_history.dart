part of 'conversation_screen.dart';

Map<String, _TurnExecution> _projectTurns(ConversationView view) {
  final turns = {for (final turn in view.detail.turns) turn.id: turn};
  final nodes = <String, List<RunNode>>{};
  final events = <String, Map<int, LiveEvent>>{};
  for (final node in view.nodes) {
    (nodes[node.turnId] ??= []).add(node);
  }
  for (final event in view.events) {
    (events[event.turnId] ??= {}).putIfAbsent(event.sequence, () => event);
  }
  return {
    for (final id in {...turns.keys, ...nodes.keys, ...events.keys})
      id: _TurnExecution(
        turns[id]?.raw ??
            {
              'id': id,
              'state':
                  nodes[id]
                      ?.where((node) => node.kind == 'turn')
                      .firstOrNull
                      ?.state ??
                  'running',
            },
        nodes[id] ?? const [],
        events[id] ?? const {},
      ),
  };
}

class _TurnExecution {
  _TurnExecution(Json turn, List<RunNode> nodes, this.events)
    : rootMessageId =
          nodes
              .where((node) => node.kind == 'turn')
              .firstOrNull
              ?.rootMessageId ??
          '',
      index = buildExecutionIndex({
        'turn': turn,
        'events': [for (final event in events.values) event.raw],
        'nodes': [for (final node in nodes) node.raw],
      }) {
    for (final event in events.values) {
      final body = event.event;
      if (event.type == 'tool' && body['item_id'] != null) {
        final id = 't:${body['item_id']}';
        final input = body['input'];
        if (input != null &&
            input != '' &&
            !(input is Map && input.isEmpty) &&
            !(input is List && input.isEmpty)) {
          inputs[id] = input;
        }
      } else if (event.type == 'approval' && body['request_id'] != null) {
        final id = body['request_id'].toString();
        approvals[id] = event;
        inputs['r:$id'] = body['input'];
      }
    }
  }

  final String rootMessageId;
  final ExecutionIndex index;
  final Map<int, LiveEvent> events;
  final approvals = <String, LiveEvent>{};
  final inputs = <String, Object?>{};
  final _views = <String, Json>{};

  Json node(String id) =>
      _views.putIfAbsent(id, () => executionNodeView(index, id));
  Json get root => node(index.root);
  List<Json> get subagents => asJsonList(root['subagents']);

  ExecutionToolRow tool(String id, Json step) {
    final outputSequence = step['output_sequence'] as int?;
    final event = events[outputSequence]?.event;
    final output =
        event?['output'] ??
        (event?['result'] == null
            ? null
            : {
                'text': const JsonEncoder.withIndent(
                  '  ',
                ).convert(event!['result']),
              });
    return ExecutionToolRow(
      step['sequence'] as int? ?? 0,
      name: (step['agent_name'] ?? step['name'] ?? '').toString(),
      title: (step['title'] ?? '').toString(),
      state: step['state'] as String,
      rawState: step['raw_state'] as String?,
      durationMs: step['duration_ms'] as int?,
      outputSequence: outputSequence,
      input: inputs[id],
      output: asJson(output),
    );
  }
}

typedef _ExecutionGroup = ({Json row, int depth});
typedef _ExecutionBranch = ({
  ExecutionToolRow step,
  int depth,
  int failedInside,
});

const _executionCounts = {
  'command': 'execCommands',
  'edit': 'execEdits',
  'read': 'execReads',
  'search': 'execSearches',
  'web': 'execWeb',
  'mcp': 'execMcp',
  'platform': 'execPlatform',
  'platform_request': 'execPlatformRequests',
  'agent_control': 'execControl',
  'other': 'execOther',
  'thinking': 'execThoughts',
  'subagent': 'execSubagents',
  'background_command': 'execBackground',
};

String _executionCount(BuildContext context, String name, int count) =>
    AppStrings.of(context).t(
      'conversations.${name}_${count == 1 ? 'one' : 'other'}',
      {'count': count},
    );

class _ExecutionToggle extends StatelessWidget {
  const _ExecutionToggle({
    required this.title,
    required this.subtitle,
    required this.open,
    required this.depth,
    required this.onTap,
    this.failed = false,
  });

  final String title, subtitle;
  final bool open, failed;
  final int depth;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final tokens = AppTokens.of(context);
    return Padding(
      padding: EdgeInsetsDirectional.only(start: 8.0 * depth.clamp(0, 4)),
      child: AppCard(
        child: Semantics(
          button: true,
          expanded: open,
          child: InkWell(
            onTap: onTap,
            child: ConstrainedBox(
              constraints: const BoxConstraints(minHeight: 48),
              child: Row(
                children: [
                  Icon(open ? Icons.expand_more : Icons.chevron_right),
                  const SizedBox(width: 6),
                  Expanded(
                    child: Padding(
                      padding: const EdgeInsets.symmetric(vertical: 6),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            title,
                            maxLines: 4,
                            overflow: TextOverflow.ellipsis,
                          ),
                          Text(
                            subtitle,
                            style: AppType.subtitle.copyWith(
                              color: failed
                                  ? tokens.destructive
                                  : tokens.mutedForeground,
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _TurnFailure extends StatefulWidget {
  const _TurnFailure(this.turn);
  final Turn turn;

  @override
  State<_TurnFailure> createState() => _TurnFailureState();
}

class _TurnFailureState extends State<_TurnFailure> {
  Timer? update;

  @override
  void dispose() {
    update?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    update?.cancel();
    final turn = widget.turn;
    final strings = AppStrings.of(context);
    final reset = turn.errorResetAt?.toLocal();
    final now = DateTime.now();
    String? notice;
    if (reset != null && reset.isAfter(now)) {
      final local = MaterialLocalizations.of(context);
      final clock = local.formatTimeOfDay(
        TimeOfDay.fromDateTime(reset),
        alwaysUse24HourFormat: MediaQuery.alwaysUse24HourFormatOf(context),
      );
      final today = DateUtils.isSameDay(reset, now);
      final time = today ? clock : '${local.formatShortDate(reset)} $clock';
      notice = strings.t('mobile.usageLimitAvailable', {'time': time});
      final midnight = DateTime(now.year, now.month, now.day + 1);
      update = Timer(
        (reset.isBefore(midnight) ? reset : midnight).difference(now),
        () => setState(() {}),
      );
    }
    return Semantics(
      liveRegion: true,
      child: Text(
        [
          if (turn.error.isEmpty) strings.t('mobile.failed') else turn.error,
          if (notice != null) notice,
        ].join('\n'),
        style: TextStyle(color: AppTokens.of(context).destructive),
      ),
    );
  }
}
