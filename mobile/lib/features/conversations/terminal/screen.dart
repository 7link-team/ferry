import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:uuid/uuid.dart';

import '../../../app/terminal_view.dart';
import '../../../contracts/api.dart';
import '../../../contracts/json.dart';
import '../../../contracts/providers.dart';
import '../../../contracts/storage.dart';
import '../../../core/design/design.dart';
import '../ui/chat_common.dart';
import 'history.dart';
import 'session.dart';

final terminalCapabilityProvider = FutureProvider.autoDispose
    .family<bool, ServerScope>((ref, scope) async {
      final api = ref.watch(apiClientProvider(scope.serverId));
      if (api is! TerminalConnectionApi) return false;
      try {
        final capability = await api.get(
          '${terminalEndpoint(scope)}/capability',
        );
        return capability['terminal_v1'] == true;
      } on ApiException {
        return false;
      }
    });

class TerminalConversationPage extends ConsumerWidget {
  const TerminalConversationPage({super.key, required this.id});

  final String id;

  @override
  Widget build(BuildContext context, WidgetRef ref) =>
      ChatAccess.gate(context, ref, (access) {
        final api = ref.watch(apiClientProvider(access.scope.serverId));
        return TerminalRoom(
          id: id,
          api: api,
          scope: access.scope,
          store: ref.watch(localStoreProvider),
          writable: access.permissions.containsAll(const {
            'conversations.run',
            'hosts.terminal',
            'ai-agents.read',
            'ai-agents.use',
          }),
        );
      });
}

class TerminalRoom extends StatefulWidget {
  const TerminalRoom({
    super.key,
    required this.id,
    required this.api,
    required this.scope,
    required this.store,
    required this.writable,
  });

  final String id;
  final ApiClient api;
  final ServerScope scope;
  final LocalStore store;
  final bool writable;

  @override
  State<TerminalRoom> createState() => _TerminalRoomState();
}

class _TerminalRoomState extends State<TerminalRoom>
    with WidgetsBindingObserver {
  final _focus = FocusNode();
  Json? _detail;
  TerminalConversationSession? _session;
  Timer? _detailsTimer;
  bool _refreshing = false;
  bool _loading = true, _foreground = true, _stopping = false;
  bool? _terminal;
  String? _error;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    unawaited(_load());
  }

  Future<void> _load() async {
    final api = widget.api;
    final endpoint =
        '${terminalEndpoint(widget.scope)}/${Uri.encodeComponent(widget.id)}';
    if (api is! TerminalConnectionApi) {
      setState(() {
        _loading = false;
        _error = 'conversations.terminalUnavailable';
      });
      return;
    }
    try {
      final result = await api.get(endpoint, userInitiated: true);
      Json? preference;
      try {
        preference = await widget.store.readDocument(
          widget.scope.key,
          'terminal_ui',
          'view',
        );
      } catch (_) {
        // The room is available without local view preferences.
      }
      if (!mounted) return;
      final session = TerminalConversationSession(
        api as TerminalConnectionApi,
        endpoint,
        result['generation'] as int,
        result['phase'] as String,
      );
      setState(() {
        _detail = result;
        _session = session;
        _terminal ??=
            preference?['terminal'] as bool? ??
            MediaQuery.sizeOf(context).width >= 1200;
        _loading = false;
      });
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted || _session != session) return;
        session.setVisible(_terminal == true && _foreground);
        if (_foreground && session.phase != 'ended') {
          unawaited(session.connect());
        }
      });
      _detailsTimer?.cancel();
      _detailsTimer = Timer.periodic(const Duration(seconds: 3), (_) {
        unawaited(_refreshDetail());
      });
    } catch (error) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _error = chatError(error);
      });
    }
  }

  Future<void> _refreshDetail() async {
    final session = _session;
    if (!_foreground || _refreshing || session == null || session.revoked)
      return;
    _refreshing = true;
    final previous = session.phase;
    try {
      final result = await widget.api.get(session.endpoint);
      if (!mounted || session != _session || session.revoked) return;
      if (result['generation'] != session.generation) {
        session.revoke();
        return;
      }
      setState(() {
        _detail = result;
        if (session.status != ConnectionStatus.online &&
            session.phase == previous) {
          session.phase = result['phase'] as String;
        }
      });
    } on ApiException catch (error) {
      if (mounted &&
          session == _session &&
          const {
            ApiErrorKind.unauthorized,
            ApiErrorKind.forbidden,
            ApiErrorKind.notFound,
          }.contains(error.kind)) {
        session.revoke();
      }
    } finally {
      _refreshing = false;
    }
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    final foreground = state == AppLifecycleState.resumed;
    if (_foreground == foreground) return;
    setState(() => _foreground = foreground);
    final session = _session;
    if (session == null || session.revoked) return;
    session.setVisible(foreground && _terminal == true);
    if (foreground) {
      unawaited(_refreshDetail());
      if (session.phase != 'ended') unawaited(session.connect());
    } else {
      _focus.unfocus();
      session.disconnect();
    }
  }

  void _switch(bool terminal) {
    if (_terminal == terminal) return;
    _focus.unfocus();
    FocusScope.of(context).unfocus();
    setState(() => _terminal = terminal);
    _session?.setVisible(terminal && _foreground);
    unawaited(
      widget.store
          .writeDocument(widget.scope.key, 'terminal_ui', 'view', {
            'terminal': terminal,
          })
          .catchError((Object _) {}),
    );
  }

  Future<void> _stop() async {
    final session = _session;
    if (session == null || session.revoked || _stopping) return;
    final t = AppStrings.of(context).t;
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        content: Text(t('conversations.terminalEndConfirm')),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, false),
            child: Text(t('common.cancel')),
          ),
          TextButton(
            onPressed: () => Navigator.pop(context, true),
            child: Text(t('conversations.terminalEnd')),
          ),
        ],
      ),
    );
    if (confirmed != true ||
        !mounted ||
        session.revoked ||
        const {'stopping', 'ended'}.contains(session.phase))
      return;
    setState(() {
      _stopping = true;
      _error = null;
    });
    try {
      await widget.api.send(
        'POST',
        '${session.endpoint}/stops',
        body: {'generation': session.generation, 'confirmed': true},
      );
      if (!mounted || session.revoked) return;
      if (session.phase != 'ended') session.phase = 'stopping';
      session.release();
    } catch (error) {
      if (mounted) setState(() => _error = chatError(error));
    } finally {
      if (mounted) setState(() => _stopping = false);
    }
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _detailsTimer?.cancel();
    _focus.dispose();
    _session?.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final session = _session;
    final detail = _detail;
    if (session == null || detail == null) {
      return AppScaffold(
        appBar: pageHeader(context, t('conversations.terminalView')),
        body: Center(
          child: _loading
              ? const CircularProgressIndicator()
              : Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Text(t(_error ?? 'conversations.terminalUnavailable')),
                    TextButton(
                      onPressed: () {
                        setState(() => _loading = true);
                        unawaited(_load());
                      },
                      child: Text(t('common.retry')),
                    ),
                  ],
                ),
        ),
      );
    }
    final terminal = _terminal == true;
    return ListenableBuilder(
      listenable: session,
      builder: (context, _) {
        final revoked = session.revoked;
        final running = session.phase == 'running';
        final state = switch (session.phase) {
          'starting' => 'terminalLoading',
          'stopping' => 'terminalStopping',
          'ended' => 'terminalEnded',
          'unknown' => 'terminalUnknown',
          _ => switch (detail['record_state']) {
            'waiting' => 'terminalWaiting',
            'blocked' => 'terminalBlocked',
            _ => null,
          },
        };
        final connectionNotice =
            session.status == ConnectionStatus.offline &&
                session.phase != 'ended'
            ? 'terminalOffline'
            : null;
        final writerNotice = session.writer
            ? 'terminalWriter'
            : session.occupied
            ? 'terminalAnotherWindow'
            : 'terminalReadOnly';
        return AppScaffold(
          appBar: pageHeader(
            context,
            revoked
                ? t('conversations.terminalView')
                : detail['title'] as String,
          ),
          body: revoked
              ? Center(child: Text(t('conversations.terminalRevoked')))
              : SafeArea(
                  top: false,
                  child: LayoutBuilder(
                    builder: (context, size) {
                      final wide = size.maxWidth >= 1200;
                      final controls = SingleChildScrollView(
                        padding: const EdgeInsets.symmetric(horizontal: 8),
                        child: Column(
                          mainAxisSize: MainAxisSize.min,
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Wrap(
                              children: [
                                TextButton(
                                  key: const ValueKey('terminal-show-chat'),
                                  onPressed: terminal
                                      ? () => _switch(false)
                                      : null,
                                  child: Text(t('conversations.terminalChat')),
                                ),
                                TextButton(
                                  key: const ValueKey('terminal-show-console'),
                                  onPressed: terminal
                                      ? null
                                      : () => _switch(true),
                                  child: Text(t('conversations.terminalView')),
                                ),
                                if (terminal && widget.writable && running)
                                  TextButton(
                                    onPressed: session.writer
                                        ? session.release
                                        : session.canTake
                                        ? () {
                                            session.acquire();
                                            _focus.requestFocus();
                                          }
                                        : null,
                                    child: Text(
                                      t(
                                        session.writer
                                            ? 'conversations.terminalRelease'
                                            : 'conversations.terminalTake',
                                      ),
                                    ),
                                  ),
                                if (widget.writable &&
                                    !const {
                                      'ended',
                                      'stopping',
                                    }.contains(session.phase))
                                  TextButton(
                                    onPressed: _stopping ? null : _stop,
                                    child: Text(t('conversations.terminalEnd')),
                                  ),
                              ],
                            ),
                            if (detail['cwd'] case final String cwd
                                when cwd.isNotEmpty)
                              Text(
                                cwd,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                              ),
                            if (state != null) Text(t('conversations.$state')),
                            if (connectionNotice != null)
                              Text(t('conversations.$connectionNotice')),
                            if (terminal && running)
                              Text(t('conversations.$writerNotice')),
                            if (session.error case final String error)
                              Text(t('conversations.$error')),
                            if (_error != null) Text(t(_error!)),
                          ],
                        ),
                      );
                      final panes = IndexedStack(
                        index: terminal ? 1 : 0,
                        sizing: StackFit.expand,
                        children: [
                          ExcludeFocus(
                            excluding: terminal,
                            child: TerminalHistory(
                              api: widget.api,
                              session: session,
                              store: widget.store,
                              scope: widget.scope,
                              id: widget.id,
                              active: !terminal && _foreground,
                              writable: widget.writable,
                              onTerminal: () => _switch(true),
                            ),
                          ),
                          ExcludeFocus(
                            excluding: !terminal,
                            child: Column(
                              children: [
                                Expanded(
                                  child: LiveTerminal(
                                    port: session,
                                    autofocus: false,
                                    focusNode: _focus,
                                    readOnly: !session.writer || !terminal,
                                  ),
                                ),
                                if (session.writer && terminal)
                                  ConstrainedBox(
                                    constraints: BoxConstraints(
                                      maxHeight: size.maxHeight * .3,
                                    ),
                                    child: SingleChildScrollView(
                                      child: Wrap(
                                        children: [
                                          for (final entry in const {
                                            'Esc': '\x1b',
                                            'Ctrl': '',
                                            'Tab': '\t',
                                            '\u2190': '\x1b[D',
                                            '\u2191': '\x1b[A',
                                            '\u2193': '\x1b[B',
                                            '\u2192': '\x1b[C',
                                          }.entries)
                                            Semantics(
                                              toggled: entry.key == 'Ctrl'
                                                  ? session.ctrl
                                                  : null,
                                              child: TextButton(
                                                onPressed: entry.key == 'Ctrl'
                                                    ? session.control
                                                    : () => session.input(
                                                        entry.value,
                                                      ),
                                                child: Text(entry.key),
                                              ),
                                            ),
                                        ],
                                      ),
                                    ),
                                  ),
                              ],
                            ),
                          ),
                        ],
                      );
                      return wide
                          ? Row(
                              children: [
                                SizedBox(width: 280, child: controls),
                                Expanded(child: panes),
                              ],
                            )
                          : Column(
                              children: [
                                ConstrainedBox(
                                  constraints: BoxConstraints(
                                    maxHeight: size.maxHeight * .38,
                                  ),
                                  child: controls,
                                ),
                                Expanded(child: panes),
                              ],
                            );
                    },
                  ),
                ),
        );
      },
    );
  }
}

class CreateTerminalConversation extends StatefulWidget {
  const CreateTerminalConversation({
    super.key,
    required this.api,
    required this.scope,
  });
  final ApiClient api;
  final ServerScope scope;

  @override
  State<CreateTerminalConversation> createState() =>
      _CreateTerminalConversationState();
}

class _CreateTerminalConversationState
    extends State<CreateTerminalConversation> {
  final _directory = TextEditingController();
  final _title = TextEditingController();
  List<Json>? _agents;
  Json? _host, _fields;
  String? _agent, _request, _error;
  int _lookup = 0;
  bool _checking = false, _busy = false;

  String get _endpoint => terminalEndpoint(widget.scope);

  @override
  void initState() {
    super.initState();
    unawaited(_load());
  }

  Future<void> _load() async {
    try {
      final agents = <Json>[];
      for (var page = 1; ; page++) {
        final reply = await widget.api.get(
          '/workspaces/${widget.scope.workspaceId}/ai-agents',
          query: {'for_use': 'true', 'page': '$page', 'page_size': '100'},
        );
        if (!mounted) return;
        final items = asJsonList(reply['items']);
        agents.addAll(
          items.where(
            (row) => row['runtime'] == 'claude' && row['revision_id'] != null,
          ),
        );
        if (items.length < 100 || (reply['total'] as int? ?? 0) <= page * 100)
          break;
      }
      setState(() {
        _agents = agents;
        _error = null;
      });
    } catch (error) {
      if (mounted) setState(() => _error = chatError(error));
    }
  }

  Future<void> _choose(String? id) async {
    final request = ++_lookup;
    setState(() {
      _agent = id;
      _host = null;
      _error = null;
      _checking = id != null;
      _directory.clear();
    });
    if (id == null) return;
    try {
      final result = await widget.api.get(
        '$_endpoint/capability',
        query: {'agent_id': id},
      );
      if (!mounted || request != _lookup) return;
      setState(() {
        _host = result['terminal_v1'] == true ? asJson(result['host']) : null;
        _error = _host?['id'] == null
            ? 'conversations.terminalUnavailable'
            : null;
      });
    } catch (error) {
      if (mounted && request == _lookup)
        setState(() => _error = chatError(error));
    } finally {
      if (mounted && request == _lookup) setState(() => _checking = false);
    }
  }

  Future<void> _create() async {
    final host = _host?['id'];
    final agent = _agents
        ?.where((row) => row['id'].toString() == _agent)
        .firstOrNull;
    if (_checking ||
        _busy ||
        host == null ||
        agent == null ||
        _title.text.trim().isEmpty ||
        _directory.text.trim().isEmpty)
      return;
    final fields = {
      'agent_id': _agent,
      'revision_id': agent['revision_id'],
      'host_id': host,
      'title': _title.text.trim(),
      'cwd': _directory.text.trim(),
    };
    if (fields.entries.any((entry) => _fields?[entry.key] != entry.value)) {
      _request = const Uuid().v7();
      _fields = fields;
    }
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final room = await widget.api.send(
        'POST',
        _endpoint,
        body: {...fields, 'request_id': _request},
      );
      if (mounted) Navigator.pop(context, room['id'].toString());
    } catch (error) {
      if (mounted) setState(() => _error = chatError(error));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  void dispose() {
    _directory.dispose();
    _title.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final agents = _agents;
    return Padding(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(
            t('conversations.terminalCreate'),
            style: Theme.of(context).textTheme.titleLarge,
          ),
          if (_error != null) Text(t(_error!)),
          if (agents == null && _error == null) const LinearProgressIndicator(),
          if (agents == null && _error != null)
            TextButton(onPressed: _load, child: Text(t('common.retry'))),
          if (agents != null)
            DropdownButtonFormField<String>(
              initialValue: _agent,
              isExpanded: true,
              decoration: InputDecoration(
                labelText: t('conversations.terminalAgent'),
              ),
              items: [
                for (final agent in agents)
                  DropdownMenuItem(
                    value: agent['id'].toString(),
                    child: Text(
                      agent['name'].toString(),
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
              ],
              onChanged: _busy ? null : _choose,
            ),
          if (agents?.isEmpty == true)
            Text(t('conversations.terminalUnavailable')),
          if (_checking) const LinearProgressIndicator(),
          if (_host case final Json host)
            Text('${t('conversations.terminalHost')}: ${host['name']}'),
          TextField(
            controller: _directory,
            enabled: !_busy && _host?['id'] != null,
            maxLength: 4096,
            decoration: InputDecoration(
              labelText: t('conversations.terminalDirectory'),
              counterText: '',
            ),
            onChanged: (_) => setState(() {}),
          ),
          TextField(
            controller: _title,
            enabled: !_busy && _host?['id'] != null,
            maxLength: 200,
            decoration: InputDecoration(
              labelText: t('conversations.terminalTitle'),
              counterText: '',
            ),
            onChanged: (_) => setState(() {}),
          ),
          Wrap(
            children: [
              TextButton(
                onPressed: _busy ? null : () => Navigator.pop(context),
                child: Text(t('common.cancel')),
              ),
              AppButton(
                loading: _busy,
                label: t('conversations.terminalCreate'),
                onPressed:
                    _checking ||
                        _busy ||
                        _host?['id'] == null ||
                        _title.text.trim().isEmpty ||
                        _directory.text.trim().isEmpty
                    ? null
                    : _create,
              ),
            ],
          ),
        ],
      ),
    );
  }
}
