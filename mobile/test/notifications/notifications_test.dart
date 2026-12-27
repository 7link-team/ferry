import 'dart:async';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/contracts/providers.dart';
import 'package:mobile_client/contracts/storage.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/features/notifications/notifications.dart';

const scope = ServerScope(serverId: 'a', userId: '2', workspaceId: '3');
const binding = '1234567890abcdef1234567890abcdef';
const packet = {
  'v': '1',
  'b': binding,
  'e': 'abcdef1234567890abcdef1234567890',
};
const options = {
  'categories': ['approval'],
  'locale': 'en-US',
  'timezone': 'UTC',
  'quiet_start': 1320,
  'quiet_end': 0,
};

class Secrets implements SecretStore {
  final values = <String, String>{};
  @override
  Future<String?> read(String key) async => values[key];
  @override
  Future<void> write(String key, String value) async {
    values[key] = value;
  }

  @override
  Future<void> delete(String key) async {
    values.remove(key);
  }
}

class Channel implements PushChannel {
  int starts = 0;
  bool allowed = true;
  @override
  String get provider => 'fcm';
  @override
  bool get configured => true;
  @override
  Future<bool> available() async => true;
  @override
  Future<bool> permission() async => allowed;
  @override
  Future<String> zone() async => 'UTC';
  @override
  Future<String?> start({required bool request}) async {
    starts++;
    return allowed ? 'SensitiveToken' : null;
  }

  @override
  Future<void> stop({bool last = false}) async {}
  @override
  Future<bool> validZone(String zone) async => zone == 'UTC';
  final changes = StreamController<String>.broadcast(sync: true);
  @override
  Stream<String> get tokens => changes.stream;
  @override
  Stream<Json> get taps => const Stream.empty();
}

class Client implements ApiClient {
  final calls = <String>[];
  final writes = <Json>[];
  int version = 1;
  bool enabled = true, lost = false, conflict = false;
  bool empty = false;
  Json device = {'state': 'none'};
  Completer<void>? wait;
  ApiErrorKind? failure;
  @override
  ServerProfile get server =>
      ServerProfile(id: 'a', baseUrl: Uri.https('example.org'), name: 'Server');
  Json item(int i) => {
    'id': '$i',
    'kind': 'approval',
    'title': 'Notice $i',
    'body': 'x' * 500,
    'created_at': 1000,
    'read_at': null,
    'target': {'conversation_id': '5'},
  };
  @override
  Future<Json> get(
    String path, {
    Map<String, String>? query,
    bool userInitiated = false,
  }) async {
    calls.add('GET $path');
    if (failure != null) throw ApiException(failure!);
    if (path.contains('push-capabilities')) {
      return {
        'enabled': enabled,
        'providers': ['fcm'],
      };
    }
    if (path.contains('push-devices')) {
      return {...device, 'version': '$version'};
    }
    if (path.contains('push-events')) return item(1);
    if (path.contains('preferences')) return {'version': 0, 'categories': []};
    if (path == '/platform/machine-join-alerts') {
      return {
        'items': [
          {
            'id': '6',
            'name': 'Test member',
            'fingerprint': '9A:0B:1C:2D',
            'created_at': 1000,
          },
        ],
      };
    }
    if (path.endsWith('count/1')) return {'unread': 201};
    if (path.endsWith('notification-inbox')) {
      final p = int.parse(query!['page']!);
      if (empty) return {'items': [], 'total': 0, 'page': p, 'page_size': 20};
      return {
        'items': List.generate(20, (i) => item(20 * (p - 1) + i + 1)),
        'total': 201,
        'page': p,
        'page_size': 20,
      };
    }
    return item(int.parse(path.split('/').last));
  }

  @override
  Future<Json> send(
    String method,
    String path, {
    Object? body,
    Map<String, String>? query,
  }) async {
    calls.add('$method $path');
    final data = asJson(body);
    writes.add({...data, ...?query});
    if (path.contains('reads')) return {'updated': 1, 'unread': 200};
    if (!path.contains('devices')) return data;
    if (method == 'PUT') await wait?.future;
    if (conflict) {
      conflict = false;
      version++;
      throw const ApiException(ApiErrorKind.conflict);
    }
    if ((query ?? data)['version'] != '$version') {
      throw const ApiException(ApiErrorKind.conflict);
    }
    version++;
    device = method == 'DELETE'
        ? {'state': 'none'}
        : ({...data, 'state': 'active', 'binding_id': binding}
            ..remove('token'));
    if (lost) throw const ApiException(ApiErrorKind.timeout);
    return {...device, 'version': '$version'};
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class Auth extends Fake implements AuthRepository {
  Auth(this.clusterMachineAlerts);
  final bool clusterMachineAlerts;

  @override
  Stream<SessionState> watch(String serverId) => Stream.value(
    SessionActive(
      Identity({
        'user': {'id': scope.userId},
        'cluster_machine_alerts': clusterMachineAlerts,
      }),
    ),
  );
}

void main() {
  WidgetController.hitTestWarningShouldBeFatal = true;
  late Client api;
  late Channel channel;
  late Secrets secrets;
  late PushManager manager;
  PushManager create() => PushManager(secrets, channel)..attach(scope, api);
  setUp(() {
    api = Client();
    channel = Channel();
    secrets = Secrets();
    manager = create();
  });
  tearDown(() async {
    manager.dispose();
    await channel.changes.close();
  });
  test(
    'validation precedes consent, including IANA names and minute bounds',
    () async {
      for (final invalid in [
        {'timezone': ''},
        {'timezone': 'System'},
        {'quiet_start': -1},
        {'quiet_end': 1440},
        {'quiet_end': 1320},
        {'quiet_start': null},
        {
          'categories': ['other'],
        },
      ]) {
        await expectLater(
          manager.save({...options, ...invalid}),
          throwsA(isA<ApiException>()),
        );
      }
      expect(channel.starts, 0);
      expect(api.writes, isEmpty);
    },
  );
  test(
    'existing device may clear categories without restarting the SDK',
    () async {
      await manager.save(options);
      await manager.save({
        ...options,
        'categories': [],
        'quiet_start': null,
        'quiet_end': null,
      });
      expect(api.writes.last['binding_id'], binding);
      expect(api.writes.last['categories'], isEmpty);
      expect(api.writes.last['quiet_start'], isNull);
      await manager.refresh();
      expect(channel.starts, 1);
    },
  );
  test('lost registration is confirmed by GET without another PUT', () async {
    api.lost = true;
    await manager.save(options);
    expect(manager.subscribed, isTrue);
    expect(api.writes, hasLength(1));
    expect(api.calls.last, contains('GET /workspaces/3/push-devices/'));
  });
  test('rotation never recreates a revoked binding', () async {
    await manager.save(options);
    api.device = {'state': 'none'};
    api.version++;
    channel.changes.add('newToken');
    await pumpEventQueue();
    expect(api.writes, hasLength(1));
    expect(manager.active, isFalse);
  });
  test('failed unlock and mismatched profile never query an event', () async {
    await manager.save(options);
    void unexpected(ServerScope _, String path) => fail(path);
    await manager.open(packet, (_) async => false, unexpected);
    manager.attach(
      const ServerScope(serverId: 'b', userId: '2', workspaceId: '3'),
      Client(),
    );
    await manager.open(packet, (_) async => true, unexpected);
    expect(api.calls.where((c) => c.contains('push-events')), isEmpty);
  });
  test('off, empty, unavailable and denied never register', () async {
    await manager.refresh();
    expect(channel.starts, 0);
    await expectLater(
      manager.save({...options, 'categories': []}),
      throwsA(anything),
    );
    api.enabled = false;
    await expectLater(manager.save(options), throwsA(anything));
    expect(channel.starts, 0);
    api.enabled = true;
    channel.allowed = false;
    await expectLater(manager.save(options), throwsA(anything));
    expect(api.writes, isEmpty);
  });
  test(
    'new binding, GET confirmation, rotation and no token in secure state',
    () async {
      await manager.save(options);
      expect(api.writes.single['version'], '1');
      expect(api.writes.single.containsKey('binding_id'), false);
      expect(api.calls.last, contains('GET /workspaces/3/push-devices/'));
      channel.changes.add('RotatedToken');
      await pumpEventQueue();
      expect(api.writes.last, containsPair('token', 'RotatedToken'));
      expect(api.writes.last, containsPair('binding_id', binding));
      expect(api.writes.last['version'], '2');
      expect(secrets.values.toString(), isNot(contains('Token')));
      manager.attach(null, null);
      channel.changes.add('late');
      await pumpEventQueue();
      expect(api.writes.length, 2);
    },
  );
  test(
    'lost DELETE remains pending despite none and fences again on restart',
    () async {
      await manager.save(options);
      api.lost = true;
      await expectLater(manager.unsubscribe(), throwsA(anything));
      expect(manager.closing, true);
      expect(api.device['state'], 'none');
      manager.dispose();
      api.lost = false;
      manager = create();
      final before = api.version;
      await manager.refresh();
      expect(api.version, before + 1);
      expect(manager.closing, false);
      expect(channel.starts, 1);
    },
  );
  test(
    'DELETE wins over delayed registration and conflict reloads version',
    () async {
      api.wait = Completer();
      final pending = manager.save(options).catchError((Object _) {});
      await pumpEventQueue();
      expect(api.writes.length, 1);
      api.conflict = true;
      await manager.unsubscribe();
      api.wait!.complete();
      await pending;
      expect(api.device['state'], 'none');
      expect(api.calls.where((c) => c.startsWith('PUT')), hasLength(1));
      expect(api.writes.last['version'], '2');
    },
  );
  test(
    'tap resolves only after unlock, once and only on matching scope',
    () async {
      await manager.save(options);
      final seen = <String>[];
      Future<bool> unlock(ServerScope s) async {
        seen.add(s.key);
        return true;
      }

      await manager.open(
        {...packet, 'url': 'bad'},
        unlock,
        (s, path) => seen.add(path),
      );
      await manager.open(packet, unlock, (s, path) => seen.add(path));
      await manager.open(packet, unlock, (s, path) => seen.add(path));
      expect(seen, ['a/2/3', '/conversations/5']);
      expect(api.calls.where((c) => c.contains('push-events')), hasLength(1));
      expect(api.writes.length, 1);
    },
  );

  /// The manager is made in setUp, outside the fake clock, so its futures only
  /// advance while real events run.
  Future<void> settle(WidgetTester tester) async {
    for (var i = 0; i < 6; i++) {
      await tester.runAsync(pumpEventQueue);
      await tester.pump(const Duration(milliseconds: 100));
    }
    await tester.pumpAndSettle();
  }

  Future<void> screen(
    WidgetTester tester,
    Widget home, {
    bool online = true,
    bool clusterMachineAlerts = false,
  }) async {
    tester.view.physicalSize = const Size(320, 800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          activeScopeProvider.overrideWithValue(scope),
          apiClientProvider.overrideWith((ref, id) => api),
          authRepositoryProvider.overrideWithValue(Auth(clusterMachineAlerts)),
          activeWorkspaceProvider.overrideWithValue(
            const Workspace({'id': '3', 'name': 'Workspace'}),
          ),
          onlineProvider.overrideWith((ref) => Stream.value(online)),
          pushManagerProvider.overrideWithValue(manager),
        ],
        child: MaterialApp(
          theme: buildTheme(AppStyle.modern, Brightness.light),
          builder: (c, w) => MediaQuery(
            data: MediaQuery.of(c).copyWith(textScaler: TextScaler.linear(2)),
            child: w!,
          ),
          home: home,
        ),
      ),
    );
    await settle(tester);
  }

  testWidgets('empty inbox keeps settings accessible', (tester) async {
    api.empty = true;
    await screen(tester, NotificationInboxScreen(onOpen: (_, _) {}));
    expect(find.text('Nothing here yet'), findsOneWidget);
    expect(find.byIcon(Icons.settings_outlined), findsOneWidget);
    expect(api.calls, isNot(contains('GET /platform/machine-join-alerts')));
  });
  testWidgets('the cluster administrator inbox displays the join fingerprint', (
    tester,
  ) async {
    api.empty = true;
    await screen(
      tester,
      NotificationInboxScreen(onOpen: (_, _) {}),
      clusterMachineAlerts: true,
    );
    expect(find.text('Machine joined'), findsOneWidget);
    expect(find.text('Test member'), findsOneWidget);
    expect(find.textContaining('9A:0B:1C:2D'), findsOneWidget);
    expect(api.calls, contains('GET /platform/machine-join-alerts'));
  });
  testWidgets('offline hides actions', (tester) async {
    await screen(
      tester,
      NotificationInboxScreen(onOpen: (_, _) {}),
      online: false,
    );
    expect(find.text('Offline'), findsOneWidget);
    expect(find.byIcon(Icons.done_all), findsNothing);
  });
  testWidgets('settings do not preselect categories or request permission', (
    tester,
  ) async {
    await screen(tester, const NotificationSettingsScreen());
    expect(
      tester
          .widgetList<CheckboxListTile>(find.byType(CheckboxListTile))
          .every((w) => w.value == false),
      isTrue,
    );
    expect(find.textContaining('Detected time zone'), findsOneWidget);
    expect(channel.starts, 0);
    expect(tester.takeException(), isNull);
  });
  testWidgets('forbidden settings hide controls', (tester) async {
    api.failure = ApiErrorKind.forbidden;
    await screen(tester, const NotificationSettingsScreen());
    expect(find.byType(CheckboxListTile), findsNothing);
    expect(find.text('You do not have access.'), findsWidgets);
  });
  testWidgets('preferences save only inbox categories with numeric version', (
    tester,
  ) async {
    await screen(tester, const NotificationSettingsScreen());
    final first = find.text('Manual approval').first;
    await tester.ensureVisible(first);
    await settle(tester);
    await tester.tap(first);
    final save = find.text('Save').first;
    await tester.ensureVisible(save);
    await settle(tester);
    await tester.tap(save);
    await settle(tester);
    expect(api.writes.single, {
      'version': 0,
      'categories': ['approval'],
    });
    expect(api.calls.last, 'PUT /workspaces/3/notification-preferences/1');
    expect(channel.starts, 0);
  });
  testWidgets('read all and delete require separate confirmations', (
    tester,
  ) async {
    await screen(tester, NotificationInboxScreen(onOpen: (_, _) {}));
    await tester.tap(find.byIcon(Icons.done_all));
    await settle(tester);
    expect(api.writes, isEmpty);
    await tester.tap(find.text('Mark all as read'));
    await settle(tester);
    expect(api.writes.single, {'all': true});
    final delete = find.byIcon(Icons.delete_outline).first;
    await tester.ensureVisible(delete);
    await settle(tester);
    await tester.tap(delete);
    await settle(tester);
    expect(api.writes, hasLength(1));
    await tester.tap(find.text('Delete'));
    await settle(tester);
    expect(api.calls, contains('DELETE /workspaces/3/notification-inbox/1'));
  });
  testWidgets('320px double text, 201 rows, paging and detail read', (
    tester,
  ) async {
    await screen(tester, NotificationInboxScreen(onOpen: (_, _) {}));
    expect(find.text('Notice 1'), findsOneWidget);
    await tester.tap(find.byIcon(Icons.chevron_right));
    await settle(tester);
    await tester.ensureVisible(find.text('Notice 21'));
    await settle(tester);
    await tester.tap(find.text('Notice 21'));
    await settle(tester);
    expect(api.writes.single['ids'], ['21']);
    expect(tester.takeException(), isNull);
  });
}
