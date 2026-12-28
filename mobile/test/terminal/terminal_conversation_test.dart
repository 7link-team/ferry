import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/contracts/storage.dart';
import 'package:mobile_client/features/conversations/terminal/history.dart';
import 'package:mobile_client/features/conversations/terminal/screen.dart';
import 'package:mobile_client/features/conversations/terminal/session.dart';

const _scope = ServerScope(
  serverId: 'server',
  userId: 'user',
  workspaceId: '7',
);
const _endpoint = '/workspaces/7/terminal-conversations/24';

class _Socket implements ByteSocket {
  final incoming = StreamController<Object>();
  final sent = <Json>[];

  @override
  Stream<Object> get frames => incoming.stream;

  void frame(String type, Json body) {
    incoming.add(jsonEncode({'type': type, 'generation': 2, ...body}));
  }

  @override
  Future<void> close() => incoming.close();

  @override
  void sendBytes(Uint8List bytes) => throw StateError('Expected JSON frames');

  @override
  void sendText(String text) => sent.add(asJson(jsonDecode(text)));
}

class _Client extends Fake implements ApiClient, TerminalConnectionApi {
  final socketConnection = _Socket();
  int connections = 0;
  final messages = <Json>[];
  final lookups = <String>[];
  final stops = <Json>[];
  bool uncertain = false;
  bool nativeEcho = false;

  @override
  Future<ByteSocket> terminalSocket(String path) async {
    expect(path, '$_endpoint/stream');
    connections++;
    return socketConnection;
  }

  @override
  Future<Json> get(
    String path, {
    Map<String, String>? query,
    bool userInitiated = false,
  }) async {
    if (path == _endpoint) {
      return {
        'id': '24',
        'title': 'Session',
        'generation': 2,
        'phase': 'running',
      };
    }
    if (path == '$_endpoint/messages') {
      return {
        'items': [
          if (nativeEcho && !query!.containsKey('line_offset'))
            {
              'line_offset': 12,
              'block_no': 0,
              'body': 'queued sample',
              'role': 'user',
            },
        ],
      };
    }
    if (path.startsWith('$_endpoint/message-receipts/')) {
      expect(query, {'generation': '2'});
      lookups.add(path);
      return {
        'send_id': messages.last['request_id'],
        'result': {'status': 'sent', 'line_offset': 12},
      };
    }
    throw StateError('Unexpected path $path');
  }

  @override
  Future<Json> terminalMessage(
    String path,
    String connection,
    Json body,
  ) async {
    expect(path, '$_endpoint/messages');
    expect(connection, 'e0f7036a-ee57-4a73-9644-a8380e9348c9');
    messages.add(body);
    if (uncertain)
      throw const ApiException(ApiErrorKind.timeout, maybeDelivered: true);
    return {
      'send_id': body['request_id'],
      'result': {'status': 'sent', 'line_offset': 12},
    };
  }

  @override
  Future<Json> send(
    String method,
    String path, {
    Object? body,
    Map<String, String>? query,
  }) async {
    expect(method, 'POST');
    expect(path, '$_endpoint/stops');
    stops.add(asJson(body));
    return {};
  }
}

class _Store extends Fake implements LocalStore {
  final saved = <(String, String, String), Json>{};

  @override
  Future<Json?> readDocument(
    String scope,
    String collection,
    String id,
  ) async => saved[(scope, collection, id)];

  @override
  Future<void> writeDocument(
    String scope,
    String collection,
    String id,
    Json value,
  ) async {
    saved[(scope, collection, id)] = value;
  }
}

void _chat(_Client client, String? reason) {
  client.socketConnection.frame('chat_state', {
    'connection_id': 'e0f7036a-ee57-4a73-9644-a8380e9348c9',
    'chat': {'reason': reason, 'receipt': null},
  });
}

void main() {
  test(
    'fragmented snapshots only ACK when painted and disconnected input never replays',
    () async {
      final client = _Client();
      final session = TerminalConversationSession(
        client,
        _endpoint,
        2,
        'running',
      );
      final painted = <List<int>>[];
      session.onPaint = ({bytes, required reset, columns, rows}) {
        expect(reset, true);
        expect(columns, 80);
        expect(rows, 24);
        painted.add(bytes!);
      };
      session.setVisible(true);
      await session.connect();
      expect(client.socketConnection.sent.single['type'], 'subscribe');
      client.socketConnection.frame('snapshot', {
        'seq': 8,
        'parts': 2,
        'part': 0,
        'bytes': [80, 0, 24, 0],
      });
      await Future<void>.delayed(Duration.zero);
      expect(painted, isEmpty);
      expect(client.socketConnection.sent, hasLength(1));
      client.socketConnection.frame('snapshot', {
        'seq': 8,
        'parts': 2,
        'part': 1,
        'bytes': [65],
      });
      await Future<void>.delayed(Duration.zero);
      expect(painted, [
        [65],
      ]);
      expect(client.socketConnection.sent.last, {
        'type': 'ack',
        'generation': 2,
        'seq': 8,
      });
      session.acquire();
      client.socketConnection.frame('writer_state', {
        'epoch': 17,
        'occupied': true,
      });
      await Future<void>.delayed(Duration.zero);
      session.input('x');
      expect(client.socketConnection.sent.last['epoch'], 17);
      session.disconnect();
      session.input('\r');
      expect(
        client.socketConnection.sent.where((item) => item['type'] == 'input'),
        hasLength(1),
      );
      expect(session.error, 'terminalInputUnknown');
      session.dispose();
    },
  );

  testWidgets(
    'terminal room queues busy chat, reconciles uncertain send, and uses one viewer across modes',
    (tester) async {
      final client = _Client()..uncertain = true;
      await tester.pumpWidget(
        MaterialApp(
          home: TerminalRoom(
            id: '24',
            api: client,
            scope: _scope,
            store: _Store(),
            writable: true,
          ),
        ),
      );
      await tester.pumpAndSettle();
      _chat(client, 'busy');
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), 'queued sample');
      await tester.pump();
      final send = find.byKey(const ValueKey('terminal-send'));
      expect(tester.widget<TextButton>(send).onPressed, isNotNull);
      await tester.tap(send);
      await tester.pumpAndSettle();
      expect(find.text('queued sample'), findsOneWidget);
      expect(client.messages, isEmpty);

      _chat(client, null);
      await tester.pumpAndSettle();
      expect(client.messages.single['generation'], 2);
      expect(client.messages.single['text'], 'queued sample');
      expect(
        client.messages.single['request_id'],
        matches(RegExp(r'^[a-f0-9-]+-7[a-f0-9]{3}-')),
      );

      client.nativeEcho = true;
      client.socketConnection.frame('history_changed', {});
      await tester.pump(const Duration(seconds: 3));
      await tester.pumpAndSettle();
      expect(client.lookups, hasLength(1));
      expect(client.messages, hasLength(1));
      expect(find.text('queued sample'), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey('terminal-show-console')));
      await tester.pumpAndSettle();
      client.socketConnection.frame('snapshot', {
        'seq': 20,
        'part': 0,
        'parts': 1,
        'bytes': [80, 0, 24, 0, 65],
      });
      await tester.pumpAndSettle();
      await tester.tap(find.text('Take control'));
      await tester.pumpAndSettle();
      client.socketConnection.frame('writer_state', {
        'epoch': 11,
        'occupied': true,
      });
      await tester.pumpAndSettle();
      client.socketConnection.frame('output', {
        'seq': 21,
        'bytes': utf8.encode('\x1b[6n'),
      });
      await tester.pumpAndSettle();
      expect(
        client.socketConnection.sent.where((frame) => frame['type'] == 'input'),
        isEmpty,
      );
      expect(client.socketConnection.sent.last, {
        'type': 'ack',
        'generation': 2,
        'seq': 21,
      });
      await tester.tap(find.byKey(const ValueKey('terminal-show-chat')));
      await tester.pumpAndSettle();
      expect(client.connections, 1);
      await tester.tap(find.text('End session'));
      await tester.pumpAndSettle();
      expect(client.stops, isEmpty);
      await tester.tap(find.text('End session').last);
      await tester.pumpAndSettle();
      expect(client.stops.single, {'generation': 2, 'confirmed': true});
      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  test(
    'terminal chat treats slash commands and over-limit UTF-8 as invalid',
    () {
      expect(canSubmitTerminalText(' /help'), isFalse);
      expect(canSubmitTerminalText(' \n '), isFalse);
      final emoji = String.fromCharCode(0x1f600);
      expect(canSubmitTerminalText(emoji * 4096), isTrue);
      expect(canSubmitTerminalText(emoji * 4097), isFalse);
    },
  );
}
