part of 'conversation_screen.dart';

typedef _Request = ({Turn turn, Decision decision});
String _key(_Request r) => '${r.turn.id}/${r.decision.requestId}';
String? _result(Decision d) {
  if (d.allowed != null) return d.allowed! ? 'mobile.allowed' : 'mobile.denied';
  return switch (d.resolved) {
    null || 'paused' => null,
    'answered' => 'mobile.answered',
    'abandoned' => 'conversations.questionAbandoned',
    'expired' => 'mobile.approvalExpired',
    _ => 'mobile.processed',
  };
}

bool _finished(Turn turn) => const {
  'completed',
  'cancelled',
  'failed',
  'interrupted',
  'timed_out',
}.contains(turn.state);

class _Requests extends StatefulWidget {
  const _Requests({
    required this.room,
    required this.view,
    required this.typing,
  });
  final _RoomState room;
  final ConversationView view;
  final bool typing;

  @override
  State<_Requests> createState() => _RequestsState();
}

class _RequestsState extends State<_Requests> {
  bool collapsed = false;
  String? selected;
  final busy = <String>{};
  final submitted = <String, String>{};
  final answers = <String, String>{}, options = <String, String>{};
  final nativeDrafts = <String, NativeQuestionDraft>{};
  final conflicts = <String, _Request>{};
  final sendingQuestions = <String, _Request>{};
  _RoomState get room => widget.room;
  List<_Request> requests(ConversationView? view) => [
    for (final turn in view?.detail.turns ?? const <Turn>[])
      for (final d in turn.decisions)
        if (needsAction((turn: turn, decision: d))) (turn: turn, decision: d),
  ];
  @override
  void didUpdateWidget(_Requests old) {
    super.didUpdateWidget(old);
    if (widget.typing) collapsed = true;
  }

  bool canAct(_Request r) => room.actions && needsAction(r);

  bool needsAction(_Request r) {
    final turn = r.turn;
    if (!room.writable ||
        room.sentDecisions.containsKey(_key(r)) ||
        turn.ownerId != room.widget.access.scope.userId ||
        _result(r.decision) != null) {
      return false;
    }
    if (r.decision.isQuestion && r.decision.input['questions'] is List) {
      if (turn.state != 'running' || r.decision.raw['response'] != null) {
        return false;
      }
      final expiry = turn.time('expires_at');
      return expiry == null || expiry.isAfter(DateTime.now());
    }
    if (_finished(turn)) return true;
    if (turn.state != 'running' ||
        r.decision.isQuestion ||
        r.decision.endedUndecided) {
      return false;
    }
    final expiry = turn.time('expires_at');
    return expiry == null || expiry.isAfter(DateTime.now());
  }

  Future<void> send(_Request request, String action) async {
    final key = _key(request);
    if (!canAct(request) ||
        conflicts.containsKey(key) ||
        submitted[key] == action ||
        !busy.add(key)) {
      return;
    }
    if (request.decision.isQuestion) sendingQuestions[key] = request;
    final text = answers[key]?.trim() ?? '';
    final option = options[key];
    final nativeAnswers = action == 'continue'
        ? nativeDrafts[key]?.toJson()
        : null;
    final id = room.id;
    final turn = request.turn.id;
    final rid = request.decision.requestId;
    setState(() => selected = key);
    var attempted = false;
    try {
      // Refresh is read-only. The feed may deliver its snapshot asynchronously.
      final before = room.snapshot;
      await room.repo.refresh(id);
      await Future<void>.delayed(Duration.zero);
      if (!mounted) return;
      final fresh = requests(
        room.view,
      ).where((r) => _key(r) == key).firstOrNull;
      if (fresh == null ||
          !canAct(fresh) ||
          fresh.turn.state != request.turn.state ||
          jsonEncode(fresh.decision.raw) != jsonEncode(request.decision.raw)) {
        return;
      }
      if (before == room.snapshot) {
        Toast.show(context, AppStrings.of(context).t('mobile.unknownResult'));
        return;
      }
      attempted = true;
      switch (action) {
        case 'allow' || 'deny':
          await room.repo.decide(id, turn, rid, allow: action == 'allow');
        case 'dismissed':
          await room.repo.resolveDecision(id, turn, rid, action: action);
        case 'resumed':
          await room.widget.options.continueDecision!(
            id,
            turn,
            rid,
            Draft(text: text),
          );
        default:
          await room.repo.answer(
            id,
            turn,
            rid,
            action: action,
            answer: action == 'continue' ? text : '',
            optionId: action == 'continue' ? option : null,
            nativeAnswers: nativeAnswers,
          );
      }
      submitted[key] = action;
      answers.remove(key);
      options.remove(key);
      nativeDrafts.remove(key);
    } catch (e) {
      if (!mounted) return;
      if (e is ApiException && e.code == 'question_answered') {
        conflicts[key] = request;
        return;
      }
      if (attempted) {
        try {
          await room.repo.refresh(id);
        } catch (_) {
          // Keep the write locked until an explicit read succeeds.
          submitted[key] = 'unknown';
        }
      }
      if (mounted) {
        Toast.show(
          context,
          AppStrings.of(
            context,
          ).t(attempted ? 'mobile.unknownResult' : chatError(e)),
        );
      }
    } finally {
      if (mounted) {
        setState(() {
          busy.remove(key);
          sendingQuestions.remove(key);
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final list = requests(widget.view);
    if (room.writable) {
      for (final request in [...sendingQuestions.values, ...conflicts.values]) {
        if (!list.any((active) => _key(active) == _key(request))) {
          list.add(request);
        }
      }
    }
    if (list.isEmpty) return const SizedBox.shrink();
    final t = AppStrings.of(context).t;
    final r =
        list.where((entry) => _key(entry) == selected).firstOrNull ??
        list.first;
    selected = _key(r);
    final key = selected!;
    final d = r.decision;

    final input = d.input;
    final questions = d.isQuestion ? NativeQuestion.fromInput(input) : null;
    final nativeDraft = questions == null
        ? null
        : nativeDrafts.putIfAbsent(key, () => NativeQuestionDraft(questions));
    final conflict = conflicts.containsKey(key);
    final ended = _finished(r.turn);
    final expanded = !collapsed && !widget.typing;
    final label = t(
      (d.isQuestion
          ? 'mobile.question'
          : ended
          ? 'mobile.endedApproval'
          : 'mobile.approval'),
    );

    final waiting = busy.contains(key);
    final sent = submitted[key];
    final locked =
        waiting || sent != null && !(sent == 'pause' && d.resolved == 'paused');
    final can = canAct(r) && !locked && !conflict;
    final validText = validQuestionText(answers[key] ?? '');
    final hasText = (answers[key] ?? '').trim().isNotEmpty;
    final canSubmit =
        nativeDraft?.canSend ??
        (validText && (hasText || options.containsKey(key)));
    Widget button(String name, String action, {bool enabled = true}) =>
        ConstrainedBox(
          constraints: const BoxConstraints(minHeight: 48, minWidth: 48),
          child: AppButton(
            label: t(name),
            secondary: const {'pause', 'abandon', 'dismissed'}.contains(action),
            onPressed: can && enabled ? () => send(r, action) : null,
          ),
        );
    final host =
        input['host_name'] ?? input['host_id'] ?? chatHost(widget.view.detail);
    final environment = input['environment'] ?? input['env'];
    final command = commandText(input['command'] ?? input['cmd']);
    final reason = input['reason'] ?? d.raw['reason'];
    return Material(
      color: AppTokens.of(context).card,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              Expanded(
                child: TextButton(
                  style: TextButton.styleFrom(minimumSize: const Size(48, 48)),
                  onPressed: () {
                    if (widget.typing) {
                      FocusManager.instance.primaryFocus?.unfocus();
                    }
                    setState(() => collapsed = expanded);
                  },
                  child: Row(
                    children: [
                      Icon(expanded ? Icons.expand_less : Icons.expand_more),
                      Expanded(
                        child: Text(
                          label,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
              if (list.length > 1) ...[
                Text('${list.indexOf(r) + 1}/${list.length}'),
                IconButton(
                  constraints: const BoxConstraints(
                    minWidth: 48,
                    minHeight: 48,
                  ),
                  tooltip: t('mobile.showMore'),
                  onPressed: () => setState(
                    () => selected = _key(
                      list[(list.indexOf(r) + 1) % list.length],
                    ),
                  ),
                  icon: const Icon(Icons.navigate_next),
                ),
              ],
            ],
          ),
          if (expanded)
            Flexible(
              child: SingleChildScrollView(
                key: ValueKey(key),
                primary: false,
                padding: const EdgeInsets.symmetric(
                  horizontal: 12,
                  vertical: 4,
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  spacing: 6,
                  children: [
                    if (d.isQuestion) ...[
                      for (final field in ['title', 'question', 'reason'])
                        if ((input[field] ?? '') != '')
                          Text(input[field].toString()),
                      if (questions != null)
                        NativeQuestionFields(
                          questions: questions,
                          draft: nativeDraft,
                          onChanged: can ? () => setState(() {}) : null,
                        ),
                    ] else ...[
                      Text(toolLabel(context, d.tool), style: AppType.subtitle),
                      if (reason != null && reason != '')
                        Text(reason.toString()),
                      if (input['cwd'] != null)
                        Text("${t('mobile.folder')} · ${input['cwd']}"),
                      if (host != '') Text('${t('mobile.host')} · $host'),
                      if (environment != null)
                        Text('${t('mobile.environment')} · $environment'),
                      if (command.isNotEmpty)
                        Text(
                          command,
                          style: const TextStyle(fontFamily: 'monospace'),
                        ),
                    ],
                    if (!conflict && !room.live)
                      Text(t('mobile.offlineAction'))
                    else if (waiting)
                      Text(t('mobile.submitting'))
                    else if (sent == 'unknown')
                      AppButton(
                        label: t('common.retry'),
                        onPressed: () => room.run(() async {
                          await room.repo.refresh(room.id);
                          if (mounted) setState(() => submitted.remove(key));
                        }),
                      )
                    else if (locked)
                      Text(t('mobile.processed'))
                    else if (!can && !conflict)
                      Text(t('mobile.approvalExpired')),
                    if ((d.isQuestion && (can || waiting || conflict)) ||
                        (!d.isQuestion && ended && can)) ...[
                      if (d.resolved == 'paused')
                        Text(t('conversations.questionPaused')),

                      if (d.isQuestion &&
                          questions == null &&
                          input['options'] is List)
                        for (final option
                            in (input['options'] as List).whereType<Map>())
                          Semantics(
                            selected: options[key] == option['id'],
                            child: OutlinedButton(
                              style: OutlinedButton.styleFrom(
                                minimumSize: const Size(48, 48),
                              ),
                              onPressed: !can
                                  ? null
                                  : () => setState(() {
                                      if (options[key] == option['id']) {
                                        options.remove(key);
                                      } else {
                                        options[key] = option['id'].toString();
                                      }
                                    }),
                              child: Column(
                                children: [
                                  if (options[key] == option['id'])
                                    const Icon(Icons.check),
                                  Text(option['label'].toString()),
                                  if ((option['description'] ?? '') != '')
                                    Text(option['description'].toString()),
                                ],
                              ),
                            ),
                          ),
                      if (questions == null &&
                          (d.isQuestion ||
                              room.widget.options.continueDecision != null))
                        TextFormField(
                          initialValue: answers[key],
                          enabled: can,
                          minLines: 1,
                          maxLines: 4,
                          maxLength: d.isQuestion ? questionTextLimit : null,
                          decoration: InputDecoration(
                            labelText: d.isQuestion
                                ? t('conversations.questionResponse')
                                : null,
                            errorText: d.isQuestion && !validText
                                ? t('mobile.questionAnswerInvalid')
                                : null,
                            hintText: t(
                              d.isQuestion
                                  ? 'mobile.answerHint'
                                  : 'mobile.composer',
                            ),
                          ),
                          onChanged: (value) =>
                              setState(() => answers[key] = value),
                        ),
                      Wrap(
                        spacing: 8,
                        runSpacing: 4,
                        children: [
                          if (d.isQuestion) ...[
                            if (!conflict && d.resolved != 'paused')
                              button('conversations.questionPause', 'pause'),
                            if (!conflict)
                              button(
                                'conversations.questionAbandon',
                                'abandon',
                              ),
                          ] else ...[
                            if (room.widget.options.continueDecision != null)
                              button(
                                'mobile.resume',
                                'resumed',
                                enabled: hasText,
                              ),
                            button('mobile.dismiss', 'dismissed'),
                          ],
                        ],
                      ),
                    ],
                  ],
                ),
              ),
            ),
          if (expanded && d.isQuestion && (can || waiting))
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 4, 12, 8),
              child: button('mobile.submit', 'continue', enabled: canSubmit),
            ),
          if (expanded && conflict)
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 4, 12, 8),
              child: Semantics(
                liveRegion: true,
                child: Text(t('mobile.answered')),
              ),
            ),
          if (expanded && !ended && !d.isQuestion && can)
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
              child: Row(
                children: [
                  Expanded(
                    child: FilledButton(
                      style: FilledButton.styleFrom(
                        minimumSize: const Size(48, 48),
                        padding: const EdgeInsets.symmetric(
                          horizontal: 4,
                          vertical: 8,
                        ),
                      ),
                      onPressed: () => send(r, 'allow'),
                      child: Text(
                        t('mobile.allow'),
                        textAlign: TextAlign.center,
                      ),
                    ),
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: OutlinedButton(
                      style: OutlinedButton.styleFrom(
                        minimumSize: const Size(48, 48),
                        padding: const EdgeInsets.symmetric(
                          horizontal: 4,
                          vertical: 8,
                        ),
                        foregroundColor: AppTokens.of(context).destructive,
                      ),
                      onPressed: () => send(r, 'deny'),
                      child: Text(
                        t('mobile.deny'),
                        textAlign: TextAlign.center,
                      ),
                    ),
                  ),
                ],
              ),
            ),
        ],
      ),
    );
  }
}
