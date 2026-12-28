import 'dart:async';
import 'dart:convert';
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:url_launcher/url_launcher.dart';
import '../../contracts/storage.dart';
import '../../core/design/design.dart';
import '../../core/network/api_client.dart';

const channels = ['alpha', 'beta', 'stable'];
String channelOf(String version) =>
    version.contains('-') ? version.split('-').last : 'stable';

int compareVersions(String a, String b) {
  List<int> parts(String v) => [
    ...v.split('-').first.split('.').map(int.parse),
    channels.indexOf(channelOf(v)),
  ];
  final left = parts(a), right = parts(b);
  for (var i = 0; i < 4; i++) {
    final order = left[i].compareTo(right[i]);
    if (order != 0) return order;
  }
  return 0;
}

/// The official releases, from brand/brand.json through tool/build.dart. A build without it
/// matches no release, so it offers none.
@visibleForTesting
String releasesUrl = const String.fromEnvironment('UPDATE_URL');

Uri _release(String version) => Uri.parse('$releasesUrl/tag/v$version');

@visibleForTesting
Uri? updateFeedbackUri(String releaseAddress) {
  final uri = Uri.tryParse(releaseAddress);
  if (uri == null ||
      uri.scheme != 'https' ||
      uri.host != 'github.com' ||
      uri.hasPort ||
      uri.authority.contains('@') ||
      uri.hasQuery ||
      uri.hasFragment) {
    return null;
  }
  final match = RegExp(
    r'^/([A-Za-z0-9-]+)/([A-Za-z0-9_.-]+)/releases/?$',
  ).firstMatch(uri.path);
  if (match == null || const {'.', '..'}.contains(match[2])) return null;
  return uri.replace(path: '/${match[1]}/${match[2]}/issues/new');
}

Future<void> _showUpdateFeedback(BuildContext context) async {
  final destination = updateFeedbackUri(releasesUrl);
  var draft = '';
  await showDialog<void>(
    context: context,
    builder: (dialog) => StatefulBuilder(
      builder: (dialog, setState) {
        final t = AppStrings.of(dialog).t;
        return AlertDialog(
          scrollable: true,
          title: Text(t('security.updates.feedbackTitle')),
          content: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (destination != null) Text(t('security.updates.feedbackHelp')),
              TextField(
                minLines: 3,
                maxLines: 6,
                decoration: InputDecoration(
                  labelText: t('security.updates.feedbackLabel'),
                ),
                onChanged: (value) => setState(() => draft = value),
              ),
            ],
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(dialog),
              child: Text(t('security.close')),
            ),
            TextButton(
              onPressed: draft.trim().isEmpty
                  ? null
                  : () async {
                      try {
                        await Clipboard.setData(ClipboardData(text: draft));
                        if (dialog.mounted) {
                          Toast.show(dialog, t('mobile.copied'));
                        }
                      } catch (_) {
                        if (dialog.mounted) {
                          Toast.show(dialog, t('security.copyFailed'));
                        }
                      }
                    },
              child: Text(t('security.updates.feedbackCopy')),
            ),
            if (destination != null)
              TextButton(
                onPressed: () async {
                  try {
                    if (await launchUrl(
                      destination,
                      mode: LaunchMode.externalApplication,
                    )) {
                      return;
                    }
                  } catch (_) {
                    // Keep the draft available when a browser cannot open.
                  }
                  if (dialog.mounted) {
                    Toast.show(dialog, t('mobile.unavailable'));
                  }
                },
                child: Text(t('security.updates.feedbackOpen')),
              ),
          ],
        );
      },
    ),
  );
}

class UpdateResult {
  const UpdateResult(
    this.state, {
    this.server,
    this.latest,
    this.notes,
    this.seconds = 0,
  });
  final String state;
  final String? server, latest, notes;
  final int seconds;
  static UpdateResult parse(
    int status,
    Object? body,
    Map<String, String> target,
    String channel,
    String? current, {
    String? retry,
  }) {
    const legacy = UpdateResult('legacy');
    if (body is! Map<String, dynamic> ||
        body['schema'] is! int ||
        body['schema'] != 1 ||
        !body.keys.toSet().containsAll([
          'state',
          'server_version',
          'channel',
          'target',
          'latest',
          'build',
          'notes',
          'action',
          'url',
        ]) ||
        body['channel'] != channel ||
        body['target'] is! Map<String, dynamic> ||
        !mapEquals<String, dynamic>(body['target'], target)) {
      return legacy;
    }
    final server = clientVersion(body['server_version']);
    final state = body['state'];
    if (state != 'ok') {
      if ([
        'latest',
        'build',
        'notes',
        'action',
        'url',
      ].any((k) => body[k] != null)) {
        return legacy;
      }
      final seconds = int.tryParse(retry ?? '') ?? 0;
      return switch ((status, state)) {
        (200, 'unsupported') => UpdateResult('unpublished', server: server),
        (200, 'disabled') => UpdateResult('disabled', server: server),
        (400, 'invalid_request') => UpdateResult(
          'invalidRequest',
          server: server,
        ),
        (503, 'unavailable') => UpdateResult('offline', server: server),
        (429, 'rate_limited') when seconds > 0 => UpdateResult(
          'limited',
          seconds: seconds,
          server: server,
        ),
        _ => legacy,
      };
    }
    final v = clientVersion(body['latest']);
    final notes = body['notes'], build = body['build'];
    if (status != 200 ||
        v == null ||
        channelOf(v) != channel ||
        body['action'] != 'release_page' ||
        releasesUrl.isEmpty ||
        body['url'] != _release(v).toString() ||
        (notes != null && (notes is! String || notes.runes.length > 2000)) ||
        (build != null &&
            (build is! String ||
                !RegExp(r'^[a-zA-Z0-9._-]{1,64}$').hasMatch(build)))) {
      return legacy;
    }
    if (current == null) return UpdateResult('unknown', server: server);
    if (compareVersions(v, current) <= 0) {
      return UpdateResult('latest', server: server);
    }
    return UpdateResult(
      'available',
      server: server,
      latest: v,
      notes: notes as String?,
    );
  }
}

class ClientUpdates extends ChangeNotifier {
  ClientUpdates(LocalStore store, String? buildNumber)
    : this.forTarget(store, buildNumber, kind: mobileKind, arch: mobileArch);

  @visibleForTesting
  ClientUpdates.forTarget(
    this.store,
    this.buildNumber, {
    required String? kind,
    required String? arch,
    this._elapsed,
  }) : _target = {
         'kind': kind ?? '',
         'os': kind ?? '',
         'arch': arch ?? '',
         'package': 'flutter',
       };
  final LocalStore store;
  final String? buildNumber;
  final current = clientVersion(injectedVersion);
  DioApiClient? _client;
  String? channel;
  UpdateResult result = const UpdateResult('connect');
  VoidCallback? prompt;
  int _generation = 0;
  Timer? _timer;
  final _clock = Stopwatch()..start();
  final Duration Function()? _elapsed;
  Duration get _now => _elapsed?.call() ?? _clock.elapsed;
  bool _visible = false;
  final _started = <String>{};
  final _choices = <String, String>{};
  final _retries = <Uri, ({Duration receivedAt, UpdateResult result})>{};
  final Map<String, String> _target;
  String get _key =>
      jsonEncode([_client!.server.baseUrl.toString(), ..._target.values]);
  int get remaining {
    final retry = _retries[_client?.server.baseUrl];
    if (retry == null) return 0;
    final seconds = retry.result.seconds - (_now - retry.receivedAt).inSeconds;
    return seconds > 0 ? seconds : 0;
  }

  void select(DioApiClient? client) {
    if (identical(_client, client)) return;
    _client = client;
    _generation++;
    _timer?.cancel();
    channel = client == null ? null : _choices[_key];
    if (current != null) channel ??= channelOf(current!);
    result = UpdateResult(
      client == null
          ? 'connect'
          : channel == null
          ? 'unknown'
          : 'check',
    );
    if (client != null) _resumeRetry(client.server.baseUrl);
    notifyListeners();
    if (client != null && _started.add(_key)) {
      unawaited(_start(_generation));
    }
  }

  Future<void> _start(int generation) async {
    final key = _key;
    try {
      final saved = await store.readDocument('client.settings', key, 'channel');
      if (generation != _generation) return;
      final value = saved?['channel'];
      if (value is String && channels.contains(value)) {
        channel = _choices[key] = value;
      }
    } catch (_) {
      // A missing local preference leaves the version's channel selected.
    }
    if (generation == _generation) await check(automatic: true);
  }

  void _resumeRetry(Uri server) {
    if (remaining == 0) {
      _retries.remove(server);
      return;
    }
    final limited = _retries[server]!.result;
    result = limited;
    _timer = Timer.periodic(const Duration(seconds: 1), (timer) {
      if (remaining == 0) {
        timer.cancel();
        _retries.remove(server);
        result = UpdateResult('check', server: limited.server);
      }
      notifyListeners();
    });
  }

  Future<void> check({bool automatic = false}) async {
    final client = _client, c = channel;
    if (client == null ||
        c == null ||
        result.state == 'checking' ||
        remaining > 0) {
      return;
    }
    final kind = _target['kind']!, arch = _target['arch']!;
    if (kind.isEmpty || arch.isEmpty || kind == 'ios' && arch != 'aarch64') {
      result = const UpdateResult('unsupported');
      notifyListeners();
      return;
    }
    final server = client.server.baseUrl;
    _timer?.cancel();
    _retries.remove(server);
    final generation = ++_generation;
    result = const UpdateResult('checking');
    notifyListeners();
    UpdateResult next;
    try {
      final response = await client.checkUpdates({..._target, 'channel': c});
      next = UpdateResult.parse(
        response.statusCode!,
        jsonDecode(response.data ?? ''),
        _target,
        c,
        current,
        retry: response.headers.value('retry-after'),
      );
    } on FormatException {
      next = const UpdateResult('legacy');
    } catch (_) {
      next = const UpdateResult('offline');
    }
    if (generation != _generation) return;
    result = next;
    if (next.seconds > 0) {
      _retries[server] = (receivedAt: _now, result: next);
      _resumeRetry(server);
    }
    notifyListeners();
    if (automatic && next.latest != null) {
      try {
        final saved = await store.readDocument('client.settings', _key, c);
        if (generation == _generation &&
            saved?['skip'] != next.latest &&
            !_visible) {
          prompt?.call();
        }
      } catch (_) {
        // Failure to read a preference must not interrupt startup.
      }
    }
  }

  Future<void> _switch(BuildContext context, String value) async {
    if (value == channel || _client == null) return;
    final generation = _generation;
    final t = AppStrings.of(context).t;
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (dialog) => AlertDialog(
        scrollable: true,
        title: Text(t('mobile.updates.switch')),
        content: Text(value),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(dialog),
            child: Text(t('common.cancel')),
          ),
          AppButton(
            label: t('mobile.confirm'),
            onPressed: () => Navigator.pop(dialog, true),
          ),
        ],
      ),
    );
    if (confirmed != true || generation != _generation) return;
    _generation++;
    channel = _choices[_key] = value;
    unawaited(
      store
          .writeDocument('client.settings', _key, 'channel', {'channel': value})
          .catchError((Object _) {
            if (context.mounted) Toast.show(context, t('mobile.unavailable'));
          }),
    );
    if (remaining > 0) {
      notifyListeners();
      return;
    }
    result = const UpdateResult('check');
    await check();
  }

  Future<void> show(BuildContext context) async {
    if (_visible) return;
    _visible = true;
    try {
      await AppSheet.show<void>(
        context,
        initialSize: .8,
        child: ListenableBuilder(
          listenable: this,
          builder: (context, _) => _details(context),
        ),
      );
    } finally {
      _visible = false;
    }
  }

  Widget _details(BuildContext context) {
    final t = AppStrings.of(context).t;
    String label(String key) => t('mobile.updates.$key');
    final server = result.server, latest = result.latest;
    final diff = server == null || current == null
        ? 0
        : compareVersions(server, current!);
    final snapshot = result;
    return Padding(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 12,
        children: [
          Text(
            '${label("version")} · ${current ?? label("unknown")}',
            style: AppType.title,
          ),
          Text(
            '${label("build")} · ${buildNumber ?? t("common-domain.dashboard.unknown")}',
          ),
          if (_client != null) Text(_client!.server.baseUrl.toString()),
          Text('${label("server")} · ${server ?? label("unknown")}'),
          if (diff != 0) Text(label(diff < 0 ? 'older' : 'newer')),
          Text(
            '${label("channel")} · ${channel ?? t("common-domain.dashboard.unknown")}',
          ),
          if (_client != null)
            Wrap(
              spacing: 6,
              children: [
                for (final c in channels)
                  ChoiceChip(
                    label: Text(c),
                    selected: channel == c,
                    onSelected: (_) => _switch(context, c),
                  ),
              ],
            ),
          if (result.state == 'checking') const LinearProgressIndicator(),
          if (result.state != 'check')
            Text(
              label(result.state).replaceAll('{s}', '$remaining'),
              style: AppType.title,
            ),
          AppButton(label: label('check'), onPressed: () => check()),
          AppButton(
            secondary: true,
            label: t('security.updates.feedbackTitle'),
            onPressed: () => _showUpdateFeedback(context),
          ),
          if (latest != null) ...[
            Text('${label("target")} · $latest'),
            Text(
              result.notes?.isNotEmpty == true ? result.notes! : label('notes'),
            ),
            AppButton(
              label: label('release'),
              onPressed: () async {
                if (snapshot != result) return;
                try {
                  if (await launchUrl(
                    _release(latest),
                    mode: LaunchMode.externalApplication,
                  )) {
                    return;
                  }
                } catch (_) {}
                if (context.mounted) {
                  Toast.show(context, t('mobile.unavailable'));
                }
              },
            ),
            AppButton(
              secondary: true,
              label: label('later'),
              onPressed: () => Navigator.pop(context),
            ),
            AppButton(
              secondary: true,
              label: label('skip'),
              onPressed: () async {
                if (snapshot != result) return;
                try {
                  await store.writeDocument('client.settings', _key, channel!, {
                    'skip': latest,
                  });
                  if (context.mounted && snapshot == result) {
                    Navigator.pop(context);
                  }
                } catch (_) {
                  if (context.mounted) {
                    Toast.show(context, t('mobile.unavailable'));
                  }
                }
              },
            ),
          ],
        ],
      ),
    );
  }

  @override
  void dispose() {
    _generation++;
    _timer?.cancel();
    super.dispose();
  }
}
