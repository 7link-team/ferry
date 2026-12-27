import 'dart:async';
import 'package:flutter/material.dart' hide Page;
import 'package:mobile_client/contracts/conversations.dart';
import 'package:mobile_client/features/conversations/ui/conversation_list_screen.dart';
import 'package:mobile_client/features/files/files.dart';
import 'package:mobile_client/features/knowledge/knowledge.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/contracts/providers.dart';
import 'package:mobile_client/contracts/storage.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/features/auth/login_screen.dart';
import 'package:mobile_client/features/servers/add_server_screen.dart';
import 'package:mobile_client/features/collaboration/collaboration.dart';
import 'package:mobile_client/features/workflow/workflow.dart';
import 'package:mobile_client/features/hosts/hosts.dart';
import 'package:mobile_client/features/alerts/alerts.dart';
import 'package:mobile_client/features/more/more_screen.dart';

class _Servers extends Fake implements ServerRepository {
  @override
  Stream<List<ServerProfile>> watch() => Stream.value([
    ServerProfile(
      id: 'other',
      name: 'Other',
      baseUrl: Uri.https('other.invalid'),
    ),
    ServerProfile(
      id: 's',
      name: 'Office',
      baseUrl: Uri.https('office.invalid', '/team'),
    ),
  ]);
}

Future<void> _export(
  ApiClient client,
  String path,
  String name, {
  required bool share,
}) async => fail('unexpected export');

class _Rooms extends Fake implements ConversationRepository {
  final _Client client;
  _Rooms(this.client);
  @override
  Future<Page<ConversationSummary>> list({
    int page = 1,
    String search = '',
    Map<String, String> filters = const {},
  }) async {
    client.reads++;
    return const Page(items: [], total: 0, page: 1);
  }
}

class _Client extends Fake implements ApiClient {
  int reads = 0;
  int count = 0;
  Completer<Json>? pending;
  @override
  Future<Json> get(
    String path, {
    Map<String, String>? query,
    bool userInitiated = false,
  }) async {
    reads++;
    if (pending != null) return pending!.future;
    return {
      'items': List.generate(
        count,
        (i) => {
          'id': '$i',
          'title': 'Record $i',
          'name': 'Record $i',
          'rule_name': 'Record $i',
        },
      ),
      'total': count,
    };
  }
}

class _Store extends Fake implements LocalStore {
  @override
  Future<void> writeDocument(
    String scope,
    String collection,
    String id,
    Json value,
  ) async {}
  @override
  Future<Json?> readDocument(
    String scope,
    String collection,
    String id,
  ) async => null;
}

const locale = Locale('ms', 'MY');
final t = const AppStrings(locale).t;

void main() {
  WidgetController.hitTestWarningShouldBeFatal = true;
  Future<_Client> show(
    WidgetTester tester,
    Widget screen, {
    AppStyle style = AppStyle.modern,
    Brightness brightness = Brightness.light,
    bool online = true,
    bool allowed = true,
    int count = 0,
  }) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(320, 720);
    addTearDown(tester.view.reset);
    final client = _Client()..count = count;
    await tester.pumpWidget(
      ProviderScope(
        key: UniqueKey(),
        overrides: [
          serverRepositoryProvider.overrideWithValue(_Servers()),
          activeScopeProvider.overrideWithValue(
            screen is MoreScreen
                ? null
                : const ServerScope(
                    serverId: 's',
                    userId: 'u',
                    workspaceId: 'w',
                  ),
          ),
          activeWorkspaceProvider.overrideWithValue(
            Workspace({
              'id': 'w',
              'permissions': allowed
                  ? [
                      'collaboration.read',
                      'conversations.read',
                      'collaboration.create',
                      'workflows.read',
                      'pipelines.read',
                      'hosts.read',
                      'alerts.read',
                    ]
                  : [],
            }),
          ),
          onlineProvider.overrideWith((ref) => Stream.value(online)),
          conversationRepositoryProvider.overrideWith(
            (ref, scope) => _Rooms(client),
          ),
          apiClientProvider.overrideWith((ref, id) => client),
          localStoreProvider.overrideWithValue(_Store()),
        ],
        child: MaterialApp(
          theme: buildTheme(style, brightness),
          locale: locale,
          supportedLocales: AppStrings.supportedLocales,
          localizationsDelegates: GlobalMaterialLocalizations.delegates,
          builder: (context, child) => MediaQuery(
            data: MediaQuery.of(
              context,
            ).copyWith(textScaler: const TextScaler.linear(2)),
            child: child!,
          ),
          home: screen,
        ),
      ),
    );
    await tester.pumpAndSettle();
    return client;
  }

  testWidgets(
    'login identifies only the requested server and URL input gives a scheme',
    (tester) async {
      await show(tester, const LoginScreen(serverId: 's'));
      expect(find.textContaining('office.invalid/team'), findsOneWidget);
      expect(find.textContaining('other.invalid'), findsNothing);
      await show(tester, const AddServerScreen());
      expect(
        tester.widget<TextField>(find.byType(TextField)).decoration!.hintText,
        contains('https://'),
      );
    },
  );
  for (final screen in const [
    CollaborationScreen(),
    FilesScreen(exportFile: _export),
    KnowledgeScreen(exportFile: _export),
    WorkflowScreen(),
    HostsScreen(),
    AlertsScreen(),
  ]) {
    testWidgets(
      '${screen.runtimeType} has a labelled refresh in its header and refreshes an empty list by drag',
      (tester) async {
        final client = await show(tester, screen);
        final action = find.descendant(
          of: find.byType(AppBar),
          matching: find.byTooltip(t('common.refresh')),
        );
        expect(action, findsOneWidget);
        final button = find.ancestor(
          of: action,
          matching: find.byType(IconButton),
        );
        expect(tester.getSize(button).shortestSide, greaterThanOrEqualTo(44));
        final before = client.reads;
        await tester.tap(action);
        await tester.pumpAndSettle();
        expect(client.reads, before + 1);
        await tester.drag(find.byType(ListView).first, const Offset(0, 400));
        await tester.pumpAndSettle();
        expect(client.reads, before + 2);
        await tester.pumpWidget(const SizedBox.shrink());
        expect(tester.takeException(), isNull);
      },
    );
  }
  testWidgets('empty conversations refresh without creating a conversation', (
    tester,
  ) async {
    final client = await show(tester, const ConversationListScreen());
    final before = client.reads;
    await tester.tap(find.byTooltip(t('common.refresh')));
    await tester.pumpAndSettle();
    expect(client.reads, before + 1);
    await tester.drag(find.byType(CustomScrollView), const Offset(0, 400));
    await tester.pumpAndSettle();
    expect(client.reads, before + 2);
  });
  testWidgets('long file lists keep refresh visible and build rows lazily', (
    tester,
  ) async {
    await show(tester, const FilesScreen(exportFile: _export), count: 205);
    expect(find.text('Record 204'), findsNothing);
    final list = find
        .descendant(
          of: find.byType(ListView),
          matching: find.byType(Scrollable),
        )
        .first;
    await tester.scrollUntilVisible(
      find.text('Record 204'),
      450,
      scrollable: list,
      maxScrolls: 100,
    );
    await tester.pumpAndSettle();
    expect(find.text('Record 204'), findsOneWidget);
    expect(find.byTooltip(t('common.refresh')).hitTestable(), findsOneWidget);
  });
  testWidgets(
    'loading disables the header action and an error can be retried',
    (tester) async {
      final client = await show(tester, const FilesScreen(exportFile: _export));
      final pending = client.pending = Completer<Json>();
      final action = find.byTooltip(t('common.refresh'));
      await tester.tap(action);
      await tester.pump();
      expect(find.byType(LinearProgressIndicator), findsOneWidget);
      expect(
        tester
            .widget<IconButton>(
              find.ancestor(of: action, matching: find.byType(IconButton)),
            )
            .onPressed,
        isNull,
      );
      pending.completeError(const ApiException(ApiErrorKind.timeout));
      await tester.pumpAndSettle();
      expect(find.text(t('mobile.timeout')), findsOneWidget);
      client.pending = null;
      await tester.tap(action);
      await tester.pumpAndSettle();
      expect(find.text(t('mobile.noResults')), findsOneWidget);
    },
  );
  testWidgets('restricted and offline feeds keep a single status', (
    tester,
  ) async {
    final client = await show(
      tester,
      const CollaborationScreen(),
      allowed: false,
    );
    expect(client.reads, 0);
    expect(find.text(t('mobile.forbidden')), findsOneWidget);
    await show(tester, const CollaborationScreen(), online: false);
    expect(find.text(t('mobile.offline')), findsOneWidget);
  });
  testWidgets('settings groups and long labels fit in both palettes', (
    tester,
  ) async {
    for (final style in AppStyle.values) {
      for (final brightness in Brightness.values) {
        await show(
          tester,
          MoreScreen(
            overflow: [
              AppTab(
                id: 'a',
                label: 'Long ' * 12,
                icon: Icons.folder,
                available: true,
                permitted: true,
              ),
            ],
            onSelected: (_) {},
            onSwitchWorkspace: () {},
            version: '1',
          ),
          style: style,
          brightness: brightness,
        );
        await tester.scrollUntilVisible(find.text(t('mobile.appearance')), 200);
        expect(find.byType(AppCard), findsAtLeastNWidgets(2));
        expect(tester.takeException(), isNull);
      }
    }
  });
}
