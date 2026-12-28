import 'dart:async';
import 'dart:io';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/conversations.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/contracts/storage.dart';
import 'package:mobile_client/core/storage/local_store.dart';
import 'package:mobile_client/core/storage/attachments.dart';
import 'package:mobile_client/features/conversations/data/conversation_repository.dart';
import 'package:mobile_client/features/conversations/data/draft_store.dart';
import 'package:mobile_client/features/conversations/data/timeline.dart';
import 'package:mobile_client/features/pending/data/inbox_repository.dart';

const scope = ServerScope(serverId: 'a', userId: '2', workspaceId: '3');
const room = '/workspaces/3/conversations/4';
Json event(int n, [Json? payload]) => {
  'sequence': n,
  'turn_id': '7',
  'event': payload ?? {'type': 'text', 'item_id': 'a', 'text': '$n'},
};
const lost = ApiException(ApiErrorKind.network, maybeDelivered: true);

class FakeApi implements ApiClient {
  final signals = StreamController<ServerSentEvent>.broadcast();
  final reads = <String>[];
  final writes = <String>[];
  final bodies = <Json>[];
  bool lose = false;
  int revision = 1;
  Json? Function(String, Map<String, String>)? respond;
  ApiException? Function(String)? failWrite;
  @override
  ServerProfile get server =>
      ServerProfile(id: 'a', baseUrl: Uri.https('example.org'), name: 'test');
  @override
  Future<Json> get(
    String path, {
    Map<String, String>? query,
    bool userInitiated = false,
  }) async {
    reads.add(path);
    final result = respond?.call(path, query ?? {});
    if (result != null) return result;
    if (path == '$room/live') {
      return {
        'revision': '$revision',
        'items': [],
        'next': int.parse(query!['after']!),
        'has_more': false,
        'nodes': [],
      };
    }
    if (path == room) {
      return {
        'id': '4',
        'kind': 'private',
        'messages': [
          {'id': '9', 'prompt': 'v$revision'},
        ],
        'turns': [],
        'has_earlier': true,
      };
    }
    if (path == '$room/runs') return {'items': [], 'has_more': false};
    if (path == '/workspaces/3/inbox') return {'items': []};
    throw StateError(path);
  }

  @override
  Stream<ServerSentEvent> events(String path) {
    expect(path, '$room/changes');
    return signals.stream;
  }

  @override
  Future<Json> send(
    String method,
    String path, {
    Object? body,
    Map<String, String>? query,
  }) async {
    writes.add('$method $path');
    bodies.add(asJson(body));
    if (lose) throw lost;
    final failure = failWrite?.call(path);
    if (failure != null) throw failure;
    return {'id': '10'};
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class Secrets implements SecretStore {
  final values = <String, String>{};
  @override
  Future<String?> read(String key) async => values[key];
  @override
  Future<void> write(String key, String value) async {
    values[key] = value;
  }

  @override
  Future<void> delete(String key) async {
    values.remove(key);
  }
}

void main() {
  late DriftLocalStore store;
  late FakeApi api;
  late LiveConversationRepository repo;
  late LocalDraftStore drafts;
  setUp(() {
    store = DriftLocalStore.memory();
    api = FakeApi();
    repo = LiveConversationRepository(api, store, scope);
    drafts = LocalDraftStore(store, scope);
  });
  tearDown(() async {
    await api.signals.close();
    await store.close();
  });
  test(
    'restarted outbox uses the persisted upload receipt before sending',
    () async {
      const upload = '00000000-0000-4000-8000-000000000001';
      const receipt = '$room/file-uploads/$upload';
      const attachment = {'file_id': '12', 'name': 'file.txt'};
      await store.writeDocument(scope.key, 'outbox', 'message', {
        ...encodeDraft(
          const Draft(
            text: 'already uploaded',
            attachments: [
              DraftAttachment(
                localPath: '$upload.stage',
                name: 'file.txt',
                size: 12,
              ),
            ],
          ),
        ),
        'room': '4',
        'client_id': 'message',
        'state': 'failed',
      });
      api.respond = (path, _) => path == receipt
          ? {'state': 'uploaded', 'attachment': attachment}
          : null;
      final restarted = LiveConversationRepository(api, store, scope);
      await restarted.retry('4', 'message');
      expect(api.reads.where((path) => path == receipt), [receipt]);
      expect(api.writes, ['POST $room/turns']);
      expect(api.bodies.single['attachments'], [attachment]);
      expect(await store.readDocument(scope.key, 'outbox', 'message'), isNull);
      restarted.dispose();
    },
  );

  test(
    'missing session continuation retries the same operation without changing the draft',
    () async {
      await drafts.write('4', const Draft(text: 'unsent draft'));
      api.lose = true;
      await expectLater(
        repo.continueMissingSession('4', '7'),
        throwsA(isA<ApiException>()),
      );
      api.lose = false;
      final restarted = LiveConversationRepository(api, store, scope);
      await restarted.continueMissingSession('4', '7');
      expect(api.writes, List.filled(2, 'POST $room/turns/7/continuations'));
      expect(
        api.bodies,
        List.filled(2, {'client_id': 'native-continuation-7'}),
      );
      expect((await drafts.read('4')).text, 'unsent draft');
      restarted.dispose();
    },
  );

  test(
    'events and cursor survive duplicate pages, gap refetched before advancing',
    () async {
      api.respond = (p, q) {
        if (p.endsWith('/live')) {
          return {
            'revision': 'a',
            'items': [event(1), event(1), event(3)],
            'next': 3,
            'has_more': false,
          };
        }
        if (p.endsWith('/events')) {
          final n = int.parse(q['after']!);
          expect(n, anyOf(1, 2));
          return {
            'items': [event(n), event(n + 1)],
            'next': n + 1,
            'has_more': n == 1,
          };
        }
        return null;
      };
      await repo.refresh('4');
      expect((await store.events(scope.key, '4')).map((e) => e['sequence']), [
        1,
        2,
        3,
      ]);
      expect(await store.cursor(scope.key, '4'), 3);
      expect(api.reads.where((p) => p.endsWith('/events')), hasLength(2));
    },
  );
  test('unfillable gap never skips missing events', () async {
    api.respond = (p, q) => p.endsWith('/live') || p.endsWith('/events')
        ? {
            'items': [event(2)],
            'next': 2,
            'has_more': false,
          }
        : null;
    await expectLater(repo.refresh('4'), throwsA(isA<FormatException>()));
    expect(await store.cursor(scope.key, '4'), 0);
  });
  test(
    'ready and changed trigger catchup, edits and older retractions replace text',
    () async {
      api.respond = (p, q) {
        if (!p.endsWith('/earlier')) return null;
        expect(q['before'], '9');
        return {
          'messages': [
            {
              'id': '1',
              'prompt': api.revision == 1 ? 'secret' : '',
              if (api.revision > 1) 'retracted_at': 55,
            },
          ],
          'has_earlier': false,
        };
      };
      final views = StreamIterator(repo.watch('4'));
      addTearDown(views.cancel);
      expect(await views.moveNext(), true);
      await repo.loadEarlier('4');
      expect(await views.moveNext(), true);
      expect(views.current.detail.messages.first.text, 'secret');
      api.revision++;
      api.signals.add(const ServerSentEvent('ready', '2'));
      expect(await views.moveNext(), true);
      expect(views.current.detail.messages.first.retracted, true);
      expect(views.current.detail.messages.last.text, 'v2');
      api.revision++;
      api.signals.add(const ServerSentEvent('changed', '3'));
      expect(await views.moveNext(), true);
      expect(views.current.detail.messages.last.text, 'v3');
      await views.cancel();
      expect(api.signals.hasListener, false);
    },
  );
  test(
    'lost reply remains manual across restart, retry keeps original payload',
    () async {
      api.lose = true;
      await expectLater(
        repo.send('4', const Draft(text: 'hello')),
        throwsA(lost),
      );
      final restarted = LiveConversationRepository(api, store, scope);
      await restarted.refresh('4');
      final pending = (await restarted.watch('4').first).outbox.single;
      expect(pending.state, OutboxState.maybeDelivered);
      expect(api.writes, ['POST $room/turns']);
      api.lose = false;
      await restarted.retry('4', pending.clientId);
      expect(api.bodies.last, api.bodies.first);
      expect(await drafts.unsentCount(), 0);
    },
  );
  test(
    'a refused device check sends no approval; a denial needs none',
    () async {
      var asked = 0;
      final guarded = LiveConversationRepository(
        api,
        store,
        scope,
        beforeAllow: () async {
          asked++;
          return false;
        },
      );
      await expectLater(
        guarded.decide('4', '7', 'q', allow: true, instruction: 'Use staging'),
        throwsA(isA<ApiException>()),
      );
      expect((asked, api.writes.length), (1, 0));
      await guarded.decide('4', '7', 'q', allow: false);
      expect((asked, api.writes.length), (1, 1));
      guarded.dispose();
    },
  );
  test(
    'approval instructions use the web receipt and are not sent twice',
    () async {
      const text = 'Use staging ✓';
      const key = 'approval-7bb5b9bcd80c324a645c31b98f4e1db6';
      const steers = '$room/turns/7/steers';
      const receipt = '$room/send-receipts/$key';
      api.respond = (path, query) => switch (path) {
        receipt => {
          'client_id': key,
          'id': api.writes.contains('POST $steers') ? '10' : null,
        },
        room => {
          'id': '4',
          'kind': 'group',
          'turns': [
            {
              'id': '7',
              'state': 'running',
              'owner_id': '2',
              'agent_id': '17',
              'decisions': {
                'q': {'tool': 'shell'},
              },
            },
          ],
        },
        '$room/live' => {
          'revision': '1',
          'items': [],
          'next': int.parse(query['after']!),
          'nodes': [
            {'turn_id': '7', 'steer': true},
          ],
        },
        _ => null,
      };
      api.lose = true;
      await expectLater(
        repo.decide('4', '7', 'q', allow: false, instruction: ' $text '),
        throwsA(
          isA<ApiException>().having(
            (e) => e.maybeDelivered,
            'decision sent',
            false,
          ),
        ),
      );
      expect(api.writes, ['POST $steers']);
      api.lose = false;
      final restarted = LiveConversationRepository(api, store, scope);
      await restarted.decide('4', '7', 'q', allow: false, instruction: text);
      expect(api.writes, ['POST $steers', 'POST $room/turns/7/decisions']);
      expect(api.bodies, [
        {'text': text, 'client_id': key},
        {'request_id': 'q', 'allow': false},
      ]);
      expect(api.reads.where((path) => path == receipt), [receipt, receipt]);
      restarted.dispose();
    },
  );

  test(
    'a refused steer falls back to the requested agent before approval',
    () async {
      api.respond = (path, query) {
        if (path.startsWith('$room/send-receipts/')) {
          return {'client_id': path.split('/').last, 'id': null};
        }
        if (path == room) {
          return {
            'id': '4',
            'kind': 'group',
            'turns': [
              {
                'id': '7',
                'state': 'running',
                'owner_id': '2',
                'agent_id': '17',
                'decisions': {
                  'q': {'tool': 'shell'},
                },
              },
            ],
          };
        }
        if (path == '$room/live') {
          return {
            'revision': '1',
            'items': [],
            'next': int.parse(query['after']!),
            'nodes': [
              {'turn_id': '7', 'steer': true},
            ],
          };
        }
        return null;
      };
      api.failWrite = (path) => path.endsWith('/steers')
          ? const ApiException(ApiErrorKind.conflict, status: 409)
          : null;
      await repo.decide('4', '7', 'q', allow: true, instruction: 'Use staging');
      expect(api.writes, [
        'POST $room/turns/7/steers',
        'POST $room/messages',
        'POST $room/turns/7/decisions',
      ]);
      expect(api.bodies[1], {
        'client_id': api.bodies.first['client_id'],
        'prompt': 'Use staging',
        'attachments': [],
        'agents': ['17'],
        'mentions': [],
      });
    },
  );

  test(
    'a legacy server without receipts leaves the typed decision open',
    () async {
      api.respond = (path, _) {
        if (path.startsWith('$room/send-receipts/')) {
          throw const ApiException(ApiErrorKind.notFound, status: 404);
        }
        return null;
      };
      await expectLater(
        repo.decide('4', '7', 'q', allow: false, instruction: 'Use staging'),
        throwsA(isA<ApiException>()),
      );
      expect(api.writes, isEmpty);
      await repo.decide('4', '7', 'q', allow: false);
      expect(api.writes, ['POST $room/turns/7/decisions']);
    },
  );

  test('steers, approvals and answers never replay', () async {
    api.lose = true;
    for (final action in [
      () => repo.steer('4', '7', 'now'),
      () => repo.decide('4', '7', 'q', allow: true),
      () => repo.answer('4', '7', 'q', action: 'continue', answer: 'yes'),
    ]) {
      await expectLater(action(), throwsA(lost));
    }
    await repo.refresh('4');
    expect(api.writes, [
      'POST $room/turns/7/steers',
      'POST $room/turns/7/decisions',
      'POST $room/turns/7/question-answers',
    ]);
    expect(await drafts.unsentCount(), 0);
  });
  test(
    'native question uses indexed answers in the existing endpoint body',
    () async {
      final replies = <Json>[
        {
          'options': [1, 0],
          'text': '  Combined  ',
        },
        {'options': [], 'text': ''},
      ];
      await repo.answer(
        '4',
        '7',
        'q',
        action: 'continue',
        nativeAnswers: replies,
      );
      await repo.answer('4', '7', 'q', action: 'pause');
      expect(api.writes, List.filled(2, 'POST $room/turns/7/question-answers'));
      expect(api.bodies, [
        {'request_id': 'q', 'action': 'continue', 'answers': replies},
        {'request_id': 'q', 'action': 'pause'},
      ]);
    },
  );
  test(
    'revoked room purges only its cache and drafts, expiry keeps drafts',
    () async {
      await drafts.write('4', const Draft(text: 'x'));
      await drafts.write('5', const Draft(text: 'y'));
      await repo.refresh('4');
      api.respond = (p, q) =>
          throw const ApiException(ApiErrorKind.unauthorized, status: 401);
      await expectLater(repo.refresh('4'), throwsA(isA<ApiException>()));
      expect((await drafts.read('4')).text, 'x');
      api.respond = (p, q) =>
          throw const ApiException(ApiErrorKind.forbidden, status: 403);
      await expectLater(repo.refresh('4'), throwsA(isA<ApiException>()));
      expect((await drafts.read('4')).isEmpty, true);
      expect((await drafts.read('5')).text, 'y');
      expect(await store.readDocument(scope.key, 'rooms', '4'), isNull);
    },
  );
  test(
    'trim evicts whole rooms only, server prefix respects boundaries',
    () async {
      await drafts.write('4', const Draft(text: 'keep', mentionIds: ['2']));
      await store.writeDocument('aa/2/3', 'drafts', '4', {'text': 'other'});
      await store.appendEvents(scope.key, '4', [event(1)], 1);
      await store.appendEvents(scope.key, '4', [event(1)], 0);
      expect(await store.cursor(scope.key, '4'), 1);
      await store.trim(maxBytesPerServer: 0);
      expect(await store.events(scope.key, '4'), isEmpty);
      expect(await store.cursor(scope.key, '4'), 0);
      expect((await drafts.read('4')).mentionIds, ['2']);
      await store.clearScope('a');
      expect(await drafts.unsentCount(), 0);
      expect(await store.readDocument('aa/2/3', 'drafts', '4'), isNotNull);
    },
  );
  test(
    'inbox fallback pages only conversations with room pending counts',
    () async {
      api.respond = (p, q) {
        if (p.endsWith('/inbox')) {
          throw const ApiException(ApiErrorKind.notFound, status: 404);
        }
        expect(p, '/workspaces/3/conversations');
        return {
          'items': [
            {'id': q['page'], 'pending': int.parse(q['page']!) - 1},
          ],
          'total': 2,
        };
      };
      final inbox = await LiveInboxRepository(api, store, scope).watch().first;
      expect(inbox.items, isEmpty);
      expect(inbox.flag('legacy'), true);
      expect(inbox.list('conversations').single['id'], '2');
    },
  );
  test(
    'reminder uses the current version and card decisions use boolean submit',
    () async {
      final inbox = LiveInboxRepository(api, store, scope);
      await inbox.changeReminder(
        const InboxItem({
          'kind': 'reminder',
          'conversation_id': '4',
          'reminder_id': '42',
          'version': 2,
          'actions': ['complete'],
        }),
        'complete',
      );
      expect(api.writes.single, 'PATCH $room/reminders/42');
      expect(api.bodies.single, {'operation': 'complete', 'version': 2});
      await inbox.decideCard(
        const InboxItem({
          'kind': 'action_card',
          'conversation_id': '4',
          'card_id': '41',
          'actions': ['reject'],
        }),
        submit: false,
      );
      expect(api.writes.last, 'POST $room/action-cards/41/decisions');
      expect(api.bodies.last, {'submit': false});
    },
  );
  test(
    'group continuation precedes receipt and failed continuation is not resolved',
    () async {
      api.respond = (path, q) =>
          path == room ? {'id': '4', 'kind': 'group', 'messages': []} : null;
      const draft = Draft(text: 'continue', agentIds: ['13']);
      await repo.continueDecision('4', '7', 'r', draft);
      expect(api.writes, [
        'POST $room/messages',
        'POST $room/turns/7/decision-resolutions',
      ]);
      expect(api.bodies.first['agents'], ['13']);
      expect(api.bodies.last, {'request_id': 'r', 'action': 'resumed'});
      api.lose = true;
      await expectLater(
        repo.continueDecision('4', '7', 's', draft),
        throwsA(lost),
      );
      expect(api.writes.last, 'POST $room/messages');
    },
  );
  test(
    'sending moves the matching draft and leaves newer text intact',
    () async {
      const draft = Draft(text: 'queued');
      await drafts.write('4', draft);
      api.lose = true;
      await expectLater(repo.send('4', draft), throwsA(lost));
      expect((await drafts.read('4')).isEmpty, true);
      expect(await drafts.unsentCount(), 1);
      await drafts.write('4', const Draft(text: 'new'));
      api.lose = false;
      await repo.retry('4', api.bodies.first['client_id'] as String);
      expect((await drafts.read('4')).text, 'new');
    },
  );
  test('orphaned sending rows require a tap after restart', () async {
    await store.writeDocument(scope.key, 'outbox', 'x', {
      'room': '4',
      'client_id': 'x',
      'text': 'unsure',
      'state': 'sending',
    });
    await repo.refresh('4');
    final view = await repo.watch('4').first;
    expect(view.outbox.single.state, OutboxState.maybeDelivered);
    expect(api.writes, isEmpty);
    await repo.discard('4', 'x');
    expect(await drafts.unsentCount(), 0);
  });
  test('roll back the entire batch on invalid event', () async {
    await expectLater(
      store.appendEvents(scope.key, '4', [event(1), event(-1)], 2),
      throwsFormatException,
    );
    expect(await store.events(scope.key, '4'), isEmpty);
    expect(await store.cursor(scope.key, '4'), 0);
  });
  test('late reads cannot repopulate a signed out scope', () async {
    api.respond = (p, q) {
      if (p == room) unawaited(store.clearScope('a/'));
      return null;
    };
    await expectLater(repo.refresh('4'), throwsA(isA<ApiException>()));
    expect(await store.readDocument(scope.key, 'rooms', '4'), isNull);
  });
  test('duplicate in-flight approval taps do not send twice', () async {
    final first = repo.decide('4', '7', 'r', allow: true);
    await expectLater(
      repo.decide('4', '7', 'r', allow: false),
      throwsA(isA<ApiException>()),
    );
    await first;
    expect(api.writes, hasLength(1));
  });
  test('failed SSE reconnects with polling, and background detaches', () async {
    final views = StreamIterator(repo.watch('4'));
    addTearDown(views.cancel);
    expect(await views.moveNext(), true);
    await Future<void>.delayed(Duration.zero);
    expect(api.signals.hasListener, true);
    api.signals.addError(lost);
    api.revision = 2;
    expect(await views.moveNext().timeout(const Duration(seconds: 6)), true);
    expect(views.current.detail.messages.last.text, 'v2');
    expect(api.signals.hasListener, true);
    repo.setForeground(false);
    expect(api.signals.hasListener, false);
    api.revision = 3;
    repo.setForeground(true);
    expect(await views.moveNext(), true);
    expect(views.current.detail.messages.last.text, 'v3');
  });
  test(
    'revocation of workspace clears inbox and drafts and does not fall back',
    () async {
      await drafts.write('4', const Draft(text: 'private'));
      final inbox = LiveInboxRepository(api, store, scope);
      await inbox.refresh();
      api.respond = (p, q) =>
          throw const ApiException(ApiErrorKind.forbidden, status: 403);
      await expectLater(inbox.refresh(), throwsA(isA<ApiException>()));
      expect(await drafts.unsentCount(), 0);
      expect(await store.readDocument(scope.key, 'inbox', 'current'), isNull);
      expect(api.reads, everyElement('/workspaces/3/inbox'));
    },
  );
  test(
    'server limit is independent per server and keeps the recently read room',
    () async {
      for (final key in ['a/2/3', 'aa/2/3']) {
        for (final id in ['4', '5']) {
          await store.writeDocument(key, 'rooms', id, {'id': id});
        }
      }
      await store.readDocument(scope.key, 'rooms', '4');
      await store.trim(maxBytesPerServer: 10);
      expect(await store.documents(scope.key, 'rooms'), [
        {'id': '4'},
      ]);
      expect(await store.documents('aa/2/3', 'rooms'), [
        {'id': '5'},
      ]);
    },
  );
  test('timeline groups steps and attaches subagent text to its node', () {
    final rows = buildTimeline(
      [
        const RunNode({'id': 'turn:7', 'turn_id': '7'}),
        const RunNode({'id': 'sub:7:b', 'parent': 'turn:7', 'turn_id': '7'}),
      ],
      [
        LiveEvent(event(1, {'type': 'tool', 'item_id': 'a', 'name': 'Read'})),
        LiveEvent(event(2, {'type': 'tool', 'item_id': 'b', 'name': 'Agent'})),
        LiveEvent(
          event(3, {
            'type': 'tool',
            'item_id': 'a',
            'state': 'failed',
            'output': {'text': 'bad'},
          }),
        ),
        LiveEvent(
          event(4, {
            'type': 'text',
            'item_id': 'z',
            'parent_item_id': 'b',
            'text': 'nested',
          }),
        ),
        LiveEvent(event(5)),
        LiveEvent(event(5)),
        LiveEvent(event(6)),
      ],
    );
    final tools = rows.single.rows.first as ToolGroupRow;
    expect(tools.steps, hasLength(2));
    expect(tools.failed, true);
    expect(tools.steps.first.outputSequence, 3);
    expect((rows.single.rows.last as TextRow).text, '56');
    expect((rows.single.children.single.rows.single as TextRow).text, 'nested');
  });
  test(
    'native file encryption, reopen, key loss and staging cleanup',
    () async {
      final dir = await Directory.systemTemp.createTemp('client.test');
      addTearDown(() => dir.delete(recursive: true));
      final secrets = Secrets();
      final file = File('${dir.path}/client.db');
      final db = await DriftLocalStore.open(secrets, file: file);
      await db.writeDocument(scope.key, 'drafts', '4', {'text': 'private'});
      final src = await File('${dir.path}/in').writeAsString('private');
      final files = AttachmentStaging(db, scope);
      final a = await files.stage(src);
      expect(
        (await File(a.localPath).readAsBytes()).take(15),
        isNot(equals('SQLite format 3'.codeUnits)),
      );
      await files.withUploadFile(a, (path) async {
        expect(await File(path).readAsString(), 'private');
      });
      await db.close();
      expect(
        (await file.readAsBytes()).take(15),
        isNot(equals('SQLite format 3'.codeUnits)),
      );
      final reopened = await DriftLocalStore.open(secrets, file: file);
      expect(
        (await reopened.readDocument(scope.key, 'drafts', '4'))!['text'],
        'private',
      );
      await reopened.clearScope('a');
      expect(await File(a.localPath).exists(), false);
      await reopened.close();
      secrets.values.clear();
      await expectLater(
        DriftLocalStore.open(secrets, file: file),
        throwsStateError,
      );
    },
  );
}
