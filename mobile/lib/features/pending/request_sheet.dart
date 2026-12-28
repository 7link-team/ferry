part of 'inbox_screen.dart';

bool _canAnswer(InboxItem item) =>
    item.kind == InboxKind.question &&
    item.actions.any((action) => action == 'continue' || action == 'abandon');

String _choiceError(Object e) => switch (e) {
  ApiException(maybeDelivered: true) => 'mobile.unknownResult',
  ApiException(code: 'approval_expired') => 'mobile.approvalExpired',
  ApiException(code: 'question_answered') => 'mobile.answered',
  ApiException(kind: ApiErrorKind.forbidden) => 'mobile.forbidden',
  ApiException(code: 'conversation_busy') => 'mobile.busy',
  ApiException(code: 'conversation_archived') => 'mobile.archived',
  ApiException(code: 'content_mismatch') => 'mobile.failed',
  ApiException(kind: ApiErrorKind.conflict) => 'mobile.failed',
  ApiException(kind: ApiErrorKind.unauthorized) => 'mobile.expired',
  ApiException(kind: ApiErrorKind.invalid) => 'mobile.failed',
  _ => 'mobile.unknownResult',
};

class _RequestSheet extends ConsumerStatefulWidget {
  const _RequestSheet(
    this.scope,
    this.requests,
    this.revision,
    this.verified, {
    required this.approvalListed,
    required this.submitApproval,
    required this.submitFeedback,
  });
  final bool verified;
  final ServerScope scope;
  final List<InboxItem> requests;
  final ValueNotifier<int> revision;
  final bool Function(InboxItem) approvalListed;
  final Future<void> Function(InboxChoice) submitApproval;
  final Future<void> Function(InboxChoice) submitFeedback;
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
        final changed = current != revision && online;
        if (changed &&
            !widget.requests.any(
              (item) =>
                  item.kind == InboxKind.approval ||
                  item.actions.contains('feedback'),
            )) {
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
              if (online &&
                  (!widget.verified ||
                      changed &&
                          widget.requests.any(
                            (item) => item.kind != InboxKind.approval,
                          )))
                Text(t('mobile.unknownResult')),
              for (final item in widget.requests) ...[
                const Divider(height: 24),
                _Request(
                  item,
                  online && widget.verified && !changed ? pick : null,
                  approvalListed: widget.approvalListed(item),
                  submitApproval: online && widget.verified
                      ? widget.submitApproval
                      : null,
                  submitFeedback: online && widget.verified
                      ? widget.submitFeedback
                      : null,
                ),
              ],
            ],
          ),
        );
      },
    );
  }
}

class _Request extends StatefulWidget {
  const _Request(
    this.item,
    this.pick, {
    required this.approvalListed,
    required this.submitApproval,
    required this.submitFeedback,
  });
  final InboxItem item;
  final ValueChanged<InboxChoice>? pick;
  final bool approvalListed;
  final Future<void> Function(InboxChoice)? submitApproval;
  final Future<void> Function(InboxChoice)? submitFeedback;
  @override
  State<_Request> createState() => _RequestState();
}

class _RequestState extends State<_Request> {
  InboxItem get item => widget.item;
  ValueChanged<InboxChoice>? get pick => widget.pick;
  String instruction = '';
  String feedback = '';
  String? feedbackError;
  int feedbackRevision = 0;
  bool sendingFeedback = false, feedbackSent = false;
  String? approvalError;
  bool sendingApproval = false, approvalUncertain = false;

  Future<void> decide(bool allow) async {
    final submit = widget.submitApproval;
    if (submit == null ||
        !widget.approvalListed ||
        sendingApproval ||
        approvalUncertain ||
        !validApprovalInstruction(instruction)) {
      return;
    }
    setState(() {
      sendingApproval = true;
      approvalError = null;
    });
    try {
      await submit((
        item: item,
        action: allow ? 'allow' : 'deny',
        answer: instruction.trim(),
        option: null,
        nativeAnswers: null,
      ));
      if (mounted) Navigator.pop(context);
    } catch (error) {
      if (!mounted) return;
      setState(() {
        approvalError = _choiceError(error);
        approvalUncertain = error is ApiException && error.maybeDelivered;
      });
    } finally {
      if (mounted) setState(() => sendingApproval = false);
    }
  }

  Future<void> sendFeedback() async {
    final submit = widget.submitFeedback;
    if (submit == null ||
        sendingFeedback ||
        feedback.trim().isEmpty ||
        !validApprovalInstruction(feedback)) {
      return;
    }
    setState(() {
      sendingFeedback = true;
      feedbackError = null;
      feedbackSent = false;
    });
    try {
      await submit((
        item: item,
        action: 'feedback',
        answer: feedback.trim(),
        option: null,
        nativeAnswers: null,
      ));
      if (mounted) {
        setState(() {
          feedback = '';
          feedbackRevision++;
          feedbackSent = true;
        });
      }
    } catch (error) {
      if (mounted) setState(() => feedbackError = _choiceError(error));
    } finally {
      if (mounted) setState(() => sendingFeedback = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final input = item.map('input');
    final question = item.kind == InboxKind.question;
    final native = question ? NativeQuestion.fromInput(input) : null;
    final labels = actionLabels[item.kind] ?? const <String, String>{};
    final approval = item.kind == InboxKind.approval;
    final editableApproval =
        widget.submitApproval != null &&
        widget.approvalListed &&
        !sendingApproval &&
        !approvalUncertain;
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
          if (item.raw['members'] case final List<Object?> members)
            for (final member in members.whereType<String>())
              if (member.isNotEmpty) Text(member),
          if (due != null) field('mobile.dueDate', _time(context, due)),
        ] else ...[
          for (final key in ['title', 'question', 'reason'])
            if (input[key]?.toString().isNotEmpty == true)
              Text(input[key].toString()),
          if (native != null)
            NativeQuestionFields(questions: native)
          else
            for (final option in asJsonList(input['options']))
              Text((option['label'] ?? option['id'] ?? '').toString()),
        ],
        if (native != null && item.str('reason') == 'turn_active')
          button('mobile.openConversation', 'open_conversation')
        else if (item.actions.isEmpty)
          Text(switch (item.str('reason')) {
            'turn_active' => t('mobile.answerLater'),
            'forbidden' => t('mobile.forbidden'),
            'agent_unavailable' => t('mobile.agentUnavailable'),
            _ => t('mobile.readOnly'),
          }),
        if (_canAnswer(item))
          button('mobile.answer', 'edit_question')
        else if (approval &&
            item.actions.any((action) => labels.containsKey(action))) ...[
          ApprovalActions(
            allow: item.actions.contains('allow'),
            deny: item.actions.contains('deny'),
            text: instruction,
            onDecision: editableApproval ? decide : null,
          ),
          ApprovalInstructionField(
            text: instruction,
            onChanged: editableApproval
                ? (value) => setState(() => instruction = value)
                : null,
          ),
          if (approvalError != null)
            Semantics(liveRegion: true, child: Text(t(approvalError!))),
          if (!widget.approvalListed && !sendingApproval)
            Text(t('mobile.approvalExpired')),
        ] else ...[
          for (final action in item.actions)
            if (action != 'feedback' && labels.containsKey(action))
              button(
                labels[action]!,
                action,
                secondary: const {
                  'deny',
                  'dismissed',
                  'reject',
                  'snooze',
                  'cancel',
                }.contains(action),
              ),
          if (item.kind == InboxKind.actionCard &&
              item.actions.contains('feedback')) ...[
            ApprovalInstructionField(
              key: ValueKey(feedbackRevision),
              text: feedback,
              onChanged: widget.submitFeedback == null || sendingFeedback
                  ? null
                  : (value) => setState(() {
                      feedback = value;
                      feedbackSent = false;
                    }),
            ),
            Text(t('conversations.actionCardFeedbackHelp')),
            AppButton(
              label: t('conversations.actionCardSendFeedback'),
              secondary: true,
              onPressed:
                  widget.submitFeedback != null &&
                      !sendingFeedback &&
                      feedback.trim().isNotEmpty &&
                      validApprovalInstruction(feedback)
                  ? sendFeedback
                  : null,
            ),
            if (feedbackError != null)
              Semantics(liveRegion: true, child: Text(t(feedbackError!))),
            if (feedbackSent)
              Semantics(
                liveRegion: true,
                child: Text(t('conversations.actionCardFeedbackAccepted')),
              ),
          ],
        ],
      ],
    );
  }

  Widget button(String label, String action, {bool secondary = false}) =>
      Builder(
        builder: (context) => ConstrainedBox(
          constraints: const BoxConstraints(minHeight: 48),
          child: AppButton(
            label: AppStrings.of(context).t(label),
            secondary: secondary,
            onPressed: pick == null || sendingFeedback
                ? null
                : () => pick!((
                    item: item,
                    action: action,
                    answer: '',
                    option: null,
                    nativeAnswers: null,
                  )),
          ),
        ),
      );
}

class _QuestionAnswerSheet extends ConsumerStatefulWidget {
  const _QuestionAnswerSheet({
    required this.item,
    required this.scope,
    required this.revision,
    required this.listed,
    required this.submit,
  });

  final InboxItem item;
  final ServerScope scope;
  final ValueNotifier<int> revision;
  final bool Function() listed;
  final Future<void> Function(InboxChoice) submit;

  @override
  ConsumerState<_QuestionAnswerSheet> createState() =>
      _QuestionAnswerSheetState();
}

class _QuestionAnswerSheetState extends ConsumerState<_QuestionAnswerSheet> {
  late final input = widget.item.map('input');
  late final questions = NativeQuestion.fromInput(input);
  late final draft = questions == null ? null : NativeQuestionDraft(questions!);
  String? option, error;
  String text = '';
  bool submitted = false;
  bool sending = false;

  bool get valid =>
      draft?.canSend ??
      (validQuestionText(text) && (option != null || text.trim().isNotEmpty));

  Future<void> send(String action) async {
    if (submitted || sending || (action == 'continue' && !valid)) return;
    setState(() {
      sending = true;
      submitted = true;
      error = null;
    });
    try {
      final continuing = action == 'continue';
      await widget.submit((
        item: widget.item,
        action: action,
        answer: continuing ? text.trim() : '',
        option: continuing ? option : null,
        nativeAnswers: continuing ? draft?.toJson() : null,
      ));
      if (mounted) Navigator.pop(context);
    } catch (e) {
      if (!mounted) return;
      setState(() {
        error = _choiceError(e);
        // Only a plain refusal is safe to send again.
        submitted =
            e is! ApiException ||
            e.maybeDelivered ||
            const {'question_answered', 'approval_expired'}.contains(e.code);
      });
    } finally {
      if (mounted) setState(() => sending = false);
    }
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
    return Padding(
      padding: EdgeInsets.only(bottom: MediaQuery.viewInsetsOf(context).bottom),
      child: FractionallySizedBox(
        heightFactor: .93,
        child: SafeArea(
          top: false,
          child: ValueListenableBuilder(
            valueListenable: widget.revision,
            builder: (context, _, _) {
              final gone = !submitted && !widget.listed();
              final editable = !submitted && !gone && online;
              final problem = gone ? 'mobile.answered' : error;
              final canContinue = widget.item.actions.contains('continue');
              final canAbandon = widget.item.actions.contains('abandon');
              return Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Expanded(
                    child: SingleChildScrollView(
                      padding: const EdgeInsets.all(16),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        spacing: 8,
                        children: [
                          Semantics(
                            header: true,
                            child: Text(
                              widget.item.conversationTitle,
                              style: AppType.title,
                            ),
                          ),
                          if (!online) Text(t('mobile.offlineAction')),
                          for (final key in ['title', 'question', 'reason'])
                            if (input[key]?.toString().isNotEmpty == true)
                              Text(input[key].toString()),
                          if (questions case final native?)
                            NativeQuestionFields(
                              questions: native,
                              draft: canContinue ? draft : null,
                              onChanged: editable
                                  ? () => setState(() {})
                                  : null,
                            )
                          else ...[
                            for (final entry in asJsonList(input['options']))
                              if (entry['id'] case final String id)
                                Semantics(
                                  selected: option == id,
                                  child: OutlinedButton(
                                    style: OutlinedButton.styleFrom(
                                      minimumSize: const Size(48, 48),
                                    ),
                                    onPressed: editable && canContinue
                                        ? () => setState(
                                            () => option = option == id
                                                ? null
                                                : id,
                                          )
                                        : null,
                                    child: Column(
                                      children: [
                                        if (option == id)
                                          const Icon(Icons.check),
                                        Text((entry['label'] ?? id).toString()),
                                        if (entry['description']
                                            case final String description
                                            when description.isNotEmpty)
                                          Text(description),
                                      ],
                                    ),
                                  ),
                                ),
                            if (canContinue)
                              TextFormField(
                                enabled: editable,
                                minLines: 1,
                                maxLines: 4,
                                maxLength: questionTextLimit,
                                onChanged: (value) =>
                                    setState(() => text = value),
                                decoration: InputDecoration(
                                  labelText: t('mobile.answer'),
                                  hintText: t('mobile.answerHint'),
                                  errorText: validQuestionText(text)
                                      ? null
                                      : t('mobile.questionAnswerInvalid'),
                                  errorMaxLines: 3,
                                ),
                              ),
                          ],
                          if (canAbandon && !submitted)
                            ConstrainedBox(
                              constraints: const BoxConstraints(minHeight: 48),
                              child: AppButton(
                                label: t('mobile.abandon'),
                                secondary: true,
                                onPressed: editable
                                    ? () => send('abandon')
                                    : null,
                              ),
                            ),
                        ],
                      ),
                    ),
                  ),
                  if (problem != null)
                    Padding(
                      padding: const EdgeInsets.all(12),
                      child: Semantics(
                        liveRegion: true,
                        child: Text(t(problem)),
                      ),
                    ),
                  if (gone || (submitted && !sending))
                    Padding(
                      padding: const EdgeInsets.fromLTRB(16, 4, 16, 12),
                      child: ConstrainedBox(
                        constraints: const BoxConstraints(minHeight: 48),
                        child: AppButton(
                          label: t('common.close'),
                          secondary: true,
                          onPressed: () => Navigator.pop(context),
                        ),
                      ),
                    )
                  else if (canContinue)
                    Padding(
                      padding: const EdgeInsets.fromLTRB(16, 4, 16, 12),
                      child: ConstrainedBox(
                        constraints: const BoxConstraints(minHeight: 48),
                        child: AppButton(
                          label: t('mobile.submit'),
                          loading: sending,
                          onPressed: editable && valid
                              ? () => send('continue')
                              : null,
                        ),
                      ),
                    ),
                ],
              );
            },
          ),
        ),
      ),
    );
  }
}
