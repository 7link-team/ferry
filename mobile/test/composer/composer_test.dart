import 'dart:async';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/conversations.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/features/conversations/composer/composer.dart';

class _Store implements DraftStore {
  final rows = <String, Draft>{};
  int writes = 0;
  bool fail = false;
  @override
  Future<Draft> read(String id) async {
    if (fail) throw StateError(id);
    return rows[id] ?? const Draft();
  }

  @override
  Future<void> write(String id, Draft draft) async {
    writes++;
    rows[id] = draft;
  }

  @override
  Future<int> unsentCount() async => rows.length;
}

class _Repo implements ConversationRepository {
  final sent = <Draft>[];
  final actions = <String>[];
  @override
  Future<void> send(String id, Draft draft) async {
    sent.add(draft);
  }

  @override
  Future<void> retry(String id, String key) async {
    actions.add('retry $key');
  }

  @override
  Future<void> discard(String id, String key) async {
    actions.add('discard $key');
  }

  @override
  Future<void> cancel(String id, {String? turnId}) async {
    actions.add('stop $turnId');
  }

  @override
  Future<void> steer(String id, String turn, String text) async {
    actions.add('steer $text');
    throw const ApiException(ApiErrorKind.timeout, maybeDelivered: true);
  }

  @override
  Future<void> refresh(String id) async {
    actions.add('refresh');
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  // A tap that lands on another widget must fail the test, not pass silently.
  WidgetController.hitTestWarningShouldBeFatal = true;
  const scope = ServerScope(serverId: 's', userId: 'u', workspaceId: 'w');
  late _Store store;
  late _Repo repo;
  late ValueNotifier<Composer> config;
  setUp(() {
    store = _Store();
    repo = _Repo();
  });
  Composer composer({
    String id = '1',
    bool online = true,
    bool allowed = true,
    bool approval = false,
    String? turn,
    bool group = false,
    List<OutboxMessage> outbox = const [],
    ComposerPicker? pick,
    ComposerUpload? upload,
    int? limit,
    StartRecording? record,
    ChatMessage? reply,
  }) => Composer(
    scope: scope,
    store: store,
    repository: repo,
    view: ConversationView(
      detail: ConversationDetail({
        'id': id,
        'kind': group ? 'group' : 'private',
        'state': 'active',
        'turns': [
          if (turn != null) {'id': 't', 'owner_id': 'u', 'state': turn},
        ],
      }),
      nodes: const [
        RunNode({'turn_id': 't', 'steer': true}),
      ],
      outbox: outbox,
    ),
    online: online,
    canSend: allowed,
    hasApproval: approval,
    reply: reply,
    targets: [
      const MentionTarget('a', 'Ada', agent: true),
      const MentionTarget('p', 'Pat'),
      for (int i = 0; i < 210; i++) MentionTarget('$i', 'Member $i'),
    ],
    pick: pick ?? (_) async => [],
    startRecording: record ?? () async => throw StateError('record'),
    fileUploadBytes: limit,
    upload: upload ?? (file, progress) async => {'file_id': 'f'},
  );
  Future<void> mount(WidgetTester t, Composer child) async {
    config = ValueNotifier(child);
    await t.pumpWidget(
      MaterialApp(
        theme: buildTheme(AppStyle.modern, Brightness.light),
        home: Scaffold(
          body: ValueListenableBuilder(
            valueListenable: config,
            builder: (context, child, _) => MediaQuery(
              data: MediaQuery.of(
                context,
              ).copyWith(textScaler: TextScaler.linear(2)),
              child: Align(
                alignment: Alignment.bottomCenter,
                child: SizedBox(width: 320, child: child),
              ),
            ),
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
  }

  Future<void> tap(WidgetTester t, String label) async {
    final button = find.byTooltip(label);
    await t.ensureVisible(button);
    await t.pumpAndSettle();
    await t.tap(button);
    await t.pumpAndSettle();
  }

  final field = find.byType(TextField);
  testWidgets('debounces, flushes on pause and switch, restores by room', (
    t,
  ) async {
    await mount(t, composer(online: false));
    await t.enterText(field, 'hello');
    await t.pump(const Duration(milliseconds: 50));
    expect(store.writes, 0);
    for (final state in [
      AppLifecycleState.inactive,
      AppLifecycleState.hidden,
      AppLifecycleState.paused,
    ]) {
      t.binding.handleAppLifecycleStateChanged(state);
    }
    await t.pump();
    expect(store.rows['1']!.text, 'hello');
    for (final state in [
      AppLifecycleState.hidden,
      AppLifecycleState.inactive,
      AppLifecycleState.resumed,
    ]) {
      t.binding.handleAppLifecycleStateChanged(state);
    }
    await t.enterText(field, 'changed');
    config.value = composer(id: '2');
    await t.pumpAndSettle();
    expect(store.rows['1']!.text, 'changed');
    expect(find.text('changed'), findsNothing);
    config.value = composer();
    await t.pumpAndSettle();
    expect(find.text('changed'), findsOneWidget);
    expect(repo.sent, []);
  });
  testWidgets('IME blocks suggestions and sending, picks both target kinds', (
    t,
  ) async {
    await mount(t, composer(group: true));
    await t.showKeyboard(field);
    t.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: '@',
        selection: TextSelection.collapsed(offset: 1),
        composing: TextRange(start: 0, end: 1),
      ),
    );
    await t.pump();
    expect(find.text('Ada'), findsNothing);
    await tap(t, 'Send');
    expect(repo.sent, []);
    await t.enterText(field, '@A');
    await t.pumpAndSettle();
    await t.tap(find.text('Ada'));
    await t.pump();
    await t.enterText(field, '@Ada @P');
    await t.pumpAndSettle();
    await t.tap(find.text('Pat'));
    await t.pump();
    await tap(t, 'Send');
    expect(repo.sent.single.agentIds, ['a']);
    expect(repo.sent.single.mentionIds, ['p']);
  });
  testWidgets('offline and permission changes never replay the outbox', (
    t,
  ) async {
    final rows = [
      for (int i = 0; i < 205; i++)
        OutboxMessage(
          clientId: '$i',
          draft: Draft(text: 'x' * 800),
          state: i == 0 ? OutboxState.maybeDelivered : OutboxState.failed,
        ),
    ];
    await mount(t, composer(online: false, outbox: rows));
    config.value = composer(allowed: false, outbox: rows);
    await t.pumpAndSettle();
    expect(field, findsNothing);
    config.value = composer(outbox: rows);
    await t.pumpAndSettle();
    expect(repo.actions, []);
    await t.tap(find.byTooltip('Send again').first);
    await t.pumpAndSettle();
    await t.tap(find.byTooltip('Discard').first);
    await t.pumpAndSettle();
    expect(repo.actions, ['retry 0', 'discard 0']);
    expect(t.takeException(), null);
  });
  testWidgets(
    'approval collapses queue, reconnect pauses and cancel retains draft',
    (t) async {
      await mount(t, composer(turn: 'running'));
      await t.enterText(field, 'later');
      await t.pump();
      await tap(t, 'Queue');
      config.value = composer(turn: 'running', approval: true);
      await t.pumpAndSettle();
      expect(find.byTooltip('Cancel queue'), findsNothing);
      config.value = composer(online: false);
      await t.pump();
      config.value = composer(turn: 'completed');
      await t.pumpAndSettle();
      expect(repo.sent, []);
      await tap(t, 'Expand');
      await tap(t, 'Cancel queue');
      expect(find.byTooltip('Cancel queue'), findsNothing);
      expect(find.text('later'), findsOneWidget);
    },
  );
  testWidgets('live queue only sends once after completion', (t) async {
    await mount(t, composer(turn: 'running'));
    await t.enterText(field, 'later');
    await t.pump();
    await tap(t, 'Queue');
    config.value = composer(turn: 'completed');
    await t.pumpAndSettle();
    config.value = composer(turn: 'completed');
    await t.pumpAndSettle();
    expect(repo.sent.single.text, 'later');
  });
  testWidgets('uncertain interjection refreshes and never repeats', (t) async {
    await mount(t, composer(turn: 'running'));
    await t.enterText(field, 'now');
    await t.pump();
    await tap(t, 'Interject');
    expect(repo.actions, ['steer now', 'refresh']);
    expect(find.textContaining('may have been delivered'), findsOneWidget);
    await tap(t, 'Stop');
    expect(repo.actions.last, 'stop t');
  });
  testWidgets('read error is recoverable and reply id is sent', (t) async {
    store.fail = true;
    await mount(
      t,
      composer(reply: const ChatMessage({'id': 'r', 'prompt': 'quoted'})),
    );
    store.fail = false;
    await t.tap(find.text('Retry'));
    await t.pumpAndSettle();
    expect(find.text('quoted'), findsOneWidget);
    await t.enterText(field, 'answer');
    await t.pump();
    await tap(t, 'Send');
    expect(repo.sent.single.replyTo, 'r');
  });
  testWidgets('record permission denial and per-file manual retry', (t) async {
    int attempts = 0;
    final gate = Completer<void>();
    await mount(
      t,
      composer(
        record: () async => throw const ApiException(ApiErrorKind.forbidden),
        limit: 4,
        pick: (_) async => [
          for (final size in [4, 5])
            DraftAttachment(localPath: '/$size', name: '$size.jpg', size: size),
        ],
        upload: (file, progress) async {
          expect(file.size, 4);
          attempts++;
          progress(2, 4);
          await gate.future;
          if (attempts == 1) throw const ApiException(ApiErrorKind.network);
          return {'file_id': 'ok'};
        },
      ),
    );
    await tap(t, 'Attachment');
    await tap(t, 'Record audio');
    expect(find.textContaining('Microphone access'), findsOneWidget);
    await tap(t, 'Photo');
    expect(find.textContaining('50%'), findsOneWidget);
    expect(find.text('File too large'), findsOneWidget);
    gate.complete();
    await t.pumpAndSettle();
    expect(attempts, 1);
    await tap(t, 'Retry');
    await tap(t, 'Send');
    expect(repo.sent.single.attachments.single.uploaded!['file_id'], 'ok');
  });

  testWidgets('server queued turn cancels by id, never sends a draft', (
    t,
  ) async {
    await mount(t, composer(turn: 'queued'));
    await tap(t, 'Cancel queue');
    expect(repo.actions, ['stop t']);
    expect(repo.sent, []);
  });
  testWidgets(
    'recording is released after staging and cancellation never uploads',
    (t) async {
      final calls = <String>[];
      await mount(
        t,
        composer(
          record: () async => (
            finish: () async {
              calls.add('finish');
              return const DraftAttachment(
                localPath: 'voice',
                name: 'audio.m4a',
                size: 50,
              );
            },
            cancel: () async {
              calls.add('cancel');
            },
            release: () async {
              expect(store.rows['1']!.attachments.single.name, 'audio.m4a');
              calls.add('release');
            },
          ),
          upload: (file, progress) async {
            calls.add('upload');
            return {'file_id': '1'};
          },
        ),
      );
      await tap(t, 'Attachment');
      await tap(t, 'Record audio');
      await tap(t, 'Cancel');
      expect(calls, ['cancel']);
      await tap(t, 'Record audio');
      await tap(t, 'Finish recording');
      expect(calls, ['cancel', 'finish', 'release', 'upload']);
      expect(repo.sent, []);
    },
  );
  testWidgets(
    'restored attachment waits for a tap and text persists after debounce',
    (t) async {
      store.rows['1'] = const Draft(
        attachments: [
          DraftAttachment(localPath: 'staged', name: 'image.jpg', size: 4),
        ],
      );
      int uploads = 0;
      final screen = composer(
        upload: (file, progress) async {
          uploads++;
          return {'file_id': '2'};
        },
      );
      await mount(t, screen);
      await t.enterText(field, 'a' * 2000);
      await t.pump(const Duration(milliseconds: 350));
      expect(store.rows['1']!.text, 'a' * 2000);
      expect(uploads, 0);
      expect(t.widget<TextField>(field).maxLines, 7);
      await tap(t, 'Retry');
      expect(uploads, 1);
      expect(repo.sent, []);
    },
  );
}
