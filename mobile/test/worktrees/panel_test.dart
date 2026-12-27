import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/conversations.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/contracts/providers.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/features/conversations/worktrees/panel.dart';
import 'worktrees_test.dart' show FakeApi;

class PanelApi extends FakeApi {
  @override
  Future<Json> get(
    String path, {
    Map<String, String>? query,
    bool userInitiated = false,
  }) async {
    final page = await super.get(path, query: query);
    page['items'] = [
      for (final row in asJsonList(page['items']))
        <String, dynamic>{
          ...row,
          'host_id': '3',
          'branch': 'x' * 250,
          'state': 'ready',
          'version': 1,
          'current': row['id'] == '0',
          'head_oid': 'b' * 40,
          'recycle_supported': true,
        },
    ];
    return page;
  }
}

class MemberApi extends FakeApi {
  @override
  Future<Json> get(
    String path, {
    Map<String, String>? query,
    bool userInitiated = false,
  }) async => {
    'page': 1,
    'page_size': 100,
    'total': 1,
    'items': [
      {
        'id': '33',
        'host_id': '4',
        'chat_agent_id': '51',
        'version': 7,
        'current': true,
        'state': 'ready',
        'removing': true,
        'branch': 'feature',
        'recycle_supported': true,
      },
    ],
  };
}

class RoomRepository implements ConversationRepository {
  final refreshed = <String>[];
  @override
  Future<void> refresh(String conversationId) async {
    refreshed.add(conversationId);
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  testWidgets(
    'frozen copy uses room ID and explicit confirmation to cancel removal',
    (tester) async {
      const scope = ServerScope(serverId: 's', userId: '1', workspaceId: 'w');
      final api = MemberApi()..lost = false;
      final repository = RoomRepository();
      final t = const AppStrings(Locale('en')).t;
      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            activeScopeProvider.overrideWithValue(scope),
            apiClientProvider('s').overrideWithValue(api),
            conversationRepositoryProvider(scope).overrideWithValue(repository),
            activeWorkspaceProvider.overrideWithValue(
              const Workspace({
                'id': 'w',
                'permissions': [
                  'conversations.read',
                  'conversations.run',
                  'hosts.update',
                  'hosts.files',
                  'conversations.update',
                ],
              }),
            ),
          ],
          child: MaterialApp(
            theme: buildTheme(AppStyle.modern, Brightness.light),
            home: WorktreePanel(
              scope: scope,
              detail: const ConversationDetail({
                'id': '5',
                'kind': 'group',
                'viewer_id': '1',
                'owner_id': '2',
                'host': {'supports_agent_worktree': true},
                'agents': [
                  {'id': '8', 'room_agent_id': '50', 'added_by': '2'},
                  {
                    'id': '8',
                    'room_agent_id': '51',
                    'added_by': '1',
                    'name': 'CLI',
                    'removing': true,
                  },
                ],
              }),
              live: true,
              onClose: () {},
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final diff = find.widgetWithText(AppButton, t('mobile.worktree.diff'));
      expect(tester.widget<AppButton>(diff).onPressed, isNull);
      for (final key in [
        'mobile.worktree.cancelRemoval',
        'common-domain.common.confirm',
      ]) {
        final button = find.widgetWithText(AppButton, t(key));
        await tester.ensureVisible(button);
        await tester.pumpAndSettle();
        expect(api.writes, isEmpty);
        await tester.tap(button);
        await tester.pumpAndSettle();
      }
      expect(
        api.writes.single.$2,
        '/workspaces/w/conversations/5/agents/51/removal-cancellations',
      );
      expect(api.writes.single.$3, {
        'worktree_id': '33',
        'version': 7,
        'confirm': true,
      });
      expect(repository.refreshed, ['5']);
    },
  );
  testWidgets('320 px at 200%, 201 trees, read only and offline', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(320, 640);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final api = PanelApi();
    const scope = ServerScope(serverId: 's', userId: '1', workspaceId: 'w');
    Widget screen(bool live) => ProviderScope(
      overrides: [
        apiClientProvider('s').overrideWithValue(api),
        activeScopeProvider.overrideWithValue(scope),
        activeWorkspaceProvider.overrideWithValue(
          const Workspace({
            'id': 'w',
            'permissions': ['conversations.read'],
          }),
        ),
      ],
      child: MaterialApp(
        theme: buildTheme(AppStyle.modern, Brightness.light),
        home: MediaQuery(
          data: const MediaQueryData(
            size: Size(320, 640),
            textScaler: TextScaler.linear(2),
          ),
          child: WorktreePanel(
            scope: scope,
            detail: const ConversationDetail({
              'id': '5',
              'kind': 'private',
              'viewer_id': '1',
              'owner_id': '1',
              'host': {'supports_agent_worktree': true},
            }),
            live: live,
            onClose: () {},
          ),
        ),
      ),
    );
    await tester.pumpWidget(screen(false));
    await tester.pumpAndSettle();
    expect(api.reads, isEmpty);
    await tester.pumpWidget(screen(true));
    await tester.pumpAndSettle();
    expect(api.reads, hasLength(3));
    expect(find.textContaining('x' * 250), findsWidgets);
    expect(
      find.text(const AppStrings(Locale('en')).t('mobile.worktree.remove')),
      findsNothing,
    );
    expect(tester.takeException(), isNull);
    expect(api.writes, isEmpty);
  });
}
