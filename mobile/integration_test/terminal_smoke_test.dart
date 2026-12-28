import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:mobile_client/app/app.dart';
import 'package:mobile_client/app/bootstrap.dart';
import 'package:mobile_client/contracts/storage.dart';
import 'package:mobile_client/core/storage/local_store.dart';
import 'package:mobile_client/features/auth/login_screen.dart';
import 'package:mobile_client/features/conversations/terminal/screen.dart';
import 'package:mobile_client/features/servers/add_server_screen.dart';
import 'package:mobile_client/features/servers/server_list_screen.dart';

const _bridge = 'http://127.0.0.1:38271/__terminal_app_smoke__';
const _requestTimeout = Duration(seconds: 90);

class _SmokeSecrets implements SecretStore {
  final _values = <String, String>{};

  @override
  Future<String?> read(String key) async => _values[key];

  @override
  Future<void> write(String key, String value) async {
    _values[key] = value;
  }

  @override
  Future<void> delete(String key) async {
    _values.remove(key);
  }
}

Future<Map<String, dynamic>> _request(
  HttpClient client,
  String action, {
  String method = 'POST',
}) async {
  final request = await client
      .openUrl(method, Uri.parse('$_bridge/$action'))
      .timeout(_requestTimeout);
  final response = await request.close().timeout(_requestTimeout);
  final body = await response
      .transform(utf8.decoder)
      .join()
      .timeout(_requestTimeout);
  if (response.statusCode != HttpStatus.ok) {
    throw StateError(
      'Smoke bridge $action returned HTTP ${response.statusCode}',
    );
  }
  return jsonDecode(body) as Map<String, dynamic>;
}

Future<void> _until(
  WidgetTester tester,
  String step,
  bool Function() achieved, {
  Duration timeout = const Duration(seconds: 40),
}) async {
  final clock = Stopwatch()..start();
  while (!achieved()) {
    if (clock.elapsed >= timeout) fail('Timed out waiting for $step');
    await tester.pump(const Duration(milliseconds: 100));
    await tester.runAsync(
      () => Future<void>.delayed(const Duration(milliseconds: 50)),
    );
  }
}

Finder _inside(Type screen, Finder matching) =>
    find.descendant(of: find.byType(screen), matching: matching);

bool _enabled(Finder finder) {
  final matches = finder.evaluate().toList();
  return matches.length == 1 &&
      (matches.single.widget as ButtonStyleButton).onPressed != null;
}

Future<void> _takeConsoleControl(
  WidgetTester tester,
  Finder take,
  Finder release,
) async {
  const attempts = 5;
  for (var attempt = 0; attempt < attempts; attempt++) {
    if (attempt > 0) {
      // Give the viewer time to acknowledge output produced during the previous
      // attempt before pressing the explicit control a second time.
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(seconds: 1)),
      );
      await tester.pump();
    }
    await _until(tester, 'a live Console snapshot', () => _enabled(take));
    await tester.tap(take);
    await tester.pump();
    await _until(
      tester,
      'a Console write lease decision',
      () => _enabled(release) || _enabled(take),
    );
    if (_enabled(release)) return;
  }
  fail(
    'The Runner did not grant the Console write lease after $attempts attempts',
  );
}

Finder _nativeRecord(String text) => _inside(
  ListTile,
  find.byWidgetPredicate(
    (widget) => widget is SelectableText && widget.data?.trim() == text,
    description: 'matching native transcript record',
  ),
);

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets(
    'real Claude terminal chat and console reconnect',
    (tester) async {
      final client = HttpClient()
        ..connectionTimeout = const Duration(seconds: 5);
      Directory? directory;
      DriftLocalStore? store;
      AppServices? services;
      try {
        final config = (await tester.runAsync(
          () => _request(client, 'config', method: 'GET'),
        ))!;
        final credentials = config['credentials'] as Map<String, dynamic>;
        final workspace = config['workspace'] as String;
        final room = config['room'] as String;
        final prompt = config['prompt'] as String;
        final marker = config['marker'] as String;
        final app = (await tester.runAsync(() async {
          final secrets = _SmokeSecrets();
          directory = await Directory.systemTemp.createTemp(
            'ferry-terminal-smoke-',
          );
          store = await DriftLocalStore.open(
            secrets,
            file: File('${directory!.path}/app.db'),
          );
          final app = await AppServices.start(
            store: store,
            secrets: secrets,
            directory: directory,
          );
          services = app;
          await app.locale.choose(const Locale('en', 'US'));
          return app;
        }))!;
        await tester.pumpWidget(
          ProviderScope(
            overrides: app.overrides(),
            child: ClientApp(services: app),
          ),
        );

        final add = _inside(ServerListScreen, find.byTooltip('Add server'));
        await _until(
          tester,
          'the server list',
          () => add.hitTestable().evaluate().isNotEmpty,
        );
        await tester.tap(add);
        final address = _inside(AddServerScreen, find.byType(TextField));
        await _until(
          tester,
          'the add-server form',
          () => address.hitTestable().evaluate().isNotEmpty,
        );
        await tester.enterText(address, config['origin'] as String);
        await tester.pump();
        await tester.tap(
          _inside(AddServerScreen, find.byType(CheckboxListTile)),
        );
        await tester.pump();
        await tester.tap(_inside(AddServerScreen, find.byType(FilledButton)));

        final loginFields = _inside(LoginScreen, find.byType(TextField));
        await _until(
          tester,
          'the sign-in form',
          () => loginFields.evaluate().length == 2,
        );
        await tester.enterText(
          loginFields.at(0),
          credentials['email'] as String,
        );
        await tester.enterText(
          loginFields.at(1),
          credentials['password'] as String,
        );
        await tester.pump();
        await tester.tap(_inside(LoginScreen, find.byType(FilledButton)));
        final conversations = find.text('Conversations').hitTestable();
        await _until(
          tester,
          'sign-in and navigation',
          () =>
              app.session.scope?.workspaceId == workspace &&
              conversations.evaluate().isNotEmpty,
        );
        await tester.tap(conversations.first);

        final title = find.text(config['title'] as String).hitTestable();
        await _until(
          tester,
          'the fixture terminal conversation',
          () => title.evaluate().isNotEmpty,
        );
        await tester.tap(title.first);
        final chat = find.byKey(const ValueKey('terminal-show-chat'));
        final console = find.byKey(const ValueKey('terminal-show-console'));
        await _until(
          tester,
          'terminal room controls',
          () => chat.evaluate().length == 1,
        );
        expect(tester.widget<TerminalRoom>(find.byType(TerminalRoom)).id, room);
        if (_enabled(chat)) await tester.tap(chat);

        final composer = _inside(TerminalRoom, find.byType(TextField));
        await _until(
          tester,
          'the restored Chat composer',
          () =>
              composer.evaluate().length == 1 &&
              tester.widget<TextField>(composer).enabled == true,
        );
        await tester.enterText(composer, prompt);
        final send = find.byKey(const ValueKey('terminal-send'));
        await _until(
          tester,
          'the enabled Chat send button',
          () => _enabled(send),
        );
        await tester.tap(send);
        await _until(
          tester,
          'one native prompt and its Claude reply',
          () =>
              _nativeRecord(prompt).evaluate().length == 1 &&
              _nativeRecord(marker).evaluate().length == 1,
          timeout: const Duration(seconds: 75),
        );

        await tester.tap(console);
        final take = find
            .widgetWithText(TextButton, 'Take control')
            .hitTestable();
        final release = find.widgetWithText(TextButton, 'Release control');
        await _takeConsoleControl(tester, take, release);
        await tester.runAsync(() => _request(client, 'attaching'));
        await tester.runAsync(() => _request(client, 'disconnect'));
        final offline = find.text(
          'Offline. Showing the last available data while reconnecting.',
        );
        await _until(
          tester,
          'offline Console with the previous lease cleared',
          () =>
              offline.evaluate().isNotEmpty &&
              release.evaluate().isEmpty &&
              !_enabled(take),
        );
        await tester.runAsync(() => _request(client, 'reconnect'));
        await _until(
          tester,
          'the restored live Console',
          () => offline.evaluate().isEmpty && _enabled(take),
        );
        await _takeConsoleControl(tester, take, release);

        await tester.tap(chat);
        await _until(
          tester,
          'both original native records after reconnect',
          () =>
              _nativeRecord(prompt).evaluate().length == 1 &&
              _nativeRecord(marker).evaluate().length == 1,
        );
        await tester.runAsync(() => _request(client, 'complete'));
      } finally {
        await tester.pumpWidget(const SizedBox.shrink());
        await tester.runAsync(() async {
          client.close(force: true);
          try {
            await services?.close();
          } finally {
            try {
              await store?.close();
            } finally {
              await directory?.delete(recursive: true);
            }
          }
        });
      }
    },
    skip: !const bool.fromEnvironment('TERMINAL_ANDROID_SMOKE'),
  );
}
