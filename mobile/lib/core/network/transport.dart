import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import 'package:crypto/crypto.dart';
import 'package:dio/dio.dart';

import '../../contracts/api.dart';
import 'protocol_names.dart';

ApiException transportError(Object e, {bool write = false}) {
  if (e is ApiException) return e;
  final type = e is DioException ? e.type : null;
  final kind = switch (type) {
    DioExceptionType.cancel => ApiErrorKind.cancelled,
    DioExceptionType.connectionTimeout ||
    DioExceptionType.receiveTimeout ||
    DioExceptionType.sendTimeout => ApiErrorKind.timeout,
    _ => e is TimeoutException ? ApiErrorKind.timeout : ApiErrorKind.network,
  };
  return ApiException(
    kind,
    maybeDelivered:
        write &&
        type != DioExceptionType.connectionTimeout &&
        type != DioExceptionType.badCertificate,
  );
}

ApiException responseError(
  int status,
  String? code, {
  String message = '',
  bool write = false,
}) {
  final kind = switch (status) {
    401 => ApiErrorKind.unauthorized,
    403 => ApiErrorKind.forbidden,
    404 => ApiErrorKind.notFound,
    408 || 504 => ApiErrorKind.timeout,
    409 => ApiErrorKind.conflict,
    413 => ApiErrorKind.tooLarge,
    429 || 502 || 503 => ApiErrorKind.unavailable,
    >= 500 => ApiErrorKind.server,
    _ => ApiErrorKind.invalid,
  };
  return ApiException(
    kind,
    status: status,
    code: code,
    message: message,
    maybeDelivered: write && (status >= 500 || status == 408 || status < 400),
  );
}

Stream<ServerSentEvent> parseEvents(Stream<List<int>> bytes) async* {
  var name = '';
  final lines = <String>[];
  // bind() also accepts the Stream<Uint8List> of an HTTP body; transform() does not.
  await for (final line
      in utf8.decoder.bind(bytes).transform(const LineSplitter())) {
    if (line.isEmpty) {
      if (lines.isNotEmpty) {
        yield ServerSentEvent(
          name.isEmpty ? 'message' : name,
          lines.join('\n'),
        );
      }
      name = '';
      lines.clear();
      continue;
    }
    final split = line.indexOf(':');
    final field = split < 0 ? line : line.substring(0, split);
    var value = split < 0 ? '' : line.substring(split + 1);
    if (value.startsWith(' ')) value = value.substring(1);
    if (field == 'event') name = value;
    if (field == 'data') lines.add(value);
  }
}

// Use an explicit upgrade because WebSocket.connect does not expose followRedirects.
Future<WebSocket> upgrade(
  HttpClient http,
  Uri uri,
  Map<String, String> headers,
) async {
  final request = await http.getUrl(uri);
  request.followRedirects = false;
  final random = Random.secure();
  final key = base64.encode(List.generate(16, (_) => random.nextInt(256)));
  headers.forEach(request.headers.set);
  request.headers
    ..set('Connection', 'Upgrade')
    ..set('Upgrade', 'websocket')
    ..set('Sec-WebSocket-Key', key)
    ..set('Sec-WebSocket-Version', '13');
  final response = await request.close();
  if (response.statusCode != 101) {
    throw responseError(
      response.statusCode,
      response.headers.value(errorHeader),
    );
  }
  final expected = base64.encode(
    sha1
        .convert(ascii.encode('${key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11'))
        .bytes,
  );
  if (response.headers.value('sec-websocket-accept') != expected ||
      response.headers.value('upgrade')?.toLowerCase() != 'websocket' ||
      response.headers
              .value('connection')
              ?.toLowerCase()
              .split(',')
              .map((v) => v.trim())
              .contains('upgrade') !=
          true ||
      response.headers['sec-websocket-extensions'] != null ||
      response.headers['sec-websocket-protocol'] != null) {
    throw const ApiException(ApiErrorKind.invalid);
  }
  return WebSocket.fromUpgradedSocket(
    await response.detachSocket(),
    serverSide: false,
    compression: CompressionOptions.compressionOff,
  );
}

class ConnectedSocket implements ByteSocket {
  ConnectedSocket(this.socket);
  final WebSocket socket;
  @override
  Stream<Object> get frames => socket.map<Object>(
    (v) => v is String ? v : Uint8List.fromList(v as List<int>),
  );
  @override
  void sendBytes(Uint8List bytes) => socket.add(bytes);
  @override
  void sendText(String text) => socket.add(text);
  @override
  Future<void> close() async {
    await socket.close();
  }
}
