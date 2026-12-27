import 'dart:async';
import 'dart:io';
import 'dart:ui';

import 'package:connectivity_plus/connectivity_plus.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_riverpod/misc.dart' show Override;
import 'package:package_info_plus/package_info_plus.dart';
import 'package:path/path.dart' as p;
import 'package:path_provider/path_provider.dart';

import '../contracts/api.dart';
import '../contracts/providers.dart';
import '../contracts/storage.dart';
import '../core/design/design.dart';
import '../core/network/api_client.dart';
import '../core/storage/local_store.dart';
import '../core/storage/secret_store.dart';
import '../features/auth/auth_repository.dart';
import '../features/conversations/data/conversation_repository.dart';
import '../features/notifications/notifications.dart';
import '../features/pending/data/inbox_repository.dart';
import '../features/security/app_lock.dart';
import '../features/settings/updates.dart';
import 'session.dart';

/// Everything that lives as long as the app.
class AppServices {
  AppServices._(
    this.store,
    this.secrets,
    this.theme,
    this.locale,
    this.agent,
    this.buildNumber,
  );

  final LocalStore store;
  final SecretStore secrets;
  final ThemeController theme;
  final LocaleController locale;
  final String? agent;
  final String? buildNumber;
  late final updates = ClientUpdates(store, buildNumber);
  final _clients = <String, DioApiClient>{};
  late final AppServers servers;
  late final NetworkAuthRepository auth;
  late final AppSession session;

  static Future<AppServices> start({
    LocalStore? store,
    SecretStore secrets = const SecureSecretStore(),
    Directory? directory,
  }) async {
    final root = directory ?? await getApplicationSupportDirectory();
    final opened = store ?? await DriftLocalStore.open(secrets);
    final package = await _package();
    final services = AppServices._(
      opened,
      secrets,
      await ThemeController.load(File(p.join(root.path, 'appearance.json'))),
      await LocaleController.load(opened),
      package?.agent,
      package?.build,
    );
    services
      ..servers = AppServers(opened, language: () => services.locale.tag)
      ..auth = NetworkAuthRepository(services.client, opened)
      ..session = AppSession(opened, services.servers, services.auth);
    services.servers.onRemove = services._forget;
    await services.session.restore();
    return services;
  }

  static Future<({String agent, String? build})?> _package() async {
    try {
      final info = await PackageInfo.fromPlatform();
      // Header values are ASCII; a localised name falls back to the package.
      final name = RegExp(r'^[\x21-\x7e][\x20-\x7e]*$').hasMatch(info.appName)
          ? info.appName.replaceAll(RegExp(r'[()/]'), ' ').trim()
          : info.packageName;
      return (
        agent: '$name/${info.version} (${Platform.isIOS ? 'iOS' : 'Android'})',
        build: info.buildNumber.isEmpty ? null : info.buildNumber,
      );
    } catch (_) {
      return null;
    }
  }

  DioApiClient client(String serverId) => _clients.putIfAbsent(serverId, () {
    final server = servers.byId(serverId);
    if (server == null) throw const ApiException(ApiErrorKind.notFound);
    return DioApiClient(
      server,
      secrets,
      language: () => locale.tag,
      agent: agent,
      buildNumber: buildNumber,
    );
  });

  Future<void> _forget(String serverId) async {
    final client = this.client(serverId);
    await client.clearCredentials();
    await store.clearScope('$serverId/');
    await client.close();
    _clients.remove(serverId);
  }

  /// Real touches keep the sign-in alive; polling never does.
  void touched() {
    final id = session.serverId;
    if (id == null || session.identity == null) return;
    unawaited(client(id).activity().catchError((Object _) {}));
  }

  List<Override> overrides({Stream<bool> Function() online = _online}) => [
    localStoreProvider.overrideWithValue(store),
    secretStoreProvider.overrideWithValue(secrets),
    serverRepositoryProvider.overrideWithValue(servers),
    authRepositoryProvider.overrideWithValue(auth),
    apiClientProvider.overrideWith((ref, id) => client(id)),
    activeScopeProvider.overrideWith((ref) {
      _follow(ref, session);
      return session.scope;
    }),
    activeWorkspaceProvider.overrideWith((ref) {
      _follow(ref, session);
      return session.workspace;
    }),
    onlineProvider.overrideWith((ref) => online()),
    conversationRepositoryProvider.overrideWith((ref, scope) {
      final repository = LiveConversationRepository(
        client(scope.serverId),
        store,
        scope,
        onInboxChanged: () =>
            ref.read(inboxRepositoryProvider(scope)).refresh(),
        beforeAllow: ref.read(approvalGateProvider),
      );
      ref.listen(
        foregroundProvider,
        (_, value) => repository.setForeground(value),
        fireImmediately: true,
      );
      ref.onDispose(repository.dispose);
      return repository;
    }),
    pushChannelProvider.overrideWith((ref) {
      final channel = NativePushChannel(
        firebaseOptions: _firebase,
        apnsEnabled: const bool.fromEnvironment('PUSH_APNS'),
      );
      ref.onDispose(channel.dispose);
      return channel;
    }),
    approvalGateProvider.overrideWith(
      (ref) =>
          () => ref
              .read(appLockProvider.notifier)
              .beforeApproval(
                AppStrings(
                  locale.locale ?? PlatformDispatcher.instance.locale,
                ).t('mobile.confirm'),
              ),
    ),
    draftStoreProvider.overrideWith(
      (ref, scope) =>
          (ref.watch(conversationRepositoryProvider(scope))
                  as LiveConversationRepository)
              .drafts,
    ),
    inboxRepositoryProvider.overrideWith((ref, scope) {
      final repository = LiveInboxRepository(
        client(scope.serverId),
        store,
        scope,
      );
      ref.listen(
        foregroundProvider,
        (_, value) => repository.setForeground(value),
        fireImmediately: true,
      );
      ref.onDispose(repository.dispose);
      return repository;
    }),
  ];

  static void _follow(Ref ref, Listenable source) {
    source.addListener(ref.invalidateSelf);
    ref.onDispose(() => source.removeListener(ref.invalidateSelf));
  }

  static Stream<bool> _online() async* {
    bool up(List<ConnectivityResult> r) =>
        r.any((v) => v != ConnectivityResult.none);
    final connectivity = Connectivity();
    yield up(await connectivity.checkConnectivity());
    yield* connectivity.onConnectivityChanged.map(up).distinct();
  }

  Future<void> close() async {
    updates.dispose();
    session.dispose();
    for (final client in _clients.values.toList()) {
      await client.close();
    }
    _clients.clear();
    await auth.dispose();
    await servers.dispose();
    theme.dispose();
    locale.dispose();
  }
}

/// Public client values of the distributor's own project, given at build time.
/// Without them push reports itself as not available and never starts.
const _firebase = {
  'apiKey': String.fromEnvironment('PUSH_FIREBASE_API_KEY'),
  'appId': String.fromEnvironment('PUSH_FIREBASE_APP_ID'),
  'projectId': String.fromEnvironment('PUSH_FIREBASE_PROJECT_ID'),
  'messagingSenderId': String.fromEnvironment('PUSH_FIREBASE_SENDER_ID'),
};

final foregroundProvider = NotifierProvider<Foreground, bool>(Foreground.new);

class Foreground extends Notifier<bool> {
  @override
  bool build() => true;
  void set(bool value) => state = value;
}

/// The chosen language, or null to follow the system.
class LocaleController extends ChangeNotifier {
  LocaleController._(this._store, this._locale);
  final LocalStore _store;
  Locale? _locale;
  Locale? get locale => _locale;

  static const _scope = 'client.settings';
  static const _collection = 'language';
  static const _id = 'current';

  static Future<LocaleController> load(LocalStore store) async {
    final saved = await store.readDocument(_scope, _collection, _id);
    final tag = saved?['tag'];
    return LocaleController._(
      store,
      AppStrings.supportedLocales
          .where((l) => l.toLanguageTag() == tag)
          .firstOrNull,
    );
  }

  /// Sent as Accept-Language.
  String get tag =>
      (_locale ?? PlatformDispatcher.instance.locale).toLanguageTag();

  Future<void> choose(Locale? value) async {
    await _store.writeDocument(_scope, _collection, _id, {
      'tag': value?.toLanguageTag(),
    });
    _locale = value;
    notifyListeners();
  }
}
