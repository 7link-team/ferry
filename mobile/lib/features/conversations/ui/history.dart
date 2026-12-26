part of 'conversation_screen.dart';

class _History extends StatefulWidget {
  const _History({
    required this.room,
    required this.view,
    required this.forest,
    required this.execution,
    required this.canEdit,
    required this.loading,
  });
  final _RoomState room;
  final ConversationView view;
  final List<TimelineNode> forest;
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
    final detail = widget.view.detail;
    decisions = {
      for (final turn in detail.turns)
        for (final d in turn.decisions) '${turn.id}/${d.requestId}': d,
    };
    final messages = widget.execution ? const <ChatMessage>[] : detail.messages;
    final roots = <String, List<TimelineNode>>{};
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
    for (final n in widget.forest) {
      final turn = n.node.turnId;
      final root = n.node.rootMessageId;
      final target = originals.containsKey(root)
          ? root
          : byTurn[turn] ?? replies[turn]?.id ?? turn;
      (roots[target] ??= []).add(n);
    }
    final items = <_Entry>[];
    void appendNode(TimelineNode n, int depth) {
      if (widget.execution) {
        items.add((id: 'node:${n.node.id}', data: (n.node, depth)));
      }
      final turn = n.node.turnId;
      final reply = depth == 0 ? replies[turn] : null;
      final texts = n.rows.whereType<TextRow>().toList();
      final parts = reply == null
          ? const <int, String>{}
          : replyParts(texts, reply);
      for (final row in n.rows) {
        if (widget.execution && depth == 0) continue;
        if (row is ApprovalRow && !approvalKeys.add('$turn/${row.requestId}')) {
          continue;
        }
        if (reply != null && row is TextRow) {
          if (reply.retracted) continue;
          final text = parts[row.sequence];
          if (text == null) continue;
          if (placed.add(reply.id)) {
            items.add((
              id: 'message:${reply.id}',
              data: ChatMessage({...reply.raw, 'prompt': text}),
            ));
          } else {
            items.add((
              id: 'event:${row.sequence}',
              data: (TextRow(row.sequence, row.itemId, text), turn),
            ));
          }
          continue;
        }
        items.add((id: 'event:${row.sequence}', data: (row, turn)));
      }
      if (widget.execution) {
        for (final child in n.children) {
          appendNode(child, depth + 1);
        }
      }
    }

    for (final m in messages) {
      if (m.role != 'assistant') items.add((id: 'message:${m.id}', data: m));
      for (final n in roots.remove(m.id) ?? const <TimelineNode>[]) {
        appendNode(n, 0);
      }
      if (m.role == 'assistant' && !placed.contains(m.id)) {
        items.add((id: 'message:${m.id}', data: m));
      }
    }
    for (final group in roots.values) {
      for (final node in group) {
        appendNode(node, node.node.kind == 'subagent' ? 1 : 0);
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
    if (data case (RunNode node, int depth)) {
      return Padding(
        padding: EdgeInsetsDirectional.only(start: 12.0 * depth.clamp(0, 6)),
        child: StatusLabel(
          icon: Icons.subdirectory_arrow_right,
          label: [
            node.agentName.isEmpty
                ? t('conversations.subagent')
                : node.agentName,
            switch (node.state) {
              'running' ||
              'completed' ||
              'stopping' ||
              'queued' ||
              'failed' ||
              'cancelled' ||
              'interrupted' ||
              'waiting' => t('conversations.${node.state}'),
              'timed_out' => t('mobile.timeout'),
              _ => t('mobile.unavailable'),
            },
          ].join(' · '),
        ),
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
    if (data case (RunNode node, int depth)) {
      return (jsonEncode(node.raw), depth);
    }
    final (row, turn) = data as (TimelineRow, String);
    return switch (row) {
      TextRow() => (row.itemId, row.text),
      SteerRow() => (row.steerId, row.state, row.text),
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
