import 'dart:async';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/contracts/providers.dart';
import 'package:mobile_client/contracts/storage.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/features/account/account.dart';
import 'package:mobile_client/features/security/security.dart';
import 'package:mobile_client/features/security/app_lock.dart';

class Secrets implements SecretStore {
  String? value;
  @override
  Future<String?> read(String key) async => value;
  @override
  Future<void> write(String key, String value) async {
    this.value = value;
  }

  @override
  Future<void> delete(String key) async {
    value = null;
  }
}

const scope = ServerScope(serverId: 'a', userId: '1', workspaceId: '2');

class Client extends Fake implements ApiClient {
  int count = 2;
  Completer<void>? pending;
  int? total;
  final pages = <String?>[];
  ApiErrorKind? error;
  final writes = <String>[];
  Object? payload;
  @override
  Future<Json> get(
    String path, {
    Map<String, String>? query,
    bool userInitiated = false,
  }) async {
    await pending?.future;
    if (error != null) throw ApiException(error!);
    switch (path) {
      case '/profile/1':
        return {'name': 'A', 'email': 'a@example.org', 'version': 5};
      case '/status':
        return {'version': '3.2.1'};
      case '/profile/otp':
        return {'enabled': true};
      case '/profile/sessions':
      case '/profile/logins':
        if (path == '/profile/logins') pages.add(query?['page']);
        return {
          'items': [
            for (int i = 0; i < count; i++)
              {
                'id': '$i',
                'current': i == 0,
                'user_agent': 'device$i',
                'ip': '127.0.0.1',
                'location': 'City',
                'created_at': 1700000000000,
                'seen_at': 1700000000100,
                'result': 'success',
              },
          ],
          'total': total ?? count,
          'page_size': count,
        };
      default:
        throw StateError(path);
    }
  }

  @override
  Future<Json> send(
    String method,
    String path, {
    Object? body,
    Map<String, String>? query,
  }) async {
    writes.add('$method $path');
    payload = body;
    return {};
  }
}

class Auth extends Fake implements AuthRepository {
  @override
  SessionState current(String serverId) => SessionActive(
    Identity({
      'user': {'id': '1', 'name': 'A' * 300, 'email': 'a@example.org'},
    }),
  );
}

void main() {
  WidgetController.hitTestWarningShouldBeFatal = true;
  late Secrets secrets;
  late Client client;
  bool ok = false;
  int calls = 0;
  setUp(() {
    secrets = Secrets();
    client = Client();
    ok = false;
    calls = 0;
  });
  Widget app(Widget child, {bool online = true, double scale = 1}) =>
      ProviderScope(
        overrides: [
          secretStoreProvider.overrideWithValue(secrets),
          activeScopeProvider.overrideWithValue(scope),
          activeWorkspaceProvider.overrideWithValue(
            const Workspace({'id': '2', 'role_name': 'Editor'}),
          ),
          authRepositoryProvider.overrideWithValue(Auth()),
          onlineProvider.overrideWith((ref) => Stream.value(online)),
          apiClientProvider('a').overrideWithValue(client),
          deviceCheckProvider.overrideWithValue((reason) async {
            calls++;
            return ok;
          }),
        ],
        child: MaterialApp(
          theme: buildTheme(AppStyle.modern, Brightness.light),
          builder: (context, router) => MediaQuery(
            data: MediaQuery.of(
              context,
            ).copyWith(textScaler: TextScaler.linear(scale)),
            child: AppLock(onSignIn: (context) async => ok, child: router!),
          ),
          home: child,
        ),
      );
  Future<void> tap(WidgetTester tester, String text) async {
    final target = find.text(text);
    if (target.evaluate().isEmpty) {
      await tester.scrollUntilVisible(target, 200);
    }
    await tester.ensureVisible(target);
    await tester.pumpAndSettle();
    await tester.tap(target);
    await tester.pumpAndSettle();
  }

  testWidgets(
    'opt in only after verification, gate approval and lock after one minute',
    (tester) async {
      await tester.pumpWidget(app(const SecurityScreen()));
      await tester.pumpAndSettle();
      final container = ProviderScope.containerOf(
        tester.element(find.byType(SecurityScreen)),
      );
      final lock = container.read(appLockProvider.notifier);
      expect(await lock.beforeApproval('check'), isTrue);
      expect(calls, 0);
      await tap(tester, 'App lock');
      expect(secrets.value, isNull);
      ok = true;
      await tap(tester, 'App lock');
      expect(secrets.value, isNotNull);
      await tap(tester, 'Verify before approvals');
      ok = false;
      expect(await lock.beforeApproval('check'), isFalse);
      await tap(tester, '1 min');
      for (final seconds in [59, 60]) {
        tester.binding.handleAppLifecycleStateChanged(
          AppLifecycleState.inactive,
        );
        await tester.pump();
        expect(find.byType(SecurityScreen), findsNothing);
        tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
        await tester.pump(Duration(seconds: seconds));
        expect(find.byType(SecurityScreen), findsNothing);
        tester.binding.handleAppLifecycleStateChanged(
          AppLifecycleState.resumed,
        );
        await tester.pumpAndSettle();
        expect(
          find.text('App locked'),
          seconds == 60 ? findsOneWidget : findsNothing,
        );
      }
      expect(await lock.beforeApproval('check'), isFalse);
      await tap(tester, 'Unlock');
      expect(find.text('App locked'), findsOneWidget);
      ok = true;
      await tap(tester, 'Sign in again');
      expect(find.byType(SecurityScreen), findsOneWidget);
    },
  );
  testWidgets('cold start shields router, keeps child mounted', (tester) async {
    secrets.value = '{"minutes":0,"approvals":false}';
    await tester.pumpWidget(app(const AccountScreen()));
    await tester.pumpAndSettle();
    expect(find.byType(AccountScreen), findsNothing);
    expect(find.byType(AccountScreen, skipOffstage: false), findsOneWidget);
    ok = true;
    await tap(tester, 'Unlock');
    expect(find.text('Editor'), findsOneWidget);
    expect(find.text('3.2.1'), findsOneWidget);
  });
  testWidgets('only other sessions can be revoked, always confirm', (
    tester,
  ) async {
    await tester.pumpWidget(app(const SecurityScreen()));
    await tester.pumpAndSettle();
    expect(find.text('Authenticator enabled'), findsOneWidget);
    expect(find.text('Sign out'), findsOneWidget);
    await tap(tester, 'Sign out');
    await tap(tester, 'Cancel');
    expect(client.writes, isEmpty);
    await tap(tester, 'Sign out');
    await tap(tester, 'Confirm');
    await tap(tester, 'Sign out all other devices');
    await tap(tester, 'Confirm');
    expect(client.writes, [
      'DELETE /profile/sessions/1',
      'DELETE /profile/sessions',
    ]);
  });
  testWidgets(
    'password update carries original profile version and only sends on confirmation',
    (tester) async {
      await tester.pumpWidget(app(const SecurityScreen()));
      await tester.pumpAndSettle();
      await tap(tester, 'Change password');
      final inputs = find.byType(EditableText);
      for (final (i, value) in [
        'old',
        'new password',
        'new password',
      ].indexed) {
        await tester.enterText(inputs.at(i), value);
      }
      expect(client.writes, isEmpty);
      await tap(tester, 'Confirm');
      expect(client.writes, ['PATCH /profile/1']);
      expect(client.payload, {
        'version': 5,
        'name': 'A',
        'email': 'a@example.org',
        'current_password': 'old',
        'new_password': 'new password',
      });
    },
  );
  testWidgets('corrupt settings never reveal the router', (tester) async {
    secrets.value = '{}';
    await tester.pumpWidget(app(const AccountScreen()));
    await tester.pumpAndSettle();
    expect(find.byType(AccountScreen), findsNothing);
    expect(find.text('Retry'), findsOneWidget);
    expect(client.writes, isEmpty);
  });
  testWidgets('history uses server page size and stops on the final page', (
    tester,
  ) async {
    client.count = 1;
    client.total = 2;
    await tester.pumpWidget(app(const AccountScreen()));
    await tester.pumpAndSettle();
    await tap(tester, 'Next');
    expect(client.pages, ['1', '2']);
    expect(find.text('Next'), findsNothing);
    await tap(tester, 'Previous');
    expect(client.pages, ['1', '2', '1']);
  });
  for (final screen in [const SecurityScreen(), const AccountScreen()]) {
    testWidgets('${screen.runtimeType} waits for profile data', (tester) async {
      client.pending = Completer<void>();
      await tester.pumpWidget(app(screen));
      await tester.pump();
      await tester.pump();
      expect(find.byType(LinearProgressIndicator), findsWidgets);
      expect(client.writes, isEmpty);
      client.pending!.complete();
      await tester.pumpAndSettle();
      expect(find.byType(LinearProgressIndicator), findsNothing);
    });
    testWidgets('${screen.runtimeType} narrow large type and long lists', (
      tester,
    ) async {
      tester.view.physicalSize = const Size(320, 640);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      client.count = 205;
      await tester.pumpWidget(app(screen, scale: 2));
      await tester.pumpAndSettle();
      await tester.scrollUntilVisible(
        find.text('device204'),
        500,
        maxScrolls: 500,
      );
      expect(tester.takeException(), isNull);
    });
    for (final kind in [ApiErrorKind.forbidden, ApiErrorKind.server, null]) {
      testWidgets('${screen.runtimeType} $kind or empty', (tester) async {
        client.error = kind;
        client.count = 0;
        await tester.pumpWidget(app(screen));
        await tester.pumpAndSettle();
        final strings = AppStrings.of(
          tester.element(find.byType(screen.runtimeType)),
        );
        expect(
          find.text(
            strings.t(
              kind == null
                  ? (screen is SecurityScreen
                        ? 'security.noSessions'
                        : 'mobile.empty')
                  : kind == ApiErrorKind.forbidden
                  ? 'mobile.forbidden'
                  : 'mobile.unavailable',
            ),
          ),
          findsWidgets,
        );
      });
    }
    testWidgets('${screen.runtimeType} offline', (tester) async {
      await tester.pumpWidget(app(screen, online: false));
      await tester.pumpAndSettle();
      expect(
        find.text(
          AppStrings.of(
            tester.element(find.byType(screen.runtimeType)),
          ).t('mobile.offline'),
        ),
        findsWidgets,
      );
    });
  }
}
