import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/storage.dart';
import 'package:mobile_client/core/network/api_client.dart';
import 'package:mobile_client/core/network/protocol_names.dart';
import 'package:mobile_client/features/auth/auth_repository.dart';
import 'package:mobile_client/features/servers/server_repository.dart';

class Secrets implements SecretStore {
  final data = <String, String>{};
  @override
  Future<void> delete(String key) async {
    data.remove(key);
  }

  @override
  Future<String?> read(String key) async => data[key];
  @override
  Future<void> write(String key, String value) async {
    data[key] = value;
  }
}

class Cache extends Fake implements LocalStore {
  final rows = <String, Map<String, dynamic>>{};
  @override
  Future<List<Map<String, dynamic>>> documents(
    String scope,
    String collection,
  ) async => rows.values.toList();
  @override
  Future<void> writeDocument(
    String scope,
    String collection,
    String id,
    Map<String, dynamic> value,
  ) async {
    rows[id] = value;
  }

  @override
  Future<void> deleteDocument(
    String scope,
    String collection,
    String id,
  ) async {
    rows.remove(id);
  }

  String? cleared;
  @override
  Future<void> clearScope(String scopePrefix) async {
    cleared = scopePrefix;
  }
}

Future<HttpServer> serve(FutureOr<void> Function(HttpRequest) handle) async {
  final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
  addTearDown(() => server.close(force: true));
  server.listen((r) async {
    await handle(r);
    if (!WebSocketTransformer.isUpgradeRequest(r) ||
        r.response.statusCode != 101) {
      await r.response.close();
    }
  });
  return server;
}

String url(HttpServer server) => 'http://127.0.0.1:${server.port}/prefix';
void pair(HttpResponse response, String value) {
  response.headers.add('Set-Cookie', '$accessCookie=$value; Path=/; HttpOnly');
  response.headers.add(
    'Set-Cookie',
    '$refreshCookie=r$value; Path=/api/sessions; HttpOnly',
  );
}

void reply(HttpRequest request, Object body, {int status = 200}) {
  request.response.statusCode = status;
  request.response.headers.contentType = ContentType.json;
  request.response.write(jsonEncode(body));
}

void main() {
  late Secrets secrets;
  late Cache cache;
  setUp(() {
    secrets = Secrets();
    cache = Cache();
  });
  DioApiClient client(HttpServer server) {
    final api = DioApiClient(
      ServerProfile(
        id: server.port.toString(),
        baseUrl: Uri.parse(url(server)),
        name: 'local',
      ),
      secrets,
      language: () => 'ms-MY',
    );
    addTearDown(api.close);
    return api;
  }

  test(
    'concurrent rejected foreground reads share one credential rotation',
    () async {
      final both = Completer<void>();
      var reads = 0, refreshes = 0;
      final server = await serve((r) async {
        switch (r.uri.path) {
          case '/prefix/api/sessions':
            pair(r.response, 'stale');
            reply(r, {});
          case '/prefix/api/sessions/refresh':
            refreshes++;
            pair(r.response, 'fresh');
            reply(r, {});
          case '/prefix/api/me':
            reply(r, {}, status: 401);
          default:
            if (r.headers.value('cookie') == '$accessCookie=stale') {
              if (++reads == 2) both.complete();
              await both.future.timeout(const Duration(seconds: 3));
              reply(r, {}, status: 401);
            } else {
              expect(r.headers.value('cookie'), '$accessCookie=fresh');
              reply(r, {'ok': true});
            }
        }
      });
      final api = client(server);
      await api.send('POST', '/sessions');
      final results = await Future.wait([
        api.get('/a', userInitiated: true),
        api.get('/b', userInitiated: true),
      ]);
      expect(results.map((r) => r['ok']), [true, true]);
      expect(refreshes, 1);
    },
  );

  test(
    'transfer progress, prefixed authenticated socket and binary frames',
    () async {
      final dir = await Directory.systemTemp.createTemp('client-transfer');
      addTearDown(() => dir.delete(recursive: true));
      final input = await File('${dir.path}/input').writeAsString('payload');
      final output = File('${dir.path}/output');
      final server = await serve((r) async {
        if (r.uri.path.endsWith('/sessions')) {
          pair(r.response, 'user');
          reply(r, {});
          return;
        }
        expect(r.headers.value('cookie'), '$accessCookie=user');
        switch (r.uri.path) {
          case '/prefix/api/upload':
            final content = await utf8.decoder.bind(r).join();
            expect(content, contains('name="file"'));
            expect(content, contains('filename="test.txt"'));
            expect(content, contains('payload'));
            reply(r, {'id': '1'});
          case '/prefix/api/download':
            r.response.contentLength = 7;
            r.response.add(utf8.encode('payload'));
          case '/prefix/api/socket':
            expect(r.uri.queryParameters['after'], '10');
            final ws = await WebSocketTransformer.upgrade(r);
            ws.listen(ws.add);
          default:
            fail(r.uri.path);
        }
      });
      final api = client(server);
      await api.send('POST', '/sessions');
      var sent = 0, received = 0;
      final result = await api.upload(
        '/upload',
        filePath: input.path,
        fileName: 'test.txt',
        onProgress: (s, t) => sent = s,
      );
      expect(result['id'], '1');
      expect(sent, greaterThan(7));
      await api.download(
        '/download',
        output.path,
        onProgress: (s, t) => received = s,
      );
      expect(await output.readAsString(), 'payload');
      expect(received, 7);
      final socket = await api.socket('/socket', query: {'after': '10'});
      final frames = socket.frames.take(2).toList();
      socket.sendText('ready');
      socket.sendBytes(Uint8List.fromList([0, 255]));
      final got = await frames.timeout(const Duration(seconds: 5));
      expect(got.first, 'ready');
      expect(got.last, isA<Uint8List>());
      expect(got.last, [0, 255]);
      await socket.close();
    },
  );

  test(
    'a failed proactive refresh never marks an unsent write as delivered',
    () async {
      var writes = 0;
      final server = await serve((r) async {
        if (r.uri.path.endsWith('/sessions')) {
          pair(r.response, 'stale');
          reply(r, {});
        } else if (r.uri.path.endsWith('/me')) {
          reply(r, {
            'session': {
              'server_time_ms': 1,
              'access_expires_at_ms': 100,
              'refresh_expires_at_ms': 90000,
              'auto_renew': true,
              'refreshable': true,
            },
          });
        } else if (r.uri.path.endsWith('/refresh')) {
          (await r.response.detachSocket(writeHeaders: false)).destroy();
        } else {
          writes++;
          reply(r, {});
        }
      });
      final api = client(server);
      await api.send('POST', '/sessions');
      await api.get('/me');
      await expectLater(
        api.send('POST', '/decision'),
        throwsA(
          isA<ApiException>().having((e) => e.maybeDelivered, 'unsent', false),
        ),
      );
      expect(writes, 0);
      expect(secrets.data, isNotEmpty);
    },
  );

  test('normalization and explicit HTTP consent, prefixed probe', () async {
    final server = await serve((r) {
      expect(r.uri.path, '/prefix/api/status');
      reply(r, {'ok': true});
    });
    final repo = StoredServerRepository(cache);
    addTearDown(repo.dispose);
    expect(await repo.watch().first, isEmpty);
    expect(
      normalizeServerUrl(' Example.COM:443/p/// ').toString(),
      'https://example.com/p',
    );
    for (final bad in [
      url(server),
      'https://a:b@host',
      'file:///tmp',
      'https://',
    ]) {
      await expectLater(repo.probe(bad), throwsA(isA<ApiException>()));
    }
    expect(
      (await repo.probe(
        '${url(server)}///',
        allowHttp: true,
      )).baseUrl.toString(),
      url(server),
    );
    final profile = await repo.probe(url(server), allowHttp: true);
    await repo.save(profile);
    await repo.save(profile);
    expect((await repo.watch().first).single.id, profile.id);
    await repo.remove(profile.id);
    expect(await repo.watch().first, isEmpty);
  });
  test('a poll beside the opening check outlives a stale credential', () async {
    var rotations = 0;
    final polled = Completer<void>();
    final server = await serve((r) async {
      final fresh = r.headers.value('cookie') == '$accessCookie=new';
      switch (r.uri.path) {
        case '/prefix/api/sessions':
          pair(r.response, 'old');
          reply(r, {});
        case '/prefix/api/sessions/refresh':
          rotations++;
          pair(r.response, 'new');
          reply(r, {});
        case '/prefix/api/me':
          // The poll is turned down first, as on a cold start.
          await polled.future.timeout(const Duration(seconds: 3));
          await Future<void>.delayed(const Duration(milliseconds: 50));
          reply(r, {}, status: fresh ? 200 : 401);
        default:
          reply(r, {'ok': fresh}, status: fresh ? 200 : 401);
          if (!polled.isCompleted) polled.complete();
      }
    });
    await client(server).send('POST', '/sessions');
    final api = client(server);
    final results = await Future.wait([
      api.get('/me', userInitiated: true),
      api.get('/inbox'),
    ]);
    expect(results.last['ok'], true);
    expect(rotations, 1);
  });
  test(
    'same user on independent servers, atomic pairs, prefix and cookie boundaries',
    () async {
      final clients = <ApiClient>[];
      for (final tag in ['one', 'two']) {
        final server = await serve((r) {
          expect(r.headers.value(requestHeader), '1');
          expect(r.headers.value('accept-language'), 'ms-MY');
          if (r.uri.path == '/prefix/api/sessions') {
            pair(r.response, tag);
            reply(r, {'id': '7'});
            return;
          }
          expect(r.headers.value('cookie'), '$accessCookie=$tag');
          reply(r, {
            'user': {'id': '7'},
          });
        });
        final api = client(server);
        await api.send('POST', '/sessions', body: {});
        await client(server).get('/sessions-other');
        await api.get('/me');
        clients.add(api);
      }
      await Future.wait(clients.map((c) => c.get('/me')));
      expect(secrets.data, hasLength(2));
    },
  );
  test(
    'background defers 401, foreground races rotate once and writes never replay',
    () async {
      var rotations = 0, writes = 0;
      final server = await serve((r) async {
        switch (r.uri.path) {
          case '/prefix/api/sessions':
            pair(r.response, 'old');
            reply(r, {});
          case '/prefix/api/sessions/refresh':
            expect(r.headers.value('cookie'), contains('$refreshCookie=rold'));
            rotations++;
            await Future<void>.delayed(const Duration(milliseconds: 30));
            pair(r.response, 'new');
            reply(r, {});
          case '/prefix/api/write':
            writes++;
            reply(r, {}, status: 401);
          default:
            reply(
              r,
              {},
              status: r.headers.value('cookie') == '$accessCookie=new'
                  ? 200
                  : 401,
            );
        }
      });
      final api = client(server);
      await api.send('POST', '/sessions');
      await expectLater(api.get('/poll'), throwsA(isA<ApiException>()));
      expect(rotations, 0);
      await Future.wait(
        List.generate(10, (_) => api.get('/read', userInitiated: true)),
      );
      expect(rotations, 1);
      await expectLater(
        api.send('POST', '/write'),
        throwsA(isA<ApiException>()),
      );
      expect(writes, 1);
    },
  );
  test(
    'server-relative renewal only on activity, final grant clamped',
    () async {
      var count = 0;
      final meta = {
        'server_time_ms': 1,
        'access_expires_at_ms': 5000,
        'refresh_expires_at_ms': 100000,
        'access_ttl_ms': 60000,
        'auto_renew': true,
        'refreshable': true,
      };
      final server = await serve((r) {
        if (r.uri.path.endsWith('/sessions')) {
          pair(r.response, 'a');
          reply(r, {});
        } else if (r.uri.path.endsWith('/refresh')) {
          count++;
          pair(r.response, 'b');
          reply(r, {...meta, 'refresh_expires_at_ms': 5000});
        } else {
          reply(r, {'session': meta});
        }
      });
      final api = client(server);
      await api.send('POST', '/sessions');
      await api.get('/me');
      await api.get('/poll');
      expect(count, 0);
      await api.get('/read', userInitiated: true);
      await api.get('/read', userInitiated: true);
      expect(count, 1);
    },
  );
  test(
    'lost rotation then definitive rejection locks session and preserves drafts',
    () async {
      var count = 0;
      final server = await serve((r) async {
        if (r.uri.path.endsWith('/sessions')) {
          pair(r.response, 'lost');
          reply(r, {});
          return;
        }
        if (r.uri.path.endsWith('/refresh') && ++count == 1) {
          (await r.response.detachSocket(writeHeaders: false)).destroy();
          return;
        }
        reply(r, {}, status: 401);
      });
      final api = client(server);
      final auth = NetworkAuthRepository((_) => api, cache);
      final id = api.server.id;
      await api.send('POST', '/sessions');
      await expectLater(auth.reload(id), throwsA(isA<ApiException>()));
      expect(secrets.data, isNotEmpty);
      await expectLater(auth.reload(id), throwsA(isA<ApiException>()));
      expect((auth.current(id) as SessionSignedOut).expired, isTrue);
      expect(secrets.data, isEmpty);
      expect(cache.cleared, isNull);
    },
  );
  test(
    'rejects redirects for HTTP and socket, preserves error code and uncertain delivery',
    () async {
      var leaks = 0;
      final target = await serve((r) {
        leaks++;
      });
      final server = await serve((r) async {
        if (r.uri.path.endsWith('/lost')) {
          (await r.response.detachSocket(writeHeaders: false)).destroy();
          return;
        }
        if (r.uri.path.endsWith('/conflict')) {
          r.response.headers.set('X-Error-Code', 'closed');
          reply(r, {'error': 'already closed'}, status: 409);
          return;
        }
        await r.response.redirect(Uri.parse(url(target)));
      });
      final api = client(server);
      await expectLater(api.get('/redirect'), throwsA(isA<ApiException>()));
      await expectLater(api.socket('/redirect'), throwsA(isA<ApiException>()));
      expect(leaks, 0);
      await expectLater(
        api.send('POST', '/lost'),
        throwsA(
          isA<ApiException>().having(
            (e) => e.maybeDelivered,
            'uncertain',
            true,
          ),
        ),
      );
      await expectLater(
        api.get('/conflict'),
        throwsA(
          isA<ApiException>()
              .having((e) => e.code, 'code', 'closed')
              .having((e) => e.kind, 'kind', ApiErrorKind.conflict),
        ),
      );
    },
  );
  test(
    'stream splits UTF-8, CRLF, comments, multi-line and incomplete events',
    () async {
      final server = await serve((r) async {
        r.response.headers.contentType = ContentType('text', 'event-stream');
        r.response.bufferOutput = false;
        for (final byte in utf8.encode(
          ':ping\r\nevent: changed\r\ndata: 你\r\ndata:  two\r\n\r\ndata:\n\ndata: unfinished',
        )) {
          r.response.add([byte]);
          await r.response.flush();
        }
      });
      final events = await client(server).events('/changes').toList();
      expect(events.map((e) => e.event), ['changed', 'message']);
      expect(events.map((e) => e.data), ['你\n two', '']);
    },
  );
  test(
    'normal OTP uses the login token and logout closes authenticated streams',
    () async {
      final closed = Completer<void>();
      final server = await serve((r) async {
        if (r.uri.path.endsWith('/otp')) {
          final data = jsonDecode(await utf8.decoder.bind(r).join());
          expect(data, {
            'token': 'stage',
            'code': '012345',
            'use_recovery': false,
          });
          pair(r.response, 'live');
          reply(r, {'id': '7'});
        } else if (r.uri.path.endsWith('/socket')) {
          final ws = await WebSocketTransformer.upgrade(r);
          ws.listen((_) {}, onDone: closed.complete);
        } else if (r.method == 'DELETE') {
          expect(r.headers.value('cookie'), contains('$refreshCookie=rlive'));
          reply(r, {'ok': true});
        } else {
          reply(r, {
            'user': {'id': '7'},
          });
        }
      });
      final api = client(server);
      final repo = NetworkAuthRepository((_) => api, cache);
      await repo.submitOtp(api.server.id, otpToken: 'stage', code: '012345');
      final socket = await api.socket('/socket');
      final end = socket.frames.drain<void>();
      await repo.logout(api.server.id);
      await closed.future.timeout(const Duration(seconds: 5));
      await end.timeout(const Duration(seconds: 5));
      expect(repo.current(api.server.id), isA<SessionSignedOut>());
    },
  );
  test('428 verification, one-use token, recovery and logout', () async {
    final server = await serve((r) async {
      final text = await utf8.decoder.bind(r).join();
      final body = text.isEmpty ? {} : jsonDecode(text);
      switch (r.uri.path) {
        case '/prefix/api/sessions':
          if (r.method == 'DELETE') {
            reply(r, {});
            return;
          }
          if (body['login_verification_token'] == 'verified') {
            reply(r, {'otp_required': true, 'otp_token': 'second'});
          } else {
            reply(r, {}, status: 428);
          }
        case '/prefix/api/sessions/challenge':
          reply(r, {'required': true, 'kind': 'math', 'id': 'first'});
        case '/prefix/api/sessions/challenge/verify':
          expect(body['login_challenge_answer'], '4');
          reply(r, {'login_verification_token': 'verified'});
        case '/prefix/api/sessions/otp':
          expect(body['use_recovery'], true);
          expect(body['token'], 'second');
          pair(r.response, 'ok');
          reply(r, {'id': '7'});
        case '/prefix/api/me':
          reply(r, {
            'user': {'id': '7'},
          });
        default:
          fail(r.uri.path);
      }
    });
    final api = client(server);
    final repo = NetworkAuthRepository((_) => api, cache);
    final id = api.server.id;
    Future<LoginResult> login([String? token]) => repo.login(
      id,
      email: 'a@b.c',
      password: 'secret',
      challengeToken: token,
    );
    expect((await login()).step, LoginStep.challenge);
    final proof = await repo.verifyChallenge(id, {
      'email': 'a@b.c',
      'login_challenge_id': 'first',
      'login_challenge_answer': '4',
    });
    final otp = await login(proof.detail['login_verification_token']);
    expect(otp.step, LoginStep.otp);
    await repo.submitOtp(
      id,
      otpToken: otp.detail['otp_token'],
      code: 'abcdef01-23456789-abcdef01-23456789',
    );
    expect((repo.current(id) as SessionActive).identity.userId, '7');
    await repo.logout(id);
    expect(cache.cleared, '$id/');
    expect(secrets.data, isEmpty);
  });
}
