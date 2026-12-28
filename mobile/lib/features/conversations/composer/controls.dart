part of 'composer.dart';

extension _Controls on _ComposerState {
  Widget button(String key, IconData icon, VoidCallback? tap) =>
      SizedBox.square(
        dimension: 46,
        child: IconButton(
          tooltip: AppStrings.of(context).t(key),
          onPressed: tap,
          icon: Icon(icon, size: 22),
        ),
      );
  Widget list(int count, Widget Function(int) row, {double height = 180}) =>
      ConstrainedBox(
        constraints: BoxConstraints(maxHeight: height),
        child: ListView.builder(
          primary: false,
          shrinkWrap: true,
          itemCount: count,
          itemBuilder: (_, i) => row(i),
        ),
      );
  Widget warning(String label) => Semantics(
    liveRegion: true,
    child: Text(
      label,
      style: TextStyle(color: AppTokens.of(context).destructive),
    ),
  );
  Widget outbox(OutboxMessage msg) {
    final t = AppStrings.of(context).t;
    final key = msg.clientId;
    final sending =
        msg.state == OutboxState.sending || operations.contains(key);
    final retry =
        connected &&
        !composing &&
        !sending &&
        msg.state != OutboxState.discarding;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            Expanded(
              child: Text(
                [
                  msg.draft.text,
                  ...msg.draft.attachments.map((f) => f.name),
                ].join(' ').trim(),
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            if (!sending) ...[
              button(
                'mobile.resend',
                Icons.refresh,
                retry
                    ? () {
                        if (!composing)
                          action(key, () => widget.repository.retry(id, key));
                      }
                    : null,
              ),
              button(
                'mobile.discard',
                Icons.delete_outline,
                () => action(
                  key,
                  () => widget.repository.discard(id, key),
                  local: true,
                ),
              ),
            ],
          ],
        ),
        if (sending)
          Text(t('mobile.sending'))
        else
          warning(
            t(
              msg.state == OutboxState.maybeDelivered
                  ? 'mobile.maybeDelivered'
                  : 'mobile.unsent',
            ),
          ),
      ],
    );
  }

  Widget attachment(_File item) {
    final t = AppStrings.of(context).t;
    final progress = item.progress;
    return Row(
      children: [
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                item.data.name,
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
              ),
              if (progress != null) ...[
                LinearProgressIndicator(value: progress),
                Text(
                  t('mobile.uploadProgress', {
                    'percent': (100 * progress).round(),
                  }),
                ),
              ],
              if (item.error != null) warning(t(item.error!)),
            ],
          ),
        ),
        if (item.data.uploaded == null && progress == null)
          button(
            'common.retry',
            Icons.refresh,
            connected && !picking && !busy && !item.removing
                ? () async {
                    if (await save() && mounted) await upload(item);
                  }
                : null,
          ),
        if (item.data.uploaded != null)
          Icon(
            Icons.check,
            color: AppTokens.of(context).success,
            semanticLabel: t('mobile.succeeded'),
          ),
        button(
          'mobile.removeAttachment',
          Icons.close,
          editable && !item.removing && (progress == null || connected)
              ? () => removeAttachment(item)
              : null,
        ),
      ],
    );
  }

  Widget queue(List<Turn> pending) {
    final t = AppStrings.of(context).t;
    return list(
      1 + (collapsed ? 0 : pending.length + (after == null ? 0 : 1)),
      (i) {
        if (i == 0)
          return Row(
            children: [
              Expanded(child: Text(t('mobile.queue'))),
              button(
                collapsed ? 'mobile.expand' : 'mobile.collapse',
                collapsed ? Icons.expand_more : Icons.expand_less,
                () => redraw(() => collapsed = !collapsed),
              ),
            ],
          );
        if (i <= pending.length) {
          final turn = pending[i - 1];
          final msg = widget.view.detail.messages
              .where((m) => m.turnId == turn.id && !m.retracted)
              .firstOrNull;
          return Row(
            children: [
              Expanded(
                child: Text(
                  msg != null && msg.text.isNotEmpty
                      ? msg.text
                      : turn.str('prompt').isNotEmpty
                      ? turn.str('prompt')
                      : t('mobile.queued'),
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
              button(
                "conversations.queuedCancel",
                Icons.close,
                connected && !operations.contains(turn.id)
                    ? () => action(
                        turn.id,
                        () => widget.repository.cancel(id, turnId: turn.id),
                      )
                    : null,
              ),
            ],
          );
        }
        return Row(
          children: [
            Expanded(
              child: Text(
                t(
                  paused
                      ? 'conversations.queuedPaused'
                      : 'conversations.queuedWaiting',
                ),
              ),
            ),
            if (paused)
              button(
                'conversations.queuedSendNow',
                Icons.send,
                ready && current == null ? () => submit() : null,
              ),
            button(
              'conversations.queuedCancel',
              Icons.close,
              () => redraw(() => after = null),
            ),
          ],
        );
      },
      height: 212,
    );
  }

  void insertAt() {
    if (composing) return;
    focus.requestFocus();
    final sel = input.selection;
    final start = sel.isValid ? sel.start : input.text.length;
    final token = start > 0 && !RegExp(r'\s').hasMatch(input.text[start - 1])
        ? ' @'
        : '@';
    input.value = TextEditingValue(
      text: input.text.replaceRange(
        start,
        sel.isValid ? sel.end : start,
        token,
      ),
      selection: TextSelection.collapsed(offset: start + token.length),
    );
  }

  Widget? suggestions() {
    if (!group ||
        !editable ||
        !focus.hasFocus ||
        composing ||
        !input.selection.isValid ||
        !input.selection.isCollapsed)
      return null;
    final end = input.selection.end;
    final match = RegExp(
      r'(?:^|\s)@([^\s@]*)$',
    ).firstMatch(input.text.substring(0, end));
    if (match == null) return null;
    final query = match.group(1)!.toLowerCase();
    final options = widget.targets
        .where((a) => a.name.toLowerCase().contains(query))
        .toList();
    final t = AppStrings.of(context).t;
    if (options.isEmpty) return Text(t('conversations.noMentionResults'));
    final value = input.value;
    return list(options.length, (index) {
      final target = options[index];
      final selected = target.agent ? agents : people;
      final enabled =
          target.enabled &&
          (selected.contains(target.id) ||
              selected.length < (target.agent ? 8 : 100));
      return TextButton(
        style: TextButton.styleFrom(minimumSize: const Size(44, 48)),
        onPressed: enabled
            ? () {
                if (composing || input.value != value) return;
                final prefix =
                    input.text.substring(0, end - match.group(1)!.length) +
                    target.name +
                    ' ';
                final tail = input.text
                    .substring(end)
                    .replaceFirst(RegExp(r'^[^\s@]*\s?'), '');
                selected.add(target.id);
                input.value = TextEditingValue(
                  text: prefix + tail,
                  selection: TextSelection.collapsed(offset: prefix.length),
                );
                focus.requestFocus();
              }
            : null,
        child: Row(
          children: [
            Icon(
              target.agent ? Icons.smart_toy_outlined : Icons.person_outline,
              semanticLabel: t(
                target.agent ? 'mobile.agent' : 'conversations.member',
              ),
            ),
            const SizedBox(width: 8),
            Expanded(
              child: Text(
                target.name,
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
              ),
            ),
          ],
        ),
      );
    });
  }

  Widget controls(BuildContext context) {
    final t = AppStrings.of(context).t;
    final tokens = AppTokens.of(context);
    if (!widget.canSend) return Text(t('mobile.forbidden'));
    if (loading) return const LinearProgressIndicator();
    if (readFailed)
      return Row(
        children: [
          Expanded(child: warning(t('mobile.failed'))),
          TextButton(
            style: TextButton.styleFrom(minimumSize: const Size(44, 44)),
            onPressed: load,
            child: Text(t('common.retry')),
          ),
        ],
      );
    final turn = current;
    final pending = queued;
    final queueing = !group && turn != null;
    final quote = replyId == null
        ? null
        : widget.view.detail.messages
                  .where((m) => m.id == replyId)
                  .firstOrNull ??
              widget.reply;
    final options = suggestions();
    final actions = <Widget>[
      if (steerable && after == null)
        button(
          'mobile.steer',
          Icons.bolt_outlined,
          ready ? () => submit(steer: true) : null,
        ),
      if (turn != null && turn.state != 'queued')
        button(
          'conversations.cancel',
          Icons.stop_circle_outlined,
          connected && !operations.contains('stop') && turn.state != 'stopping'
              ? () => action(
                  'stop',
                  () => widget.repository.cancel(id, turnId: turn.id),
                )
              : null,
        ),
      if (after == null)
        button(
          queueing ? 'conversations.queueSend' : 'conversations.send',
          queueing ? Icons.schedule : Icons.send_rounded,
          ready ? () => submit() : null,
        ),
    ];
    final expanded = actions.length > 1;
    return SafeArea(
      top: false,
      child: Center(
        heightFactor: 1,
        child: ConstrainedBox(
          constraints: BoxConstraints(
            maxWidth: 720,
            maxHeight:
                (MediaQuery.sizeOf(context).height -
                        MediaQuery.viewInsetsOf(context).bottom)
                    .clamp(100.0, double.infinity) *
                .55,
          ),
          child: Material(
            color: tokens.card,
            child: SingleChildScrollView(
              primary: false,
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  if (widget.view.detail.str("state") != "active")
                    Text(t("mobile.readOnly"))
                  else if (!connected)
                    Text(
                      t(
                        widget.online
                            ? 'mobile.reconnecting'
                            : 'mobile.offline',
                      ),
                    ),
                  if (widget.view.outbox.isNotEmpty)
                    list(
                      widget.view.outbox.length,
                      (i) => outbox(widget.view.outbox[i]),
                    ),
                  if (after != null || pending.isNotEmpty) queue(pending),
                  if (replyId != null)
                    Row(
                      children: [
                        Icon(
                          Icons.reply,
                          semanticLabel: t('conversations.reply'),
                        ),
                        Expanded(
                          child: Text(
                            quote != null &&
                                    !quote.retracted &&
                                    quote.text.isNotEmpty
                                ? quote.text
                                : replyId!,
                            maxLines: 2,
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                        button(
                          'conversations.cancelReply',
                          Icons.close,
                          editable
                              ? () {
                                  redraw(clearReply);
                                  schedule();
                                }
                              : null,
                        ),
                      ],
                    ),
                  if (files.isNotEmpty)
                    list(files.length, (i) => attachment(files[i])),
                  if (error != null)
                    Row(
                      children: [
                        Expanded(child: warning(t(error!))),
                        button(
                          'common.close',
                          Icons.close,
                          () => redraw(() => error = null),
                        ),
                      ],
                    ),
                  if (uncertain != null)
                    Row(
                      children: [
                        Expanded(child: warning(t('mobile.maybeDelivered'))),
                        button(
                          'mobile.discard',
                          Icons.delete_outline,
                          editable ? () => input.clear() : null,
                        ),
                      ],
                    ),
                  if (options != null) options,
                  if (voice != null)
                    Row(
                      children: [
                        Expanded(child: Text(t('mobile.recording'))),
                        button(
                          'conversations.stopRecording',
                          Icons.stop,
                          () => media(),
                        ),
                        button(
                          'common.cancel',
                          Icons.delete_outline,
                          () => redraw(cancelVoice),
                        ),
                      ],
                    )
                  else if (tools)
                    Wrap(
                      children: [
                        for (final source in MediaSource.values)
                          button(
                            'mobile.' + source.name,
                            switch (source) {
                              MediaSource.photo => Icons.photo_outlined,
                              MediaSource.camera => Icons.camera_alt_outlined,
                              MediaSource.files => Icons.folder_outlined,
                            },
                            editable && !picking ? () => media(source) : null,
                          ),
                        button(
                          'mobile.record',
                          Icons.mic_none,
                          editable && !picking ? () => media() : null,
                        ),
                        if (group)
                          button(
                            'mobile.mention',
                            Icons.alternate_email,
                            editable && !composing ? insertAt : null,
                          ),
                      ],
                    ),
                  Row(
                    crossAxisAlignment: CrossAxisAlignment.end,
                    children: [
                      button(
                        'mobile.attachment',
                        tools ? Icons.close : Icons.add,
                        editable ? () => redraw(() => tools = !tools) : null,
                      ),
                      Expanded(
                        child: Semantics(
                          label: t('mobile.composer'),
                          child: TextField(
                            controller: input,
                            focusNode: focus,
                            readOnly: !editable,
                            minLines: 1,
                            maxLines: 7,
                            style: AppType.composer,
                            keyboardType: TextInputType.multiline,
                            textInputAction: TextInputAction.newline,
                            decoration: InputDecoration(
                              hintText: t('mobile.composer'),
                              hintMaxLines: 1,
                              isDense: true,
                              constraints: const BoxConstraints(minHeight: 46),
                              contentPadding: const EdgeInsets.symmetric(
                                horizontal: 10,
                                vertical: 12,
                              ),
                              enabledBorder: OutlineInputBorder(
                                borderRadius: BorderRadius.circular(
                                  tokens.radius,
                                ),
                                borderSide: BorderSide(
                                  color: tokens.input,
                                  width: tokens.borderWidth,
                                ),
                              ),
                            ),
                          ),
                        ),
                      ),
                      if (!expanded) ...actions,
                    ],
                  ),
                  if (expanded)
                    Wrap(alignment: WrapAlignment.end, children: actions),
                  if (busy) Text(t('mobile.sending')),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}
