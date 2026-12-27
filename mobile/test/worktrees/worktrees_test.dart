import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/features/conversations/worktrees/worktrees.dart';

class FakeApi implements ApiClient {
  final writes = <(String, String, Object?)>[];
  final reads = <Map<String, String>>[];
  bool lost = true;
  @override
  Future<Json> send(
    String method,
    String path, {
    Object? body,
    Map<String, String>? query,
  }) async {
    writes.add((method, path, body));
    if (lost) {
      throw const ApiException(ApiErrorKind.network, maybeDelivered: true);
    }
    return {'operation_id': '8'};
  }

  @override
  Future<Json> get(
    String path, {
    Map<String, String>? query,
    bool userInitiated = false,
  }) async {
    reads.add(query!);
    final page = int.parse(query['page']!);
    return {
      'page_size': 100,
      'total': 201,
      'page': page,
      'items': List.generate(
        page == 3 ? 1 : 100,
        (i) => {'id': '${(page - 1) * 100 + i}'},
      ),
    };
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  test('only explicit worktree capability enables a host', () {
    for (final v in [null, false, 1, 'true']) {
      expect(
        supportsTrees({
          'supports_agent_tree': true,
          'supports_agent_worktree': v,
        }),
        isFalse,
      );
    }
    expect(supportsTrees({'supports_agent_worktree': true}), isTrue);
  });
  test(
    'lost response waits for explicit retry with original version and id',
    () async {
      final api = FakeApi();
      final request = TreeWrite.action('/trees/1', 'recheck', {'version': 7});
      await expectLater(request.send(api), throwsA(isA<ApiException>()));
      await Future<void>.delayed(Duration.zero);
      expect(api.writes, hasLength(1));
      api.lost = false;
      await request.send(api);
      expect(api.writes.last, api.writes.first);
      expect(api.writes.first.$1, 'DELETE');
      expect(api.writes.first.$3, {
        'version': 7,
        'confirm': true,
        'recheck_only': true,
        'request_id': matches(r'^[a-f0-9-]{36}$'),
      });
    },
  );
  test('head is refreshed on its own page only', () async {
    final api = FakeApi();
    final rows = await readTrees(api, '/trees', head: '200', targetPage: 3);
    expect(rows, hasLength(201));
    expect(api.reads.map((q) => q['refresh_head']), [null, null, '200']);
    await expectLater(
      readTrees(api, '/trees', head: '200', targetPage: 1),
      throwsFormatException,
    );
  });
  test('unknown states and operation codes fail closed', () {
    for (final change in <Json>[
      {'state': 'purging'},
      {'error_code': 'new'},
      {
        'operation': {'state': 'pending', 'action': 'purge'},
      },
    ]) {
      expect(
        Tree({'state': 'ready', 'version': 2, ...change}).mutable,
        isFalse,
      );
    }
    expect(
      Tree({
        'state': 'ready',
        'operation': {'action': 'remove', 'state': 'issued'},
      }).status,
      'recovering',
    );
  });
  test(
    'commit needs complete staged preview, matching head and valid message',
    () {
      final oid = 'a' * 40;
      final tree = Tree({
        'state': 'ready',
        'current': true,
        'version': 4,
        'head_oid': oid,
      });
      final diff = <String, dynamic>{
        'head_oid': oid,
        'index_token': 't',
        'truncated': false,
        'files': [
          {'kind': 'staged', 'path': 'a'},
        ],
      };
      expect(tree.canCommit(diff, '😀' * 500), isTrue);
      for (final message in [' ', 'a' * 501, 'x\x00', '\ud800']) {
        expect(tree.canCommit(diff, message), isFalse);
      }
      for (final change in <Json>[
        {'truncated': true},
        {'head_oid': 'b' * 40},
        {'files': []},
        {
          'files': List.filled(201, {'kind': 'staged'}),
        },
      ]) {
        expect(tree.canCommit({...diff, ...change}, 'ok'), isFalse);
      }
    },
  );
  test('validates absolute paths and full refs in bytes', () {
    expect(validProbe(r'C:\repo', 'refs/heads/feature/x'), isTrue);
    expect(validProbe('/repo', 'HEAD'), isTrue);
    expect(validProbe('/${'中' * 1366}', 'HEAD'), isFalse);
    for (final ref in [
      'main',
      'refs/heads/.private',
      'refs/heads/a..b',
      'refs/remotes/x.lock',
    ]) {
      expect(validProbe('/repo', ref), isFalse);
    }
  });
}
