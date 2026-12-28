import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import '../../../contracts/api.dart';
import '../../../contracts/conversations.dart';
import '../../../contracts/routes.dart';
import '../../../core/design/design.dart';
import 'chat_common.dart';
import '../worktrees/field.dart';

/// Keys are server IDs. Only offer hosts and project directories allowed for
/// this agent. API agents have no placement choices.
typedef ChatAgent = ({
  String name,
  Map<String, String> hosts,
  Map<String, String> projects,
});

class ConversationListScreen extends ConsumerWidget {
  const ConversationListScreen({
    super.key,
    this.agents = const {},
    this.treeHosts = const {},
    this.onOpen,
    this.terminalAvailable = false,
    this.onCreateTerminal,
  });
  final Map<String, ChatAgent> agents;
  final Set<(String, String)> treeHosts;
  final ValueChanged<String>? onOpen;
  final bool terminalAvailable;
  final VoidCallback? onCreateTerminal;
  @override
  Widget build(BuildContext context, WidgetRef ref) =>
      ChatAccess.gate(context, ref, (access) => _Rooms(access, this));
}

class _Rooms extends StatefulWidget {
  const _Rooms(this.access, this.options);
  final ChatAccess access;
  final ConversationListScreen options;
  @override
  State<_Rooms> createState() => _RoomsState();
}

class _RoomsState extends State<_Rooms> {
  final rows = <ConversationSummary>[];
  String query = '', state = '', agent = '';
  int page = 0, total = 0, revision = 0;
  bool loading = false, creating = false;
  Object? error;
  @override
  void initState() {
    super.initState();
    load();
  }

  @override
  void didUpdateWidget(_Rooms old) {
    super.didUpdateWidget(old);
    if (old.access.online == false && widget.access.online == true ||
        old.options.terminalAvailable != widget.options.terminalAvailable) {
      load();
    }
  }

  Future<void> load({bool more = false}) async {
    if (more && loading) return;
    final ticket = ++revision;
    setState(() {
      loading = true;
      error = null;
      if (!more) {
        rows.clear();
        page = total = 0;
      }
    });
    try {
      final result = await widget.access.repository.list(
        page: page + 1,
        search: query,
        filters: {
          if (widget.options.terminalAvailable) 'terminal_v': '1',
          if (state.isNotEmpty) 'state': state,
          if (agent.isNotEmpty) 'agent_id': agent,
        },
      );
      if (!mounted || ticket != revision) return;
      page = result.page;
      total = result.items.isEmpty ? rows.length : result.total;
      rows.addAll(result.items);
    } catch (e) {
      if (!mounted || ticket != revision) return;
      error = e;
      if ({'mobile.expired', 'mobile.forbidden'}.contains(chatError(e))) {
        rows.clear();
      }
    }
    if (mounted && ticket == revision) setState(() => loading = false);
  }

  void open(String id) {
    final callback = widget.options.onOpen;
    if (callback != null) {
      callback(id);
      return;
    }
    context.push(Routes.conversation(id)).then((_) {
      if (mounted) load();
    });
  }

  Future<void> choose(bool create) async {
    final result = await AppSheet.show<_Selection>(
      context,
      child: _Choices(
        widget.options.agents,
        scope: widget.access.scope,
        treeHosts: widget.options.treeHosts,
        create: create,
        state: state,
        agent: agent,
        hosts: widget.access.permissions.contains('hosts.update'),
      ),
    );
    if (!mounted || result == null) return;
    if (result.created != null) {
      open(result.created!);
      return;
    }
    if (!create) {
      state = result.state;
      agent = result.agent;
      load();
      return;
    }
    if (creating ||
        widget.access.online != true ||
        !widget.access.permissions.contains('conversations.create')) {
      return;
    }
    final choice = widget.options.agents[result.agent];
    if (choice == null ||
        result.host.isNotEmpty &&
            (!widget.access.permissions.contains('hosts.update') ||
                !choice.hosts.containsKey(result.host)) ||
        result.project.isNotEmpty &&
            !choice.projects.containsKey(result.project)) {
      return;
    }
    setState(() => creating = true);
    try {
      final data = await widget.access.repository.create({
        'kind': 'private',
        'agent_id': result.agent,
        if (result.host.isNotEmpty) 'host_id': result.host,
        if (result.project.isNotEmpty) 'cwd': result.project,
      });
      if (mounted) open(data['id'] as String);
    } catch (e) {
      if (mounted) Toast.show(context, AppStrings.of(context).t(chatError(e)));
    } finally {
      if (mounted) setState(() => creating = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final network = widget.access.online;
    final denied =
        error is ApiException &&
        {'mobile.expired', 'mobile.forbidden'}.contains(chatError(error));
    return AppScaffold(
      appBar: pageHeader(
        context,
        t('mobile.conversations'),
        showRefresh: true,
        onRefresh: loading ? null : load,
        actions: [
          if (!denied &&
              network == true &&
              widget.options.onCreateTerminal != null)
            IconButton(
              tooltip: t('conversations.terminalCreate'),
              onPressed: widget.options.onCreateTerminal,
              icon: const Icon(Icons.terminal),
            ),
          if (!denied &&
              widget.access.permissions.contains('conversations.create'))
            IconButton(
              tooltip: t('mobile.newConversation'),
              onPressed: network == true && !creating
                  ? () => choose(true)
                  : null,
              icon: const Icon(Icons.add),
            ),
        ],
      ),
      body: LayoutBuilder(
        builder: (context, size) => Column(
          children: [
            ConstrainedBox(
              constraints: BoxConstraints(maxHeight: size.maxHeight * .45),
              child: SingleChildScrollView(
                primary: false,
                child: Column(
                  children: [
                    if (network != false ||
                        error == null ||
                        chatError(error) != 'mobile.offline')
                      ConnectionBanner(
                        status: network == null
                            ? ConnectionStatus.connecting
                            : network
                            ? ConnectionStatus.online
                            : ConnectionStatus.offline,
                      ),
                    Padding(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 12,
                        vertical: 4,
                      ),
                      child: Row(
                        children: [
                          Expanded(
                            child: TextField(
                              decoration: InputDecoration(
                                isDense: true,
                                contentPadding: const EdgeInsets.symmetric(
                                  vertical: 12,
                                ),
                                hintText: t('conversations.search'),
                                prefixIcon: const Icon(Icons.search),
                              ),
                              textInputAction: TextInputAction.search,
                              onChanged: (s) {
                                query = s.trim();
                                load();
                              },
                            ),
                          ),
                          IconButton(
                            tooltip: t('mobile.filter'),
                            isSelected: state.isNotEmpty || agent.isNotEmpty,
                            selectedIcon: const Icon(Icons.filter_alt),
                            icon: const Icon(Icons.filter_alt_outlined),
                            onPressed: () => choose(false),
                          ),
                        ],
                      ),
                    ),
                  ],
                ),
              ),
            ),
            Expanded(
              child: RefreshIndicator(
                onRefresh: load,
                child: rows.isEmpty
                    ? CustomScrollView(
                        physics: const AlwaysScrollableScrollPhysics(),
                        slivers: [
                          SliverFillRemaining(
                            hasScrollBody: false,
                            child: loading
                                ? const Align(
                                    alignment: Alignment.topCenter,
                                    child: Skeleton(height: 60),
                                  )
                                : error != null
                                ? ErrorState(
                                    message: t(chatError(error)),
                                    onRetry: load,
                                  )
                                : EmptyState(
                                    title: t(
                                      query.isEmpty &&
                                              state.isEmpty &&
                                              agent.isEmpty
                                          ? 'mobile.noConversations'
                                          : 'mobile.noResults',
                                    ),
                                  ),
                          ),
                        ],
                      )
                    : ListView.builder(
                        physics: const AlwaysScrollableScrollPhysics(),
                        itemCount: rows.length + (rows.length < total ? 1 : 0),
                        itemBuilder: (context, index) {
                          if (index == rows.length) {
                            return Column(
                              children: [
                                if (error != null) Text(t(chatError(error))),
                                AppButton(
                                  label: t(
                                    error == null
                                        ? 'mobile.showMore'
                                        : 'common.retry',
                                  ),
                                  loading: loading,
                                  onPressed: loading
                                      ? null
                                      : () => load(more: true),
                                ),
                              ],
                            );
                          }
                          final room = rows[index];
                          return _Summary(
                            room,
                            onTap: () {
                              if (room.kind == 'terminal') {
                                context
                                    .push(Routes.conversationTerminal(room.id))
                                    .then((_) {
                                      if (mounted) load();
                                    });
                              } else {
                                open(room.id);
                              }
                            },
                          );
                        },
                      ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _Summary extends StatelessWidget {
  const _Summary(this.room, {required this.onTap});
  final ConversationSummary room;
  final VoidCallback onTap;
  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final tokens = AppTokens.of(context);
    final date = room.updatedAt?.toLocal();
    final local = MaterialLocalizations.of(context);
    final time = date == null
        ? ''
        : DateUtils.isSameDay(date, DateTime.now())
        ? local.formatTimeOfDay(
            TimeOfDay.fromDateTime(date),
            alwaysUse24HourFormat: MediaQuery.alwaysUse24HourFormatOf(context),
          )
        : local.formatShortDate(date);
    final (icon, status) = room.pendingInRoom > 0
        ? (Icons.pending_actions, t('mobile.pending'))
        : switch (room.state) {
            'archived' => (Icons.archive_outlined, t('mobile.archived')),
            'active' => (
              room.kind == 'group'
                  ? Icons.groups_outlined
                  : Icons.chat_bubble_outline,
              t('conversations.active'),
            ),
            'running' => (Icons.play_circle_outline, t('mobile.running')),
            'failed' => (Icons.error_outline, t('mobile.failed')),
            _ => (Icons.help_outline, t('mobile.unavailable')),
          };
    final subtitle = [
      room.map('config')['cwd'],
      chatHost(room),
      room.lastMessage['text'],
    ].where((v) => v != null && v != '').join(' · ');
    final title = room.title.isEmpty ? room.str('agent_name') : room.title;
    final unread = room.unread > 0
        ? '${t('mobile.unread')} ${room.unread}'
        : '';
    final end = [time, unread].where((v) => v.isNotEmpty).join(' · ');
    return Semantics(
      button: true,
      label: [title, status, end, subtitle].join(', '),
      onTap: onTap,
      excludeSemantics: true,
      child: InkWell(
        onTap: onTap,
        child: Container(
          decoration: BoxDecoration(
            border: Border(
              bottom: BorderSide(
                color: tokens.border,
                width: tokens.borderWidth,
              ),
            ),
          ),
          padding: AppType.rowPadding,
          child: LayoutBuilder(
            builder: (context, c) {
              final compact =
                  c.maxWidth >= MediaQuery.textScalerOf(context).scale(280);
              final heading = Text(
                title,
                maxLines: compact ? 1 : 3,
                overflow: TextOverflow.ellipsis,
                style: AppType.title,
              );
              final stamp = Text(
                end,
                maxLines: compact ? 1 : 2,
                overflow: TextOverflow.ellipsis,
                style: AppType.time.copyWith(
                  color: room.unread > 0
                      ? tokens.primary
                      : tokens.mutedForeground,
                ),
              );
              final label = Row(
                mainAxisSize: MainAxisSize.min,
                spacing: 4,
                children: [
                  Icon(
                    icon,
                    size: 16,
                    color: room.pendingInRoom > 0
                        ? tokens.warning
                        : tokens.mutedForeground,
                  ),
                  Flexible(
                    child: Text(
                      status,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: AppType.subtitle,
                    ),
                  ),
                ],
              );
              final preview = Text(
                subtitle,
                maxLines: compact ? 1 : 3,
                overflow: TextOverflow.ellipsis,
                style: AppType.subtitle.copyWith(color: tokens.mutedForeground),
              );
              return Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: compact
                    ? [
                        Row(
                          spacing: 8,
                          children: [
                            Expanded(child: heading),
                            ConstrainedBox(
                              constraints: BoxConstraints(
                                maxWidth: c.maxWidth * .5,
                              ),
                              child: stamp,
                            ),
                          ],
                        ),
                        Row(
                          spacing: 8,
                          children: [
                            ConstrainedBox(
                              constraints: BoxConstraints(
                                maxWidth: c.maxWidth * .45,
                              ),
                              child: label,
                            ),
                            Expanded(child: preview),
                          ],
                        ),
                      ]
                    : [heading, label, preview, stamp],
              );
            },
          ),
        ),
      ),
    );
  }
}

typedef _Selection = ({
  String? created,
  String agent,
  String state,
  String host,
  String project,
});

class _Choices extends StatefulWidget {
  const _Choices(
    this.agents, {
    required this.scope,
    required this.treeHosts,
    required this.create,
    required this.agent,
    required this.state,
    required this.hosts,
  });
  final Map<String, ChatAgent> agents;
  final bool create, hosts;
  final ServerScope scope;
  final Set<(String, String)> treeHosts;
  final String state, agent;
  @override
  State<_Choices> createState() => _ChoicesState();
}

class _ChoicesState extends State<_Choices> {
  late String agent = widget.agent, state = widget.state;
  String host = '', project = '';
  bool tree = false, locked = false;
  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final selected = widget.agents[agent];
    final eligible =
        widget.create &&
        widget.hosts &&
        widget.treeHosts.contains((agent, host));
    final all = t('collaboration.filter.all');
    final title = t(widget.create ? 'mobile.newConversation' : 'mobile.filter');
    return Padding(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 10,
        children: [
          Text(title, style: AppType.title),
          if (!widget.create)
            SegmentedControl(
              options: {
                '': all,
                'active': t('conversations.active'),
                'archived': t('mobile.archived'),
              },
              value: state,
              onChanged: (s) => setState(() => state = s),
            ),
          if (widget.agents.isNotEmpty) ...[
            Text(t('mobile.agent')),
            SegmentedControl<String>(
              options: {
                if (!widget.create) '': all,
                for (final entry in widget.agents.entries)
                  entry.key: entry.value.name,
              },
              value: agent,
              onChanged: locked
                  ? null
                  : (id) => setState(() {
                      tree = false;
                      agent = id;
                      host = project = '';
                    }),
            ),
          ] else if (widget.create)
            Text(t('conversations.noAgents')),
          if (widget.create && selected != null) ...[
            if (widget.hosts && selected.hosts.isNotEmpty) ...[
              Text(t('mobile.host')),
              SegmentedControl<String>(
                options: selected.hosts,
                value: host,
                onChanged: locked
                    ? null
                    : (id) => setState(() {
                        tree = false;
                        host = host == id ? '' : id;
                        project = '';
                      }),
              ),
            ],
            if (selected.projects.isNotEmpty) ...[
              Text(t('mobile.project')),
              SegmentedControl(
                options: selected.projects,
                value: project,
                onChanged: (id) =>
                    setState(() => project = project == id ? '' : id),
              ),
            ],
          ],
          if (eligible)
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              title: Text(t('mobile.worktree.tree')),
              value: tree,
              onChanged: locked
                  ? null
                  : (value) => setState(() => tree = value),
            ),
          if (eligible && tree)
            WorktreeField(
              key: ValueKey((agent, host)),
              scope: widget.scope,
              agent: agent,
              host: host,
              onLock: (value) => setState(() => locked = value),
              onCreated: (id) => Navigator.pop<_Selection>(context, (
                agent: agent,
                state: state,
                host: host,
                project: project,
                created: id,
              )),
            )
          else
            AppButton(
              label: widget.create ? title : t('mobile.confirm'),
              onPressed: widget.create && selected == null
                  ? null
                  : () => Navigator.pop<_Selection>(context, (
                      created: null,
                      agent: agent,
                      state: state,
                      host: host,
                      project: project,
                    )),
            ),
        ],
      ),
    );
  }
}
