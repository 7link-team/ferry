import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import '../../../contracts/api.dart';
import '../../../contracts/conversations.dart';
import '../../../contracts/json.dart';
import '../../../contracts/providers.dart';
import '../../../core/design/design.dart';
import 'worktrees.dart';

class WorktreePanel extends ConsumerStatefulWidget {
  const WorktreePanel({
    super.key,
    required this.scope,
    required this.detail,
    required this.live,
    required this.onClose,
  });
  final ServerScope scope;
  final ConversationDetail detail;
  final bool live;
  final VoidCallback onClose;
  @override
  ConsumerState<WorktreePanel> createState() => _Panel();
}

class _Panel extends ConsumerState<WorktreePanel> {
  final message = TextEditingController();
  final checked = <String, int>{};
  List<Tree> rows = [];
  String? choice, error, confirmation;
  Json? diff;
  ({String id, String action, TreeWrite request})? retry;
  bool busy = false, loaded = false, dirty = false;
  ConversationDetail get room => widget.detail;
  String get base =>
      '/workspaces/${widget.scope.workspaceId}/conversations/${room.id}';
  ApiClient get api => ref.read(apiClientProvider(widget.scope.serverId));
  Tree? get selected =>
      rows.where((r) => r.id == (retry?.id ?? choice)).firstOrNull ??
      rows.firstOrNull;
  String path(Tree r) => '$base/worktrees/${Uri.encodeComponent(r.id)}';
  String t(String key) => AppStrings.of(context).t(key);
  String label(String key) => t(switch (key) {
    'retry' => 'common.retry',
    'detach' => 'conversations.removeAgent',
    'recycle' => 'mobile.worktree.remove',
    'stage' ||
    'unstage' ||
    'staging' ||
    'unstaging' ||
    'stageApplied' ||
    'unstageApplied' ||
    'indexUnchanged' => 'conversations.conversationExecution.$key',
    _ => 'mobile.worktree.$key',
  });
  Json? agent(Tree r) => r.current
      ? room
            .list('agents')
            .where((a) => a['room_agent_id'] == r.raw['chat_agent_id'])
            .firstOrNull
      : null;
  bool frozen(Tree r) =>
      r.current && (r.flag('removing') || agent(r)?['removing'] == true);
  String name(Tree r) {
    final a = agent(r);
    return [
      a?['name'] ?? r.str('chat_agent_id'),
      if (a?['sponsor_name'] != null && a?['sponsor_name'] != '')
        a?['sponsor_name'],
      r.str('branch'),
    ].join(' · ');
  }

  String status(Tree r) => [
    label(r.status ?? 'failed'),
    if (frozen(r)) label('removalPending'),
  ].join(' · ');
  @override
  void initState() {
    super.initState();
    if (widget.live) refresh();
  }

  @override
  void didUpdateWidget(WorktreePanel old) {
    super.didUpdateWidget(old);
    if (widget.live != old.live ||
        room.raw['version'] != old.detail.raw['version']) {
      confirmation = null;
      diff = null;
      loaded = false;
      if (widget.live) {
        if (busy) {
          dirty = true;
        } else {
          dirty = false;
          refresh();
        }
      }
    }
  }

  @override
  void dispose() {
    message.dispose();
    super.dispose();
  }

  bool get authorized {
    final space = ref.read(activeWorkspaceProvider);
    return ref.read(activeScopeProvider) == widget.scope &&
        space?.id == widget.scope.workspaceId &&
        space!.permissions.contains('conversations.read') &&
        supportsTrees(room.map('host'));
  }

  Future<void> load({Tree? head}) async {
    loaded = false;
    final result = await readTrees(
      api,
      '$base/worktrees',
      head: head?.id,
      targetPage: head?.page,
    );
    if (!mounted || !authorized || !widget.live) return;
    if (head != null) {
      checked[head.id] = result
          .firstWhere((r) => r.id == head.id)
          .integer('version');
    }
    rows = [
      ...result.where((r) => r.current),
      ...result.where((r) => !r.current),
    ];
    if (choice != selected?.id) {
      choice = selected?.id;
      message.clear();
    }
    loaded = true;
  }

  Future<void> run(Future<void> Function() task) async {
    if (busy || !widget.live || !authorized) return;
    setState(() {
      busy = true;
      error = null;
      confirmation = null;
      diff = null;
    });
    try {
      await task();
    } catch (e) {
      if (!mounted) return;
      error = errorKey(e);
      if (e is ApiException && (e.status == 403 || e.status == 401)) {
        rows = [];
        loaded = false;
      }
    } finally {
      if (mounted) {
        setState(() => busy = false);
        if (dirty && widget.live) {
          dirty = false;
          refresh();
        }
      }
    }
  }

  Future<void> refresh({Tree? head}) => run(() => load(head: head));
  Future<void> changes(Tree r) async {
    final result = await api.get('${path(r)}/diff?status_fallback=true');
    if (!mounted || !widget.live || !authorized) return;
    await load();
    final latest = selected;
    if (!loaded ||
        latest == null ||
        latest.id != r.id ||
        !latest.mutable ||
        latest.state != 'ready' ||
        latest.raw['head_oid'] != result['head_oid'] ||
        (result['files'] is! List && result['worktree_status'] is! Map)) {
      throw const FormatException();
    }
    diff = result;
  }

  Future<void> member(Tree r, String action) async {
    final url = '$base/agents/${Uri.encodeComponent(r.str('chat_agent_id'))}';
    final repository = ref.read(conversationRepositoryProvider(widget.scope));
    loaded = false;
    try {
      if (action == 'cancelRemoval') {
        await api.send(
          'POST',
          '$url/removal-cancellations',
          body: {
            'worktree_id': r.id,
            'version': r.raw['version'],
            'confirm': true,
          },
        );
      } else {
        await api.send('DELETE', url);
      }
    } catch (e) {
      error = errorKey(e);
    }
    // Membership routes have no request ID. Reconcile before another tap.
    if (!mounted || !authorized || !widget.live) return;
    await repository.refresh(room.id);
    if (mounted && authorized && widget.live) await load();
  }

  Future<void> submit(Tree r, String action, {String? selectedPath}) {
    if (busy || !loaded || !widget.live || !identical(selected, r)) {
      return Future.value();
    }
    if (action == 'detach' ||
        action == 'continueRemoval' ||
        action == 'cancelRemoval') {
      return run(() => member(r, action));
    }
    final index = action == 'stage' || action == 'unstage';
    final snapshot = diff;
    return run(() async {
      final managing = action == 'recycle' || action == 'restore';
      bool stale = false;
      TreeWrite? request = retry?.request;
      try {
        if (request == null && index) {
          if (snapshot == null ||
              snapshot['supports_index'] != true ||
              selectedPath == null) {
            return;
          }
          final selection = <String, Object?>{
            'version': r.raw['version'],
            'head_oid': snapshot['head_oid'],
            'index_token': snapshot['index_token'],
            'kind': action,
            'path': selectedPath,
          };
          final url = path(r);
          final proof = await api.send(
            'POST',
            '$url/index-preview',
            body: selection,
          );
          final token = proof['path_token'];
          if (token is! String || token.isEmpty) throw const FormatException();
          if (!mounted || !authorized || !widget.live) return;
          request = TreeWrite('$url/index', {
            ...selection,
            'path_token': token,
          });
        }
        request ??= TreeWrite.action(path(r), action, {
          'version': r.raw['version'],
          if (action == 'commit') ...{
            'head_oid': snapshot!['head_oid'],
            'index_token': snapshot['index_token'],
            'message': message.text.trim(),
          },
        });
        final response = await request.send(api);
        if (response['operation_id'] is! String ||
            response['operation_id'] == '') {
          throw const FormatException();
        }
        retry = null;
        if (!mounted) return;
        stale =
            response['state'] == 'failed' &&
            response['error_code'] == 'stale_preview';
        if (action == 'commit' && response['state'] != 'failed') {
          message.clear();
        }
      } catch (e) {
        if (!mounted) return;
        error = errorKey(e);
        if (uncertain(e) && request != null) {
          retry = (id: r.id, action: action, request: request);
          return;
        }
        retry = null;
        stale = e is ApiException && e.status == 409;
        if (stale &&
            (action == 'commit' || index) &&
            widget.live &&
            authorized) {
          await changes(r);
          return;
        }
      }
      if (mounted && widget.live && authorized) {
        await load(head: stale && managing ? r : null);
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final workspace = ref.watch(activeWorkspaceProvider);
    final scope = ref.watch(activeScopeProvider);
    final permitted =
        scope == widget.scope &&
        workspace?.id == scope?.workspaceId &&
        workspace != null &&
        workspace.permissions.contains('conversations.read') &&
        supportsTrees(room.map('host'));
    final r = selected;
    return Scaffold(
      body: SafeArea(
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 760),
            child: Column(
              children: [
                Row(
                  children: [
                    IconButton(
                      tooltip: t('common.close'),
                      icon: const Icon(Icons.close),
                      onPressed: widget.onClose,
                    ),
                    Expanded(child: Text(label('tree'), style: AppType.title)),
                    IconButton(
                      tooltip: t('common.refresh'),
                      icon: const Icon(Icons.refresh),
                      onPressed: permitted && widget.live && !busy
                          ? refresh
                          : null,
                    ),
                  ],
                ),
                Expanded(
                  child: !permitted
                      ? EmptyState(title: t('mobile.forbidden'))
                      : ListView.builder(
                          padding: const EdgeInsets.all(12),
                          itemCount: 1 + rows.length,
                          itemBuilder: (context, index) {
                            if (index == 0) {
                              return Column(
                                crossAxisAlignment: CrossAxisAlignment.stretch,
                                spacing: 8,
                                children: [
                                  if (!widget.live)
                                    const ConnectionBanner(
                                      status: ConnectionStatus.offline,
                                    ),
                                  if (busy)
                                    Semantics(
                                      label: t('common.loading'),
                                      child: const Skeleton(),
                                    ),
                                  if (error != null && retry != null)
                                    Semantics(
                                      liveRegion: true,
                                      child: Text(t(error!)),
                                    ),
                                  if (error != null && retry == null)
                                    ErrorState(
                                      message: t(error!),
                                      onRetry: !busy && widget.live
                                          ? refresh
                                          : null,
                                    ),
                                  if (loaded && r == null)
                                    EmptyState(title: t('mobile.empty')),
                                  if (r != null)
                                    _summary(r, workspace.permissions),
                                ],
                              );
                            }
                            final item = rows[index - 1];
                            return Column(
                              crossAxisAlignment: CrossAxisAlignment.stretch,
                              children: [
                                if (!item.current &&
                                    (index == 1 || rows[index - 2].current))
                                  Text(label('history'), style: AppType.title),
                                Semantics(
                                  selected: item.id == r?.id,
                                  child: ListRow(
                                    title: name(item),
                                    subtitle: status(item),
                                    onTap: busy || retry != null
                                        ? null
                                        : () {
                                            setState(() {
                                              choice = item.id;
                                              confirmation = null;
                                              diff = null;
                                              message.clear();
                                              error = null;
                                            });
                                            Scrollable.of(
                                              context,
                                            ).position.jumpTo(0);
                                          },
                                  ),
                                ),
                              ],
                            );
                          },
                        ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _statusPaths(String kind, Json group) {
    final state = group['state'];
    final raw = group['paths'];
    final paths = (state == 'complete' || state == 'truncated') && raw is List
        ? raw.whereType<String>().toList()
        : null;
    final heading = kind == 'conflicts'
        ? t('conversations.conversationExecution.conflicts')
        : label(kind);
    final count =
        paths?.length.toString() ??
        t('conversations.conversationExecution.statusUnknown');
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text('$heading · $count'),
        if (state == 'truncated') Text(label('truncated')),
        if (paths != null)
          for (final path in paths) Text(path),
      ],
    );
  }

  Widget _summary(Tree r, Set<String> permissions) {
    final viewer = room.str('viewer_id');
    final owner = viewer.isNotEmpty && viewer == room.str('owner_id');
    final a = agent(r);
    final sponsor = room.str('kind') == 'private'
        ? owner
        : viewer.isNotEmpty && viewer == a?['added_by'];
    final access = permissions.containsAll({'hosts.update', 'hosts.files'});
    final runAllowed =
        access &&
        sponsor &&
        r.current &&
        permissions.contains('conversations.run');
    final cleanup =
        access &&
        permissions.contains('conversations.update') &&
        (r.current ? sponsor : r.supported);
    final manageMember =
        room.str('kind') == 'group' &&
        a != null &&
        (owner || sponsor) &&
        permissions.contains('conversations.run');
    final reason = r.op['error_code'] ?? r.raw['error_code'];
    final stale =
        reason == 'stale_preview' && checked[r.id] != r.raw['version'];
    final ready = widget.live && loaded && !busy && r.status != null;
    final enabled = ready && retry == null && !frozen(r) && r.mutable;
    final snapshot = access && sponsor ? diff : null;
    final worktreeStatus = asJson(snapshot?['worktree_status']);
    final preview = snapshot?['files'] is List && worktreeStatus.isEmpty
        ? snapshot
        : null;
    final files = asJsonList(preview?['files']);
    final buttons = <String, bool>{
      if (runAllowed && r.state == 'failed')
        'retry': enabled && (r.op.isEmpty || r.op['state'] == 'failed'),
      if (preview != null && runAllowed)
        'commit': enabled && r.canCommit(preview, message.text),
      if (cleanup && r.supported && {'ready', 'recycled'}.contains(r.state))
        (r.state == 'ready' ? 'recycle' : 'restore'):
            enabled && !stale && validOid(r.raw['head_oid']),
      if (cleanup && {'ready', 'failed', 'recycled'}.contains(r.state))
        'recheck': enabled && (r.state != 'recycled' || r.supported),
      if (manageMember) ...{
        (frozen(r) ? 'continueRemoval' : 'detach'): ready && retry == null,
        if (r.flag('removing') &&
            r.validVersion &&
            (r.op.isEmpty || {'failed', 'succeeded'}.contains(r.op['state'])))
          'cancelRemoval': ready && retry == null,
      },
    };
    final action = buttons[confirmation] == true ? confirmation : null;
    final head = r.state == 'removed'
        ? r.op['head_oid'] ?? r.raw['head_oid']
        : r.raw['head_oid'];
    return AppCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          Text(
            [if (!r.current) label('history'), status(r)].join(' · '),
            style: AppType.title,
          ),
          Text(name(r)),
          Text(
            "${t('agents.host')} ${r.str('host_id')} · ${label('tree')} ${r.id}",
          ),
          Text("${t('common-domain.common.version')} ${r.str('version')}"),
          if (head != null) Text(head.toString()),
          if (r.op['index_outcome'] case final String outcome)
            Text(
              label(switch ((outcome, r.op['index_kind'])) {
                ('applied', 'unstage') => 'unstageApplied',
                ('applied', _) => 'stageApplied',
                _ => 'indexUnchanged',
              }),
            ),
          if (r.op['commit_oid'] != null) Text(r.op['commit_oid'].toString()),
          if ((r.raw['branch_kept'] ?? r.op['branch_kept']) == true)
            Text(label('kept')),
          if (r.state != 'removed') Text(label('protected')),
          if (reason != null && (stale || reason != 'stale_preview'))
            Text(t(reasonKey(reason)))
          else if (reason == null && r.op['state'] == 'failed')
            Text(label('failed')),
          if (r.status == null || (!cleanup && !runAllowed && !manageMember))
            Text(t('agents.read_only')),
          if (retry case final pending?)
            AppButton(
              label: "${t('common.retry')} · ${label(pending.action)}",
              onPressed:
                  ready &&
                      !frozen(r) &&
                      r.id == pending.id &&
                      ({
                            'commit',
                            'retry',
                            'stage',
                            'unstage',
                          }.contains(pending.action)
                          ? runAllowed
                          : cleanup)
                  ? () => submit(r, pending.action)
                  : null,
            ),
          if (access && sponsor && r.state == 'ready')
            AppButton(
              secondary: true,
              label: label('diff'),
              onPressed: enabled ? () => run(() => changes(r)) : null,
            ),
          if (worktreeStatus.isNotEmpty) ...[
            Text(
              t('conversations.conversationExecution.statusFallback'),
              style: AppType.title,
            ),
            for (final kind in ['conflicts', 'staged', 'untracked'])
              _statusPaths(kind, asJson(worktreeStatus[kind])),
          ],
          if (preview != null) ...[
            Text("${label('diff')} · ${files.length}", style: AppType.title),
            if (preview['truncated'] == true || files.length > 200)
              Text(label('truncated')),
            for (final kind in kinds)
              if (files.any((f) => f['kind'] == kind)) ...[
                Text(
                  '${label(kind)} · ${files.where((f) => f['kind'] == kind).length}',
                ),
                for (final file in files.where((f) => f['kind'] == kind)) ...[
                  if (file['binary'] == true)
                    Text("${file['path']} · ${t('collaboration.okr.binary')}")
                  else if (kind == 'untracked' || file['patch'] == null)
                    Text(file['path'].toString())
                  else
                    ExpansionTile(
                      tilePadding: EdgeInsets.zero,
                      title: Text(file['path'].toString()),
                      children: [
                        ConstrainedBox(
                          constraints: const BoxConstraints(maxHeight: 420),
                          child: SingleChildScrollView(
                            primary: false,
                            child: Text(file['patch'].toString()),
                          ),
                        ),
                      ],
                    ),
                  if (runAllowed &&
                      preview['supports_index'] == true &&
                      preview['truncated'] == false &&
                      kind != 'cumulative' &&
                      file['path'] is String)
                    AppButton(
                      secondary: true,
                      label: label(kind == 'staged' ? 'unstage' : 'stage'),
                      onPressed: enabled
                          ? () => submit(
                              r,
                              kind == 'staged' ? 'unstage' : 'stage',
                              selectedPath: file['path'] as String,
                            )
                          : null,
                    ),
                ],
              ],
            if (runAllowed)
              TextInput(
                label: label('message'),
                controller: message,
                minLines: 2,
                maxLines: 5,
                enabled: enabled,
                onChanged: (_) => setState(() => confirmation = null),
              ),
          ],
          if (cleanup && r.supported && {'ready', 'recycled'}.contains(r.state))
            AppButton(
              secondary: true,
              label: label('head'),
              onPressed: enabled ? () => refresh(head: r) : null,
            ),
          for (final entry in buttons.entries)
            AppButton(
              secondary: true,
              label: label(entry.key),
              onPressed: !entry.value
                  ? null
                  : () => entry.key == 'retry'
                        ? submit(r, entry.key)
                        : setState(() => confirmation = entry.key),
            ),
          if (action != null) ...[
            Text(label(action), style: AppType.title),
            if (action == 'recycle') Text(label('recycleHint')),
            if (action == 'cancelRemoval') Text(label('cancelRemovalHint')),
            Text(
              "${name(r)}\n${t('agents.host')} ${r.str('host_id')} · ${label('tree')} ${r.id}\n${t('common-domain.common.version')} ${r.str('version')}",
            ),
            if (head != null) Text(head.toString()),
            if (action == 'commit') ...[
              Text(message.text.trim()),
              for (final f in files.where((f) => f['kind'] == 'staged'))
                Text(f['path'].toString()),
            ],
            AppButton(
              label: t('common.cancel'),
              secondary: true,
              onPressed: () => setState(() => confirmation = null),
            ),
            AppButton(
              label: t('common-domain.common.confirm'),
              onPressed: () => submit(r, action),
            ),
          ],
        ],
      ),
    );
  }
}
