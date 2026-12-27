import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/app/app.dart';
import 'package:mobile_client/app/bootstrap.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/contracts/routes.dart';
import 'package:mobile_client/contracts/storage.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/features/auth/login_screen.dart';
import 'package:mobile_client/features/more/more_screen.dart';
import 'package:mobile_client/features/pending/inbox_screen.dart';
import 'package:mobile_client/features/servers/server_list_screen.dart';

class MemoryStore implements LocalStore {
  final rows = <String, Json>{};
  final cleared = <String>[];
  String _k(String a, String b, String c) => '$a|$b|$c';
  @override
  Future<Json?> readDocument(String s, String c, String id) async =>
      rows[_k(s, c, id)];
  @override
  Future<void> writeDocument(String s, String c, String id, Json v) async =>
      rows[_k(s, c, id)] = asJson(jsonDecode(jsonEncode(v)));
  @override
  Future<void> deleteDocument(String s, String c, String id) async =>
      rows.remove(_k(s, c, id));
  @override
  Future<List<Json>> documents(String s, String c) async => [
    for (final e in rows.entries)
      if (e.key.startsWith('$s|$c|')) e.value,
  ];
  @override
  Future<void> appendEvents(String s, String c, List<Json> e, int n) async {}
  @override
  Future<List<Json>> events(String s, String c) async => [];
  @override
  Future<int> cursor(String s, String c) async => 0;
  @override
  Future<void> clearScope(String prefix) async => cleared.add(prefix);
  @override
  Future<void> trim({required int maxBytesPerServer}) async {}
}

class MemorySecrets implements SecretStore {
  final values = <String, String>{};
  @override
  Future<String?> read(String key) async => values[key];
  @override
  Future<void> write(String key, String value) async => values[key] = value;
  @override
  Future<void> delete(String key) async => values.remove(key);
}

Json me({
  List<String> workspaces = const ['1', '2'],
  List<String> permissions = const ['conversations.read'],
}) => {
  'user': {'id': '7', 'name': 'Ana', 'email': 'ana@example.org'},
  'workspaces': [
    for (final id in workspaces)
      {'id': id, 'name': 'Space $id', 'permissions': permissions},
  ],
};

void main() {
  late Directory dir;
  late MemoryStore store;
  late HttpServer server;
  late int status;
  late Json identity;

  // The test binding answers every request with 400; this suite uses a local server.
  setUp(() async {
    HttpOverrides.global = null;
    dir = await Directory.systemTemp.createTemp('app');
    store = MemoryStore();
    status = 200;
    identity = me();
    server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    server.listen((r) async {
      r.response
        ..statusCode = status
        ..headers.contentType = ContentType.json
        ..write(
          jsonEncode(
            r.uri.path == '/api/status'
                ? {'ok': true}
                : status == 200
                ? identity
                : {'error': 'no'},
          ),
        );
      await r.response.close();
    });
  });
  tearDown(() async {
    await server.close(force: true);
    await dir.delete(recursive: true);
  });

  Future<AppServices> start() =>
      AppServices.start(store: store, secrets: MemorySecrets(), directory: dir);

  /// A saved server with a remembered sign-in.
  Future<ServerProfile> remember(AppServices first) async {
    final profile = await _profile(first, server.port);
    await first.servers.save(profile);
    await first.auth.reload(profile.id);
    expect(await first.session.activate(profile.id), true);
    return profile;
  }

  test(
    'cold start without a server answer opens the cached identity',
    () async {
      final first = await start();
      final profile = await remember(first);
      await first.session.selectWorkspace('2');
      await first.close();
      await server.close(force: true);

      final again = await start();
      expect(again.session.scope?.key, '${profile.id}/7/2');
      await again.session.revalidate();
      expect(again.session.scope?.key, '${profile.id}/7/2');
      await again.close();
    },
  );

  test('a rejected session ends on screen and after a restart', () async {
    final first = await start();
    await remember(first);
    status = 401;
    await first.session.revalidate();
    await pumpEventQueue();
    expect(first.session.identity, null);
    expect(first.session.scope, null);
    expect(first.session.serverId, isNotNull);
    await first.close();
    final again = await start();
    expect(again.session.identity, null);
    await again.close();
  });

  test('losing a workspace clears only its cache and picks another', () async {
    final first = await start();
    final profile = await remember(first);
    expect(first.session.workspace?.id, '1');
    identity = me(workspaces: ['2']);
    await first.session.revalidate();
    await pumpEventQueue();
    expect(first.session.workspace?.id, '2');
    expect(store.cleared, ['${profile.id}/7/1']);
    await first.close();
  });

  test('language is stored and sent to the server', () async {
    final first = await start();
    await first.locale.choose(const Locale('ms', 'MY'));
    expect(first.locale.tag, 'ms-MY');
    await first.close();
    final again = await start();
    expect(again.locale.locale, const Locale('ms', 'MY'));
    await again.locale.choose(null);
    await again.close();
    final last = await start();
    expect(last.locale.locale, null);
    await last.close();
  });

  Future<void> pump(WidgetTester tester, AppServices services) async {
    await tester.pumpWidget(
      ProviderScope(
        overrides: services.overrides(online: () => Stream.value(true)),
        child: ClientApp(services: services),
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
  }

  testWidgets('first launch asks for a server', (tester) async {
    final services = (await tester.runAsync(start))!;
    await pump(tester, services);
    expect(find.byType(ServerListScreen), findsOneWidget);
    await tester.pumpWidget(const SizedBox());
    await tester.runAsync(services.close);
  });

  testWidgets('tabs show only finished pages; signing out opens sign-in', (
    tester,
  ) async {
    late AppServices services;
    await tester.runAsync(() async {
      services = await start();
      await services.locale.choose(const Locale('en', 'US'));
      await remember(services);
    });
    await pump(tester, services);
    expect(find.byType(InboxScreen), findsOneWidget);
    final bar = tester.widget<AppScaffold>(
      find.byWidgetPredicate((w) => w is AppScaffold && w.tabs.isNotEmpty),
    );
    expect(bar.tabs.last.id, Routes.more);
    expect(bar.tabs.every((t) => t.available && t.permitted), true);

    await tester.tap(find.text('More'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.byType(MoreScreen), findsOneWidget);

    await tester.runAsync(() async {
      status = 401;
      await services.session.revalidate();
      await pumpEventQueue();
    });
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.byType(LoginScreen), findsOneWidget);
    await tester.pumpWidget(const SizedBox());
    await tester.runAsync(services.close);
  });

  testWidgets('no workspace explains itself; back returns to More', (
    tester,
  ) async {
    late AppServices services;
    await tester.runAsync(() async {
      identity = me(workspaces: []);
      services = await start();
      await services.locale.choose(const Locale('en', 'US'));
      await remember(services);
    });
    final handlesBack = <Object?>[];
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'SystemNavigator.setFrameworkHandlesBack') {
          handlesBack.add(call.arguments);
        }
        return null;
      },
    );
    addTearDown(
      () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        null,
      ),
    );
    await pump(tester, services);
    expect(find.text('You are not in a workspace yet'), findsOneWidget);

    // More opens the fifth and later destinations; back must not leave the app.
    await tester.runAsync(() async {
      identity = me(
        permissions: [
          'conversations.read',
          'collaboration.read',
          'workflows.read',
          'hosts.read',
          'alerts.read',
        ],
      );
      await services.session.revalidate();
      await pumpEventQueue();
    });
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    await tester.tap(find.text('More'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    await tester.tap(find.text('Knowledge base'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.byType(MoreScreen), findsNothing);
    // Otherwise Android closes the app without asking.
    expect(handlesBack, isNotEmpty);
    expect(handlesBack.every((v) => v == true), true);
    await tester.binding.handlePopRoute();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.byType(MoreScreen), findsOneWidget);
    await tester.pumpWidget(const SizedBox());
    await tester.runAsync(services.close);
  });
}

Future<ServerProfile> _profile(AppServices services, int port) async {
  // The same id the app derives when probing.
  final uri = 'http://127.0.0.1:$port';
  return services.servers.probe(uri, allowHttp: true);
}
