import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:dio/dio.dart';

import '../../contracts/api.dart';
import '../../contracts/json.dart';
import '../../contracts/storage.dart';
import '../../core/network/protocol_names.dart';
import '../../core/network/transport.dart';

Uri normalizeServerUrl(String input, {bool allowHttp = false}) {
  const invalid = ApiException(ApiErrorKind.invalid);
  final value = input.trim();
  if (value.isEmpty ||
      value.contains(RegExp(r'[\s\\]')) ||
      value.startsWith('/')) {
    throw invalid;
  }
  final explicit = value.contains('://');
  final text = explicit ? value : 'https://$value';
  final uri = Uri.tryParse(text);
  if (uri == null ||
      uri.host.isEmpty ||
      uri.host.contains('%') ||
      uri.userInfo.isNotEmpty ||
      uri.authority.contains('@') ||
      uri.port < 1 ||
      uri.port > 65535 ||
      uri.scheme != 'https' &&
          !(allowHttp && explicit && uri.scheme == 'http')) {
    throw invalid;
  }
  return Uri.parse(uri.origin + uri.path.replaceFirst(RegExp(r'/+$'), ''));
}

class StoredServerRepository implements ServerRepository {
  StoredServerRepository(this._store, {this.language});
  final LocalStore _store;
  final String Function()? language;
  static const _scope = 'client.servers';
  static const _collection = 'profiles';
  final _updates = StreamController<void>.broadcast();
  static String _id(Uri uri) =>
      sha256.convert(utf8.encode(uri.toString())).toString();

  @override
  Future<ServerProfile> probe(String input, {bool allowHttp = false}) async {
    final uri = normalizeServerUrl(input, allowHttp: allowHttp);
    const limit = Duration(seconds: 25);
    final dio = Dio(
      BaseOptions(
        followRedirects: false,
        connectTimeout: limit,
        receiveTimeout: limit,
        validateStatus: (_) => true,
        headers: {
          requestHeader: '1',
          'Accept-Language':
              language?.call() ?? Platform.localeName.replaceAll('_', '-'),
        },
      ),
    );
    try {
      final response = await dio
          .get<String>(
            '$uri/api/status',
            options: Options(responseType: ResponseType.plain),
          )
          .timeout(limit);
      final status = response.statusCode!;
      if (status < 200 || status >= 300) {
        throw responseError(status, response.headers[errorHeader]?.firstOrNull);
      }
      if (asJson(jsonDecode(response.data ?? ''))['ok'] != true) {
        throw const ApiException(ApiErrorKind.invalid);
      }
      return ServerProfile(
        id: _id(uri),
        baseUrl: uri,
        name: uri.authority + uri.path,
      );
    } on FormatException {
      throw const ApiException(ApiErrorKind.invalid);
    } catch (e) {
      throw transportError(e);
    } finally {
      dio.close(force: true);
    }
  }

  @override
  Future<void> save(ServerProfile profile) async {
    if (profile.id != _id(profile.baseUrl)) {
      throw const ApiException(ApiErrorKind.invalid);
    }
    await _store.writeDocument(_scope, _collection, profile.id, {
      'url': profile.baseUrl.toString(),
      'name': profile.name,
    });
    _updates.add(null);
  }

  @override
  Future<void> remove(String serverId) async {
    await _store.deleteDocument(_scope, _collection, serverId);
    _updates.add(null);
  }

  @override
  Stream<List<ServerProfile>> watch() =>
      Stream<void>.multi((controller) {
        final sub = _updates.stream.listen(
          controller.add,
          onDone: controller.close,
        );
        controller.onCancel = sub.cancel;
        controller.add(null);
      }).asyncMap((_) async {
        final profiles = await _store.documents(_scope, _collection);
        return profiles
            .map((p) {
              final uri = normalizeServerUrl(
                p['url'] as String,
                allowHttp: true,
              );
              return ServerProfile(
                id: _id(uri),
                baseUrl: uri,
                name: p['name'] as String,
              );
            })
            .toList(growable: false);
      });

  Future<void> dispose() => _updates.close();
}
