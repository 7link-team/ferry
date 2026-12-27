import 'dart:async';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/contracts/providers.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/features/conversations/worktrees/field.dart';
import 'package:mobile_client/features/conversations/worktrees/worktrees.dart';
import 'worktrees_test.dart' show FakeApi;

class CreationApi extends FakeApi {
  final probes = <Json>[];
  @override
  Future<Json> send(
    String method,
    String path, {
    Object? body,
    Map<String, String>? query,
  }) async {
    if (path.endsWith('/probe')) {
      probes.add(asJson(body));
      return {
        'supported': true,
        'probe_token': 'token',
        'head_oid': 'a' * 40,
        'relative_dir': 'src',
        'refs': [],
      };
    }
    await super.send(method, path, body: body);
    return {'id': '42'};
  }
}

void main() {
  testWidgets(
    'private creation only retries after tap, retaining frozen probe and id',
    (tester) async {
      final network = StreamController<bool>();
      addTearDown(network.close);
      final api = CreationApi();
      const scope = ServerScope(serverId: 's', userId: '1', workspaceId: '2');
      final created = <String>[];
      final t = const AppStrings(Locale('en')).t;
      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            apiClientProvider('s').overrideWithValue(api),
            onlineProvider.overrideWith((ref) => network.stream),
            activeScopeProvider.overrideWithValue(scope),
            activeWorkspaceProvider.overrideWithValue(
              Workspace({'id': '2', 'permissions': createPermissions.toList()}),
            ),
          ],
          child: MaterialApp(
            theme: buildTheme(AppStyle.modern, Brightness.light),
            home: Scaffold(
              body: SingleChildScrollView(
                child: WorktreeField(
                  scope: scope,
                  host: '3',
                  agent: '4',
                  onCreated: created.add,
                  onLock: (_) {},
                ),
              ),
            ),
          ),
        ),
      );
      network.add(true);
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField).first, '/repo');
      await tester.pump(const Duration(milliseconds: 310));
      await tester.pumpAndSettle();
      expect(api.probes.single, {
        'host_id': '3',
        'agent_ids': ['4'],
        'cwd': '/repo',
        'start_ref': 'HEAD',
      });
      await tester.tap(find.text(t('mobile.newConversation')));
      await tester.pumpAndSettle();
      network.add(false);
      await tester.pumpAndSettle();
      network.add(true);
      await tester.pumpAndSettle();
      expect(api.writes, hasLength(1));
      expect(created, isEmpty);
      api.lost = false;
      await tester.tap(find.text(t('common.retry')));
      await tester.pumpAndSettle();
      expect(api.writes, hasLength(2));
      expect(api.writes.first, api.writes.last);
      expect(api.writes.last.$2, '/workspaces/2/conversations/worktrees');
      expect(asJson(api.writes.last.$3)['worktree'], {
        'probe_token': 'token',
        'start_oid': 'a' * 40,
        'start_ref': 'HEAD',
      });
      expect(created, ['42']);
    },
  );
}
