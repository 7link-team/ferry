part of 'notifications.dart';

class NotificationSettingsScreen extends ConsumerWidget {
  const NotificationSettingsScreen({super.key});
  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final scope = ref.watch(activeScopeProvider);
    if (scope == null) {
      return AppScaffold(
        body: Text(AppStrings.of(context).t('mobile.expired')),
      );
    }
    return _Settings(key: ValueKey(scope), scope: scope);
  }
}

class _Settings extends ConsumerStatefulWidget {
  const _Settings({super.key, required this.scope});
  final ServerScope scope;
  @override
  ConsumerState<_Settings> createState() => _SettingsState();
}

class _SettingsState extends ConsumerState<_Settings> {
  final inbox = <String>{}, push = <String>{};
  int? version;
  final zone = TextEditingController(),
      start = TextEditingController(),
      end = TextEditingController();
  String suggestion = '';
  bool quiet = false,
      allowed = false,
      loading = true,
      saving = false,
      dirty = false;
  String? inboxError, pushError;
  late final PushManager manager;
  ServerScope get scope => widget.scope;
  String get path =>
      '/workspaces/${scope.workspaceId}/notification-preferences/1';
  ApiClient get api => ref.read(apiClientProvider(scope.serverId));
  bool get current => mounted && ref.read(activeScopeProvider) == scope;
  @override
  void initState() {
    super.initState();
    manager = ref.read(pushManagerProvider);
    scheduleMicrotask(load);
  }

  @override
  void dispose() {
    zone.dispose();
    start.dispose();
    end.dispose();
    super.dispose();
  }

  String format(int? v) => v == null
      ? ''
      : '${(v ~/ 60).toString().padLeft(2, '0')}:${(v % 60).toString().padLeft(2, '0')}';
  int? minutes(String v) {
    if (!RegExp(r'^([01]\d|2[0-3]):[0-5]\d$').hasMatch(v)) return null;
    return int.parse(v.substring(0, 2)) * 60 + int.parse(v.substring(3));
  }

  void readDevice() {
    final d = manager.device;
    push
      ..clear()
      ..addAll((d['categories'] as List? ?? []).cast<String>());
    zone.text = d['timezone'] ?? '';
    quiet = d['quiet_start'] != null;
    start.text = format(d['quiet_start']);
    end.text = format(d['quiet_end']);
    dirty = false;
  }

  Future<void> load() async {
    if (!current || saving) return;
    setState(() {
      loading = true;
      inboxError = null;
      pushError = null;
    });
    try {
      final prefs = await api.get(path);
      if (!current) return;
      final keys = (prefs['categories'] as List).cast<String>();
      if (!keys.every(categories.contains)) {
        throw const ApiException(ApiErrorKind.invalid);
      }
      version = prefs['version'] as int;
      inbox
        ..clear()
        ..addAll(keys);
    } catch (e) {
      version = null;
      inboxError = _error(e);
    }
    if (!current) return;
    try {
      if (manager.busy) {
        await manager.idle;
      } else {
        await manager.refresh();
      }
      if (!current) return;
      if (!dirty) readDevice();
      if (manager.available) {
        suggestion = await manager.channel.zone();
        allowed = await manager.channel.permission();
      }
    } catch (e) {
      if (current && manager.active && !dirty) readDevice();
      pushError = _error(e);
    }
    if (current) setState(() => loading = false);
  }

  Future<void> submit({bool device = false, bool close = false}) async {
    if (saving || loading || !current) return;
    setState(() => saving = true);
    try {
      if (close) {
        await manager.unsubscribe();
        if (current) readDevice();
      } else if (device) {
        final a = minutes(start.text), b = minutes(end.text);
        if (quiet && (a == null || b == null || a == b)) {
          throw const ApiException(ApiErrorKind.invalid);
        }
        await manager.save({
          'locale': AppStrings.of(context).locale.toLanguageTag(),
          'timezone': zone.text.trim(),
          'categories': categories.where(push.contains).toList(),
          'quiet_start': quiet ? a : null,
          'quiet_end': quiet ? b : null,
        });
        if (current) {
          readDevice();
          allowed = true;
        }
      } else {
        final saved = await api.send(
          'PUT',
          path,
          body: {
            'version': version,
            'categories': categories.where(inbox.contains).toList(),
          },
        );
        version = saved['version'] as int;
      }
      if (mounted && current) {
        if (device || close) {
          pushError = null;
        } else {
          inboxError = null;
        }
        Toast.show(context, _label(context, 'saved'));
      }
    } catch (e) {
      if (!mounted || !current) return;
      final error =
          e is ApiException &&
              e.kind == ApiErrorKind.conflict &&
              device &&
              !manager.active
          ? 'mobile.notify.taken'
          : _error(e);
      if (device || close) {
        pushError = error;
      } else {
        inboxError = error;
      }
      Toast.show(context, AppStrings.of(context).t(error));
    } finally {
      if (mounted) setState(() => saving = false);
    }
  }

  Widget choices(Set<String> values, bool enabled) => Column(
    children: [
      for (final key in categories)
        CheckboxListTile(
          controlAffinity: ListTileControlAffinity.leading,
          contentPadding: EdgeInsets.zero,
          title: Text(_label(context, key)),
          value: values.contains(key),
          onChanged: !enabled
              ? null
              : (v) => setState(() {
                  if (identical(values, push)) dirty = true;
                  if (v == true) {
                    values.add(key);
                  } else {
                    values.remove(key);
                  }
                }),
        ),
    ],
  );
  Widget failure(String key) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Text(
        AppStrings.of(context).t(key),
        style: TextStyle(color: AppTokens.of(context).destructive),
      ),
      AppButton(
        label: AppStrings.of(context).t('common.retry'),
        onPressed: saving || loading ? null : load,
      ),
    ],
  );
  Widget field(String key, TextEditingController controller, bool enabled) =>
      Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(_label(context, key)),
            Semantics(
              label: _label(context, key),
              child: TextField(
                controller: controller,
                enabled: enabled,
                onChanged: (_) => dirty = true,
                keyboardType: key == 'timezone'
                    ? TextInputType.text
                    : TextInputType.datetime,
                decoration: InputDecoration(
                  hintText: key == 'timezone' ? null : 'HH:mm',
                  border: const OutlineInputBorder(),
                ),
              ),
            ),
          ],
        ),
      );
  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final offline = ref.watch(onlineProvider).value == false;
    final apiName = ref.watch(apiClientProvider(scope.serverId)).server.name;
    final workspace =
        ref.watch(activeWorkspaceProvider)?.name ?? scope.workspaceId;
    final wide = MediaQuery.sizeOf(context).width >= 1200;
    return Scaffold(
      appBar: AppBar(
        centerTitle: false,
        title: Text(_label(context, 'settings'), style: AppType.title),
        actions: [
          IconButton(
            tooltip: t('common.refresh'),
            onPressed: saving || loading ? null : load,
            icon: const Icon(Icons.refresh),
          ),
        ],
      ),
      body: SafeArea(
        child: ListenableBuilder(
          listenable: manager,
          builder: (context, _) {
            final locked = saving || loading || manager.busy;
            final canEdit = !locked && !offline;
            final canPush =
                canEdit &&
                !manager.closing &&
                manager.available &&
                pushError != 'mobile.forbidden';
            final mail = AppCard(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Text(_label(context, 'inbox'), style: AppType.title),
                  if (inboxError != null) failure(inboxError!),
                  if (version != null && inboxError != 'mobile.forbidden') ...[
                    choices(inbox, canEdit),
                    AppButton(
                      label: t('common.save'),
                      onPressed:
                          canEdit && inboxError != 'mobile.notify.changed'
                          ? () => submit()
                          : null,
                    ),
                  ],
                ],
              ),
            );
            final phone = AppCard(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Text(_label(context, 'title'), style: AppType.title),
                  if (manager.closing) Text(_label(context, 'pendingClose')),
                  if (pushError != null) failure(pushError!),
                  if (pushError != 'mobile.forbidden') ...[
                    if (manager.active && !manager.closing && !manager.opening)
                      Text(
                        '${_label(context, 'subscribed')} · ${manager.device['provider']}',
                      ),
                    if (manager.active ||
                        manager.closing ||
                        manager.subscribed ||
                        manager.opening)
                      AppButton(
                        label: _label(context, 'unsubscribe'),
                        onPressed: locked ? null : () => submit(close: true),
                      ),
                    if (!manager.available) ...[
                      Text(_label(context, 'unavailable')),
                      if (!manager.channel.configured)
                        Text(_label(context, 'missing')),
                    ] else ...[
                      Text(manager.channel.provider == 'apns' ? 'APNs' : 'FCM'),
                      Text(
                        allowed
                            ? t('mobile.allowed')
                            : _label(context, 'denied'),
                      ),
                      choices(push, canPush),
                      if (suggestion.isNotEmpty)
                        TextButton(
                          onPressed: !canPush
                              ? null
                              : () => setState(() {
                                  zone.text = suggestion;
                                  dirty = true;
                                }),
                          child: Text(
                            '${_label(context, 'detected')} · $suggestion',
                          ),
                        ),
                      field('timezone', zone, canPush),
                      CheckboxListTile(
                        contentPadding: EdgeInsets.zero,
                        controlAffinity: ListTileControlAffinity.leading,
                        title: Text(_label(context, 'quiet')),
                        value: quiet,
                        onChanged: !canPush
                            ? null
                            : (v) => setState(() {
                                quiet = v == true;
                                dirty = true;
                                if (!quiet) {
                                  start.clear();
                                  end.clear();
                                }
                              }),
                      ),
                      if (quiet) ...[
                        field('quietStart', start, canPush),
                        field('quietEnd', end, canPush),
                      ],
                      AppButton(
                        label: manager.active
                            ? t('common.save')
                            : _label(context, 'subscribe'),
                        onPressed:
                            canPush && (manager.active || push.isNotEmpty)
                            ? () => submit(device: true)
                            : null,
                      ),
                    ],
                  ],
                ],
              ),
            );
            return Align(
              alignment: Alignment.topCenter,
              child: ConstrainedBox(
                constraints: BoxConstraints(maxWidth: wide ? 1120 : 720),
                child: SingleChildScrollView(
                  padding: const EdgeInsets.all(16),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      Text('$apiName · $workspace', style: AppType.subtitle),
                      const SizedBox(height: 12),
                      if (offline)
                        const ConnectionBanner(
                          status: ConnectionStatus.offline,
                        ),
                      if (locked)
                        LinearProgressIndicator(
                          semanticsLabel: t('common.loading'),
                        ),
                      if (!loading)
                        if (wide)
                          Row(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              Expanded(child: mail),
                              const SizedBox(width: 16),
                              Expanded(child: phone),
                            ],
                          )
                        else ...[
                          mail,
                          const SizedBox(height: 16),
                          phone,
                        ],
                    ],
                  ),
                ),
              ),
            );
          },
        ),
      ),
    );
  }
}
