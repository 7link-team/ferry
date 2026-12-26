part of 'collaboration.dart';

class WorkItemScreen extends StatelessWidget {
  const WorkItemScreen({super.key, required this.id, required this.exportFile});
  final String id;
  final FileExport exportFile;
  @override
  Widget build(BuildContext context) => WorkScope(
    child: (repo, p) => _Detail(
      key: ValueKey(id),
      repo: repo,
      id: id,
      permissions: p,
      exportFile: exportFile,
    ),
  );
}

class _Detail extends StatefulWidget {
  const _Detail({
    super.key,
    required this.repo,
    required this.id,
    required this.permissions,
    required this.exportFile,
  });
  final WorkRepository repo;
  final String id;
  final Set<String> permissions;
  final FileExport exportFile;
  @override
  State<_Detail> createState() => _DetailState();
}

class _DetailState extends State<_Detail> {
  late Future<WorkItem> current;
  bool busy = false;
  Object? error;
  @override
  void initState() {
    super.initState();
    current = widget.repo.item(widget.id);
  }

  @override
  void didUpdateWidget(_Detail old) {
    super.didUpdateWidget(old);
    if (widget.repo.online != old.repo.online) {
      current = widget.repo.item(widget.id);
    }
  }

  void refresh() {
    setState(() {
      error = null;
      current = widget.repo.item(widget.id);
    });
  }

  Future<void> move(WorkItem item, String key) async {
    if (busy || !widget.repo.online || error != null) return;
    setState(() => busy = true);
    try {
      await widget.repo.move(item, key);
      if (mounted) refresh();
    } catch (e) {
      if (mounted) setState(() => error = e);
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  void records(bool links) {
    final origin = widget.repo.scope;
    final id = widget.id;
    openWorkPage<void>(
      context,
      WorkScope(
        origin: origin,
        child: (repo, p) => _Records(repo: repo, id: id, links: links),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final repo = widget.repo;
    return FutureBuilder<WorkItem>(
      future: current,
      builder: (context, snapshot) {
        if (snapshot.connectionState != ConnectionState.done) {
          return WorkPage(
            children: [
              LinearProgressIndicator(semanticsLabel: t('mobile.connecting')),
            ],
          );
        }
        if (snapshot.hasError) {
          return WorkPage(
            children: [
              ErrorState(
                message: errorLabel(context, snapshot.error),
                onRetry: refresh,
              ),
            ],
          );
        }
        final item = snapshot.requireData;
        if (item.id != widget.id) {
          return WorkPage(children: [EmptyState(title: t('mobile.notFound'))]);
        }
        final description = item.str('description');
        final attachments = attachmentsIn(description, repo.scope);
        final room = item.str('conversation_id');
        return WorkPage(
          title: item.title,
          refresh: busy ? null : () async => refresh(),

          count: attachments.length,
          row: (_, i) {
            final match = attachments[i];
            final name = match.name.isEmpty
                ? t('mobile.attachment')
                : match.name;
            return ListRow(
              title: name,
              leading: const Icon(Icons.attach_file),
              onTap: () => openWorkPage<void>(
                context,
                FileReader(
                  origin: repo.scope,
                  id: match.id,
                  name: name,
                  attachment: match.attachment,
                  exportFile: widget.exportFile,
                ),
              ),
            );
          },
          children: [
            Text(
              '#${item.integer("number")} · ${_summary(context, item)}',
              style: AppType.subtitle,
            ),
            if (priorities.contains(item.str('priority')))
              Text(t('collaboration.priority.${item.str("priority")}')),
            if (item.goal) Text(t('mobile.readOnly')),
            if (!item.goal &&
                widget.permissions.contains('collaboration.update'))
              Wrap(
                spacing: 8,
                runSpacing: 4,
                children: [
                  for (final stage in item.moves)
                    OutlinedButton(
                      onPressed: busy || error != null || !repo.online
                          ? null
                          : () => move(item, stage.str('key')),
                      child: Text(
                        stage.str('name').isNotEmpty
                            ? stage.str('name')
                            : _status(
                                context,
                                stage.str('category'),
                                item.kind,
                              ),
                      ),
                    ),
                ],
              ),
            if (busy)
              LinearProgressIndicator(semanticsLabel: t('mobile.submitting')),
            if (error != null)
              ErrorState(message: errorLabel(context, error), onRetry: refresh),
            for (final block in readingBlocks(description)) ChatMarkdown(block),
            if (room.isNotEmpty &&
                room != '0' &&
                item.flag('joined') &&
                item.str('conversation_state') == 'active' &&
                widget.permissions.contains('conversations.read'))
              ListRow(
                title: t('mobile.openConversation'),
                leading: const Icon(Icons.forum_outlined),
                onTap: () => context.push(Routes.conversation(room)),
              ),
            ListRow(
              title: t('collaboration.links.title'),
              leading: const Icon(Icons.link),
              onTap: () => records(true),
            ),
            ListRow(
              title: t('collaboration.history'),
              leading: const Icon(Icons.history),
              onTap: () => records(false),
            ),
            if (attachments.isNotEmpty) heading(t('notifications.attachments')),
          ],
        );
      },
    );
  }
}

class _Records extends StatelessWidget {
  const _Records({required this.repo, required this.id, required this.links});
  final WorkRepository repo;
  final String id;
  final bool links;
  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    return WorkFeed<Entry>(
      online: repo.online,
      load: (_) => links ? repo.links(id) : repo.history(id),
      title: t(links ? 'collaboration.links.title' : 'collaboration.history'),
      header: const [],
      row: (e) {
        if (links) {
          final other = WorkItem(e.map('item'));
          final incoming = e.str('direction') == 'incoming';
          final relation = switch (e.kind) {
            'blocks' => incoming ? 'blockedBy' : 'blocks',
            'duplicates' => incoming ? 'duplicatedBy' : 'duplicates',
            'relates' => 'relates',
            _ => null,
          };
          return ListRow(
            title: '#${other.integer("number")} ${other.title}',
            subtitle: relation == null
                ? e.kind
                : t('collaboration.links.$relation'),
            onTap: other.id.isEmpty
                ? null
                : () => context.push(Routes.workItem(other.id)),
          );
        }
        const known = {
          'created',
          'updated',
          'status',
          'assigned',
          'blocked',
          'unblocked',
          'agent_started',
          'agent_finished',
          'deleted',
          'restored',
          'collaborators',
          'attention',
          'tracked',
          'run',
          'worklog',
          'automation',
          'automation_note',
          'linked',
          'unlinked',
        };
        final action = e.str('action');
        final actor = e.str('created_by') == '0'
            ? t('collaboration.system')
            : e.optStr('created_by_name') ?? e.str('created_by');
        final time = e.time('created_at')?.toLocal();
        final detail = Entry(e.map('detail'));
        final after =
            detail.optStr('stage_after') ??
            _status(context, detail.str('after'), '');
        return ListRow(
          title: [
            known.contains(action) ? t('collaboration.event.$action') : action,
            if (action == 'status' && after.isNotEmpty) after,
          ].join(' → '),
          subtitle: [
            actor,
            if (time != null)
              MaterialLocalizations.of(context).formatMediumDate(time),
            if (time != null) TimeOfDay.fromDateTime(time).format(context),
          ].join(' · '),
        );
      },
    );
  }
}
