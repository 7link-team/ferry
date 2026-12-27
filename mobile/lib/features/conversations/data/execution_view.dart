import 'dart:math' as math;

import '../../../contracts/json.dart';
import '../../../core/network/protocol_names.dart';

const _activeStates = {'queued', 'running', 'stopping', 'held', 'waiting'};
const _countOrder = [
  'command',
  'edit',
  'read',
  'search',
  'web',
  'mcp',
  'platform',
  'platform_request',
  'agent_control',
  'other',
  'thinking',
  'subagent',
  'background_command',
];
const _nameKinds = {
  'Bash': 'command',
  'PowerShell': 'command',
  'commandExecution': 'command',
  'Task': 'subagent',
  'Agent': 'subagent',
  'spawnAgent': 'subagent',
  'TaskStop': 'agent_control',
  'TaskOutput': 'agent_control',
  'BashOutput': 'agent_control',
  'KillShell': 'agent_control',
  'SendMessage': 'agent_control',
  'sendInput': 'agent_control',
  'resumeAgent': 'agent_control',
  'wait': 'agent_control',
  'closeAgent': 'agent_control',
  'sendMessage': 'agent_control',
  'followupTask': 'agent_control',
  'interruptAgent': 'agent_control',
  'listAgents': 'agent_control',
  'Read': 'read',
  'Glob': 'search',
  'Grep': 'search',
  'WebFetch': 'web',
  'WebSearch': 'web',
  'Edit': 'edit',
  'MultiEdit': 'edit',
  'Write': 'edit',
  'NotebookEdit': 'edit',
  'fileChange': 'edit',
  'mcpToolCall': 'mcp',
  'thinking': 'thinking',
};
const _wireKinds = {
  'execute': 'command',
  'fetch': 'web',
  'delete': 'edit',
  'move': 'edit',
  'think': 'thinking',
};

String _classify(String name, String? kind) =>
    _wireKinds[kind] ??
    (kind != 'platform_request' && _countOrder.contains(kind) ? kind : null) ??
    _nameKinds[name] ??
    (name.startsWith('$platformMcpPrefix$platformToolPrefix') ||
            name.startsWith(platformToolPrefix)
        ? 'platform'
        : name.startsWith('mcp__')
        ? 'mcp'
        : 'other');

Json? _record(Object? value) => value is Map ? asJson(value) : null;
String _string(Object? value) => value is String ? value : '';
String? _nonblank(Object? value) =>
    _string(value).isEmpty ? null : value as String;
bool _nonempty(Object? value) {
  if (value is Map) return value.isNotEmpty;
  if (value is List) return value.isNotEmpty;
  return value != null && value != '';
}

const _infinity = double.infinity;
final _visibleText = RegExp(r'[^ \t\r\n]');
final _numericKey = RegExp(r'^\d+$');
bool _terminal(String state) => state == 'failed' || state == 'finished';
String _nodeId(String turn, String? parent) =>
    parent == null ? 'turn:$turn' : 'sub:$turn:$parent';
int _bySequence(Json a, Json b) => (a['sequence'] as num? ?? _infinity)
    .compareTo(b['sequence'] as num? ?? _infinity);
String _pendingState(bool running, bool partial) => running
    ? 'running'
    : partial
    ? 'loading'
    : 'unknown';
String _stateOf(String? state) => switch (state) {
  null || '' || 'running' || 'started' => 'running',
  'finished' || 'completed' => 'finished',
  'failed' || 'error' => 'failed',
  _ => 'unknown',
};

// JavaScript sort preserves the input order for equal sequences. This matters
// for placeholders, rows from the same event, and requests without events.
List<T> _stableSort<T>(Iterable<T> values, int Function(T, T) compare) =>
    (values.indexed.toList()..sort((a, b) {
          final result = compare(a.$2, b.$2);
          return result == 0 ? a.$1.compareTo(b.$1) : result;
        }))
        .map((entry) => entry.$2)
        .toList();

typedef _Stamp = ({num sequence, num? at});
typedef _Delta = ({num sequence, String text, bool replace});

class _Tool {
  _Tool(this.first) : last = first.sequence;
  final _Stamp first;
  num last;
  String? parent, kind, workdir, state;
  String name = '';
  Object? input;
  _Stamp? terminal;
  num? duration, exitCode, outputSequence;
  bool outputTruncated = false, background = false;
  ({String state, _Stamp stamp})? backgroundStatus;

  void add(Json event, _Stamp stamp) {
    last = stamp.sequence;
    parent ??= _nonblank(event['parent_item_id']);
    final reportedName = _nonblank(event['name']);
    if (reportedName != null && (reportedName != 'tool' || name.isEmpty)) {
      name = reportedName;
    }
    if (_nonempty(event['input'])) input = event['input'];
    kind = _nonblank(event['tool_kind']) ?? kind;
    workdir = _nonblank(event['workdir']) ?? workdir;
    duration = event['duration_ms'] as num? ?? duration;
    final output = _record(event['output']);
    final exit = output?['exit_code'] as num?;
    if (output != null && output.isNotEmpty) {
      outputSequence = stamp.sequence;
      outputTruncated = output['truncated'] == true;
      exitCode = exit ?? exitCode;
    }
    if (terminal == null) {
      state = exit != null && exit != 0
          ? 'failed'
          : _nonblank(event['state']) ?? state;
      if (_terminal(_stateOf(state))) terminal = stamp;
    }
    background =
        background ||
        _record(event['input'])?['run_in_background'] == true ||
        event['background'] != null;
    final backgroundState = _nonblank(_record(event['background'])?['state']);
    if (backgroundState != null) {
      backgroundStatus = (state: backgroundState, stamp: stamp);
    }
  }
}

class _Request {
  _Request();
  _Stamp? first, expired;
  num last = -_infinity;
  String? parent;
  Json? approval, call;
  ({_Stamp stamp, bool allowed})? decision;
  ({_Stamp stamp, Json body})? result;

  void add(Json event, _Stamp stamp) {
    first ??= stamp;
    last = stamp.sequence;
    parent ??= _nonblank(event['parent_item_id']);
    switch (event['type']) {
      case 'approval':
        approval = event;
      case 'approval_expired':
        expired = stamp;
      case 'platform_call':
        call = event;
      case 'platform_result':
        result = (stamp: stamp, body: event);
      case 'decision_sent' when event['allowed'] is bool:
        decision = (stamp: stamp, allowed: event['allowed'] as bool);
    }
  }
}

class _TextPart {
  num? sequence;
  String text = '';

  void apply(_Delta delta) {
    if (delta.replace) {
      text = delta.text;
      sequence = _visibleText.hasMatch(text)
          ? sequence ?? delta.sequence
          : null;
    } else if (delta.text.isNotEmpty) {
      text += delta.text;
      if (sequence == null && _visibleText.hasMatch(delta.text)) {
        sequence = delta.sequence;
      }
    }
  }
}

class _Transcript {
  _Transcript(this.earliest, {required bool assistant})
    : latest = earliest,
      deltas = assistant ? [] : null;
  final num earliest;
  num latest;
  final _TextPart part = _TextPart();
  final List<_Delta>? deltas;

  void add(Json event, num sequence) {
    latest = sequence;
    final delta = (
      sequence: sequence,
      text: _string(event['text']),
      replace: event['replace'] == true,
    );
    if (deltas case final list?) {
      list.add(delta);
    } else {
      part.apply(delta);
    }
  }

  /// ACP uses one fallback item ID. A newly appearing step splits its text.
  List<_TextPart> parts(List<num> barriers) {
    final list = deltas;
    if (list == null) return [part];
    final result = <_TextPart>[];
    var barrier = 0;
    var split = false;
    _TextPart? current;
    for (final delta in list) {
      while (barrier < barriers.length && barriers[barrier] < delta.sequence) {
        if (current?.sequence != null) split = true;
        barrier++;
      }
      if (delta.replace && result.length > 1) {
        if (result.map((part) => part.text).join() == delta.text) continue;
        result.removeRange(1, result.length);
        current = result.first;
        split = false;
      }
      if (current == null ||
          (!delta.replace && delta.text.isNotEmpty && split)) {
        current = _TextPart();
        result.add(current);
        split = false;
      }
      current.apply(delta);
      if (current.sequence == null) split = false;
    }
    return result;
  }
}

class _Steer {
  _Steer(String id, this.last)
    : row = {
        'type': 'steer',
        'id': id,
        'sequence': last,
        'text': '',
        'state': null,
      };
  final Json row;
  num last;
  String? parent;

  void add(Json event, num sequence) {
    last = sequence;
    parent ??= _nonblank(event['parent_item_id']);
    if (event['text'] != null) row['text'] = event['text'];
    if (event['state'] != null) row['state'] = event['state'];
  }
}

class _ExecutionLog {
  _Stamp? first, finished;
  num waitingBackgroundCount = 0;
  final tools = <String, _Tool>{};
  final requests = <String, _Request>{};
  final texts = <String?, Map<String, _Transcript>>{};
  final steers = <String, _Steer>{};

  void add(Json item) {
    final stamp = (
      sequence: item['sequence'] as num,
      at: item['created_at'] as num?,
    );
    first ??= stamp;
    final event = asJson(item['event']);
    final itemId = _nonblank(event['item_id']);
    final requestId = _nonblank(event['request_id']);
    switch (event['type']) {
      case 'tool' when itemId != null:
        tools.putIfAbsent(itemId, () => _Tool(stamp)).add(event, stamp);
      case 'approval' ||
              'approval_expired' ||
              'platform_call' ||
              'platform_result' ||
              'decision_sent'
          when requestId != null:
        requests.putIfAbsent(requestId, _Request.new).add(event, stamp);
      case 'text' when itemId != null:
        final parent = _nonblank(event['parent_item_id']);
        texts
            .putIfAbsent(parent, () => {})
            .putIfAbsent(
              itemId,
              () =>
                  _Transcript(stamp.sequence, assistant: itemId == 'assistant'),
            )
            .add(event, stamp.sequence);
      case 'steer':
        final id = 's:${_nonblank(event['steer_id']) ?? '#${stamp.sequence}'}';
        steers
            .putIfAbsent(id, () => _Steer(id, stamp.sequence))
            .add(event, stamp.sequence);
      case 'finished':
        finished ??= stamp;
      case 'background_waiting':
        waitingBackgroundCount = event['waiting'] == true
            ? event['count'] as num? ?? 0
            : 0;
    }
  }
}

class _IndexedStep {
  _IndexedStep(this.id, this.parent, this.last, this.terminal, this.values);
  final String id;
  String? parent;
  final num last;
  final num? terminal;
  final Json values;
  String get kind => values['kind'] as String;
  String get state => values['state'] as String;
  String? get nodeId => values['node_id'] as String?;
  num? get sequence => values['sequence'] as num?;
  bool get request => kind == 'approval' || kind == 'question';
}

int _byStep(_IndexedStep a, _IndexedStep b) => _bySequence(a.values, b.values);

Json _blankStep(num? sequence, num? startedAt, String kind, String name) => {
  'sequence': sequence,
  'started_at': startedAt,
  'kind': kind,
  'name': name,
  'agent_name': null,
  'title': '',
  'state': 'unknown',
  'raw_state': null,
  'finished_at': null,
  'duration_ms': null,
  'duration_source': null,
  'exit_code': null,
  'output_sequence': null,
  'output_truncated': false,
  'node_id': null,
  'children': 0,
  'current': null,
  'failed_inside': 0,
  'placeholder': false,
  'background': false,
  'decision': null,
  'workdir': null,
};

String _commandTitle(Object? input) =>
    input is List && input.every((part) => part is String)
    ? input.join(' ')
    : _string(input);

String _toolTitle(String kind, Object? input) {
  if (kind == 'thinking') return '';
  if (input is String) return input;
  final values = _record(input);
  if (values == null) return '';
  if (kind == 'subagent')
    return _nonblank(values['description']) ?? _string(values['prompt']);
  final command = _commandTitle(values['command']);
  if (command.isNotEmpty) return command;
  final path = _nonblank(values['file_path']) ?? _nonblank(values['path']);
  if (path != null) return path;
  for (final entry in values.entries) {
    final text = _nonblank(entry.value);
    if (!_numericKey.hasMatch(entry.key) && text != null) return text;
  }
  return '';
}

_IndexedStep _projectTool(String id, _Tool raw) {
  final kind = _classify(raw.name, raw.kind);
  final step = _blankStep(raw.first.sequence, raw.first.at, kind, raw.name);
  var state = _stateOf(raw.state);
  final terminal = raw.terminal;
  var end = terminal;
  if (state == 'unknown') step['raw_state'] = raw.state;
  step['title'] = _toolTitle(kind, raw.input);
  if (kind == 'subagent') {
    final input = _record(raw.input);
    step['agent_name'] =
        _nonblank(input?['subagent_type']) ??
        _nonblank(input?['description']) ??
        _nonblank(raw.name);
  }
  final background =
      raw.background ||
      raw.name == 'spawnAgent' ||
      kind == 'background_command';
  step['background'] = background;
  if (kind == 'command' && background) step['kind'] = 'background_command';
  step['exit_code'] = raw.exitCode;
  step['output_sequence'] = raw.outputSequence;
  step['output_truncated'] = raw.outputTruncated;
  step['workdir'] = raw.workdir;
  if (raw.backgroundStatus case final status?) {
    state = switch (status.state) {
      'running' || 'finished' || 'failed' || 'stopped' => status.state,
      _ => 'unknown',
    };
    step['raw_state'] = state == 'unknown' ? status.state : null;
    end = _terminal(state) || state == 'stopped' ? status.stamp : null;
  }
  step['state'] = state;
  step['finished_at'] = end?.at;
  if (raw.duration != null) {
    step['duration_ms'] = raw.duration;
    step['duration_source'] = 'reported';
  } else if (terminal != null &&
      terminal.sequence != raw.first.sequence &&
      terminal.at != null &&
      raw.first.at != null) {
    step['duration_ms'] = terminal.at! - raw.first.at!;
    step['duration_source'] = 'measured';
  }
  return _IndexedStep('t:$id', raw.parent, raw.last, end?.sequence, step);
}

_IndexedStep _projectRequest(
  String id,
  _Request raw,
  Json? saved,
  String turn,
  bool partial,
) {
  final approval = raw.approval;
  final result = raw.result;
  final call = raw.call;
  final expired = raw.expired;
  final input =
      saved?['input'] ??
      approval?['input'] ??
      call?['arguments'] ??
      call?['input'];
  final meta = _record(result?.body['call']);
  final name =
      _nonblank(saved?['tool']) ??
      _nonblank(approval?['tool']) ??
      _nonblank(call?['name']) ??
      _string(meta?['tool']);
  final kind = name == askUserTool || name == '$platformMcpPrefix$askUserTool'
      ? 'question'
      : result != null || call != null || name.startsWith(platformToolPrefix)
      ? 'platform'
      : 'approval';
  final step = _blankStep(raw.first?.sequence, raw.first?.at, kind, name);
  final values = _record(input);
  if (kind == 'platform') {
    step['title'] = [
      _nonblank(meta?['method']) ?? _string(values?['method']),
      _nonblank(meta?['path']) ?? _string(values?['path']),
    ].where((text) => text.isNotEmpty).join(' ');
  } else if (kind == 'approval') {
    step['title'] = _commandTitle(values?['command'] ?? input);
  }
  final decision = saved?.containsKey('decision') == true
      ? saved!['decision']
      : raw.decision?.allowed;
  step['decision'] = decision;
  final resolved = _nonblank(saved?['resolved']) != null;
  _Stamp? ended;
  if ((approval != null || saved != null || expired != null) &&
      decision == null) {
    step['state'] = resolved || expired != null
        ? 'finished'
        : turn == 'running'
        ? 'waiting'
        : 'undecided';
    ended = expired;
  } else if (result != null) {
    final data = _record(result.body['result']);
    final status = data?['status'];
    step['state'] = data?['ok'] == false || (status is num && status >= 400)
        ? 'failed'
        : 'finished';
    ended = result.stamp;
  } else if (kind == 'approval' && decision != null) {
    step['state'] = 'finished';
    ended = expired ?? raw.decision?.stamp;
  } else {
    step['state'] = _pendingState(_activeStates.contains(turn), partial);
  }
  step['output_sequence'] = result?.stamp.sequence;
  step['finished_at'] = ended?.at;
  return _IndexedStep(
    'r:$id',
    raw.parent ?? _nonblank(saved?['parent_item_id']),
    raw.last,
    ended?.sequence,
    step,
  );
}

/// Break one edge per cycle at its earliest member. This is iterative so
/// deeply nested or malformed agent reports cannot overflow the stack.
void _breakCycles(Map<String, _IndexedStep> tools) {
  final visited = <String>{};
  for (final start in tools.keys) {
    if (visited.contains(start)) continue;
    final path = <String, _IndexedStep>{};
    String? id = start;
    while (id != null && visited.add(id)) {
      final member = tools[id]!;
      path[id] = member;
      id = member.parent;
    }
    final member = path[id];
    if (member == null) continue;
    var earliest = member;
    for (
      var next = path[member.parent]!;
      next != member;
      next = path[next.parent]!
    ) {
      if (_byStep(next, earliest) < 0) earliest = next;
    }
    earliest.parent = null;
  }
}

typedef _Failure = ({String nodeId, String stepId, num sequence});

void _addFailure(List<_Failure> failures, _Failure failure) {
  final index = failures.indexWhere(
    (entry) => entry.sequence > failure.sequence,
  );
  failures.insert(index == -1 ? failures.length : index, failure);
  if (failures.length > 3) failures.removeAt(0);
}

Json _summarize(List<_IndexedStep> items) {
  final counts = <String, int>{};
  var failed = 0, failedInside = 0, unknown = 0;
  for (final item in items) {
    if (!item.request) {
      final key = item.kind == 'platform' && item.id.startsWith('r:')
          ? 'platform_request'
          : item.kind;
      counts[key] = (counts[key] ?? 0) + 1;
    }
    if (item.state == 'failed') failed++;
    if (item.state == 'unknown') unknown++;
    failedInside += item.values['failed_inside'] as int;
  }
  return {
    'counts': {
      for (final kind in _countOrder)
        if (counts.containsKey(kind)) kind: counts[kind]!,
    },
    'failed': failed,
    'failed_inside': failedInside,
    'unknown': unknown,
  };
}

class _IndexedNode {
  _IndexedNode(this.steps, this.breaks, this.failures, bool running)
    : summary = _summarize(steps) {
    for (final item in steps) {
      if (item.state == 'waiting') waiting.add(item.id);
      final terminal = item.terminal;
      if (running &&
          terminal != null &&
          _terminal(item.state) &&
          item.kind != 'thinking' &&
          !item.request &&
          terminal > (latestTerminal?.terminal ?? -_infinity)) {
        latestTerminal = item;
      }
    }
  }

  final List<_IndexedStep> steps;
  final List<Json> breaks;
  final List<_Failure> failures;
  final Json summary;
  final waiting = <String>[];
  _IndexedStep? latestTerminal;
  int get failureCount =>
      (summary['failed'] as int) + (summary['failed_inside'] as int);
}

/// A turn projection. Read the root or a sub-agent with [executionNodeView].
class ExecutionIndex {
  ExecutionIndex._({
    required this.root,
    required this.partial,
    required Map<String, _IndexedNode> nodes,
    required Map<String, String> names,
    required List<String> active,
    required List<Json> subagents,
    required this.elapsed,
    required this.running,
    required this.runningBackground,
  }) : _nodes = nodes,
       _names = names,
       _active = active,
       _subagents = subagents;

  final String root;
  final bool partial, running;
  final num? elapsed;
  final num runningBackground;
  bool get backgroundWaiting => runningBackground > 0;
  final Map<String, _IndexedNode> _nodes;
  final Map<String, String> _names;
  final List<String> _active;
  final List<Json> _subagents;
}

List<Json> _textAndSteerRows(
  List<_IndexedStep> steps,
  Map<String, _Transcript> texts,
  List<Json> steers,
) {
  final rows = [...steers];
  for (final entry in texts.entries) {
    final barriers = entry.key == 'assistant'
        ? ([
            for (final step in steps)
              if (step.sequence case final sequence?) sequence,
            for (final steer in steers) steer['sequence'] as num,
          ]..sort())
        : <num>[];
    for (final (index, part) in entry.value.parts(barriers).indexed) {
      if (part.sequence == null) continue;
      rows.add({
        'type': 'text',
        'id': 'm:${entry.key}:$index',
        'sequence': part.sequence,
        'text': part.text,
      });
    }
  }
  return _stableSort(rows, _bySequence);
}

ExecutionIndex _project(Json input, Json turn, _ExecutionLog log) {
  final id = turn['id'] as String;
  final state = turn['state'] as String;
  final running = _activeStates.contains(state);
  final partial = input['has_more'] == true;
  final decisions = {
    for (final entry in (_record(turn['decisions']) ?? {}).entries)
      entry.key: _record(entry.value) ?? {'decision': entry.value},
  };
  final tools = {
    for (final entry in log.tools.entries)
      entry.key: _projectTool(entry.key, entry.value),
  };
  final requests = <_IndexedStep>[];
  final decisionsWithoutEvents = {...decisions};
  for (final entry in log.requests.entries) {
    final raw = entry.value;
    // A receipt does not become a timeline step on its own.
    if (raw.approval == null &&
        raw.result == null &&
        raw.call == null &&
        raw.expired == null) {
      continue;
    }
    requests.add(
      _projectRequest(entry.key, raw, decisions[entry.key], state, partial),
    );
    decisionsWithoutEvents.remove(entry.key);
  }
  for (final requestId in decisionsWithoutEvents.keys.toList()..sort()) {
    final saved = decisionsWithoutEvents[requestId]!;
    if (saved['decision'] != null || _nonblank(saved['resolved']) != null)
      continue;
    requests.add(_projectRequest(requestId, _Request(), saved, state, partial));
  }

  void ensureParent(String? parent, num sequence) {
    if (parent == null) return;
    final member = tools[parent];
    if (member != null) {
      if (member.values['placeholder'] == true &&
          sequence.isFinite &&
          sequence < (member.sequence ?? _infinity)) {
        member.values['sequence'] = sequence;
      }
      return;
    }
    final step =
        _blankStep(sequence.isFinite ? sequence : null, null, 'subagent', '')
          ..['placeholder'] = true
          ..['background'] = true
          ..['state'] = 'not_reported';
    tools[parent] = _IndexedStep(
      't:$parent',
      null,
      sequence.isFinite ? sequence : -_infinity,
      null,
      step,
    );
  }

  for (final item in [...tools.values, ...requests]) {
    ensureParent(item.parent, item.sequence ?? _infinity);
  }
  final ownLatest = <String?, num>{};
  final firstNonStep = <String, num>{};
  void observe(String? parent, num first, num last) {
    if (parent != null)
      firstNonStep[parent] = math.min(firstNonStep[parent] ?? _infinity, first);
    ownLatest[parent] = math.max(ownLatest[parent] ?? -_infinity, last);
  }

  for (final entry in log.texts.entries) {
    for (final text in entry.value.values) {
      observe(entry.key, text.earliest, text.latest);
    }
  }
  final steers = <String?, List<Json>>{};
  for (final steer in log.steers.values) {
    observe(steer.parent, steer.row['sequence'] as num, steer.last);
    steers.putIfAbsent(steer.parent, () => []).add(steer.row);
  }
  for (final entry in firstNonStep.entries) {
    if (tools[entry.key]?.sequence == null)
      ensureParent(entry.key, entry.value);
  }
  _breakCycles(tools);

  final children = <String?, List<_IndexedStep>>{};
  final chronological = _stableSort([...tools.values, ...requests], _byStep);
  for (final item in chronological) {
    children.putIfAbsent(item.parent, () => []).add(item);
  }
  final queue = <String?>[null];
  for (var i = 0; i < queue.length; i++) {
    for (final child in children[queue[i]] ?? const <_IndexedStep>[]) {
      if (!child.id.startsWith('t:')) continue;
      final owner = child.id.substring(2);
      if (child.kind == 'subagent' ||
          children.containsKey(owner) ||
          ownLatest.containsKey(owner)) {
        child.values['node_id'] = _nodeId(id, owner);
        queue.add(owner);
      }
    }
  }

  final nodes = <String, _IndexedNode>{};
  final subtreeLatest = <String, num>{};
  final subtreeBusy = <String, bool>{};
  for (final parent in queue.reversed) {
    final steps = children[parent] ?? [];
    final owner = _nodeId(id, parent);
    final failures = <_Failure>[];
    var latest = ownLatest[parent] ?? -_infinity;
    var busy = false;
    for (final item in steps) {
      final step = item.values;
      final nodeId = item.nodeId;
      final terminal = item.terminal;
      final nested = nodes[nodeId];
      final nestedLatest = subtreeLatest[nodeId] ?? -_infinity;
      final nestedBusy = subtreeBusy[nodeId] == true;
      if (nested != null) {
        step['children'] = nested.steps.length;
        for (final child in nested.steps.reversed) {
          if (child.state == 'running') {
            step['current'] = child.id;
            break;
          }
        }
        step['failed_inside'] = nested.failureCount;
        if (item.kind == 'subagent' &&
            terminal != null &&
            nestedLatest > terminal) {
          step['background'] = true;
        }
        if (!running) {
          for (final failure in nested.failures) {
            _addFailure(failures, failure);
          }
        }
      }
      final raw = item.id.startsWith('t:')
          ? log.tools[item.id.substring(2)]
          : null;
      final hasBackgroundStatus = raw?.backgroundStatus != null;
      if (step['background'] == true) {
        step['duration_ms'] = null;
        step['duration_source'] = null;
        if (!hasBackgroundStatus &&
            (item.state == 'finished' || step['placeholder'] == true)) {
          step['state'] = running && nestedBusy ? 'running' : 'not_reported';
        }
      }
      if (item.state == 'running' && !hasBackgroundStatus) {
        step['state'] = _pendingState(running, partial);
      }
      if (!running && item.state == 'failed') {
        _addFailure(failures, (
          nodeId: owner,
          stepId: item.id,
          sequence: terminal ?? item.sequence ?? -_infinity,
        ));
      }
      latest = math.max(latest, math.max(item.last, nestedLatest));
      busy =
          busy ||
          nestedBusy ||
          item.state == 'running' ||
          item.state == 'waiting';
    }
    subtreeLatest[owner] = latest;
    subtreeBusy[owner] = busy;
    final breaks = _textAndSteerRows(
      steps,
      log.texts[parent] ?? {},
      steers[parent] ?? [],
    );
    nodes[owner] = _IndexedNode(steps, breaks, failures, running);
  }
  final active = <String>[];
  final subagents = <Json>[];
  for (final item in chronological) {
    if (item.nodeId case final nodeId?) {
      subagents.add({
        'node_id': nodeId,
        'parent': _nodeId(id, item.parent),
        'step': item.id,
      });
    }
    if (running &&
        (item.kind == 'subagent' || item.kind == 'background_command') &&
        (item.state == 'running' || item.state == 'not_reported')) {
      active.add(item.id);
    }
  }
  final names = <String, String>{};
  for (final entry in (input['nodes'] as List? ?? []).map(asJson)) {
    if (_nonblank(entry['agent_name']) case final name?)
      names[entry['id'] as String] = name;
  }
  final start = log.first?.at;
  final finished = log.finished?.at;
  return ExecutionIndex._(
    root: _nodeId(id, null),
    partial: partial,
    nodes: nodes,
    names: names,
    active: active,
    subagents: subagents,
    elapsed: partial || start == null || finished == null
        ? null
        : finished - start,
    running: running,
    runningBackground: running ? log.waitingBackgroundCount : 0,
  );
}

/// Merge one turn from the same wire fields as the web execution view.
/// The first event wins when a sequence is received twice.
ExecutionIndex buildExecutionIndex(Json input) {
  final turn = asJson(input['turn']);
  final events = <num, Json>{};
  for (final item in (input['events'] as Iterable? ?? []).map(asJson)) {
    if (item['turn_id'] == turn['id']) {
      events.putIfAbsent(item['sequence'] as num, () => item);
    }
  }
  final log = _ExecutionLog();
  for (final sequence in events.keys.toList()..sort()) {
    log.add(events[sequence]!);
  }
  return _project(input, turn, log);
}

const _groups = ['background', 'subagents', 'activity'];
const _groupPriority = [
  'waiting',
  'running',
  'failed',
  'unknown',
  'not_reported',
  'loading',
];
String _groupOf(String kind) => switch (kind) {
  'subagent' => 'subagents',
  'background_command' => 'background',
  _ => 'activity',
};
Json _individual(_IndexedStep item) => {
  'type': 'step',
  'id': item.id,
  'sequence': item.sequence,
};

Json _groupedRow(
  String id,
  String group,
  List<_IndexedStep> items,
  _IndexedStep? latest,
) {
  final states = <String>{};
  final waiting = <_IndexedStep>[],
      running = <_IndexedStep>[],
      abnormal = <_IndexedStep>[];
  _IndexedStep? last;
  for (final item in items) {
    states.add(item.state);
    if (item.state == 'waiting') waiting.add(item);
    if (item.state == 'running') running.add(item);
    if (item == latest) {
      last = item;
    } else if (item.state == 'failed' || item.state == 'unknown') {
      abnormal.add(item);
    }
  }
  final moreRunning = math.max(0, running.length - 3);
  final moreFailed = math.max(0, abnormal.length - 3);
  final pinned = _stableSort({
    ...waiting,
    ...running.skip(moreRunning),
    ...abnormal.skip(moreFailed),
    if (last != null) last,
  }, _byStep);
  return {
    'type': 'group',
    'id': id,
    'group': group,
    'sequence': items.first.sequence,
    'state': _groupPriority.firstWhere(
      states.contains,
      orElse: () => 'finished',
    ),
    'steps': items.map((item) => item.id).toList(),
    'pinned': pinned.map((item) => item.id).toList(),
    'more_running': moreRunning,
    'more_failed': moreFailed,
    ..._summarize(items),
  };
}

List<Json> _rowsFor(String id, _IndexedNode data) {
  final rows = <Json>[];
  final segment = <_IndexedStep>[];
  void flush() {
    if (segment.isEmpty) return;
    final byGroup = <String, List<_IndexedStep>>{};
    for (final item in segment) {
      byGroup.putIfAbsent(_groupOf(item.kind), () => []).add(item);
    }
    final lines = <Json>[];
    for (final group in _groups) {
      final items = byGroup[group];
      if (items == null) continue;
      if (items.where((item) => !item.request).length < 2) {
        lines.addAll(items.map(_individual));
      } else {
        lines.add(
          _groupedRow(
            'g:$id|${segment.first.id}|$group',
            group,
            items,
            data.latestTerminal,
          ),
        );
      }
    }
    rows.addAll(_stableSort(lines, _bySequence));
    segment.clear();
  }

  var next = 0;
  for (final separator in data.breaks) {
    while (next < data.steps.length &&
        (data.steps[next].sequence ?? _infinity) <=
            (separator['sequence'] as num)) {
      segment.add(data.steps[next++]);
    }
    flush();
    rows.add(separator);
  }
  while (next < data.steps.length && data.steps[next].sequence != null) {
    segment.add(data.steps[next++]);
  }
  flush();
  while (next < data.steps.length) {
    rows.add(_individual(data.steps[next++]));
  }
  return rows;
}

/// A V1 view in the repository's shared JSON contract.
Json executionNodeView(ExecutionIndex index, String nodeId) {
  final data = index._nodes[nodeId];
  final root = nodeId == index.root;
  final steps = <String, Json>{};
  for (final item in data?.steps ?? const <_IndexedStep>[]) {
    final name = index._names[item.nodeId];
    steps[item.id] = {...item.values, if (name != null) 'agent_name': name};
  }
  return {
    'version': 1,
    'node_id': nodeId,
    'found': data != null,
    'partial': data != null && index.partial,
    'rows': data == null ? <Json>[] : _rowsFor(nodeId, data),
    'steps': steps,
    'waiting': data?.waiting ?? <String>[],
    ...(data?.summary ?? _summarize([])),
    'failed_rows': [
      for (final failure in data?.failures ?? const <_Failure>[])
        {'node_id': failure.nodeId, 'step_id': failure.stepId},
    ],
    'failed_more': !index.running && data != null
        ? math.max(0, data.failureCount - 3)
        : 0,
    'elapsed_ms': root ? index.elapsed : null,
    'active': root ? index._active : <String>[],
    'subagents': root ? index._subagents : <Json>[],
  };
}
