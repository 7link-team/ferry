part of 'inbox_screen.dart';

class _RequestSheet extends ConsumerStatefulWidget {
  const _RequestSheet(this.scope, this.requests, this.revision, this.verified);
  final bool verified;
  final ServerScope scope;
  final List<InboxItem> requests;
  final ValueNotifier<int> revision;
  @override
  ConsumerState<_RequestSheet> createState() => _RequestSheetState();
}

class _RequestSheetState extends ConsumerState<_RequestSheet> {
  late final int initial = widget.revision.value;
  bool chosen = false;
  void pick(InboxChoice choice) {
    if (chosen ||
        initial != widget.revision.value ||
        ref.read(onlineProvider).value != true) {
      return;
    }
    chosen = true;
    Navigator.pop(context, choice);
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final online = ref.watch(onlineProvider).value == true;
    if (ref.watch(activeScopeProvider) != widget.scope ||
        ref
                .watch(activeWorkspaceProvider)
                ?.permissions
                .contains('conversations.read') !=
            true) {
      return EmptyState(title: t('mobile.forbidden'));
    }
    final revision = initial;
    return ValueListenableBuilder(
      valueListenable: widget.revision,
      builder: (context, current, _) {
        if (current != revision && online) {
          return EmptyState(
            title: t('mobile.unknownResult'),
            action: AppButton(
              label: t('common.refresh'),
              onPressed: () => Navigator.pop(context),
            ),
          );
        }
        return Padding(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Text(
                widget.requests.first.conversationTitle,
                style: Theme.of(context).textTheme.titleLarge,
              ),
              if (!online) Text(t('mobile.offlineAction')),
              if (online && !widget.verified) Text(t('mobile.unknownResult')),
              for (final item in widget.requests) ...[
                const Divider(height: 24),
                _Request(item, online && widget.verified ? pick : null),
              ],
            ],
          ),
        );
      },
    );
  }
}

class _Request extends StatefulWidget {
  const _Request(this.item, this.pick);
  final InboxItem item;
  final ValueChanged<InboxChoice>? pick;
  @override
  State<_Request> createState() => _RequestState();
}

class _RequestState extends State<_Request> {
  String? selected;
  String answer = '';
  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final item = widget.item;
    final input = item.map('input');
    final question = item.kind == InboxKind.question;
    final editable = question && item.actions.contains('continue');
    final options = asJsonList(input['options']);
    final labels = actionLabels[item.kind] ?? const <String, String>{};
    final env = input['environment'] ?? input['env'] ?? item.raw['environment'];
    final command = input['command'] ?? input['cmd'];
    final details = Map<String, dynamic>.of(input);
    if (command != null) {
      details.remove(input['command'] != null ? 'command' : 'cmd');
    }
    if (env != null) {
      details.remove(input['environment'] != null ? 'environment' : 'env');
    }
    final due = item.time('due_at')?.toLocal();
    final tokens = AppTokens.of(context);
    String full(Object value) => value is String
        ? value
        : const JsonEncoder.withIndent('  ').convert(value);
    Widget field(String key, Object value) => Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          t(key),
          style: AppType.subtitle.copyWith(color: tokens.mutedForeground),
        ),
        SelectableText(full(value)),
      ],
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 10,
      children: [
        Text(_kind(context, item), style: AppType.title),
        if (item.str('title').isNotEmpty) Text(item.str('title')),
        // Always name the target of an approval, by its number if need be.
        if (input['host_name'] ??
                item.raw['host_name'] ??
                item.optStr('host_id')
            case final Object host when host.toString().isNotEmpty)
          field('mobile.host', host),
        if (env != null) field('mobile.environment', env),
        if (command != null) field('mobile.command', commandText(command)),
        if (command != null)
          for (final key in ['cwd', 'reason'])
            if (input[key]?.toString().isNotEmpty == true)
              Text(input[key].toString(), style: AppType.subtitle),
        if (!question) ...[
          if (command == null && item.str('tool').isNotEmpty)
            Text(toolLabel(context, item.str('tool'))),
          // A command says everything; the rest is the tool's own bookkeeping.
          if (command == null && details.isNotEmpty)
            field('mobile.input', details)
          else if (command == null &&
              item.raw['input'] != null &&
              item.raw['input'] is! Map)
            field('mobile.input', item.raw['input']),
          for (final key in ['targets', 'members'])
            for (final target in item.list(key))
              Text((target['name'] ?? target['id'] ?? full(target)).toString()),
          if (due != null) field('mobile.dueDate', _time(context, due)),
        ] else ...[
          for (final key in ['title', 'question', 'reason'])
            if (input[key]?.toString().isNotEmpty == true)
              Text(input[key].toString()),
          for (final o in options)
            if (o['id'] != null)
              Semantics(
                selected: selected == o['id'],
                button: editable,
                child: ListRow(
                  title: (o['label'] ?? o['id']).toString(),
                  subtitle: o['description']?.toString().isNotEmpty == true
                      ? o['description'].toString()
                      : null,
                  leading: editable
                      ? Icon(
                          selected == o['id']
                              ? Icons.radio_button_checked
                              : Icons.radio_button_off,
                        )
                      : null,
                  onTap: editable && widget.pick != null
                      ? () => setState(
                          () => selected = selected == o['id']
                              ? null
                              : o['id'].toString(),
                        )
                      : null,
                ),
              ),
          if (editable)
            TextInput(
              label: t('mobile.answer'),
              hint: t('mobile.answerHint'),
              enabled: widget.pick != null,
              minLines: 1,
              maxLines: 7,
              onChanged: (value) => setState(() => answer = value.trim()),
            ),
        ],
        if (item.actions.isEmpty)
          Text(switch (item.str('reason')) {
            'turn_active' => t('mobile.answerLater'),
            'forbidden' => t('mobile.forbidden'),
            'agent_unavailable' => t('mobile.agentUnavailable'),
            _ => t('mobile.readOnly'),
          }),
        for (final action in item.actions)
          if (labels.containsKey(action))
            AppButton(
              label: t(labels[action]!),
              secondary: const {
                'deny',
                'dismissed',
                'abandon',
                'reject',
                'snooze',
                'cancel',
              }.contains(action),
              onPressed:
                  widget.pick == null ||
                      (action == 'continue' &&
                          selected == null &&
                          answer.isEmpty)
                  ? null
                  : () => widget.pick!((
                      item: item,
                      action: action,
                      answer: action == 'continue' ? answer : '',
                      option: action == 'continue' ? selected : null,
                    )),
            ),
      ],
    );
  }
}
