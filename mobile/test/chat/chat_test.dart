import 'dart:async';
import 'dart:convert';
import 'recording.dart';
import 'package:flutter/material.dart' hide Page;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:mobile_client/app/chat.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/conversations.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/contracts/providers.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/core/network/protocol_names.dart';
import 'package:mobile_client/features/conversations/data/conversation_repository.dart';
import 'package:mobile_client/features/conversations/data/timeline.dart';
import 'package:mobile_client/features/conversations/ui/conversation_screen.dart';
import 'package:mobile_client/features/conversations/ui/conversation_list_screen.dart';
import 'package:mobile_client/rendering/rendering.dart' show ToolRunStep;

class _Repo extends Fake implements ConversationRepository {
  final updates = StreamController<ConversationView>.broadcast();
  final pages = <int>[];
  final answers = <String?>[];
  final nativeAnswersSent = <List<Json>>[];
  final approvals = <bool>[];
  final instructions = <String>[];
  ConversationView? fresh;
  Object? listFailure;
  bool empty = false;
  String? lastSearch;
  bool loseResponse = false;
  bool alreadyAnswered = false;
  ApiException? approvalError;
  @override
  Stream<ConversationView> watch(String conversationId) => updates.stream;
  @override
  Future<void> refresh(String conversationId) async {
    if (fresh != null) updates.add(fresh!);
  }

  @override
  Future<void> decide(
    String conversationId,
    String turnId,
    String requestId, {
    required bool allow,
    String instruction = '',
  }) async {
    approvals.add(allow);
    instructions.add(instruction);
    if (approvalError != null) throw approvalError!;
    if (loseResponse) {
      throw const ApiException(ApiErrorKind.timeout, maybeDelivered: true);
    }
  }

  @override
  Future<void> answer(
    String conversationId,
    String turnId,
    String requestId, {
    required String action,
    String answer = '',
    String? optionId,
    List<Json>? nativeAnswers,
  }) async {
    answers.add(optionId);
    if (nativeAnswers != null) nativeAnswersSent.add(nativeAnswers);
    if (alreadyAnswered) {
      throw const ApiException(
        ApiErrorKind.conflict,
        code: 'question_answered',
      );
    }
  }

  @override
  Future<Page<ConversationSummary>> list({
    int page = 1,
    String search = '',
    Map<String, String> filters = const {},
  }) async {
    pages.add(page);
    lastSearch = search;
    if (listFailure != null) throw listFailure!;
    if (empty) return Page(items: const [], total: 0, page: page);
    return Page(
      items: List.generate(
        210,
        (i) => ConversationSummary({
          'id': '$page-$i',
          'title': '$i${'long' * 100}',
          'state': 'active',
          'unread': 3,
          'last_message': {'text': 'summary'},
        }),
      ),
      total: 420,
      page: page,
    );
  }
}

class _ChatApi extends Fake implements ApiClient {}

class _ChatRepository extends _Repo implements LiveConversationRepository {
  final reads = <(String, int)>[];
  final fullOutput = Completer<Json>();

  @override
  Future<Json> fullEvent(String conversationId, int sequence) {
    reads.add((conversationId, sequence));
    return fullOutput.future;
  }
}

Widget _app(
  _Repo repo,
  Widget screen, {
  bool online = true,
  bool read = true,
  bool update = false,
  double scale = 1,
  Brightness brightness = Brightness.light,
  ServerScope scope = const ServerScope(
    serverId: 's',
    userId: 'u',
    workspaceId: 'w',
  ),
}) => ProviderScope(
  overrides: [
    activeScopeProvider.overrideWithValue(scope),
    activeWorkspaceProvider.overrideWithValue(
      Workspace({
        'id': 'w',
        'permissions': [
          if (read) 'conversations.read',
          'conversations.run',
          if (update) 'conversations.update',
        ],
      }),
    ),
    onlineProvider.overrideWith((ref) => Stream.value(online)),
    conversationRepositoryProvider.overrideWith((ref, scope) => repo),
  ],
  child: MaterialApp(
    theme: buildTheme(AppStyle.modern, brightness),
    home: Builder(
      builder: (context) => MediaQuery(
        data: MediaQuery.of(
          context,
        ).copyWith(textScaler: TextScaler.linear(scale)),
        child: screen,
      ),
    ),
  ),
);

ConversationView _view({
  String id = 'c',
  List<LiveEvent> events = const [],
  bool? allowed,
  bool question = false,
  List<Json>? nativeQuestions,
  bool pending = false,
  String kind = 'private',
}) => ConversationView(
  detail: ConversationDetail({
    'id': id,
    'title': 'room',
    'state': 'active',
    'kind': kind,
    'turns': [
      {
        'id': 't',
        'owner_id': 'u',
        'state': question && nativeQuestions == null ? 'completed' : 'running',
        'decisions': {
          if (pending || allowed != null || question)
            'r': {
              'tool': question ? askUserTool : 'shell',
              'decision': allowed,
              'input': nativeQuestions != null
                  ? {'questions': nativeQuestions}
                  : {
                      'question': 'Pick',
                      'options': [
                        {'id': '1', 'label': 'Choice'},
                      ],
                    },
            },
        },
      },
    ],
  }),
  events: events,
);

LiveEvent _event(int i, {int? item}) => LiveEvent({
  'sequence': i,
  'turn_id': 't',
  'event': {'type': 'text', 'item_id': '${item ?? i}', 'text': 'line $i'},
});
ConversationScreen _screen([List<int>? builds]) => ConversationScreen(
  conversationId: 'c',
  composer: const TextField(key: ValueKey('test-composer')),
  rowBuilder: (context, row) {
    builds?.add(row.sequence);
    return SizedBox(height: 60, child: Text((row as TextRow).text));
  },
  messageBuilder: (context, m) => Text(m.text),
);

void main() {
  // A tap that lands on another widget must fail the test, not pass silently.
  WidgetController.hitTestWarningShouldBeFatal = true;
  late _Repo repo;
  setUp(() {
    repo = _Repo();
  });
  tearDown(() async {
    await repo.updates.close();
  });

  testWidgets(
    'latest missing session offers explicit continuation with busy state',
    (tester) async {
      final accepted = Completer<void>();
      final calls = <(String, String)>[];
      final screen = ConversationScreen(
        conversationId: 'c',
        composer: const TextField(),
        rowBuilder: (context, row) => const SizedBox(),
        messageBuilder: (context, message) => Text(message.text),
        continueMissingSession: (room, turn) {
          calls.add((room, turn));
          return accepted.future;
        },
      );
      const older = {
        'id': '1',
        'owner_id': 'u',
        'state': 'failed',
        'can_continue_missing_session': true,
      };
      const latest = {
        'id': '2',
        'owner_id': 'u',
        'state': 'failed',
        'can_continue_missing_session': true,
      };
      ConversationView interrupted({
        required String owner,
        required String kind,
      }) => ConversationView(
        detail: ConversationDetail({
          'id': 'c',
          'title': 'room',
          'owner_id': owner,
          'state': 'interrupted',
          'kind': kind,
          'turns': [older, latest],
          'messages': [
            {'id': '1', 'turn_id': '1', 'role': 'user', 'prompt': 'earlier'},
            {'id': '2', 'turn_id': '2', 'role': 'user', 'prompt': 'latest'},
          ],
        }),
        events: const [],
      );
      await tester.pumpWidget(_app(repo, screen, update: true, scale: 1.25));
      await tester.pumpAndSettle();
      final button = find.widgetWithText(
        OutlinedButton,
        'Continue in a new session',
      );
      repo.updates.add(interrupted(owner: 'other', kind: 'private'));
      await tester.pumpAndSettle();
      expect(button, findsNothing);
      repo.updates.add(interrupted(owner: 'u', kind: 'group'));
      await tester.pumpAndSettle();
      expect(button, findsNothing);
      repo.updates.add(interrupted(owner: 'u', kind: 'private'));
      await tester.pumpAndSettle();
      expect(button, findsOneWidget);
      expect(calls, isEmpty);
      await tester.tap(button);
      await tester.pump();
      expect(tester.widget<OutlinedButton>(button).onPressed, isNull);
      expect(calls, [('c', '2')]);
      accepted.complete();
      await tester.pumpAndSettle();
    },
  );

  testWidgets(
    'live native conversation form submits above keyboard and retains a refused reply',
    (tester) async {
      tester.view.physicalSize = const Size(320, 700);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final view = _view(
        question: true,
        nativeQuestions: [
          {
            'header': 'Target',
            'question': 'Which target?',
            'options': [
              {'label': 'Staging'},
            ],
          },
          {
            'header': 'Notes',
            'question': 'What should we check?',
            'options': [],
          },
        ],
      );
      repo.fresh = view;
      repo.alreadyAnswered = true;
      await tester.pumpWidget(
        _app(repo, _screen(), scale: 2, brightness: Brightness.dark),
      );
      repo.updates.add(view);
      await tester.pumpAndSettle();
      final choice = find.text('Staging');
      await tester.ensureVisible(choice);
      await tester.tap(choice);
      await tester.pumpAndSettle();
      final field = find.byType(TextField).at(1);
      await tester.ensureVisible(field);
      await tester.enterText(field, 'Keep my draft');
      tester.view.viewInsets = const FakeViewPadding(bottom: 250);
      await tester.pumpAndSettle();
      final submit = find.widgetWithText(FilledButton, 'Submit');
      expect(tester.getBottomLeft(submit).dy, lessThanOrEqualTo(450));
      expect(tester.getSize(submit).height, greaterThanOrEqualTo(48));
      await tester.tap(submit);
      await tester.pumpAndSettle();
      expect(repo.nativeAnswersSent, [
        [
          {
            'options': [0],
            'text': '',
          },
          {'options': [], 'text': 'Keep my draft'},
        ],
      ]);
      expect(find.text('Already answered'), findsOneWidget);
      expect(tester.widget<TextField>(field).controller!.text, 'Keep my draft');
      expect(tester.takeException(), isNull);
    },
  );
  final capture = jsonDecode(recording) as Json;
  final messages = asJsonList(capture['messages']);
  final turn = messages.first['turn_id'];
  final events = [
    for (final row in asJsonList(capture['rows']))
      LiveEvent({...row, 'turn_id': turn}),
  ];
  final approval = events[2].event;
  final input = asJson(approval['input']);
  final first = events.first.event['text'] as String,
      last = events.last.event['text'] as String;
  ConversationView replay({
    List<Json>? page,
    List<LiveEvent>? feed,
    bool pending = false,
    bool intro = false,
    String owner = 'u',
  }) => ConversationView(
    detail: ConversationDetail({
      'id': 'c',
      'state': 'active',
      'host': {'name': capture['host']},
      'messages': page ?? messages,
      'turns': [
        {
          'id': turn,
          'owner_id': owner,
          'state': pending || intro ? 'running' : 'completed',
          if (intro) 'purpose': capture['introduction'],
          if (!intro)
            'decisions': {
              approval['request_id']: {
                ...approval,
                'decision': pending ? null : capture['decision'],
                'input': {...input, 'reason': 'Verify contents'},
              },
            },
        },
      ],
    }),
    events: feed ?? (pending ? events.take(3).toList() : events),
  );
  Widget screen() => ConversationScreen(
    conversationId: 'c',
    composer: const SizedBox(
      height: 92,
      child: Icon(Icons.stop_circle_outlined),
    ),
    messageBuilder: (_, m) => Text(m.text),
    rowBuilder: (_, row) => Text(switch (row) {
      TextRow() => row.text,
      ApprovalRow() => row.event['tool'].toString(),
      _ => 'step',
    }),
  );
  Future<void> emit(WidgetTester tester, ConversationView view) async {
    repo.updates.add(view);
    await tester.pumpAndSettle();
  }

  testWidgets(
    'stream, detail and earlier page keep one answer around the tool',
    (tester) async {
      await tester.pumpWidget(_app(repo, screen()));
      for (final page in [
        <Json>[messages.first],
        [messages.last],
        messages,
      ]) {
        await emit(tester, replay(page: page));
        expect(find.text(first), findsOneWidget);
        expect(find.text(last), findsOneWidget);
        expect(find.text(messages.last['prompt']), findsNothing);
        expect(
          tester.getTopLeft(find.text(first)).dy,
          lessThan(tester.getTopLeft(find.text('step')).dy),
        );
        expect(
          tester.getTopLeft(find.text('step')).dy,
          lessThan(tester.getTopLeft(find.text(last)).dy),
        );
      }
      await emit(
        tester,
        replay(
          page: [
            messages.first,
            {...messages.last, 'prompt': '$first\n\nupdated'},
          ],
        ),
      );
      expect(find.text(first), findsOneWidget);
      expect(find.text(last), findsNothing);
      expect(
        tester.getTopLeft(find.text('updated')).dy,
        greaterThan(tester.getTopLeft(find.text('Allowed')).dy),
      );
      await emit(tester, replay(feed: []));
      expect(find.text(messages.last['prompt']), findsOneWidget);
      await emit(
        tester,
        replay(
          page: [
            messages.first,
            {...messages.last, 'prompt': 'corrected', 'edited_at': 1},
          ],
        ),
      );
      expect(find.text('corrected'), findsOneWidget);
      expect(find.text(first), findsNothing);
      expect(find.text(last), findsNothing);
      expect(find.text('step'), findsOneWidget);
    },
  );
  testWidgets('keeps a completed generated image with its full answer', (
    tester,
  ) async {
    const image = '![chart](/api/workspaces/w/conversations/c/files/51)';
    final answer = '$first\n\n$image';
    final displayed = {
      ...messages.last,
      'prompt': answer,
      'attachments': [
        {'file_id': '51', 'name': 'chart.png', 'mime': 'image/png'},
      ],
    };
    await tester.pumpWidget(_app(repo, screen()));
    await emit(tester, replay(page: [messages.first, displayed]));
    expect(find.text(answer), findsOneWidget);
    expect(find.text(first), findsNothing);
    expect(find.text(image), findsNothing);
    expect(find.text('step'), findsOneWidget);
  });
  testWidgets(
    'a decision leaves one result and no panel even when detail lags',
    (tester) async {
      await tester.pumpWidget(_app(repo, screen()));
      for (final view in [replay(pending: true, feed: events), replay()]) {
        await emit(tester, view);
        expect(find.text('Allowed'), findsOneWidget);
        expect(find.text('Allow'), findsNothing);
        expect(find.byIcon(Icons.expand_less), findsNothing);
        expect(find.textContaining('requestApproval'), findsNothing);
      }
      await emit(tester, replay(pending: true, owner: 'other'));
      expect(find.text('Allow'), findsNothing);
      expect(find.byIcon(Icons.expand_less), findsNothing);
    },
  );
  testWidgets('plain request shows target and reason without protocol labels', (
    tester,
  ) async {
    await tester.pumpWidget(_app(repo, screen()));
    await emit(tester, replay(pending: true));
    expect(find.textContaining('requestApproval'), findsNothing);
    expect(find.textContaining('Command'), findsWidgets);
    expect(find.textContaining(input['cwd']), findsOneWidget);
    expect(find.text('Verify contents'), findsOneWidget);
    expect(find.textContaining(capture['host']), findsWidgets);
    expect(find.textContaining(r'C:\WINDOWS'), findsOneWidget);
  });
  testWidgets(
    'keyboard leaves both distinct actions fixed while command scrolls',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(320, 680));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      tester.view.viewInsets = FakeViewPadding(
        bottom: 240 * tester.view.devicePixelRatio,
      );
      addTearDown(tester.view.resetViewInsets);
      await tester.pumpWidget(_app(repo, screen(), scale: 2));
      await emit(tester, replay(pending: true));
      final allow = find.text('Allow'), deny = find.text('Deny');
      expect(
        find.ancestor(of: deny, matching: find.byType(OutlinedButton)),
        findsOneWidget,
      );
      final y = tester.getCenter(allow).dy;
      for (final f in [allow, deny]) {
        expect(f.hitTestable(), findsOneWidget);
        expect(tester.getBottomLeft(f).dy, lessThan(440));
      }
      final command = find.textContaining(r'C:\WINDOWS');
      final details = find
          .ancestor(of: command, matching: find.byType(SingleChildScrollView))
          .first;
      final before = tester.getTopLeft(command).dy;
      await tester.drag(details, const Offset(0, -180));
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(command).dy, lessThan(before));
      expect(tester.getCenter(allow).dy, y);
      repo.fresh = replay(pending: true);
      await tester.tap(deny);
      await tester.pumpAndSettle();
      expect(repo.approvals, [false]);
      expect(tester.takeException(), isNull);
    },
  );
  testWidgets(
    'own end bubble is narrower than assistant, sender appears once',
    (tester) async {
      await tester.pumpWidget(_app(repo, screen()));
      await emit(tester, replay());
      final own = tester.getRect(find.text(messages.first['prompt']));
      final reply = tester.getRect(find.text(first));
      expect(own.left, greaterThan(reply.left));
      expect(own.width, lessThan(reply.width));
      expect(find.text(messages.last['sender_name']), findsOneWidget);
    },
  );
  testWidgets('only composer has stop', (tester) async {
    await tester.pumpWidget(_app(repo, screen()));
    await emit(tester, replay(pending: true));
    expect(find.byIcon(Icons.stop_circle_outlined), findsOneWidget);
  });
  testWidgets('introduction before first delta shows preparation', (
    tester,
  ) async {
    await tester.pumpWidget(_app(repo, screen()));
    await emit(tester, replay(intro: true, page: [], feed: []));
    expect(find.text('Agent is getting ready'), findsOneWidget);
    expect(find.byType(EmptyState), findsNothing);
  });
  testWidgets('2000 events mount lazily and one delta rebuilds only its row', (
    tester,
  ) async {
    final builds = <int>[];
    await tester.pumpWidget(_app(repo, _screen(builds)));
    final events = List.generate(2000, _event);
    repo.updates.add(_view(events: events));
    await tester.pumpAndSettle();
    expect(builds.length, inInclusiveRange(1, 35));
    expect(find.text('line 1999'), findsOneWidget);
    builds.clear();
    repo.updates.add(_view(events: [...events, _event(2000, item: 1999)]));
    await tester.pumpAndSettle();
    expect(builds, [1999]);
    expect(find.text('line 1999line 2000'), findsOneWidget);
  });
  testWidgets('decision on another device wins even during confirmation', (
    tester,
  ) async {
    await tester.pumpWidget(_app(repo, _screen()));
    repo.updates.add(_view(pending: true));
    await tester.pumpAndSettle();
    repo.fresh = _view(allowed: false);
    await tester.tap(find.text('Allow'));
    await tester.pumpAndSettle();
    expect(repo.approvals, isEmpty);
    expect(find.text('Denied'), findsWidgets);
    expect(find.text('Allow'), findsNothing);
  });
  testWidgets('option selection is local, repeated tap sends one answer', (
    tester,
  ) async {
    await tester.pumpWidget(_app(repo, _screen()));
    repo.fresh = _view(question: true);
    repo.updates.add(repo.fresh!);
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text('Choice'));
    await tester.tap(find.text('Choice'));
    await tester.pumpAndSettle();
    expect(repo.answers, isEmpty);
    final submit = find.text('Submit');
    await tester.ensureVisible(submit);
    await tester.pumpAndSettle();
    await tester.tap(submit);
    await tester.tap(submit);
    await tester.pumpAndSettle();
    expect(repo.answers, ['1']);
  });
  testWidgets('offline and shared views cannot approve', (tester) async {
    await tester.pumpWidget(_app(repo, _screen(), online: false));
    repo.updates.add(_view(pending: true));
    await tester.pumpAndSettle();
    expect(find.text('Allow'), findsNothing);
    await tester.pumpWidget(const SizedBox());
    await tester.pumpWidget(_app(repo, _screen()));
    repo.updates.add(_view(pending: true, kind: 'shared'));
    await tester.pumpAndSettle();
    expect(find.text('Allow'), findsNothing);
    expect(repo.approvals, isEmpty);
  });
  testWidgets('long list at 320 and double scale stays lazy', (tester) async {
    await tester.binding.setSurfaceSize(const Size(320, 640));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(
      _app(repo, const ConversationListScreen(), scale: 2),
    );
    await tester.pumpAndSettle();
    expect(repo.pages, [1]);
    expect(find.textContaining('long'), findsWidgets);
    expect(find.textContaining('long').evaluate().length, lessThan(20));
    expect(tester.takeException(), isNull);
  });
  testWidgets(
    'history, viewport changes and expansion retain the visible row',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(320, 640));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      final expanded = ValueNotifier(false);
      addTearDown(expanded.dispose);
      await tester.pumpWidget(
        _app(
          repo,
          ConversationScreen(
            conversationId: 'c',
            composer: const TextField(),
            messageBuilder: (context, m) => Text(m.text),
            rowBuilder: (context, row) => ValueListenableBuilder(
              valueListenable: expanded,
              builder: (context, open, child) => SizedBox(
                height: open && row.sequence == 94 ? 144 : 60,
                child: Text('item ${row.sequence}'),
              ),
            ),
          ),
          scale: 2,
        ),
      );
      repo.updates.add(_view(events: List.generate(50, (i) => _event(i + 50))));
      await tester.pumpAndSettle();
      final position = tester
          .widget<ListView>(find.byType(ListView))
          .controller!;
      position.jumpTo(240);
      await tester.pumpAndSettle();
      final row = find.text('item 92');
      final y = tester.getTopLeft(row).dy;
      expect(find.byTooltip('Jump to latest'), findsOneWidget);
      repo.updates.add(_view(events: List.generate(100, _event)));
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(row).dy, closeTo(y, 1));
      expanded.value = true;
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(row).dy, closeTo(y, 1));
      tester.view.viewInsets = const FakeViewPadding(bottom: 120);
      addTearDown(tester.view.resetViewInsets);
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(row).dy, closeTo(y, 1));
      await tester.tap(find.byTooltip('Jump to latest'));
      await tester.pumpAndSettle();
      expect(position.offset, 0);
      expect(tester.takeException(), isNull);
    },
  );
  testWidgets('near end is not following until one pixel from end', (
    tester,
  ) async {
    await tester.pumpWidget(_app(repo, _screen()));
    repo.updates.add(_view(events: List.generate(40, _event)));
    await tester.pumpAndSettle();
    final position = tester.widget<ListView>(find.byType(ListView)).controller!;
    position.jumpTo(60);
    await tester.pumpAndSettle();
    expect(find.byTooltip('Jump to latest'), findsNothing);
    repo.updates.add(_view(events: List.generate(41, _event)));
    await tester.pumpAndSettle();
    expect(position.offset, closeTo(128, 1));
    position.jumpTo(1);
    await tester.pumpAndSettle();
    repo.updates.add(_view(events: List.generate(42, _event)));
    await tester.pumpAndSettle();
    expect(position.offset, lessThanOrEqualTo(1));
  });
  testWidgets('typing keeps pending requests folded across incoming events', (
    tester,
  ) async {
    await tester.pumpWidget(_app(repo, _screen()));
    repo.updates.add(_view(pending: true));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const ValueKey('test-composer')),
      'typing',
    );
    await tester.pumpAndSettle();
    repo.updates.add(_view(pending: true, events: [_event(1)]));
    await tester.pumpAndSettle();
    expect(find.text('Allow'), findsNothing);
    expect(find.text('Approval'), findsOneWidget);
    expect(repo.approvals, isEmpty);
  });
  testWidgets('an explicit approval locks both actions until resolution', (
    tester,
  ) async {
    await tester.pumpWidget(_app(repo, _screen()));
    repo.fresh = _view(pending: true);
    repo.updates.add(repo.fresh!);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Allow'));
    await tester.pumpAndSettle();
    expect(repo.approvals, [true]);
    expect(find.text('Allow'), findsNothing);
    expect(find.text('Deny'), findsNothing);
  });
  testWidgets('an approval keeps its own words after a refusal to deliver', (
    tester,
  ) async {
    repo.approvalError = const ApiException(ApiErrorKind.unavailable);
    await tester.pumpWidget(_app(repo, _screen()));
    repo.fresh = _view(pending: true);
    repo.updates.add(repo.fresh!);
    await tester.pumpAndSettle();
    final field = find.widgetWithText(TextFormField, 'Or type your own');
    await tester.enterText(field, ' Use staging ');
    await tester.pumpAndSettle();
    expect(repo.approvals, isEmpty);
    await tester.tap(find.text('Deny'));
    await tester.pumpAndSettle();
    expect(find.text(' Use staging '), findsOneWidget);
    repo.approvalError = null;
    await tester.tap(find.text('Deny'));
    await tester.pumpAndSettle();
    expect(repo.approvals, [false, false]);
    expect(repo.instructions, ['Use staging', 'Use staging']);
  });
  testWidgets('lost approval response triggers reads only', (tester) async {
    repo.loseResponse = true;
    await tester.pumpWidget(_app(repo, _screen()));
    repo.fresh = _view(pending: true);
    repo.updates.add(repo.fresh!);
    await tester.pumpAndSettle();
    final button = find.text('Allow');
    await tester.tap(button);
    await tester.tap(button);
    await tester.pumpAndSettle();
    expect(repo.approvals, [true]);
    repo.updates.add(_view(allowed: true));
    await tester.pumpAndSettle();
    expect(repo.approvals, [true]);
    expect(button, findsNothing);
  });
  testWidgets('loading, empty, stream failure and retry', (tester) async {
    await tester.pumpWidget(_app(repo, _screen()));
    expect(find.byType(ConnectionBanner), findsOneWidget);
    repo.updates.add(_view());
    await tester.pumpAndSettle();
    expect(find.byType(EmptyState), findsOneWidget);
    repo.updates.addError(const ApiException(ApiErrorKind.forbidden));
    await tester.pumpAndSettle();
    expect(find.byType(ErrorState), findsOneWidget);
    expect(find.byType(TextField), findsNothing);
    await tester.tap(find.byType(AppButton));
    await tester.pumpAndSettle();
    repo.updates.add(_view(events: [_event(1)]));
    await tester.pumpAndSettle();
    expect(find.text('line 1'), findsOneWidget);
  });
  testWidgets(
    '500 grouped tools build lazily, pin failures and keep expansion',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(320, 690));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      final builds = <String>[];
      final screen = ConversationScreen(
        conversationId: 'c',
        composer: const SizedBox.shrink(),
        messageBuilder: (context, message) => Text(message.text),
        rowBuilder: (context, row) {
          if (row is! ExecutionToolRow) return const SizedBox.shrink();
          builds.add(row.name);
          return SizedBox(height: 48, child: Text(row.name));
        },
      );
      LiveEvent read(int i) => LiveEvent({
        'turn_id': 't',
        'sequence': i,
        'created_at': i,
        'event': {
          'type': 'tool',
          'tool_kind': 'read',
          'item_id': '$i',
          'name': 'Read $i',
          'state': i == 12 ? 'failed' : 'finished',
        },
      });
      await tester.pumpWidget(_app(repo, screen, scale: 2));
      final tools = List.generate(500, (i) => read(i + 1));
      await emit(tester, _view(events: tools, pending: true));
      final group = find.text('500 reads · 1 failed');
      expect(group, findsOneWidget);
      final collapsedRow = tester.element(group);
      expect(find.text('Allow'), findsOneWidget);
      expect(find.text('Read 12'), findsOneWidget);
      expect(builds.toSet(), {'Read 12', 'Read 500'});
      builds.clear();
      await tester.tap(group);
      await tester.pumpAndSettle();
      expect(find.text('Read 499'), findsOneWidget);
      expect(builds.toSet().length, inInclusiveRange(1, 35));
      await emit(tester, _view(events: [...tools, read(501)], pending: true));
      expect(find.text('Read 499'), findsOneWidget);
      expect(find.text('Read 501'), findsOneWidget);

      final list = find
          .descendant(
            of: find.byKey(const ValueKey('messages')),
            matching: find.byType(Scrollable),
          )
          .first;
      expect(collapsedRow.mounted, isFalse);
      final remountedGroup = find.text('501 reads · 1 failed');
      await tester.scrollUntilVisible(remountedGroup, 2500, scrollable: list);
      await tester.pumpAndSettle();
      final disclosure = find.ancestor(
        of: remountedGroup,
        matching: find.byWidgetPredicate(
          (widget) => widget is Semantics && widget.properties.expanded != null,
        ),
      );
      expect(tester.widget<Semantics>(disclosure).properties.expanded, isTrue);
      expect(tester.takeException(), isNull);
    },
  );
  testWidgets('history prepends tools without replacing an open group', (
    tester,
  ) async {
    LiveEvent read(int i) => LiveEvent({
      'turn_id': 't',
      'sequence': i,
      'created_at': i,
      'event': {
        'type': 'tool',
        'tool_kind': 'read',
        'item_id': 'read-$i',
        'name': 'Read $i',
        'state': 'finished',
      },
    });
    final screen = ConversationScreen(
      conversationId: 'c',
      composer: const SizedBox.shrink(),
      messageBuilder: (context, message) => Text(message.text),
      rowBuilder: (context, row) =>
          row is ExecutionToolRow ? Text(row.name) : const SizedBox.shrink(),
    );
    await tester.pumpWidget(_app(repo, screen));
    await emit(tester, _view(events: [read(2), read(3)]));
    final initial = find.text('2 reads');
    expect(initial, findsOneWidget);
    await tester.tap(initial);
    await tester.pumpAndSettle();
    final element = tester.element(initial);

    await emit(tester, _view(events: [read(1), read(2), read(3), read(4)]));

    final updated = find.text('4 reads');
    expect(updated, findsOneWidget);
    expect(tester.element(updated), same(element));
    final disclosure = find.ancestor(
      of: updated,
      matching: find.byWidgetPredicate(
        (widget) => widget is Semantics && widget.properties.expanded != null,
      ),
    );
    expect(tester.widget<Semantics>(disclosure).properties.expanded, isTrue);
  });
  testWidgets('execution panel remembers which subagent was open', (
    tester,
  ) async {
    final screen = ConversationScreen(
      conversationId: 'c',
      composer: const SizedBox.shrink(),
      messageBuilder: (context, message) => Text(message.text),
      rowBuilder: (context, row) =>
          row is ExecutionToolRow ? Text(row.name) : const SizedBox.shrink(),
    );
    LiveEvent tool(int sequence, Json event) => LiveEvent({
      'turn_id': 't',
      'sequence': sequence,
      'created_at': sequence,
      'event': {'type': 'tool', 'state': 'finished', ...event},
    });
    await tester.pumpWidget(_app(repo, screen));
    await emit(
      tester,
      _view(
        events: [
          tool(1, {'item_id': 'agent', 'name': 'Agent'}),
          tool(2, {
            'item_id': 'child',
            'name': 'Read',
            'parent_item_id': 'agent',
          }),
        ],
      ),
    );
    final toggle = find.byTooltip('Execution details');
    final panel = find.byKey(const ValueKey('execution'));
    Finder inPanel(String label) =>
        find.descendant(of: panel, matching: find.text(label));
    await tester.tap(toggle);
    await tester.pumpAndSettle();
    expect(inPanel('Read'), findsNothing);
    await tester.tap(inPanel('Agent'));
    await tester.pumpAndSettle();
    expect(inPanel('Read'), findsOneWidget);
    await tester.tap(toggle);
    await tester.pumpAndSettle();
    expect(panel, findsNothing);
    await tester.tap(toggle);
    await tester.pumpAndSettle();
    expect(inPanel('Read'), findsOneWidget);
  });

  testWidgets('room disclosure survives return and stays scoped to a server', (
    tester,
  ) async {
    const firstServer = ServerScope(
      serverId: 's',
      userId: 'u',
      workspaceId: 'w',
    );
    const secondServer = ServerScope(
      serverId: 'other',
      userId: 'u',
      workspaceId: 'w',
    );
    final events = [
      for (final (seq, id, name, parent) in [
        (1, 'agent', 'Agent', null),
        (2, 'read-1', 'Read 1', 'agent'),
        (3, 'read-2', 'Read 2', 'agent'),
      ])
        LiveEvent({
          'turn_id': 't',
          'sequence': seq,
          'created_at': seq,
          'event': {
            'type': 'tool',
            'state': 'finished',
            'item_id': id,
            'name': name,
            if (parent != null) 'parent_item_id': parent,
            if (parent != null) 'tool_kind': 'read',
          },
        }),
    ];
    final toggle = find.byTooltip('Execution details');
    final panel = find.byKey(const ValueKey('execution'));
    Finder inPanel(String label) =>
        find.descendant(of: panel, matching: find.text(label));

    Future<void> go(String id, ServerScope scope, {bool shared = false}) async {
      await tester.pumpWidget(
        _app(
          repo,
          ConversationScreen(
            conversationId: id,
            shared: shared,
            composer: const SizedBox.shrink(),
            messageBuilder: (_, message) => Text(message.text),
            rowBuilder: (_, row) => row is ExecutionToolRow
                ? Text(row.name)
                : const SizedBox.shrink(),
          ),
          scope: scope,
        ),
      );
      await emit(tester, _view(id: id, events: events));
      if (shared) {
        expect(toggle, findsNothing);
      } else {
        await tester.tap(toggle);
        await tester.pumpAndSettle();
      }
    }

    await go('c', firstServer);
    await tester.tap(inPanel('Agent'));
    await tester.pumpAndSettle();
    await tester.tap(inPanel('2 reads'));
    await tester.pumpAndSettle();
    expect(inPanel('Read 1'), findsOneWidget);

    await go('other-room', firstServer);
    expect(inPanel('2 reads'), findsNothing);
    await go('c', secondServer);
    expect(inPanel('2 reads'), findsNothing);
    await go('c', firstServer, shared: true);
    await go('c', firstServer);
    expect(inPanel('Read 1'), findsOneWidget);
  });

  testWidgets('a new chat route dismisses the previous chat tool sheet', (
    tester,
  ) async {
    final repository = _ChatRepository();
    addTearDown(repository.updates.close);
    final router = GoRouter(
      initialLocation: '/conversations/c',
      routes: [
        GoRoute(
          path: '/conversations/:id',
          builder: (context, state) {
            final id = state.pathParameters['id']!;
            return ChatPage(key: ValueKey(id), id: id);
          },
        ),
      ],
    );
    addTearDown(router.dispose);
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          activeScopeProvider.overrideWithValue(
            const ServerScope(serverId: 's', userId: 'u', workspaceId: 'w'),
          ),
          activeWorkspaceProvider.overrideWithValue(
            Workspace({
              'id': 'w',
              'permissions': ['conversations.read'],
            }),
          ),
          onlineProvider.overrideWith((ref) => Stream.value(true)),
          conversationRepositoryProvider.overrideWith(
            (ref, scope) => repository,
          ),
          apiClientProvider.overrideWith((ref, server) => _ChatApi()),
        ],
        child: MaterialApp.router(
          routerConfig: router,
          theme: buildTheme(AppStyle.modern, Brightness.light),
        ),
      ),
    );
    final tool = LiveEvent({
      'turn_id': 't',
      'sequence': 1,
      'created_at': 1,
      'event': {
        'type': 'tool',
        'item_id': 'shell',
        'name': 'Bash',
        'state': 'finished',
        'output': {'text': 'original preview', 'truncated': true},
      },
    });
    Future<void> showRoom(String id) async {
      repository.updates.add(_view(id: id, events: [tool]));
      await tester.pumpAndSettle();
    }

    await showRoom('c');
    await tester.tap(find.byType(ToolRunStep));
    await tester.pumpAndSettle();
    await tester.tap(find.text('View full output'));
    await tester.pump();
    expect(repository.reads, [('c', 1)]);
    unawaited(router.push<void>('/conversations/other-room'));
    await tester.pumpAndSettle();
    expect(tester.widget<ChatPage>(find.byType(ChatPage)).id, 'other-room');
    await showRoom('other-room');
    repository.fullOutput.complete({
      'sequence': 1,
      'event': {
        'output': {'text': 'previous room full output'},
      },
    });
    await tester.pumpAndSettle();
    router.pop();
    await tester.pumpAndSettle();
    expect(tester.widget<ChatPage>(find.byType(ChatPage)).id, 'c');
    expect(find.byType(BottomSheet), findsNothing);
    expect(
      find.text('previous room full output', findRichText: true),
      findsNothing,
    );
    expect(repository.reads, [('c', 1)]);
  });

  testWidgets('a future usage reset uses a local date and time', (
    tester,
  ) async {
    await tester.pumpWidget(_app(repo, _screen()));
    final future = DateTime.now().add(const Duration(days: 2));
    ConversationView failure(int? seconds) => ConversationView(
      detail: ConversationDetail({
        'id': 'c',
        'state': 'active',
        'turns': [
          {
            'id': 't',
            'state': 'failed',
            'error': 'Usage limit reached',
            if (seconds != null) 'error_reset_at': seconds,
          },
        ],
      }),
    );
    await emit(tester, failure(future.millisecondsSinceEpoch ~/ 1000));
    final notice = find.textContaining('Available again at');
    final local = MaterialLocalizations.of(tester.element(notice));
    expect(notice, findsOneWidget);
    expect(
      tester.widget<Text>(notice).data,
      contains(
        '${local.formatShortDate(future)} '
        '${local.formatTimeOfDay(TimeOfDay.fromDateTime(future))}',
      ),
    );
    for (final seconds in [1, null]) {
      await emit(tester, failure(seconds));
      expect(notice, findsNothing);
      expect(find.text('Usage limit reached'), findsOneWidget);
    }
  });
  testWidgets('offline list handles errors, empty results and new searches', (
    tester,
  ) async {
    repo.listFailure = const ApiException(ApiErrorKind.network);
    await tester.pumpWidget(
      _app(repo, const ConversationListScreen(), online: false),
    );
    await tester.pumpAndSettle();
    expect(find.byType(ErrorState), findsOneWidget);
    repo.listFailure = null;
    repo.empty = true;
    await tester.tap(find.byType(AppButton));
    await tester.pumpAndSettle();
    expect(find.byType(EmptyState), findsOneWidget);
    repo.empty = false;
    await tester.enterText(find.byType(TextField), 'archive');
    await tester.pumpAndSettle();
    expect(repo.lastSearch, 'archive');
    expect(find.textContaining('long'), findsWidgets);
    expect(repo.pages, [1, 1, 1]);
  });
  testWidgets('permission gate skips list and room subscriptions', (
    tester,
  ) async {
    await tester.pumpWidget(
      _app(repo, const ConversationListScreen(), read: false),
    );
    await tester.pumpAndSettle();
    expect(repo.pages, isEmpty);
    await tester.pumpWidget(_app(repo, _screen(), read: false));
    await tester.pumpAndSettle();
    expect(repo.updates.hasListener, isFalse);
  });
}
