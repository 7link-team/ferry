import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/features/conversations/data/execution_view.dart';

Directory _fixtures() {
  var current = Directory.current;
  while (true) {
    final fixtures = Directory(
      '${current.path}/src/features/conversations/fixtures/execution-view',
    );
    if (fixtures.existsSync()) return fixtures;
    final parent = current.parent;
    if (parent.path == current.path) {
      throw StateError('Cannot find the repository execution-view fixtures');
    }
    current = parent;
  }
}

List<File> _fixtureFiles() =>
    _fixtures()
        .listSync()
        .whereType<File>()
        .where((file) => file.path.endsWith('.json'))
        .toList()
      ..sort((a, b) => a.path.compareTo(b.path));

Json _read(File file) => asJson(jsonDecode(file.readAsStringSync()));

Object? _normalized(Object? input) {
  if (input is List) return input.map(_normalized).toList();
  if (input is! Map) return input;
  final map = <String, Object?>{};
  for (final entry in input.entries) {
    final key = entry.key as String;
    final value = _normalized(entry.value);
    // The expected V1 JSON omits only these named defaults, empty collections,
    // and nulls. A false decision, zero exit code, or zero timestamp is data.
    if (value == null ||
        (value == '' && const {'name', 'title', 'text'}.contains(key)) ||
        (value == false &&
            const {
              'partial',
              'placeholder',
              'background',
              'output_truncated',
            }.contains(key)) ||
        (value == 0 &&
            const {
              'children',
              'failed',
              'failed_inside',
              'failed_more',
              'more_running',
              'more_failed',
              'unknown',
            }.contains(key)) ||
        (value == true && key == 'found') ||
        (value is List && value.isEmpty) ||
        (value is Map && value.isEmpty)) {
      continue;
    }
    map[key] = value;
  }
  return map;
}

List<Json> _events(Json input) {
  final generate = input['generate'];
  if (generate == null) return asJsonList(input['events']);
  final spec = asJson(generate);
  final template = jsonEncode(spec['template']);
  return [
    for (var n = 1; n <= (spec['count'] as int); n++)
      asJson(
        jsonDecode(template.replaceAll('"{n}"', '$n').replaceAll('{n}', '$n')),
      ),
  ];
}

Json _tool(int n, String name, {String? kind}) => {
  'sequence': n,
  'turn_id': '1',
  'created_at': n * 1000,
  'event': {
    'type': 'tool',
    'item_id': '$n',
    'name': name,
    'state': 'finished',
    if (kind != null) 'tool_kind': kind,
  },
};

void _checkKinds(Json fixture) {
  final cases = <({String name, String? wire, String kind})>[
    for (final entry in asJson(fixture['names']).entries)
      for (final name in (entry.value as List).cast<String>())
        (name: name, wire: null, kind: entry.key),
    for (final entry in asJson(fixture['tool_kind']).entries)
      (name: 'Agent', wire: entry.key, kind: entry.value as String),
    for (final entry in asJson(fixture['prefixes']).entries)
      for (final prefix in (entry.value as List).cast<String>())
        (name: '${prefix}example', wire: null, kind: entry.key),
  ];
  final order = (fixture['count_order'] as List).cast<String>();
  for (final kind in order.reversed) {
    if (kind != 'platform_request')
      cases.add((name: 'unknown', wire: kind, kind: kind));
  }
  final events = [
    for (final (i, item) in cases.indexed)
      _tool(i + 1, item.name, kind: item.wire),
    {
      'sequence': cases.length + 1,
      'turn_id': '1',
      'event': {
        'type': 'platform_result',
        'request_id': 'p',
        'result': {'ok': true},
      },
    },
  ];
  final view = executionNodeView(
    buildExecutionIndex({
      'turn': {'id': '1', 'state': 'completed'},
      'events': events,
    }),
    'turn:1',
  );
  final steps = asJson(view['steps']);
  for (final (i, item) in cases.indexed) {
    expect(
      asJson(steps['t:${i + 1}'])['kind'],
      item.kind,
      reason: '${item.name} / ${item.wire}',
    );
  }
  final counts = asJson(view['counts']);
  expect(counts.keys, orderedEquals(order));
  expect(counts, {
    for (final kind in order)
      kind: kind == 'platform_request'
          ? 1
          : cases.where((item) => item.kind == kind).length,
  });
}

void main() {
  final files = _fixtureFiles();
  final covered = <String>{};
  group('shared execution view V1', () {
    for (final file in files) {
      final name = file.uri.pathSegments.last;
      covered.add(name);
      test(name, () {
        final sample = _read(file);
        if (name == 'kinds.json') {
          _checkKinds(sample);
          return;
        }
        final input = asJson(sample['input']);
        final nodeId = input['node_id'] as String;
        final events = _events(input);
        final expected = asJson(sample['expected']);
        Json project(List<Json> events) => executionNodeView(
          buildExecutionIndex({...input, 'events': events}),
          nodeId,
        );
        final view = project(events);
        expect(view['version'], 1);
        expect(view['node_id'], nodeId);
        if (expected.containsKey('row_count')) {
          // The generated stress fixture specifies counts and row count only.
          final summary = {...view, 'row_count': (view['rows'] as List).length}
            ..remove('rows')
            ..remove('steps');
          expect(
            _normalized(summary),
            _normalized({'version': 1, 'node_id': nodeId, ...expected}),
          );
        } else {
          expect(
            _normalized(view),
            _normalized({'version': 1, 'node_id': nodeId, ...expected}),
          );
        }
        // Move sequences out of order and replay duplicates. Preserve the
        // winning event of a sequence already duplicated in the fixture.
        final firstBySequence = <Object?, Json>{};
        for (final event in events) {
          firstBySequence.putIfAbsent(event['sequence'], () => event);
        }
        final random = Random(17);
        final shuffled = [
          for (final event in firstBySequence.values) ...[
            event,
            if (random.nextBool()) event,
          ],
        ]..shuffle(random);
        expect(project(shuffled), view);
      });
    }

    test('registers every JSON sample in the repository', () {
      expect(covered, isNotEmpty);
      expect(
        covered,
        unorderedEquals(
          _fixtureFiles().map((file) => file.uri.pathSegments.last),
        ),
      );
    });
  });
}
