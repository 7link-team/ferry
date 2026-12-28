part of 'conversation_screen.dart';

class _History extends StatefulWidget {
  const _History({
    required this.room,
    required this.view,
    required this.openRows,
    required this.execution,
    required this.canEdit,
    required this.loading,
  });
  final _RoomState room;
  final ConversationView view;
  final Map<String, bool> openRows;
  final bool execution, canEdit, loading;
  @override
  State<_History> createState() => _HistoryState();
}

typedef _Entry = ({String id, Object data});

class _HistoryState extends State<_History> {
  final scroll = ScrollController(keepScrollOffset: false);
  final viewport = GlobalKey();
  final mountedRows = <String, _CellState>{};
  final showJump = ValueNotifier(false);
  bool following = true, scheduled = false, moving = false;
  (String, double)? anchor;
  late List<_Entry> entries;
  late Map<String, int> indices;
  late Map<String, Decision> decisions;
  late Map<String, ChatMessage> originals;
  late Map<String, Turn> turns;
  Map<String, bool> get openRows => widget.openRows;

  bool isOpen(String id) => openRows[id] == true;

  @override
  void initState() {
    super.initState();
    prepare();
  }

  @override
  void dispose() {
    scroll.dispose();
    showJump.dispose();
    super.dispose();
  }

  @override
  void didUpdateWidget(_History old) {
    super.didUpdateWidget(old);
    if (old.view != widget.view || old.execution != widget.execution) prepare();
    restore();
  }

  void prepare() {
    final rememberedRows = openRows.keys.toList(growable: false).reversed;
    final detail = widget.view.detail;
    decisions = {
      for (final turn in detail.turns)
        for (final d in turn.decisions) '${turn.id}/${d.requestId}': d,
    };
    final messages = widget.execution ? const <ChatMessage>[] : detail.messages;
    final roots = <String, List<String>>{};
    final byTurn = {
      for (final m in messages)
        if (m.turnId != null && m.role == 'user') m.turnId!: m.id,
    };
    originals = {for (final m in messages) m.id: m};
    final approvalKeys = <String>{};
    turns = {for (final turn in detail.turns) turn.id: turn};
    final replies = {
      for (final m in messages)
        if (m.role == 'assistant' && m.turnId != null) m.turnId!: m,
    };
    final placed = <String>{};
    for (final turn in widget.room.runs.keys) {
      final root = widget.room.runs[turn]!.rootMessageId;
      final target = originals.containsKey(root)
          ? root
          : byTurn[turn] ?? replies[turn]?.id ?? turn;
      (roots[target] ??= []).add(turn);
    }
    final items = <_Entry>[];
    void appendRun(String turn) {
      final run = widget.room.runs[turn]!;
      final reply = replies[turn];
      final endpoint =
          '/workspaces/${widget.room.widget.access.scope.workspaceId}'
          '/conversations/${widget.room.widget.options.conversationId}';
      final fullReply =
          reply != null &&
              turns[turn]?.state == 'completed' &&
              hasInlineGeneratedImage(reply, endpoint)
          ? reply
          : null;

      void appendNode(String nodeId, int depth) {
        final view = run.node(nodeId);
        final rows = asJsonList(view['rows']);
        final steps = asJson(view['steps']);
        final root = nodeId == run.index.root;
        final message = root ? reply : null;
        TextRow textRow(Json row) => TextRow(
          row['sequence'] as int,
          row['id'] as String,
          row['text'] as String,
        );
        final parts = message == null || fullReply != null
            ? const <int, String>{}
            : replyParts(
                rows
                    .where((row) => row['type'] == 'text')
                    .map(textRow)
                    .toList(),
                message,
              );

        void appendStep(String id) {
          final step = asJson(steps[id]);
          final rowId = '$nodeId/$id';
          final request = id.startsWith('r:') ? id.substring(2) : null;
          if (request != null &&
              (step['kind'] == 'question' ||
                  step['kind'] == 'approval' ||
                  decisions.containsKey('$turn/$request'))) {
            final key = '$turn/$request';
            if (!approvalKeys.add(key)) return;
            final decision = decisions[key];
            final owner =
                turns[turn]?.ownerId == widget.room.widget.access.scope.userId;
            if (owner &&
                widget.room.writable &&
                decision != null &&
                _result(decision) == null &&
                !widget.room.sentDecisions.containsKey(key) &&
                (step['state'] == 'waiting' || step['state'] == 'undecided')) {
              // The room renders requests separately so a closed group cannot hide them.
              return;
            }
            final event = run.approvals[request];
            items.add((
              id: rowId,
              data: (
                ApprovalRow(
                  event?.sequence ?? 0,
                  request,
                  event?.event ?? decision?.raw ?? {},
                ),
                turn,
              ),
            ));
            return;
          }
          final tool = run.tool(id, step);
          final child = step['node_id'] as String?;
          if (child == null) {
            items.add((id: rowId, data: (tool, turn)));
            return;
          }
          items.add((
            id: rowId,
            data: (
              step: tool,
              depth: depth,
              failedInside: step['failed_inside'] as int? ?? 0,
            ),
          ));
          if (isOpen(rowId)) {
            if (tool.input != null || tool.output.isNotEmpty) {
              items.add((id: '$rowId/details', data: (tool, turn)));
            }
            appendNode(child, depth + 1);
          }
        }

        if (widget.execution && root) {
          for (final branch in run.subagents) {
            if (branch['parent'] == nodeId)
              appendStep(branch['step'] as String);
          }
          return;
        }
        for (final row in rows) {
          final id = row['id'] as String;
          final rowId = '$nodeId/$id';
          switch (row['type']) {
            case 'step':
              appendStep(id);
            case 'group':
              final members = (row['steps'] as List).cast<String>();
              final prefix = '$nodeId/group:${row['group']}:';
              // Follow the remembered member when older events extend or split the group.
              var groupId = '$prefix${members.first}';
              for (final key in rememberedRows) {
                if (key.startsWith(prefix) &&
                    members.contains(key.substring(prefix.length))) {
                  groupId = key;
                  break;
                }
              }
              items.add((id: groupId, data: (row: row, depth: depth)));
              final pinned = (row['pinned'] as List).toSet();
              final open = isOpen(groupId);
              for (final id in members) {
                final step = asJson(steps[id]);
                if (open ||
                    pinned.contains(id) ||
                    step['state'] == 'failed' ||
                    (step['failed_inside'] as int? ?? 0) > 0) {
                  appendStep(id);
                }
              }
            case 'text':
              final text = textRow(row);
              if (message == null) {
                items.add((id: rowId, data: (text, turn)));
              } else if (parts[text.sequence] case final String part) {
                if (placed.add(message.id)) {
                  items.add((
                    id: 'message:${message.id}',
                    data: ChatMessage({...message.raw, 'prompt': part}),
                  ));
                } else {
                  items.add((
                    id: rowId,
                    data: (TextRow(text.sequence, text.itemId, part), turn),
                  ));
                }
              }
            case 'steer':
              items.add((
                id: rowId,
                data: (
                  SteerRow(
                    row['sequence'] as int,
                    row['text'] as String? ?? '',
                    row['state'] as String? ?? '',
                    (row['steer_id'] ?? id).toString(),
                  ),
                  turn,
                ),
              ));
          }
        }
      }

      appendNode(run.index.root, 0);
      if (fullReply != null && placed.add(fullReply.id)) {
        items.add((id: 'message:${fullReply.id}', data: fullReply));
      }
      final failed = turns[turn];
      if (!widget.execution && failed?.state == 'failed') {
        items.add((id: 'failure:$turn', data: failed!));
      }
    }

    for (final m in messages) {
      if (m.role != 'assistant') items.add((id: 'message:${m.id}', data: m));
      for (final id in roots.remove(m.id) ?? const <String>[]) {
        appendRun(id);
      }
      if (m.role == 'assistant' && !placed.contains(m.id)) {
        items.add((id: 'message:${m.id}', data: m));
      }
    }
    for (final group in roots.values) {
      for (final id in group) {
        appendRun(id);
      }
    }
    if (!widget.execution && !widget.room.shared) {
      for (final turn in detail.turns) {
        for (final d in turn.decisions) {
          final key = '${turn.id}/${d.requestId}';
          if (!approvalKeys.contains(key) &&
              (_result(d) != null ||
                  widget.room.sentDecisions.containsKey(key) ||
                  turn.ownerId != widget.room.widget.access.scope.userId)) {
            items.add((
              id: 'decision:$key',
              data: (ApprovalRow(0, d.requestId, d.raw), turn.id),
            ));
          }
        }
      }
    }
    entries = items.reversed.toList();
    indices = {for (var i = 0; i < entries.length; i++) entries[i].id: i};
  }

  // Reverse layout puts the true end at zero, independent of estimated extents.
  // Keep the topmost visible row's offset in viewport coordinates while reading.
  double? top(_CellState cell) {
    final box = cell.context.findRenderObject();
    final parent = viewport.currentContext?.findRenderObject();
    if (box is! RenderBox || !box.attached || !box.hasSize || parent == null) {
      return null;
    }
    return box.localToGlobal(Offset.zero, ancestor: parent).dy;
  }

  void remember() {
    if (!mounted || following) return;
    (String, double)? first;
    for (final item in mountedRows.entries) {
      final y = top(item.value);
      if (y == null || y + item.value.context.size!.height <= 0) continue;
      if (first == null || y < first.$2) first = (item.key, y);
    }
    anchor = first;
  }

  void restore() {
    if (scheduled) return;
    scheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      scheduled = false;
      if (!mounted || !scroll.hasClients || following || moving) return;
      final saved = anchor;
      final cell = saved == null ? null : mountedRows[saved.$1];
      final y = cell == null ? null : top(cell);
      if (saved != null && y != null && (saved.$2 - y).abs() > .5) {
        final target = (scroll.offset + saved.$2 - y).clamp(
          0.0,
          scroll.position.maxScrollExtent,
        );
        scroll.jumpTo(target.toDouble());
      }
      remember();
    });
  }

  bool onScroll(ScrollNotification n) {
    if (n.depth != 0) return false;
    if (n is ScrollStartNotification) moving = true;
    if (n is ScrollUpdateNotification || n is ScrollEndNotification) {
      final distance = n.metrics.extentBefore;
      following = distance <= 1;
      showJump.value = distance > 80;
      if (following) {
        anchor = null;
      } else {
        WidgetsBinding.instance.addPostFrameCallback((_) => remember());
      }
    }
    if (n is ScrollEndNotification) moving = false;
    return false;
  }

  Widget bubble(BuildContext context, ChatMessage data, Widget message) {
    if (data.role != 'user' ||
        data.ownerId != widget.room.widget.access.scope.userId) {
      return message;
    }
    final tokens = AppTokens.of(context);
    return Align(
      alignment: AlignmentDirectional.centerEnd,
      child: FractionallySizedBox(
        widthFactor: .86,
        child: DecoratedBox(
          decoration: BoxDecoration(
            color: tokens.primary.withValues(alpha: .12),
            borderRadius: BorderRadius.circular(tokens.radius),
          ),
          child: Padding(
            padding: const EdgeInsetsDirectional.fromSTEB(12, 0, 8, 10),
            child: message,
          ),
        ),
      ),
    );
  }

  void toggle(String id, {bool rememberClosed = false}) {
    remember();
    setState(() {
      final wasOpen = openRows.remove(id) == true;
      if (!wasOpen || rememberClosed) {
        openRows[id] = !wasOpen;
        if (openRows.length > 200) openRows.remove(openRows.keys.first);
      }
      prepare();
    });
    restore();
  }

  Widget buildCell(BuildContext context, _Entry entry) {
    final t = AppStrings.of(context).t;
    final room = widget.room;
    final data = entry.data;
    if (data is ChatMessage) {
      if (data.retracted) return Text(t('conversations.retracted'));
      final body = room.widget.options.messageBuilder(context, data);
      if (data.text.isEmpty &&
          (room.shared ||
              !room.writable ||
              room.widget.options.onReply == null) &&
          !room.editable(data)) {
        return bubble(context, data, body);
      }
      void menu() => room.messageActions(originals[data.id] ?? data);
      final message = Semantics(
        onLongPress: menu,
        child: RawGestureDetector(
          gestures: {
            LongPressGestureRecognizer:
                GestureRecognizerFactoryWithHandlers<
                  LongPressGestureRecognizer
                >(
                  () => LongPressGestureRecognizer(
                    duration: const Duration(milliseconds: 400),
                  ),
                  (g) => g.onLongPress = menu,
                ),
          },
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  Expanded(
                    child: Text(
                      [
                        data.senderName,
                        if (data.edited) t('conversations.edited'),
                      ].where((s) => s.isNotEmpty).join(' · '),
                      style: AppType.subtitle,
                    ),
                  ),
                  IconButton(
                    tooltip: MaterialLocalizations.of(
                      context,
                    ).moreButtonTooltip,
                    onPressed: menu,
                    icon: const Icon(Icons.more_horiz),
                  ),
                ],
              ),
              body,
            ],
          ),
        ),
      );
      return bubble(context, data, message);
    }
    if (data is Turn) {
      if (!room.canContinueMissingSession(data)) return _TurnFailure(data);
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 6,
        children: [
          _TurnFailure(data),
          AppButton(
            label: t('conversations.continueInNewSession'),
            secondary: true,
            loading: room.continuingMissingSession,
            onPressed: room.live
                ? () => room.continueMissingSession(data)
                : null,
          ),
        ],
      );
    }
    if (data is _ExecutionBranch) {
      final step = data.step;
      return _ExecutionToggle(
        title: [
          step.name.isEmpty
              ? t('conversations.subagent')
              : toolLabel(context, step.name),
          if (step.title.isNotEmpty) step.title,
        ].join(' · '),
        subtitle: [
          executionStatusLabel(context, step.state, step.rawState),
          if (data.failedInside > 0)
            _executionCount(context, 'execFailedInside', data.failedInside),
        ].join(' · '),
        depth: data.depth,
        open: isOpen(entry.id),
        failed: step.state == 'failed' || data.failedInside > 0,
        onTap: () => toggle(entry.id),
      );
    }
    if (data is _ExecutionGroup) {
      final row = data.row;
      final counts = asJson(row['counts']);
      final open = isOpen(entry.id);
      return _ExecutionToggle(
        title: [
          for (final kind in counts.keys)
            _executionCount(
              context,
              _executionCounts[kind]!,
              counts[kind] as int,
            ),
          for (final field in const {
            'failed': 'execFailed',
            'failed_inside': 'execFailedInside',
            'unknown': 'execNoResult',
          }.entries)
            if (row[field.key] case final int count when count > 0)
              _executionCount(context, field.value, count),
        ].join(' · '),
        subtitle: [
          executionStatusLabel(context, row['state'] as String),
          if (row['more_running'] case final int count when !open && count > 0)
            _executionCount(context, 'execMoreRunning', count),
        ].join(' · '),
        depth: data.depth,
        open: open,
        failed: row['state'] == 'failed',
        onTap: () => toggle(entry.id, rememberClosed: true),
      );
    }
    final (row, turn) = data as (TimelineRow, String);
    if (row is ApprovalRow) {
      final key = '$turn/${row.requestId}';
      final decision = decisions[key];
      final sent = room.sentDecisions[key];
      final result =
          (decision == null ? null : _result(decision)) ??
          (sent == null
              ? null
              : sent
              ? 'mobile.allowed'
              : 'mobile.denied');
      final owner = turns[turn];
      final name = decision?.isQuestion == true
          ? t('mobile.question')
          : toolLabel(
              context,
              decision?.tool ?? row.event['tool']?.toString() ?? '',
            );
      final label = result != null
          ? t(result)
          : owner != null && owner.ownerId != room.widget.access.scope.userId
          ? t('mobile.waitingFor', {
              'name': owner.optStr('owner_name') ?? owner.ownerId,
            })
          : name;
      final native = NativeQuestion.fromInput(
        decision?.input ?? asJson(row.event['input']),
      );
      if (native != null && native.isNotEmpty) {
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 6,
          children: [
            Text(label, style: AppType.subtitle),
            NativeQuestionFields(questions: native),
          ],
        );
      }
      return Semantics(
        label: name,
        child: Text(
          label,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: AppType.subtitle,
        ),
      );
    }
    return room.widget.options.rowBuilder(context, row);
  }

  // Compare only mounted cells. The repository emits fresh model instances
  // even for unchanged history, so reference equality is insufficient.
  Object signature(_Entry entry) {
    final data = entry.data;
    if (data is ChatMessage) {
      return (
        jsonEncode(data.raw),
        widget.canEdit,
        widget.room.editable(data),
        widget.room.writable,
      );
    }
    if (data is Turn) {
      final room = widget.room;
      final continuation = room.canContinueMissingSession(data);
      return (
        data.error,
        data.errorResetAt,
        continuation,
        continuation && room.live,
        continuation && room.continuingMissingSession,
      );
    }
    if (data is _ExecutionBranch) {
      return (
        jsonEncode(data.step.content),
        data.depth,
        data.failedInside,
        isOpen(entry.id),
      );
    }
    if (data is _ExecutionGroup) {
      return (
        jsonEncode([
          data.row['state'],
          data.row['counts'],
          data.row['failed'],
          data.row['failed_inside'],
          data.row['unknown'],
          data.row['more_running'],
        ]),
        data.depth,
        isOpen(entry.id),
      );
    }
    final (row, turn) = data as (TimelineRow, String);
    return switch (row) {
      TextRow() => (row.itemId, row.text),
      SteerRow() => (row.steerId, row.state, row.text),
      ExecutionToolRow() => jsonEncode(row.content),
      ApprovalRow() => (
        jsonEncode(row.event),
        widget.room.sentDecisions['$turn/${row.requestId}'],
        turns[turn]?.ownerId,
        turns[turn]?.optStr('owner_name'),
        jsonEncode(decisions['$turn/${row.requestId}']?.raw),
      ),
      ToolGroupRow() => jsonEncode([
        for (final s in row.steps)
          [
            s.itemId,
            s.name,
            s.input,
            s.state,
            s.durationMs,
            s.output,
            s.outputSequence,
          ],
      ]),
    };
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final earlier = !widget.execution && widget.view.detail.hasEarlier;
    if (entries.isEmpty && !earlier) {
      if (!widget.execution &&
          widget.view.detail.turns.any(
            (turn) => turn.active && turn.str('purpose') == 'introduction',
          )) {
        return Center(
          child: SingleChildScrollView(
            child: StatusLabel(
              icon: Icons.hourglass_top,
              label: t('mobile.agentPreparing'),
            ),
          ),
        );
      }
      return EmptyState(title: t('mobile.empty'));
    }
    return Stack(
      key: viewport,
      fit: StackFit.expand,
      children: [
        NotificationListener<SizeChangedLayoutNotification>(
          onNotification: (n) {
            restore();
            return false;
          },
          child: SizeChangedLayoutNotifier(
            child: NotificationListener<ScrollNotification>(
              onNotification: onScroll,
              child: ListView.builder(
                controller: scroll,
                reverse: true,
                primary: false,
                padding: const EdgeInsets.symmetric(
                  horizontal: 12,
                  vertical: 8,
                ),
                itemCount: entries.length + (earlier ? 1 : 0),
                findChildIndexCallback: (key) =>
                    key is ValueKey<String> ? indices[key.value] : null,
                itemBuilder: (context, i) {
                  if (i == entries.length) {
                    return AppButton(
                      label: t('mobile.history'),
                      onPressed: widget.loading || !widget.room.live
                          ? null
                          : widget.room.earlier,
                      loading: widget.loading,
                    );
                  }
                  final entry = entries[i];
                  return _Cell(
                    key: ValueKey(entry.id),
                    history: this,
                    entry: entry,
                    signature: signature(entry),
                  );
                },
              ),
            ),
          ),
        ),
        PositionedDirectional(
          bottom: 8,
          end: 12,
          child: ValueListenableBuilder(
            valueListenable: showJump,
            builder: (context, show, child) => show
                ? SizedBox.square(
                    dimension: 44,
                    child: IconButton(
                      padding: EdgeInsets.zero,
                      tooltip: t('mobile.latest'),
                      onPressed: () => scroll.jumpTo(0),
                      icon: CircleAvatar(
                        radius: 19,
                        backgroundColor: AppTokens.of(context).card,
                        child: Icon(
                          Icons.arrow_downward,
                          color: AppTokens.of(context).foreground,
                        ),
                      ),
                    ),
                  )
                : const SizedBox.shrink(),
          ),
        ),
      ],
    );
  }
}

class _Cell extends StatefulWidget {
  const _Cell({
    super.key,
    required this.history,
    required this.entry,
    required this.signature,
  });
  final _HistoryState history;
  final _Entry entry;
  final Object signature;
  @override
  State<_Cell> createState() => _CellState();
}

class _CellState extends State<_Cell> {
  Widget? content;
  @override
  void initState() {
    super.initState();
    widget.history.mountedRows[widget.entry.id] = this;
  }

  @override
  void dispose() {
    widget.history.mountedRows.remove(widget.entry.id);
    super.dispose();
  }

  @override
  void didUpdateWidget(_Cell old) {
    super.didUpdateWidget(old);
    if (old.signature != widget.signature) content = null;
  }

  @override
  Widget build(BuildContext context) => content ??= SizeChangedLayoutNotifier(
    child: Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: DefaultTextStyle.merge(
        style: AppType.chat,
        child: Builder(
          builder: (context) => widget.history.buildCell(context, widget.entry),
        ),
      ),
    ),
  );
}
