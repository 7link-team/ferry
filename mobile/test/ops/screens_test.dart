import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/providers.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/features/alerts/alerts.dart';
import 'package:mobile_client/features/hosts/hosts.dart';
import 'package:mobile_client/features/workflow/workflow.dart';
import 'package:mobile_client/features/workflow/ops.dart';
import 'ops_test.dart' show FakeApi, FakeStore, scope;

void main() {
  // A tap that lands on another widget must fail the test, not pass silently.
  WidgetController.hitTestWarningShouldBeFatal = true;
  test('logs drain the final partial page and merge by sequence', () async {
    final api = _LogApi();
    final log = RunLog();
    await log.update(
      OpsRepository(api, FakeStore(), scope),
      '9',
      visible: () => true,
    );
    expect(log.cursor, 201);
    expect(log.chunks.length, 201);
    expect(log.chunks[201], 'last');
    expect(api.requests, ['0', '200']);
  });
  test('missing memory capacity does not turn into a zero reading', () {
    expect(
      percent(const OpsRow({'memory_used': 2, 'memory_total': 0}), true),
      isNull,
    );
    expect(
      percent(const OpsRow({'memory_used': 2, 'memory_total': 8}), true),
      25,
    );
  });
  for (final screen in const [
    WorkflowScreen(),
    HostsScreen(),
    AlertsScreen(),
  ]) {
    testWidgets('narrow large-text ${screen.runtimeType} paginates', (
      tester,
    ) async {
      final api = FakeApi()
        ..response = {
          'items': List.generate(
            25,
            (i) => {
              'id': '$i',
              'name': 'N' * 180,
              'rule_name': 'R' * 180,
              'state': 'offline',
            },
          ),
          'total': 211,
        };
      await mount(tester, api, screen, [
        'hosts.read',
        'workflows.read',
        'alerts.read',
      ]);
      expect(find.text('1 / 9'), findsOneWidget);
      await tester.tap(find.byTooltip('Next page'));
      await tester.pumpAndSettle();
      expect(find.text('2 / 9'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await tester.pumpWidget(const SizedBox());
    });
  }
  testWidgets('permission denied before any network reads', (tester) async {
    final api = FakeApi();
    await mount(tester, api, const PipelineRunScreen(id: '8'), []);
    expect(api.requests, isEmpty);
    expect(find.text('You do not have access.'), findsOneWidget);
  });
  testWidgets('hidden runs do not poll; returning refreshes without a write', (
    tester,
  ) async {
    final api = FakeApi()..response = {'id': '8', 'state': 'running'};
    await mount(tester, api, const PipelineRunScreen(id: '8'), [
      'pipelines.read',
    ]);
    expect(find.text('Cancel execution'), findsNothing);
    final nav = Navigator.of(tester.element(find.byType(PipelineRunScreen)));
    nav.push(MaterialPageRoute<void>(builder: (_) => const SizedBox()));
    await tester.pumpAndSettle();
    final count = api.requests.length;
    await tester.pump(const Duration(seconds: 6));
    expect(api.requests.length, count);
    nav.pop();
    await tester.pumpAndSettle();
    expect(api.requests.length, greaterThan(count));
    expect(api.requests.any((r) => r.startsWith('POST')), isFalse);
    await tester.pumpWidget(const SizedBox());
  });
  testWidgets(
    'approval requires named confirmation and a lost reply only refreshes',
    (tester) async {
      final api = FakeApi()
        ..response = {
          'id': '8',
          'state': 'running',
          'host_name': 'node-b',
          'environment_name': 'stage-a',
          'jobs': [
            {'key': 'build', 'state': 'waiting'},
          ],
        };
      await mount(tester, api, const PipelineRunScreen(id: '8'), [
        'pipelines.read',
        'pipelines.run',
      ]);
      final button = find.text('Approve deployment');
      await tester.scrollUntilVisible(
        button,
        180,
        scrollable: find
            .descendant(
              of: find.byType(ListView),
              matching: find.byType(Scrollable),
            )
            .first,
      );
      // Built just below the edge is not visible yet.
      await tester.ensureVisible(button);
      await tester.pumpAndSettle();
      await tester.tap(button);
      await tester.pumpAndSettle();
      expect(
        find.descendant(
          of: find.byType(AlertDialog),
          matching: find.textContaining('stage-a'),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: find.byType(AlertDialog),
          matching: find.textContaining('node-b'),
        ),
        findsOneWidget,
      );
      expect(api.requests.where((s) => s.startsWith('POST')), isEmpty);
      await tester.tap(find.text('Confirm'));
      await tester.pumpAndSettle();
      await tester.pump(const Duration(seconds: 2));
      expect(api.requests.where((s) => s.startsWith('POST')).length, 1);
      expect(api.requests.last, startsWith('/workspaces/1/pipeline-runs/8'));
      await tester.pumpWidget(const SizedBox());
    },
  );
}

Future<void> mount(
  WidgetTester tester,
  FakeApi api,
  Widget screen,
  List<String> permissions,
) async {
  tester.view.physicalSize = const Size(320, 720);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        activeScopeProvider.overrideWithValue(scope),
        activeWorkspaceProvider.overrideWithValue(
          Workspace({'id': '1', 'permissions': permissions}),
        ),
        onlineProvider.overrideWith((ref) => Stream.value(true)),
        apiClientProvider('s').overrideWithValue(api),
        localStoreProvider.overrideWithValue(FakeStore()),
      ],
      child: MaterialApp(
        theme: buildTheme(AppStyle.modern, Brightness.light),
        home: MediaQuery(
          data: const MediaQueryData(
            size: Size(320, 720),
            textScaler: TextScaler.linear(2),
          ),
          child: screen,
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

class _LogApi extends FakeApi {
  @override
  Future<Map<String, dynamic>> get(
    String path, {
    Map<String, String>? query,
    bool userInitiated = false,
  }) async {
    requests.add(query!['after']!);
    if (requests.length == 1) {
      return {
        'items': List.generate(200, (i) => {'seq': i + 1, 'chunk': '$i'}),
        'next_seq': 200,
      };
    }
    return {
      'items': [
        {'seq': 200, 'chunk': '199'},
        {'seq': 201, 'chunk': 'last'},
      ],
      'next_seq': 201,
    };
  }
}
