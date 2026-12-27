import '../../../contracts/conversations.dart';
import '../../../contracts/json.dart';

sealed class TimelineRow {
  const TimelineRow(this.sequence);
  final int sequence;
}

final class TextRow extends TimelineRow {
  const TextRow(super.sequence, this.itemId, this.text);
  final String itemId, text;
}

final class SteerRow extends TimelineRow {
  const SteerRow(super.sequence, this.text, this.state, this.steerId);
  final String text, state, steerId;
}

final class ApprovalRow extends TimelineRow {
  const ApprovalRow(super.sequence, this.requestId, this.event);
  final String requestId;
  final Json event;
}

final class ExecutionToolRow extends TimelineRow {
  const ExecutionToolRow(
    super.sequence, {
    required this.name,
    required this.title,
    required this.state,
    required this.rawState,
    required this.durationMs,
    required this.outputSequence,
    required this.input,
    required this.output,
  });

  final String name, title, state;
  final String? rawState;
  final int? durationMs, outputSequence;
  final Object? input;
  final Json output;

  Object get content => [
    name,
    title,
    state,
    rawState,
    durationMs,
    outputSequence,
    input,
    output,
  ];
}

final class ToolStep {
  const ToolStep(
    this.itemId,
    this.name,
    this.input,
    this.state,
    this.durationMs,
    this.output,
    this.outputSequence,
  );
  final String itemId, name, state;
  final Object? input;
  final int? durationMs, outputSequence;
  final Json? output;
  bool get failed =>
      state == 'failed' ||
      state == 'error' ||
      (output?['exit_code'] is int && output?['exit_code'] != 0);
}

final class ToolGroupRow extends TimelineRow {
  ToolGroupRow(super.sequence, this.steps, this.events);
  final List<ToolStep> steps;

  /// The tool events behind [steps], in order.
  final List<LiveEvent> events;
  bool get failed => steps.any((step) => step.failed);
}

class TimelineNode {
  TimelineNode(this.node, this.rows, this.children);
  final RunNode node;
  final List<TimelineRow> rows;
  final List<TimelineNode> children;
}

List<TimelineRow> _rows(List<LiveEvent> events) {
  final result = <TimelineRow>[];
  final tools = <String, (ToolGroupRow, int)>{};
  final texts = <String, (int, StringBuffer)>{};
  for (final live in events) {
    final data = live.event;
    final seq = live.sequence;
    final id = data['item_id']?.toString() ?? '';
    final text = data['text']?.toString() ?? '';
    final state = data['state']?.toString() ?? '';
    switch (live.type) {
      case 'text' when id.isNotEmpty:
        final (index, buffer) = texts.putIfAbsent(id, () {
          result.add(TextRow(seq, id, ''));
          return (result.length - 1, StringBuffer());
        });
        if (data['replace'] == true) buffer.clear();
        buffer.write(text);
      case 'tool' when id.isNotEmpty:
        final slot = tools[id];
        final old = slot == null ? null : slot.$1.steps[slot.$2];
        final step = ToolStep(
          id,
          data['name']?.toString() ?? old?.name ?? '',
          data['input'] ?? old?.input,
          state.isEmpty ? old?.state ?? '' : state,
          data['duration_ms'] as int? ?? old?.durationMs,
          data['output'] == null ? old?.output : asJson(data['output']),
          data['output'] == null ? old?.outputSequence : seq,
        );
        if (slot != null) {
          slot.$1.steps[slot.$2] = step;
          slot.$1.events.add(live);
          continue;
        }
        if (result.isEmpty || result.last is! ToolGroupRow) {
          result.add(ToolGroupRow(seq, [], []));
        }
        final group = result.last as ToolGroupRow;
        tools[id] = (group, group.steps.length);
        group.steps.add(step);
        group.events.add(live);
      case 'steer':
        result.add(
          SteerRow(seq, text, state, data['steer_id']?.toString() ?? ''),
        );
      case 'approval' when data['request_id'] != null:
        result.add(ApprovalRow(seq, data['request_id'].toString(), data));
    }
  }
  for (final entry in texts.entries) {
    final (index, buffer) = entry.value;
    result[index] = TextRow(
      result[index].sequence,
      entry.key,
      buffer.toString(),
    );
  }
  return result;
}

/// Align persisted paragraphs with streamed items without moving intervening
/// operations. A revision replaces the unmatched middle, never stale deltas.
Map<int, String> replyParts(List<TextRow> rows, ChatMessage message) {
  if (rows.isEmpty || message.retracted) return {};
  final parts = <int, String>{};
  var rest = message.text.replaceAll('\r\n', '\n');
  int start = 0, end = rows.length - 1;
  while (start < end) {
    final row = rows[start];
    final prefix = '${row.text.trim()}\n\n';
    if (!rest.startsWith(prefix)) break;
    parts[row.sequence] = row.text.trim();
    rest = rest.substring(prefix.length);
    start++;
  }
  while (end > start) {
    final row = rows[end];
    final suffix = '\n\n${row.text.trim()}';
    if (!rest.endsWith(suffix)) break;
    parts[row.sequence] = row.text.trim();
    rest = rest.substring(0, rest.length - suffix.length);
    end--;
  }
  parts[rows[end].sequence] = rest;
  return parts;
}

/// One ordered forest. A completed turn can outlive its /live node.
List<TimelineNode> buildTimeline(List<RunNode> nodes, List<LiveEvent> events) {
  final byId = {for (final node in nodes) node.id: node};
  final grouped = <String, List<LiveEvent>>{};
  final seen = <int>{};
  for (final event in [
    ...events,
  ]..sort((a, b) => a.sequence.compareTo(b.sequence))) {
    if (!seen.add(event.sequence)) continue;
    final turn = event.turnId;
    final root = 'turn:$turn';
    final parent = event.event['parent_item_id']?.toString() ?? '';
    final owner = parent.isEmpty ? root : 'sub:$turn:$parent';
    byId.putIfAbsent(
      root,
      () => RunNode({'id': root, 'kind': 'turn', 'turn_id': turn}),
    );
    byId.putIfAbsent(
      owner,
      () => RunNode({
        'id': owner,
        'kind': 'subagent',
        'turn_id': turn,
        'parent': root,
      }),
    );
    (grouped[owner] ??= []).add(event);
  }
  final tree = {
    for (final n in byId.values)
      n.id: TimelineNode(n, _rows(grouped[n.id] ?? []), []),
  };
  final roots = <TimelineNode>[];
  for (final entry in tree.values) {
    final parent = tree[entry.node.parent];
    final chain = {entry.node.id};
    var current = parent;
    while (current != null && chain.add(current.node.id)) {
      current = tree[current.node.parent];
    }
    if (parent == null || current != null) {
      roots.add(entry);
    } else {
      parent.children.add(entry);
    }
  }
  return roots;
}
