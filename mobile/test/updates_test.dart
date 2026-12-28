import 'dart:convert';
import 'dart:io';

import 'package:dio/dio.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/features/account/profile.dart';
import 'network/network_test.dart' show serve, pair, reply, url, Secrets, Cache;
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/core/network/api_client.dart';
import 'package:mobile_client/features/settings/updates.dart';
import '../tool/build.dart' as build;

// Widget binding normally replaces HttpClient with a fixed 400 response.
class _LoopbackHttp extends HttpOverrides {}

class _UpdatePreferences extends Cache {
  @override
  Future<Map<String, dynamic>?> readDocument(
    String scope,
    String collection,
    String id,
  ) async => rows['$collection/$id'] ?? {'channel': 'alpha'};

  @override
  Future<void> writeDocument(
    String scope,
    String collection,
    String id,
    Map<String, dynamic> value,
  ) => super.writeDocument(scope, collection, '$collection/$id', value);
}

class _UpdateApi extends DioApiClient {
  _UpdateApi(String address, this.body)
    : super(
        ServerProfile(id: address, baseUrl: Uri.parse(address), name: 'local'),
        Secrets(),
      );

  final Map<String, dynamic> body;
  final channels = <String>[];

  @override
  Future<Response<String>> checkUpdates(Map<String, String> query) async {
    final channel = query['channel']!;
    channels.add(channel);
    final limited =
        channel == 'alpha' && server.baseUrl.host == 'first.invalid';
    return Response(
      requestOptions: RequestOptions(),
      statusCode: limited ? 429 : 200,
      headers: Headers.fromMap({
        if (limited) 'retry-after': ['60'],
      }),
      data: jsonEncode({
        ...body,
        'channel': channel,
        if (limited) 'state': 'rate_limited',
      }),
    );
  }
}

void main() {
  setUp(() => releasesUrl = 'https://example.invalid/releases');
  test('feedback uses only the configured GitHub release repository', () {
    expect(
      updateFeedbackUri('https://github.com/example/project/releases/'),
      Uri.parse('https://github.com/example/project/issues/new'),
    );
    for (final source in [
      '',
      'https://example.invalid/releases',
      'http://github.com/example/project/releases',
      'https://github.com@evil.invalid/example/project/releases',
      'https://user@github.com/example/project/releases',
      'https://github.com/example/project/releases?text=sample',
      'https://github.com/example/project/releases/tag/v1',
    ]) {
      expect(updateFeedbackUri(source), isNull, reason: source);
    }
  });
  testWidgets('update feedback copies input without sending it', (
    tester,
  ) async {
    final writes = <Object?>[];
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') writes.add(call.arguments);
      return null;
    });
    addTearDown(
      () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
    );
    releasesUrl = 'https://github.com/example/project/releases';
    final updates = ClientUpdates(_UpdatePreferences(), null);
    addTearDown(updates.dispose);
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Builder(
            builder: (context) => TextButton(
              onPressed: () => updates.show(context),
              child: const Text('Open updates'),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('Open updates'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Update feedback'));
    await tester.pumpAndSettle();
    final copy = find.widgetWithText(TextButton, 'Copy feedback');
    expect(tester.widget<TextButton>(copy).onPressed, isNull);
    expect(find.text('Open GitHub issue form'), findsOneWidget);
    const draft = '  Update pauses & returns to the same screen.  ';
    await tester.enterText(find.byType(TextField), draft);
    await tester.pump();
    await tester.tap(copy);
    await tester.pump();
    expect(writes, [
      {'text': draft},
    ]);
    expect(find.text(draft), findsOneWidget);
    await tester.pumpAndSettle();
  });
  const target = {
    'kind': 'android',
    'os': 'android',
    'arch': 'aarch64',
    'package': 'flutter',
  };
  test(
    'U01 anonymous update check cannot forward cookies or follow a redirect',
    () => HttpOverrides.runWithHttpOverrides(() async {
      var checks = 0;
      final server = await serve((request) {
        if (request.uri.path == '/prefix/api/sessions') {
          pair(request.response, 'secret');
          reply(request, {});
          return;
        }
        checks++;
        expect(request.uri.path, '/prefix/api/client-updates');
        expect(request.uri.queryParameters, {...target, 'channel': 'alpha'});
        for (final name in ['cookie', 'authorization', 'X-Client-Info']) {
          expect(request.headers.value(name), isNull);
        }
        request.response.statusCode = 302;
        request.response.headers.set('location', '/other');
      });
      final api = DioApiClient(
        ServerProfile(id: 's', baseUrl: Uri.parse(url(server)), name: 'local'),
        Secrets(),
      );
      addTearDown(api.close);
      await api.send('POST', '/sessions');
      expect(
        (await api.checkUpdates({...target, 'channel': 'alpha'})).statusCode,
        302,
      );
      expect(checks, 1);
    }, _LoopbackHttp()),
  );
  testWidgets('device details expand and legacy rows keep their user agent', (
    tester,
  ) async {
    await tester.pumpWidget(
      MaterialApp(
        theme: buildTheme(AppStyle.modern, Brightness.light),
        home: const Scaffold(
          body: SingleChildScrollView(
            child: Column(
              children: [
                DeviceRecord({'user_agent': 'old'}),
                DeviceRecord({
                  'client': {
                    'version': '1.2.3-beta',
                    'device': 'Pixel 8',
                    'source': 'reported',
                    'arch': 'aarch64',
                    'changed_at': 1700000000000,
                    'changed_by': '1',
                  },
                }),
              ],
            ),
          ),
        ),
      ),
    );
    expect(find.text('old'), findsOneWidget);
    expect(find.textContaining('1.2.3-beta'), findsOneWidget);
    await tester.tap(find.textContaining('Pixel 8'));
    await tester.pumpAndSettle();
    expect(find.textContaining('aarch64'), findsOneWidget);
    expect(find.text('Self-reported'), findsOneWidget);
  });
  test('six languages resolve all app update states', () {
    for (final locale in AppStrings.supportedLocales) {
      for (final key in [
        'checking',
        'offline',
        'legacy',
        'disabled',
        'unpublished',
        'unsupported',
        'connect',
        'limited',
        'invalidRequest',
        'unknown',
        'latest',
        'available',
      ]) {
        expect(AppStrings(locale).t('mobile.updates.$key'), isNotEmpty);
      }
    }
  });
  const version = '0.20.0-alpha';
  const response = <String, dynamic>{
    'schema': 1,
    'state': 'unsupported',
    'server_version': '1.0.0',
    'channel': 'alpha',
    'target': target,
    'latest': null,
    'build': null,
    'notes': null,
    'action': null,
    'url': null,
  };
  testWidgets('Retry-After stays with the server across channel switches', (
    tester,
  ) async {
    var elapsed = Duration.zero;
    final updates = ClientUpdates.forTarget(
      _UpdatePreferences(),
      null,
      kind: 'android',
      arch: 'aarch64',
      elapsed: () => elapsed,
    );
    final first = _UpdateApi('https://first.invalid', response);
    final second = _UpdateApi('https://second.invalid', response);
    final reconnected = _UpdateApi('https://first.invalid', response);
    for (final api in [first, second, reconnected]) {
      addTearDown(api.close);
    }
    try {
      updates.select(first);
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: Builder(
              builder: (context) => TextButton(
                onPressed: () => updates.show(context),
                child: const Text('Open updates'),
              ),
            ),
          ),
        ),
      );
      await tester.tap(find.text('Open updates'));
      await tester.pumpAndSettle();
      expect(first.channels, ['alpha']);
      expect(updates.remaining, 60);

      await tester.tap(find.widgetWithText(ChoiceChip, 'beta'));
      await tester.pumpAndSettle();
      await tester.tap(
        find.descendant(
          of: find.byType(AlertDialog),
          matching: find.byType(FilledButton),
        ),
      );
      await tester.pumpAndSettle();

      expect(updates.channel, 'beta');
      expect(first.channels, ['alpha']);
      expect(updates.result.state, 'limited');

      final strings = AppStrings(const Locale('en', 'US'));
      final check = find.text(strings.t('mobile.updates.check'));
      await tester.tap(check);
      expect(first.channels, ['alpha']);

      elapsed = const Duration(seconds: 10);
      await tester.pump(const Duration(seconds: 1));
      expect(updates.remaining, 50);
      expect(
        find.text(strings.t('mobile.updates.limited').replaceAll('{s}', '50')),
        findsOneWidget,
      );

      updates.select(second);
      await tester.pumpAndSettle();
      expect(second.channels, ['alpha']);
      expect(updates.remaining, 0);
      updates.select(reconnected);
      await tester.pumpAndSettle();
      expect(updates.channel, 'beta');
      expect(updates.remaining, 50);
      expect(reconnected.channels, isEmpty);

      elapsed = const Duration(seconds: 59);
      await tester.pump(const Duration(seconds: 1));
      expect(updates.remaining, 1);
      await tester.tap(check);
      expect(reconnected.channels, isEmpty);

      elapsed = const Duration(seconds: 60);
      await tester.pump(const Duration(seconds: 1));
      expect(updates.remaining, 0);
      expect(reconnected.channels, isEmpty);
      await tester.tap(check);
      await tester.pumpAndSettle();
      expect(reconnected.channels, ['beta']);
    } finally {
      updates.dispose();
    }
  });
  test(
    'U05 only a higher version with the exact release page offers an action',
    () {
      const v = '1.0.0-alpha';
      const release = 'https://example.invalid/releases/tag/v$v';
      final data = {
        ...response,
        'state': 'ok',
        'latest': v,
        'action': 'release_page',
        'url': release,
      };
      expect(UpdateResult.parse(200, data, target, 'alpha', version).latest, v);
      expect(
        UpdateResult.parse(200, data, target, 'alpha', '1.0.0').latest,
        isNull,
      );
      expect(
        UpdateResult.parse(200, data, target, 'alpha', null).state,
        'unknown',
      );
      expect(
        UpdateResult.parse(
          200,
          {...data, 'url': '$release/'},
          target,
          'alpha',
          version,
        ).state,
        'legacy',
      );
      expect(
        UpdateResult.parse(
          429,
          {...response, 'state': 'rate_limited'},
          target,
          'alpha',
          version,
          retry: '37',
        ).seconds,
        37,
      );
    },
  );
  test('V01 numeric ordering and strict syntax', () {
    for (final pair in [
      ('1.0.0-alpha', '1.0.0-beta'),
      ('1.0.0-beta', '1.0.0'),
      ('0.9.9', '0.10.0-alpha'),
    ]) {
      expect(compareVersions(pair.$1, pair.$2), lessThan(0));
    }
    const max = '2147483647.2147483647.2147483647-alpha';
    expect(clientVersion('v$max'), max);
    for (final bad in [
      '',
      '01.2.3',
      '1.2.3-rc',
      '1.2.3+4',
      '1.2.3-alpha.1',
      '2147483648.0.0',
      '1.2.3\n',
      'vv1.2.3',
    ]) {
      expect(clientVersion(bad), isNull);
    }
  });
  test('V07 build injection rejects conflicts', () {
    List<String> args(
      Map<String, String> env, {
      String cargo = version,
      bool debug = true,
    }) => build.buildArgs(['apk', if (debug) '--debug'], version, cargo, env);
    expect(
      args({'GITHUB_RUN_NUMBER': '42'}),
      containsAll([
        '--dart-define=CLIENT_VERSION=$version',
        '--build-name=0.20.0',
        '--build-number=42',
      ]),
    );
    expect(() => args({}, cargo: '1.0.0'), throwsFormatException);
    expect(
      () => args({'GITHUB_REF': 'refs/tags/v1.0.0'}),
      throwsFormatException,
    );
    expect(() => args({}, debug: false), throwsFormatException);
    for (final n in ['0', '-1', '2100000001']) {
      expect(
        () => args({'CLIENT_BUILD_NUMBER': n}, debug: false),
        throwsFormatException,
      );
    }
  });
  test('T03 optional fields omitted and no padding', () {
    final encoded = clientInfo(
      version: version,
      kind: 'android',
      arch: 'arm64-v8a',
      language: 'zh-CN',
      build: '120',
    )!;
    expect(encoded, isNot(contains('=')));
    expect(
      jsonDecode(utf8.decode(base64Url.decode(base64Url.normalize(encoded)))),
      {
        'version': version,
        'kind': 'android',
        'arch': 'aarch64',
        'language': 'zh-CN',
        'build': '120',
        'os': 'Android',
      },
    );
    expect(clientInfo(version: '', kind: 'ios'), isNull);
    expect(
      clientInfo(
        version: version,
        kind: 'ios',
        build: 'bad\u202e',
        language: 'en',
      ),
      clientInfo(version: version, kind: 'ios'),
    );
  });
  test(
    'U02 unpublished, malformed, wrong target and channel never report latest',
    () {
      String state(Map<String, dynamic> data) =>
          UpdateResult.parse(200, data, target, 'alpha', version).state;
      expect(state(response), 'unpublished');
      for (final bad in [
        {'schema': 2},
        {'channel': 'stable'},
        {
          'target': {...target, 'arch': 'x86_64'},
        },
        {'state': 'ok', 'latest': '1.0.0'},
      ]) {
        expect(state({...response, ...bad}), 'legacy');
      }
      expect(state({...response}..remove('notes')), 'legacy');
      expect(state({...response, 'state': 'disabled'}), 'disabled');
      expect(
        UpdateResult.parse(404, response, target, 'alpha', version).state,
        'legacy',
      );
    },
  );
}
