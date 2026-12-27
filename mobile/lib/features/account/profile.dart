import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import '../../contracts/api.dart';
import '../../contracts/json.dart';
import '../../contracts/providers.dart';
import '../../core/design/design.dart';
import '../../core/network/api_client.dart' show clientVersion;

final profileProvider = Provider.autoDispose
    .family<ProfileRepository, ServerScope>(
      (ref, scope) => ProfileRepository(
        ref.watch(apiClientProvider(scope.serverId)),
        () =>
            ref.mounted &&
            ref.read(activeScopeProvider) == scope &&
            ref.read(onlineProvider).value != false,
      ),
    );

class ProfileRepository {
  ProfileRepository(this._api, this._active);
  final ApiClient _api;
  final bool Function() _active;
  Future<Json> _get(String path, {Map<String, String>? query}) =>
      _api.get(path, query: query, userInitiated: true);
  Future<String> version() async =>
      (await _get('/status'))['version']?.toString() ?? '';
  Future<bool> otp() async => (await _get('/profile/otp'))['enabled'] as bool;
  Future<List<Json>> sessions() async =>
      asJsonList((await _get('/profile/sessions'))['items']);
  Future<({List<Json> items, bool more})> logins(int page) async {
    final data = await _get('/profile/logins', query: {'page': '$page'});
    final items = asJsonList(data['items']);
    return (
      items: items,
      more:
          page * (data['page_size'] as int? ?? items.length) <
          (data['total'] as int),
    );
  }

  Future<void> revoke(String? id) async {
    if (!_active()) throw const ApiException(ApiErrorKind.cancelled);
    await _api.send(
      'DELETE',
      id == null
          ? '/profile/sessions'
          : '/profile/sessions/${Uri.encodeComponent(id)}',
    );
  }

  Future<void> password(String current, String next) async {
    final data = await _get('/profile/1');
    if (!_active()) throw const ApiException(ApiErrorKind.cancelled);
    await _api.send(
      'PATCH',
      '/profile/1',
      body: {
        'name': data['name'] as String,
        'email': data['email'] as String,
        'version': data['version'] as int,
        'current_password': current,
        'new_password': next,
      },
    );
  }
}

String profileError(Object error) => switch (error) {
  ApiException(kind: ApiErrorKind.forbidden) => 'mobile.forbidden',
  ApiException(kind: ApiErrorKind.unauthorized) => 'mobile.expired',
  ApiException(kind: ApiErrorKind.network) => 'mobile.offline',
  ApiException(kind: ApiErrorKind.timeout) => 'mobile.timeout',
  _ => 'mobile.unavailable',
};

Widget profileStatus(
  BuildContext context,
  AsyncValue<Object?> value,
  VoidCallback retry,
) {
  final t = AppStrings.of(context).t;
  if (value.hasError) {
    return ErrorState(message: t(profileError(value.error!)), onRetry: retry);
  }
  return Semantics(
    label: t('security.loading'),
    child: const LinearProgressIndicator(),
  );
}

class DeviceRecord extends StatelessWidget {
  const DeviceRecord(this.item, {super.key, this.action, this.result});
  final Json item;
  final Widget? action;
  final String? result;
  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    String time(String field, [Json? source]) {
      final ms = int.tryParse('${(source ?? item)[field]}') ?? 0;
      if (ms <= 0 || ms > 8640000000000000) return '';
      final date = DateTime.fromMillisecondsSinceEpoch(ms, isUtc: true);
      return formatMoment(context, date);
    }

    final client = asJson(item['client']);
    final unknown = t('common-domain.dashboard.unknown');
    String field(String key) => switch (client[key]) {
      final String s when s.isNotEmpty => s,
      _ => unknown,
    };
    String label(String key) => t('mobile.updates.$key');
    final device = item['user_agent']?.toString().trim() ?? '';
    final place = [
      item['location'],
      item['ip'],
    ].whereType<String>().where((s) => s.isNotEmpty).join(' · ');
    return Padding(
      padding: AppType.rowPadding,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (result != null) Text(result!, style: AppType.title),
          if (item['current'] == true)
            Text(t('security.currentSession'), style: AppType.title),
          Text(
            device.isEmpty ? t('security.unknownDevice') : device,
            style: AppType.subtitle,
          ),
          if (result == null && client.isNotEmpty) ...[
            Text('${label("kind")} · ${field("kind")}'),
            Text(
              '${label("version")} · ${clientVersion(client["version"]) ?? label("unknown")}',
            ),
            Text('${label("build")} · ${field("build")}'),
            ExpansionTile(
              tilePadding: EdgeInsets.zero,
              expandedCrossAxisAlignment: CrossAxisAlignment.start,
              title: Text('${label("device")} · ${field("device")}'),
              children: [
                Text(
                  '${label("os")} · ${field("os")} ${client["os_version"] ?? ""}',
                ),
                Text('${label("arch")} · ${field("arch")}'),
                Text('${t("mobile.language")} · ${field("language")}'),
                Text(switch (client['source']) {
                  'reported' => label('reported'),
                  'ua' => label('guess'),
                  _ => unknown,
                }),
                Text(
                  '${label("changed")} · ${time("changed_at", client).isEmpty ? unknown : time("changed_at", client)}',
                ),
              ],
            ),
          ],
          if (place.isNotEmpty) Text(place),
          for (final field in ['created_at', 'seen_at'])
            if (time(field).isNotEmpty)
              Text(
                '${t(field == 'seen_at'
                    ? 'security.lastActive'
                    : result == null
                    ? 'security.signedInAt'
                    : 'security.loginTime')} · ${time(field)}',
                style: AppType.time.copyWith(
                  color: AppTokens.of(context).mutedForeground,
                ),
              ),
          ?action,
          const Divider(),
        ],
      ),
    );
  }
}
