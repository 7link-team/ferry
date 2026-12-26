import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/contracts/storage.dart';
import 'package:mobile_client/features/workflow/ops.dart';
import 'package:mobile_client/features/hosts/session.dart';

class FakeSocket implements ByteSocket {
  final stream = StreamController<Object>();
  final output = <Object>[];
  @override
  Stream<Object> get frames => stream.stream;
  @override
  void sendBytes(Uint8List bytes) => output.add(bytes);
  @override
  void sendText(String text) => output.add(jsonDecode(text));
  @override
  Future<void> close() async {
    unawaited(stream.close());
  }
}

class FakeApi implements ApiClient {
  final sockets = <FakeSocket>[];
  final requests = <String>[];
  Json response = {
    'items': [
      {'id': '10', 'name': 'node'},
    ],
    'total': 1,
    'page': 1,
  };
  ApiException? failure;
  @override
  Future<ByteSocket> socket(String path, {Map<String, String>? query}) async {
    requests.add(path);
    final socket = FakeSocket();
    sockets.add(socket);
    return socket;
  }

  @override
  Future<Json> get(
    String path, {
    Map<String, String>? query,
    bool userInitiated = false,
  }) async {
    requests.add(path);
    if (failure != null) throw failure!;
    return response;
  }

  @override
  Future<Json> send(
    String method,
    String path, {
    Object? body,
    Map<String, String>? query,
  }) async {
    requests.add('$method $path ${jsonEncode(body)}');
    throw const ApiException(ApiErrorKind.timeout, maybeDelivered: true);
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class FakeStore implements LocalStore {
  final docs = <String, Json>{};
  @override
  Future<Json?> readDocument(
    String scope,
    String collection,
    String id,
  ) async => docs['$scope/$collection/$id'];
  @override
  Future<void> writeDocument(
    String scope,
    String collection,
    String id,
    Json value,
  ) async {
    docs['$scope/$collection/$id'] = value;
  }

  @override
  Future<void> deleteDocument(
    String scope,
    String collection,
    String id,
  ) async {
    docs.remove('$scope/$collection/$id');
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

const scope = ServerScope(serverId: 's', userId: 'u', workspaceId: '1');
void main() {
  late FakeApi api;
  late FakeStore store;
  late OpsRepository repo;
  setUp(() {
    api = FakeApi();
    store = FakeStore();
    repo = OpsRepository(api, store, scope);
  });
  test(
    'list cache has an age, is scoped, and cannot mask permission errors',
    () async {
      expect((await repo.page('nodes', 1, online: true)).items.single.id, '10');
      expect(api.requests.single, '/workspaces/1/nodes');
      expect((await repo.page('nodes', 1, online: false)).cachedAt, isNotNull);
      final other = OpsRepository(
        api,
        store,
        const ServerScope(serverId: 'b', userId: 'u', workspaceId: '1'),
      );
      await expectLater(
        other.page('nodes', 1, online: false),
        throwsA(isA<ApiException>()),
      );
      api.failure = const ApiException(ApiErrorKind.forbidden);
      await expectLater(
        repo.page('nodes', 1, online: true),
        throwsA(isA<ApiException>()),
      );
      await expectLater(
        repo.page('nodes', 1, online: false),
        throwsA(isA<ApiException>()),
      );
    },
  );
  test(
    'an approval waits for the device check, a rejection does not',
    () async {
      var asked = 0;
      final guarded = OpsRepository(
        api,
        store,
        scope,
        beforeAllow: () async {
          asked++;
          return false;
        },
      );
      final before = api.requests.length;
      expect(await guarded.submit(OpsAction.approve('2', 'job')), null);
      expect((asked, api.requests.length), (1, before));
      // The fake loses every reply; the request itself must have been sent.
      await expectLater(
        guarded.submit(OpsAction.review('42', false)),
        throwsA(isA<ApiException>()),
      );
      expect((asked, api.requests.length), (1, before + 1));
    },
  );
  test('lost gate reply blocks duplicate writes until a fresh read', () async {
    final action = OpsAction.approve('2', 'job/a');
    final pending = expectLater(
      repo.submit(action),
      throwsA(isA<ApiException>()),
    );
    expect(await repo.submit(action), isNull);
    await pending;
    expect(await repo.submit(action), isNull);
    expect(api.requests, [
      'POST /workspaces/1/pipeline-runs/2/jobs/job%2Fa/approvals {}',
    ]);
    await repo.detail('pipeline-runs/2');
    expect(repo.locked, isFalse);
    expect(api.requests.length, 2);
  });
  test('review rejects previews via reviews, never job approvals', () {
    final action = OpsAction.review('42', false);
    expect(action.path, 'holes/42/reviews');
    expect(action.body, {'decision': 'rejected'});
  });
  test(
    'terminal delivers binary output and resizes, never replays input',
    () async {
      final terminal = TerminalSession(api, scope, '4');
      addTearDown(terminal.dispose);
      final bytes = <int>[];
      terminal.onBytes = bytes.addAll;
      await terminal.connect();
      expect(api.requests.single, '/workspaces/1/nodes/4/terminal-sessions');
      final first = api.sockets.single;
      first.stream.add(Uint8List.fromList([0, 255]));
      await Future<void>.delayed(Duration.zero);
      expect(bytes, [0, 255]);
      terminal.resize(90, 30);
      expect(first.output.last, {'type': 'resize', 'cols': 90, 'rows': 30});
      terminal.control();
      terminal.input('c');
      expect(first.output.last, [3]);
      await first.stream.close();
      terminal.input('discard');
      await terminal.connect();
      expect(api.sockets.last.output, isEmpty);
      terminal.input('↑');
      expect(api.sockets.last.output.single, utf8.encode('↑'));
    },
  );
}
