import 'package:flutter/material.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/providers.dart';
import 'package:mobile_client/contracts/storage.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/features/collaboration/work_data.dart';
import 'package:mobile_client/features/collaboration/work_ui.dart';
import 'package:mobile_client/features/collaboration/collaboration.dart';
import 'package:mobile_client/features/files/files.dart';
import 'package:mobile_client/features/knowledge/knowledge.dart';

const scope = ServerScope(serverId: 'a', userId: '99', workspaceId: '7');

class Memory implements LocalStore {
  final rows = <(String, String, String), Json>{};
  @override
  Future<Json?> readDocument(String s, String c, String id) async =>
      rows[(s, c, id)];
  @override
  Future<void> writeDocument(String s, String c, String id, Json value) async {
    rows[(s, c, id)] = value;
  }

  @override
  Future<void> deleteDocument(String s, String c, String id) async {
    rows.remove((s, c, id));
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class Client implements ApiClient {
  Json result = {};
  Object? failure;
  final reads = <(String, Map<String, String>?)>[];
  final writes = <(String, String, Object?)>[];
  @override
  Future<Json> get(
    String path, {
    Map<String, String>? query,
    bool userInitiated = false,
  }) async {
    reads.add((path, query));
    if (failure != null) throw failure!;
    return result;
  }

  @override
  Future<Json> send(
    String method,
    String path, {
    Object? body,
    Map<String, String>? query,
  }) async {
    writes.add((method, path, body));
    if (failure != null) throw failure!;
    return result;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  late Client api;
  late Memory store;
  late WorkRepository repo;
  setUp(() {
    api = Client();
    store = Memory();
    repo = WorkRepository(api, store, scope);
  });
  test(
    'mine filters, server paging, cached age and account isolation',
    () async {
      api.result = {
        'total': 201,
        'items': [
          {'id': '123', 'status': 'review'},
          {'id': '2', 'status': 'done'},
        ],
      };
      final page = await repo.items(mine: true, query: 'abc', cursor: '2');
      expect(page.rows.single.id, '123');
      expect(page.next, '3');
      expect(api.reads.single.$1, '/workspaces/7/work-items');
      expect(api.reads.single.$2, containsPair('assignee_id', '99'));
      expect(api.reads.single.$2, containsPair('page', '2'));
      expect(api.reads.single.$2, containsPair('q', 'abc'));
      api.failure = const ApiException(ApiErrorKind.network);
      expect(
        (await repo.items(mine: true, query: 'abc', cursor: '2')).cachedAt,
        isNotNull,
      );
      await expectLater(
        repo.items(mine: true, query: 'xyz', cursor: '2'),
        throwsA(isA<ApiException>()),
      );
      await expectLater(
        WorkRepository(
          api,
          store,
          const ServerScope(serverId: 'b', userId: '99', workspaceId: '7'),
        ).items(mine: true, query: 'abc', cursor: '2'),
        throwsA(isA<ApiException>()),
      );
      api.failure = const ApiException(ApiErrorKind.forbidden);
      await expectLater(
        repo.items(mine: true, query: 'abc', cursor: '2'),
        throwsA(isA<ApiException>()),
      );
      expect(store.rows, isEmpty);
    },
  );
  test('only explicit server moves, no replay of ambiguous writes', () async {
    final item = WorkItem({
      'id': '55',
      'status': 'todo',
      'next': [
        {'key': 'qa', 'name': 'QA', 'category': 'review'},
      ],
    });
    await expectLater(repo.move(item, 'closed'), throwsArgumentError);
    expect(api.writes, isEmpty);
    api.failure = const ApiException(
      ApiErrorKind.timeout,
      maybeDelivered: true,
    );
    await expectLater(repo.move(item, 'qa'), throwsA(isA<ApiException>()));
    expect(api.writes.single.$2, '/workspaces/7/work-items/55/transition');
    expect(api.writes.single.$3, {'to': 'qa'});
  });
  test('create trims input and requires defect severity', () async {
    await expectLater(
      repo.create('task', ' ', '', 'medium', ''),
      throwsArgumentError,
    );
    await expectLater(
      repo.create('defect', 'bug', '', 'medium', ''),
      throwsArgumentError,
    );
    api.result = {'id': '8'};
    expect(
      (await repo.create('defect', ' bug ', 'body', 'medium', 'major')).id,
      '8',
    );
    expect(api.writes.single.$3, {
      'title': 'bug',
      'description': 'body',
      'kind': 'defect',
      'priority': 'medium',
      'severity': 'major',
    });
  });
  test('file cursor, knowledge search and key result progress', () async {
    api.result = {
      'items': [
        {'id': '9', 'name': 'a.md', 'kind': 'file'},
      ],
      'next_after': '19',
    };
    expect((await repo.files('4', '10')).next, '19');
    expect(api.reads.last.$1, '/workspaces/7/files/4/items');
    expect(api.reads.last.$2, containsPair('after', '10'));
    api.result = {
      'items': [
        {'id': '10', 'parent_id': '8', 'title': 'A'},
      ],
    };
    expect((await repo.documents('A')).rows.single.id, '10');
    expect(api.reads.last.$1, '/workspaces/7/knowledge-search');
    expect(api.reads.last.$2, {'q': 'A', 'limit': '50'});
    api.result = {
      'items': [
        {
          'progress': {'percent': '103.75'},
        },
      ],
      'total': 1,
    };
    expect((await repo.goals('5', null)).rows.single.percent, '103.75');
    expect(api.reads.last.$1, '/workspaces/7/okr-objectives/5/key-results');
  });
  test(
    'long documents keep every Unicode character across rendering chunks',
    () {
      final text = 'a' * 131071 + '😀${'b' * 200000}';
      final parts = readingBlocks(text).toList();
      expect(parts.join(), text);
      for (final part in parts) {
        expect(part.length <= 131072, true);
        expect(part.runes.contains(0xd83d), false);
      }
    },
  );
  test('attachments accept only local workspace file routes', () {
    final links = attachmentsIn(
      '[a](/api/workspaces/7/files/1/content) ![b](/api/workspaces/7/collaboration-files/2) [c](/api/workspaces/8/files/3/content) [d](https://example.invalid/api/workspaces/7/files/4/content)',
      scope,
    );
    expect(links.length, 2);
    expect(links.first.id, '1');
    expect(links.first.attachment, false);
    expect(links.last.id, '2');
    expect(links.last.attachment, true);
  });
  test(
    'offline writes and read-only goal changes never reach the server',
    () async {
      final offline = WorkRepository(api, store, scope, online: false);
      await expectLater(
        offline.create('task', 'x', '', 'medium', ''),
        throwsA(isA<ApiException>()),
      );
      await expectLater(
        repo.move(
          WorkItem({
            'id': '5',
            'kind': 'goal',
            'next': [
              {'key': 'done'},
            ],
          }),
          'done',
        ),
        throwsArgumentError,
      );
      expect(api.writes, isEmpty);
    },
  );
  Future<void> exportFile(
    ApiClient client,
    String path,
    String name, {
    required bool share,
  }) async {
    fail('unexpected export');
  }

  for (final screen in <Widget>[
    const CollaborationScreen(),
    FilesScreen(exportFile: exportFile),
    KnowledgeScreen(exportFile: exportFile),
    WorkItemScreen(id: '1', exportFile: exportFile),
  ]) {
    Future<void> mount(WidgetTester tester, {bool permitted = true}) async {
      tester.view.physicalSize = const Size(320, 640);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            activeScopeProvider.overrideWithValue(scope),
            activeWorkspaceProvider.overrideWithValue(
              Workspace({'id': '7', 'permissions': ifPermitted(permitted)}),
            ),
            localStoreProvider.overrideWithValue(store),
            apiClientProvider('a').overrideWithValue(api),
            onlineProvider.overrideWith((_) => Stream.value(true)),
          ],
          child: MaterialApp(
            theme: buildTheme(AppStyle.modern, Brightness.light),
            locale: const Locale('ms', 'MY'),
            supportedLocales: AppStrings.supportedLocales,
            localizationsDelegates: GlobalMaterialLocalizations.delegates,
            builder: (context, child) => MediaQuery(
              data: MediaQuery.of(
                context,
              ).copyWith(textScaler: TextScaler.linear(2)),
              child: child!,
            ),
            home: screen,
          ),
        ),
      );
      await tester.pumpAndSettle();
    }

    for (final kind in [
      ApiErrorKind.network,
      ApiErrorKind.server,
      ApiErrorKind.forbidden,
    ]) {
      testWidgets('${screen.runtimeType} ${kind.name} feedback', (
        tester,
      ) async {
        api.failure = ApiException(kind);
        await mount(tester);
        final key = switch (kind) {
          ApiErrorKind.network => 'mobile.offline',
          ApiErrorKind.forbidden => 'mobile.forbidden',
          _ => 'mobile.unavailable',
        };
        await tester.scrollUntilVisible(
          find.text(const AppStrings(Locale('ms', 'MY')).t(key)),
          200,
          scrollable: find.byType(Scrollable).first,
        );
        expect(tester.takeException(), isNull);
        expect(api.writes, isEmpty);
      });
    }
    testWidgets('${screen.runtimeType} permission gate', (tester) async {
      await mount(tester, permitted: false);
      expect(api.reads, isEmpty);
      expect(
        find.text(const AppStrings(Locale('ms', 'MY')).t('mobile.forbidden')),
        findsWidgets,
      );
    });
    testWidgets('${screen.runtimeType} Malay 320px long rows and large data', (
      tester,
    ) async {
      final label = 'abcdefghij' * 24;
      api.result = {
        'id': '1',
        'title': label,
        'kind': 'task',
        'items': List.generate(
          210,
          (i) => {
            'title': label,
            'name': label,
            'id': '$i',
            'kind': 'task',
            'parent_id': '0',
            'status': 'todo',
          },
        ),
        'total': 210,
      };
      await mount(tester);
      expect(api.reads, isNotEmpty);
      expect(tester.takeException(), isNull);
      await tester.drag(find.byType(Scrollable).first, const Offset(0, -550));
      await tester.pumpAndSettle();
      expect(find.textContaining(label), findsWidgets);
      expect(tester.takeException(), isNull);
    });
  }
}

List<String> ifPermitted(bool yes) =>
    yes ? ['collaboration.read', 'collaboration.create', 'okr.read'] : [];
