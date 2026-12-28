import 'dart:async';
import 'package:flutter/material.dart' hide Page;
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/conversations.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/contracts/providers.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/features/pending/inbox_screen.dart';
import 'package:mobile_client/features/more/more_screen.dart';

const scope = ServerScope(serverId: 's', userId: '1', workspaceId: '2');
const workspace = Workspace({
  'id': '2',
  'name': 'Space',
  'permissions': ['conversations.read'],
});

class Backend extends Fake implements InboxRepository {
  final events = StreamController<Inbox>.broadcast();
  Inbox value = const Inbox({});
  ApiException? failure;
  int reads = 0;
  @override
  Stream<Inbox> watch() => events.stream;
  @override
  Future<void> refresh() async {
    reads++;
    if (failure != null) throw failure!;
    events.add(value);
  }
}

class Chats extends Fake implements ConversationRepository {
  final calls = <String>[];
  final instructions = <String>[];
  final nativeReplies = <List<Json>>[];
  bool lost = false;
  bool alreadyAnswered = false;
  bool busy = false;
  ApiException? approvalError;
  @override
  Future<void> decide(
    String conversationId,
    String turnId,
    String requestId, {
    required bool allow,
    String instruction = '',
  }) async {
    calls.add('$conversationId/$turnId/$requestId/$allow');
    instructions.add(instruction);
    if (approvalError != null) throw approvalError!;
    if (lost) {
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
    calls.add('$action/$optionId/$answer');
    if (nativeAnswers != null) nativeReplies.add(nativeAnswers);
    if (busy) {
      throw const ApiException(
        ApiErrorKind.conflict,
        code: 'conversation_busy',
      );
    }
    if (alreadyAnswered) {
      throw const ApiException(
        ApiErrorKind.conflict,
        code: 'question_answered',
      );
    }
  }

  @override
  Future<void> resolveDecision(
    String conversationId,
    String turnId,
    String requestId, {
    required String action,
  }) async {
    calls.add(action);
  }

  @override
  Future<Page<ConversationSummary>> list({
    int page = 1,
    String search = '',
    Map<String, String> filters = const {},
  }) async => const Page(
    items: [
      ConversationSummary({'id': '7', 'title': 'Room', 'pending': 2}),
      ConversationSummary({'id': '8', 'title': 'Other', 'pending': 0}),
    ],
    total: 2,
    page: 1,
  );
}

class Client extends Fake implements ApiClient {
  final writes = <(String, String, Object?)>[];
  @override
  Future<Json> send(
    String method,
    String path, {
    Object? body,
    Map<String, String>? query,
  }) async {
    writes.add((method, path, body));
    return {};
  }
}

class Servers extends Fake implements ServerRepository {
  @override
  Stream<List<ServerProfile>> watch() => Stream.value([
    ServerProfile(id: 's', name: 'Node', baseUrl: Uri.https('example.org')),
  ]);
}

class Auth extends Fake implements AuthRepository {
  final exits = <String>[];
  @override
  SessionState current(String serverId) => const SessionActive(
    Identity({
      'user': {'id': '1', 'name': 'Pat'},
      'workspaces': [
        {'id': '2'},
        {'id': '3'},
      ],
    }),
  );
  @override
  Stream<SessionState> watch(String serverId) =>
      Stream.value(current(serverId));
  @override
  Future<void> logout(String serverId) async {
    exits.add(serverId);
  }
}

class Drafts extends Fake implements DraftStore {
  Drafts(this.count);
  final int count;
  @override
  Future<int> unsentCount() async => count;
}

Json item(String kind, List<String> actions, {String id = '10'}) => {
  'conversation_title': 'Room $id',
  'conversation_id': id,
  'turn_id': '9',
  'request_id': 'q',
  'kind': kind,
  'actions': actions,
  'host_id': '42',
  'input': {
    'command': 'echo hello',
    'environment': 'stage',
    'question': 'Which?',
    'options': [
      {'id': 'a', 'label': 'Alpha'},
    ],
  },
};
void main() {
  // A tap that lands on another widget must fail the test, not pass silently.
  WidgetController.hitTestWarningShouldBeFatal = true;
  late Backend backend;
  late Chats chats;
  late Client client;
  late Auth auth;
  setUp(() {
    backend = Backend();
    chats = Chats();
    client = Client();
    auth = Auth();
    addTearDown(backend.events.close);
  });
  Future<void> show(
    WidgetTester tester, {
    List<Json> items = const [],
    bool online = true,
    Widget? screen,
    bool small = false,
    bool allowed = true,
    double? scale,
  }) async {
    if (small) {
      await tester.binding.setSurfaceSize(const Size(320, 700));
      addTearDown(() => tester.binding.setSurfaceSize(null));
    }
    backend.value = Inbox({'items': items});
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          activeScopeProvider.overrideWithValue(scope),
          activeWorkspaceProvider.overrideWithValue(
            allowed ? workspace : const Workspace({'id': '2'}),
          ),
          onlineProvider.overrideWith((ref) => Stream.value(online)),
          inboxRepositoryProvider(scope).overrideWithValue(backend),
          conversationRepositoryProvider(scope).overrideWithValue(chats),
          apiClientProvider('s').overrideWithValue(client),
          authRepositoryProvider.overrideWithValue(auth),
          serverRepositoryProvider.overrideWithValue(Servers()),
          draftStoreProvider.overrideWith(
            (ref, s) => Drafts(s.workspaceId == '3' ? 1 : 0),
          ),
        ],
        child: MaterialApp(
          theme: buildTheme(AppStyle.modern, Brightness.light),
          supportedLocales: AppStrings.supportedLocales,
          localizationsDelegates: GlobalMaterialLocalizations.delegates,
          locale: small ? const Locale('ms', 'MY') : const Locale('en', 'US'),
          builder: (context, child) => MediaQuery(
            data: MediaQuery.of(
              context,
            ).copyWith(textScaler: TextScaler.linear(scale ?? (small ? 2 : 1))),
            child: child!,
          ),
          home: screen ?? InboxScreen(onResume: (_) async => false),
        ),
      ),
    );
    await tester.pumpAndSettle();
  }

  Future<void> tap(WidgetTester tester, String label) async {
    final target = find.text(label).last;
    await tester.ensureVisible(target);
    await tester.pumpAndSettle();
    await tester.tap(target);
    await tester.pumpAndSettle();
  }

  testWidgets('merged requests expand and each group starts at three', (
    tester,
  ) async {
    await show(
      tester,
      items: [
        item('approval', ['allow']),
        item('question', ['continue']),
        for (var i = 11; i < 14; i++) item('approval', ['deny'], id: '$i'),
      ],
    );
    expect(find.text('+1'), findsOneWidget);
    expect(find.text('Room 13'), findsNothing);
    await tap(tester, 'Show more');
    expect(find.text('Room 13'), findsOneWidget);
    await tap(tester, 'Room 10');
    expect(find.text('Which?'), findsOneWidget);
    expect(find.text('Allow'), findsOneWidget);
    expect(find.text('Deny'), findsNothing);
  });
  testWidgets(
    'a repeated poll keeps an open request usable, a change does not',
    (tester) async {
      Json question() => item('question', ['continue']);
      await show(tester, items: [question()]);
      await tap(tester, 'Room 10');
      backend.events.add(
        Inbox({
          'items': [question()],
        }),
      );
      await tester.pumpAndSettle();
      await tap(tester, 'Alpha');
      await tap(tester, 'Submit');
      expect(chats.calls, hasLength(1));

      await tap(tester, 'Room 10');
      backend.events.add(const Inbox({'items': []}));
      await tester.pumpAndSettle();
      expect(find.text('Submit'), findsNothing);
      expect(chats.calls, hasLength(1));
    },
  );
  testWidgets('a half written answer survives other requests and a refusal', (
    tester,
  ) async {
    Json question() => item('question', ['continue']);
    await show(tester, items: [question()]);
    await tap(tester, 'Room 10');
    final field = find.byType(TextField);
    await tester.enterText(field, 'Half written');
    String text() => tester.widget<TextField>(field).controller!.text;

    // Another conversation asks for something meanwhile.
    backend.value = Inbox({
      'items': [
        question(),
        {
          ...item('approval', ['allow']),
          'conversation_id': '11',
          'conversation_title': 'Room 11',
          'request_id': 'other',
        },
      ],
    });
    backend.events.add(backend.value);
    await tester.pumpAndSettle();
    expect(text(), 'Half written');

    chats.busy = true;
    await tap(tester, 'Submit');
    expect(chats.calls, ['continue/null/Half written']);
    expect(text(), 'Half written');

    // A plain refusal can be sent again without typing it again.
    chats.busy = false;
    await tap(tester, 'Submit');
    expect(chats.calls, hasLength(2));
    expect(field, findsNothing);

    await tap(tester, 'Room 10');
    await tester.enterText(field, 'Too late');
    backend.events.add(const Inbox({'items': []}));
    await tester.pumpAndSettle();
    expect(text(), 'Too late');
    expect(find.text('Already answered'), findsOneWidget);
    expect(find.text('Submit'), findsNothing);
    await tap(tester, 'Close');
    expect(field, findsNothing);
    expect(chats.calls, hasLength(2));
  });
  testWidgets('question selection never sends until submit', (tester) async {
    await show(
      tester,
      items: [
        item('question', ['continue']),
      ],
    );
    await tap(tester, 'Room 10');
    await tap(tester, 'Alpha');
    expect(chats.calls, isEmpty);
    await tap(tester, 'Submit');
    expect(chats.calls, ['continue/a/']);
  });
  testWidgets(
    'native question sheet sends every reply and keeps refused text',
    (tester) async {
      tester.view.physicalSize = const Size(320, 700);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      chats.alreadyAnswered = true;
      await show(
        tester,
        scale: 2,
        items: [
          {
            ...item('question', ['continue']),
            'input': {
              'questions': [
                {
                  'header': 'Destination',
                  'question': 'Which destination?',
                  'options': [
                    {'label': 'One'},
                    {'label': 'Two'},
                  ],
                },
                {
                  'header': 'Checks',
                  'question': 'Which checks?',
                  'multiSelect': true,
                  'options': [
                    {'label': 'Short'},
                    {'label': 'Full'},
                  ],
                },
                {
                  'header': 'Notes',
                  'question': 'Anything else?',
                  'options': [],
                },
              ],
            },
          },
        ],
      );
      await tap(tester, 'Room 10');
      await tap(tester, 'One');
      await tap(tester, 'Two');
      await tap(tester, 'Short');
      await tap(tester, 'Full');
      final field = find.byType(TextField).at(1);
      await tester.ensureVisible(field);
      await tester.enterText(field, '  Keep this text  ');
      tester.view.viewInsets = const FakeViewPadding(bottom: 250);
      await tester.pumpAndSettle();
      final submit = find.widgetWithText(FilledButton, 'Submit');
      expect(tester.getBottomLeft(submit).dy, lessThanOrEqualTo(450));
      expect(tester.getSize(submit).height, greaterThanOrEqualTo(48));
      await tap(tester, 'Submit');
      expect(chats.nativeReplies, [
        [
          {
            'options': [1],
            'text': '',
          },
          {
            'options': [0, 1],
            'text': '  Keep this text  ',
          },
          {'options': [], 'text': ''},
        ],
      ]);
      expect(
        tester.widget<TextField>(field).controller!.text,
        '  Keep this text  ',
      );
      expect(find.text('Already answered'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );
  testWidgets('an approval shows readable names, not protocol ones', (
    tester,
  ) async {
    await show(
      tester,
      items: [
        {
          ...item('approval', ['allow']),
          'tool': 'item/commandExecution/requestApproval',
          'host_name': 'Build machine',
        },
      ],
    );
    expect(find.textContaining('requestApproval'), findsNothing);
    expect(find.textContaining('· Command'), findsOneWidget);
    await tap(tester, 'Room 10');
    expect(find.text('Build machine'), findsOneWidget);
    expect(find.text('42'), findsNothing);
    // Only the label above the command itself.
    expect(find.text('Command'), findsOneWidget);
  });
  testWidgets('a request opens with its button in view', (tester) async {
    tester.view.physicalSize = const Size(393, 851);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await show(
      tester,
      items: [
        item('question', ['continue']),
      ],
    );
    await tap(tester, 'Room 10');
    expect(tester.getBottomLeft(find.text('Submit')).dy, lessThan(851));
  });
  testWidgets('lost response refreshes without replay', (tester) async {
    chats.lost = true;
    await show(
      tester,
      items: [
        item('approval', ['allow']),
      ],
    );
    await tap(tester, 'Room 10');
    expect(find.text('echo hello'), findsOneWidget);
    expect(find.text('stage'), findsOneWidget);
    expect(find.text('42'), findsOneWidget);
    final before = backend.reads;
    await tap(tester, 'Allow');
    expect(backend.reads, greaterThan(before));
    expect(chats.calls, ['10/9/q/true']);
    expect(find.textContaining('No response'), findsWidgets);
  });
  testWidgets('inbox retains approval notes and submits only on a decision', (
    tester,
  ) async {
    chats.approvalError = const ApiException(ApiErrorKind.unavailable);
    await show(
      tester,
      items: [
        item('approval', ['allow', 'deny']),
      ],
    );
    await tap(tester, 'Room 10');
    final field = find.widgetWithText(TextFormField, 'Or type your own');
    await tester.ensureVisible(field);
    await tester.enterText(field, ' Use staging ');
    await tester.pumpAndSettle();
    expect(chats.calls, isEmpty);
    await tap(tester, 'Deny');
    expect(find.text(' Use staging '), findsOneWidget);
    chats.approvalError = null;
    await tap(tester, 'Deny');
    expect(chats.calls, ['10/9/q/false', '10/9/q/false']);
    expect(chats.instructions, ['Use staging', 'Use staging']);
  });
  for (final sent in [true, false]) {
    testWidgets('resume records only after conversation sent=$sent', (
      tester,
    ) async {
      await show(
        tester,
        items: [
          item('ended_approval', ['resumed']),
        ],
        screen: InboxScreen(
          onResume: (id) async {
            expect(id, '10');
            expect(chats.calls, isEmpty);
            return sent;
          },
        ),
      );
      await tap(tester, 'Room 10');
      await tap(tester, 'Open conversation');
      expect(chats.calls, sent ? ['resumed'] : isEmpty);
    });
  }
  testWidgets('group proposal shows agent and human names from the inbox API', (
    tester,
  ) async {
    await show(
      tester,
      items: [
        {
          'kind': 'action_card',
          'conversation_id': '10',
          'conversation_title': 'Room 10',
          'turn_id': '9',
          'request_id': 'q',
          'created_at': 0,
          'approximate': false,
          'host_id': null,
          'actions': ['submit', 'reject'],
          'reason': null,
          'card_id': '71',
          'title': 'Release coordination',
          'targets': [
            {'id': '13', 'revision_id': '4', 'name': 'Release agent'},
          ],
          'members': ['Alex Chen', 'Sam Lee'],
        },
      ],
    );
    await tap(tester, 'Room 10');
    expect(find.text('Release coordination'), findsOneWidget);
    expect(find.text('Release agent'), findsOneWidget);
    expect(find.text('Alex Chen'), findsOneWidget);
    expect(find.text('Sam Lee'), findsOneWidget);
    expect(client.writes, isEmpty);
  });
  testWidgets(
    'group proposal feedback sends independently and keeps decisions',
    (tester) async {
      await show(
        tester,
        items: [
          {
            ...item('action_card', ['reject', 'feedback']),
            'card_id': '71',
          },
        ],
      );
      await tap(tester, 'Room 10');
      final field = find.widgetWithText(TextFormField, 'Or type your own');
      await tester.ensureVisible(field);
      await tester.enterText(field, ' Try a smaller group ');
      await tester.pumpAndSettle();

      await tap(tester, 'Send feedback to the agent');
      final (method, path, body) = client.writes.single;
      expect(method, 'POST');
      expect(path, '/workspaces/2/conversations/10/action-cards/71/feedback');
      expect(body, {'text': 'Try a smaller group'});
      expect(find.text('Feedback submitted.'), findsOneWidget);
      expect(find.text('Decline'), findsOneWidget);
      expect(find.text('Create group chat'), findsNothing);
    },
  );
  testWidgets('card and reminder use exact server actions and version', (
    tester,
  ) async {
    await show(
      tester,
      items: [
        {
          ...item('action_card', ['reject']),
          'card_id': '71',
        },
        {
          ...item('reminder', ['complete'], id: '11'),
          'reminder_id': '72',
          'version': 3,
        },
      ],
    );
    await tap(tester, 'Room 10');
    expect(find.text('Submit'), findsNothing);
    await tap(tester, 'Decline');
    await tap(tester, 'Room 11');
    await tap(tester, 'Mark done');
    expect(client.writes.length, 2);
    expect(client.writes.first.$1, 'POST');
    expect(
      client.writes.first.$2,
      '/workspaces/2/conversations/10/action-cards/71/decisions',
    );
    expect(client.writes.first.$3, {'submit': false});
    expect(client.writes.last.$1, 'PATCH');
    expect(
      client.writes.last.$2,
      '/workspaces/2/conversations/11/reminders/72',
    );
    expect(client.writes.last.$3, {'operation': 'complete', 'version': 3});
  });
  testWidgets('no actions explains the lock', (tester) async {
    await show(
      tester,
      items: [
        {...item('question', []), 'reason': 'turn_active'},
      ],
    );
    await tap(tester, 'Room 10');
    expect(find.text('You can answer when this turn ends.'), findsOneWidget);
    expect(find.text('Submit'), findsNothing);
  });
  testWidgets('legacy lists rooms without personal count', (tester) async {
    backend.failure = const ApiException(ApiErrorKind.notFound, status: 404);
    await show(tester);
    expect(find.textContaining('out of date'), findsOneWidget);
    expect(find.text('Room'), findsOneWidget);
    expect(find.text('Other'), findsNothing);
  });
  testWidgets('legacy data from the repository shows the upgrade hint', (
    tester,
  ) async {
    await show(tester);
    // What LiveInboxRepository really emits for a server without /inbox.
    backend.events.add(
      const Inbox({
        'legacy': true,
        'conversations': [
          {'id': '10', 'title': 'Room', 'pending': 2},
        ],
        'items': [],
        'running': [],
        'failed': [],
      }),
    );
    await tester.pumpAndSettle();
    expect(find.textContaining('out of date'), findsOneWidget);
    expect(find.text('Room'), findsOneWidget);
    expect(find.text("You're all caught up"), findsNothing);
  });
  testWidgets('no permission never loads private items', (tester) async {
    await show(tester, allowed: false);
    expect(backend.reads, 0);
    expect(find.text('You do not have access.'), findsOneWidget);
  });
  testWidgets('empty inbox keeps server state visible', (tester) async {
    await show(tester);
    expect(find.text("You're all caught up"), findsOneWidget);
    await tester.scrollUntilVisible(find.text('Node'), 150);
    expect(find.text('Online'), findsOneWidget);
  });
  testWidgets('read failure can be retried without a write', (tester) async {
    backend.failure = const ApiException(ApiErrorKind.server);
    await show(tester);
    expect(find.text('Service unavailable'), findsWidgets);
    backend.failure = null;
    await tap(tester, 'Retry');
    expect(find.text("You're all caught up"), findsOneWidget);
    expect(chats.calls, isEmpty);
  });
  testWidgets('fast double tap dispatches once', (tester) async {
    await show(
      tester,
      items: [
        item('approval', ['deny']),
      ],
    );
    await tap(tester, 'Room 10');
    final action = find.text('Deny');
    await tester.ensureVisible(action);
    await tester.pumpAndSettle();
    final button = tester.widget<OutlinedButton>(
      find.widgetWithText(OutlinedButton, 'Deny'),
    );
    button.onPressed!();
    button.onPressed!();
    await tester.pumpAndSettle();
    expect(chats.calls, ['10/9/q/false']);
  });
  testWidgets('offline blocks writes', (tester) async {
    await show(tester, online: false);
    backend.events.add(
      Inbox({
        'items': [
          item('approval', ['allow']),
        ],
      }),
    );
    await tester.pumpAndSettle();
    await tap(tester, 'Room 10');
    expect(
      tester
          .widget<FilledButton>(find.widgetWithText(FilledButton, 'Allow'))
          .onPressed,
      isNull,
    );
  });
  testWidgets('narrow large text with 220 requests', (tester) async {
    await show(
      tester,
      small: true,
      items: [
        for (var i = 0; i < 220; i++)
          {
            ...item('approval', ['deny'], id: '$i'),
            'conversation_title': 'X' * 500,
          },
      ],
    );
    expect(tester.takeException(), isNull);
  });
  testWidgets('other workspace draft requires confirmation', (tester) async {
    await show(
      tester,
      screen: MoreScreen(
        overflow: const [],
        onSelected: (_) {},
        onSwitchWorkspace: () {},
        version: '2',
      ),
    );
    await tester.scrollUntilVisible(find.text('Sign out'), 150);
    await tap(tester, 'Sign out');
    expect(auth.exits, isEmpty);
    expect(find.textContaining('unsent drafts'), findsOneWidget);
    await tap(tester, 'Confirm');
    expect(auth.exits, ['s']);
  });
  testWidgets(
    'overflow keeps caller order and filters unavailable entries at large scale',
    (tester) async {
      final selected = <String>[];
      await show(
        tester,
        small: true,
        online: false,
        screen: MoreScreen(
          overflow: [
            const AppTab(
              id: 'x',
              label: 'Hidden',
              icon: Icons.folder,
              available: true,
              permitted: false,
            ),
            for (var i = 0; i < 220; i++)
              AppTab(
                id: '$i',
                label: i == 2 ? 'Z' * 300 : 'Tab $i',
                icon: Icons.folder,
                available: true,
                permitted: true,
              ),
          ],
          onSelected: selected.add,
          onSwitchWorkspace: () {},
          version: '2',
        ),
      );
      expect(find.text('Hidden'), findsNothing);
      expect(find.byType(ConnectionBanner), findsOneWidget);
      expect(
        tester.getTopLeft(find.text('Tab 0')).dy,
        lessThan(tester.getTopLeft(find.text('Tab 1')).dy),
      );
      await tap(tester, 'Tab 1');
      expect(selected, ['1']);
      expect(tester.takeException(), isNull);
    },
  );
}
