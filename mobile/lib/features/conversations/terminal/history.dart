import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:uuid/uuid.dart';

import '../../../contracts/api.dart';
import '../../../contracts/json.dart';
import '../../../contracts/storage.dart';
import '../../../core/design/design.dart';
import '../ui/chat_common.dart';
import 'session.dart';

String? terminalChatNotice(String? reason) => switch (reason) {
  null => null,
  'unsupported' => 'terminalReplyInTerminal',
  'waiting' => 'terminalChatApproval',
  'busy' => 'terminalChatQueued',
  'draft' => 'terminalChatDraft',
  'occupied' => 'terminalAnotherWindow',
  'alternate' => 'terminalChatAlternate',
  'pending' => 'terminalChatUnconfirmed',
  'stopped' => 'terminalEnded',
  'slash' => 'terminalChatSlash',
  'invalid_text' => 'terminalChatInvalid',
  'echo' => 'terminalChatEcho',
  'limit' => 'terminalChatLimit',
  _ => 'terminalChatUnknown',
};

class TerminalHistory extends StatefulWidget {
  const TerminalHistory({
    super.key,
    required this.api,
    required this.session,
    required this.store,
    required this.scope,
    required this.id,
    required this.active,
    required this.writable,
    required this.onTerminal,
  });

  final ApiClient api;
  final TerminalConversationSession session;
  final LocalStore store;
  final ServerScope scope;
  final String id;
  final bool active;
  final bool writable;
  final VoidCallback onTerminal;

  @override
  State<TerminalHistory> createState() => _TerminalHistoryState();
}

class _TerminalHistoryState extends State<TerminalHistory> {
  final _draft = TextEditingController();
  final _scroll = ScrollController();
  final _rows = <Json>[];
  final _pending = <Json>[];
  final _receiptReads = <String>{};
  Timer? _timer;
  Future<void> _saved = Future.value();
  String? _failure, _historyError, _edit, _busyConnection;
  bool _loading = false, _loaded = false, _posting = false, _restored = false;
  int _lastRevision = 0;
  bool _sendBlocked = false;

  TerminalConversationSession get _session => widget.session;
  String get _key => '${widget.id}/${_session.generation}';
  bool get _allowed =>
      widget.active &&
      widget.writable &&
      _session.phase == 'running' &&
      _session.connectionId != null &&
      const {null, 'busy', 'pending'}.contains(_session.chatReason);

  @override
  void initState() {
    super.initState();
    _session.addListener(_changed);
    unawaited(_restore());
    unawaited(_load());
    _timer = Timer.periodic(const Duration(seconds: 3), (_) {
      if (widget.active) {
        unawaited(_load());
        unawaited(_recover());
        unawaited(_flush());
      }
    });
  }

  @override
  void didUpdateWidget(TerminalHistory oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!oldWidget.active && widget.active) {
      unawaited(_load());
      unawaited(_recover());
      unawaited(_flush());
    }
  }

  @override
  void dispose() {
    _timer?.cancel();
    _session.removeListener(_changed);
    _draft.dispose();
    _scroll.dispose();
    super.dispose();
  }

  Future<void> _restore() async {
    try {
      final saved = await widget.store.readDocument(
        widget.scope.key,
        'terminal_chat',
        _key,
      );
      if (!mounted || _session.revoked) return;
      final drafts = <String>[
        if (saved?['draft'] case final String text when text.isNotEmpty) text,
      ];
      for (final item in asJsonList(saved?['pending'])) {
        if (item['status'] == 'queued') {
          drafts.add(item['text'] as String);
        } else {
          _pending.add({
            ...item,
            if (item['status'] == 'sending') 'status': 'unconfirmed',
          });
        }
      }
      _draft.text = drafts.join('\n\n');
      setState(() => _restored = true);
      unawaited(_recover());
    } catch (_) {
      if (mounted) setState(() => _failure = 'mobile.draftSaveFailed');
    }
  }

  Future<void> _save() {
    final scope = widget.scope.key;
    final store = widget.store;
    final key = _key;
    final snapshot = {
      'draft': _draft.text,
      'pending': _pending.map((row) => {...row}).toList(),
    };
    _saved = _saved
        .catchError((Object _) {})
        .then(
          (_) => store.writeDocument(scope, 'terminal_chat', key, snapshot),
        );
    return _saved;
  }

  void _saveLater() {
    unawaited(
      _save().catchError((Object _) {
        if (mounted) setState(() => _failure = 'mobile.draftSaveFailed');
      }),
    );
  }

  void _changed() {
    if (!mounted || _session.revoked) return;
    if (_session.historyRevision != _lastRevision) {
      _lastRevision = _session.historyRevision;
      if (widget.active) unawaited(_load());
    }
    if (_session.chatReason != null) _busyConnection = null;
    final receipt = _session.receipt;
    if (receipt != null) _applyReceipt(receipt);
    setState(() {});
    unawaited(_flush());
  }

  Future<void> _load() async {
    if (_loading || _session.revoked) return;
    _loading = true;
    final follow = !_scroll.hasClients || _scroll.position.extentAfter < 72;
    try {
      while (mounted && !_session.revoked) {
        final last = _rows.lastOrNull;
        final result = await widget.api.get(
          '${_session.endpoint}/messages',
          query: {
            'limit': '100',
            if (last != null) 'line_offset': last['line_offset'].toString(),
            if (last != null) 'block_no': last['block_no'].toString(),
          },
        );
        if (!mounted || _session.revoked) return;
        final entries = asJsonList(result['items']);
        setState(() {
          _loaded = true;
          _historyError = null;
          _rows.addAll(entries);
          final removed = _pending.length;
          _pending.removeWhere(
            (item) =>
                item['status'] == 'sent' &&
                item['line_offset'] != null &&
                entries.any(
                  (entry) =>
                      entry['role'] == 'user' &&
                      entry['block_no'] == 0 &&
                      entry['line_offset'] == item['line_offset'],
                ),
          );
          if (removed != _pending.length) _saveLater();
        });
        if (entries.isNotEmpty && follow) {
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (mounted && _scroll.hasClients)
              _scroll.jumpTo(_scroll.position.maxScrollExtent);
          });
        }
        if (entries.length < 100 || !widget.active) break;
      }
    } catch (error) {
      if (!mounted) return;
      if (error is ApiException &&
          const {
            ApiErrorKind.unauthorized,
            ApiErrorKind.forbidden,
            ApiErrorKind.notFound,
          }.contains(error.kind)) {
        _session.revoke();
      } else {
        setState(() => _historyError = chatError(error));
      }
    } finally {
      _loading = false;
    }
  }

  void _applyReceipt(Json response) {
    final id = response['send_id'];
    final index = _pending.indexWhere((item) => item['id'] == id);
    if (index < 0 || _pending[index]['status'] == 'queued') return;
    final row = _pending[index];
    final result = asJson(response['result']);
    final status = result['status'];
    if (status is! String ||
        status == 'sending' ||
        status == 'sent' &&
            row['status'] == 'sent' &&
            row['line_offset'] == result['line_offset'])
      return;
    if (row['status'] == 'sent' &&
        (status != 'sent' || row['line_offset'] != null))
      return;
    if (status == row['status'] && status == 'unconfirmed') return;
    setState(() {
      switch (status) {
        case 'not_sent':
          if (result['reason'] == 'busy') {
            _busyConnection = _session.connectionId;
            _pending[index] = {
              ...row,
              'id': const Uuid().v7(),
              'status': 'queued',
            };
          } else {
            _sendBlocked = true;
            _failure =
                'conversations.${terminalChatNotice(result['reason'] as String?) ?? 'terminalChatUnknown'}';
            _pending.removeAt(index);
            _restoreDraft(row['text'] as String);
          }
        case 'never_admitted':
          _pending.removeAt(index);
          _restoreDraft(row['text'] as String);
        case 'dismissed':
          _pending.removeAt(index);
        case 'sent':
          if (result['line_offset'] != null &&
              _rows.any(
                (entry) =>
                    entry['role'] == 'user' &&
                    entry['block_no'] == 0 &&
                    entry['line_offset'] == result['line_offset'],
              )) {
            _pending.removeAt(index);
          } else {
            _pending[index] = {
              ...row,
              'status': status,
              'line_offset': result['line_offset'],
            };
          }
        default:
          _pending[index] = {...row, 'status': 'unconfirmed'};
      }
    });
    _saveLater();
  }

  void _restoreDraft(String text) {
    _draft.text = [text, if (_draft.text.isNotEmpty) _draft.text].join('\n\n');
  }

  Future<void> _recover() async {
    if (!_restored || !widget.active || _session.revoked) return;
    for (final row in List<Json>.of(_pending)) {
      if (!mounted || !widget.active || _session.revoked) return;
      final id = row['id'] as String;
      if (row['status'] == 'queued' ||
          row['status'] == 'sending' ||
          row['status'] == 'sent' && row['line_offset'] != null ||
          !_receiptReads.add(id))
        continue;
      try {
        final reply = await widget.api.get(
          '${_session.endpoint}/message-receipts/$id',
          query: {'generation': '${_session.generation}'},
        );
        if (mounted && !_session.revoked) _applyReceipt(reply);
      } catch (_) {
        // A failed lookup leaves the outcome unresolved.
      } finally {
        _receiptReads.remove(id);
      }
    }
  }

  Future<void> _dismiss(String id) async {
    try {
      final result = await widget.api.send(
        'DELETE',
        '${_session.endpoint}/message-receipts/$id',
        query: {'generation': '${_session.generation}'},
      );
      if (mounted && !_session.revoked) _applyReceipt(result);
    } catch (_) {
      if (mounted)
        setState(() => _failure = 'conversations.terminalChatDismissFailed');
    }
  }

  Future<void> _flush() async {
    final connection = _session.connectionId;
    if (!_restored ||
        !_allowed ||
        _session.chatReason != null ||
        _posting ||
        _sendBlocked ||
        _edit != null ||
        connection == null ||
        connection == _busyConnection ||
        _pending.any(
          (row) => row['status'] == 'sending' || row['status'] == 'unconfirmed',
        ))
      return;
    final index = _pending.indexWhere((row) => row['status'] == 'queued');
    if (index < 0) return;
    final row = _pending[index];
    final id = row['id'];
    setState(() {
      _posting = true;
      _pending[index] = {...row, 'status': 'sending'};
    });
    bool attempted = false;
    try {
      await _save();
      if (!mounted ||
          !_allowed ||
          _session.chatReason != null ||
          _session.connectionId != connection) {
        if (mounted && !_session.revoked) {
          setState(() => _pending[index] = row);
          _saveLater();
        }
        return;
      }
      attempted = true;
      final result = await _session.api.terminalMessage(
        '${_session.endpoint}/messages',
        connection,
        {
          'generation': _session.generation,
          'request_id': id,
          'text': row['text'],
        },
      );
      if (mounted && !_session.revoked) {
        final matches =
            result['send_id'] == id &&
            asJson(result['result'])['status'] != 'sending';
        _applyReceipt(
          matches
              ? result
              : {
                  'send_id': id,
                  'result': {'status': 'unconfirmed'},
                },
        );
      }
    } catch (_) {
      if (mounted && !_session.revoked) {
        setState(() {
          if (!attempted) _failure = 'mobile.draftSaveFailed';
          final i = _pending.indexWhere(
            (item) => item['id'] == id && item['status'] == 'sending',
          );
          if (i >= 0)
            _pending[i] = {
              ...row,
              'status': attempted ? 'unconfirmed' : 'queued',
            };
        });
        if (attempted) _saveLater();
      }
    } finally {
      _posting = false;
    }
  }

  void _submit() {
    if (!_allowed || !_restored) return;
    final text = _draft.text;
    if (!canSubmitTerminalText(text)) return;
    setState(() {
      final index = _edit == null
          ? -1
          : _pending.indexWhere((item) => item['id'] == _edit);
      if (index < 0) {
        _pending.add({
          'text': text,
          'id': const Uuid().v7(),
          'status': 'queued',
        });
      } else {
        _pending[index] = {..._pending[index], 'text': text};
      }
      _edit = null;
      _draft.clear();
      _failure = null;
      _sendBlocked = false;
    });
    _saveLater();
    unawaited(_flush());
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final draft = _draft.text.trim();
    final invalid = draft.startsWith('/');
    final reason = terminalChatNotice(
      invalid
          ? 'slash'
          : utf8.encode(_draft.text).length > 16 * 1024
          ? 'limit'
          : _session.chatReason,
    );
    return LayoutBuilder(
      builder: (context, size) => Column(
        children: [
          Expanded(
            child: !_loaded && _rows.isEmpty && _pending.isEmpty
                ? Center(
                    child: _historyError == null
                        ? const CircularProgressIndicator()
                        : TextButton(
                            onPressed: _load,
                            child: Text(t('common.retry')),
                          ),
                  )
                : ListView.builder(
                    controller: _scroll,
                    padding: const EdgeInsets.all(12),
                    itemCount: _rows.isEmpty && _pending.isEmpty
                        ? 1
                        : _rows.length + _pending.length,
                    itemBuilder: (context, index) {
                      if (_rows.isEmpty && _pending.isEmpty) {
                        return Text(t('conversations.terminalEmpty'));
                      }
                      if (index < _rows.length) {
                        final row = _rows[index];
                        return ListTile(
                          title: Text(
                            t(
                              row['role'] == 'user'
                                  ? 'conversations.terminalRecordUser'
                                  : 'conversations.terminalRecordAgent',
                            ),
                          ),
                          subtitle: SelectableText(
                            row['body'] as String? ?? '',
                          ),
                        );
                      }
                      final row = _pending[index - _rows.length];
                      return Card(
                        child: Padding(
                          padding: const EdgeInsets.all(8),
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              SelectableText(row['text'] as String),
                              Text(
                                t(
                                  'conversations.${switch (row['status']) {
                                    'queued' => 'terminalChatQueued',
                                    'sending' => 'terminalChatSending',
                                    'sent' => 'terminalChatSent',
                                    _ => 'terminalChatUnconfirmed',
                                  }}',
                                ),
                              ),
                              if (row['status'] == 'queued')
                                Wrap(
                                  children: [
                                    TextButton(
                                      onPressed:
                                          _draft.text.isNotEmpty ||
                                              _edit != null
                                          ? null
                                          : () {
                                              setState(() {
                                                _edit = row['id'] as String;
                                                _draft.text =
                                                    row['text'] as String;
                                              });
                                            },
                                      child: Text(
                                        t('conversations.terminalChatEdit'),
                                      ),
                                    ),
                                    TextButton(
                                      onPressed: () {
                                        setState(() {
                                          _pending.remove(row);
                                          if (_edit == row['id']) _edit = null;
                                        });
                                        _saveLater();
                                      },
                                      child: Text(
                                        t('conversations.terminalChatCancel'),
                                      ),
                                    ),
                                  ],
                                ),
                              if (row['status'] == 'unconfirmed')
                                TextButton(
                                  onPressed: () =>
                                      _dismiss(row['id'] as String),
                                  child: Text(
                                    t('conversations.terminalChatDismiss'),
                                  ),
                                ),
                            ],
                          ),
                        ),
                      );
                    },
                  ),
          ),
          ConstrainedBox(
            constraints: BoxConstraints(maxHeight: size.maxHeight * .52),
            child: SingleChildScrollView(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (_failure != null) Text(t(_failure!)),
                  if (_loaded && _historyError != null) Text(t(_historyError!)),
                  if (reason != null && reason != 'terminalChatQueued')
                    Text(t('conversations.$reason')),
                  if (invalid ||
                      const {
                        'waiting',
                        'draft',
                        'unsupported',
                        'alternate',
                      }.contains(_session.chatReason))
                    TextButton(
                      onPressed: widget.onTerminal,
                      child: Text(t('conversations.terminalChatGo')),
                    ),
                  TextField(
                    controller: _draft,
                    enabled:
                        _restored &&
                        widget.writable &&
                        _session.phase == 'running',
                    minLines: 1,
                    maxLines: 3,
                    maxLength: 16 * 1024,
                    decoration: InputDecoration(
                      labelText: t('conversations.terminalChat'),
                      counterText: '',
                    ),
                    onChanged: (_) {
                      setState(() => _failure = null);
                      _saveLater();
                    },
                  ),
                  Wrap(
                    children: [
                      if (_edit != null)
                        TextButton(
                          onPressed: () {
                            setState(() {
                              _edit = null;
                              _draft.clear();
                            });
                            _saveLater();
                            unawaited(_flush());
                          },
                          child: Text(t('conversations.terminalChatCancel')),
                        ),
                      TextButton(
                        key: const ValueKey('terminal-send'),
                        onPressed:
                            _allowed && canSubmitTerminalText(_draft.text)
                            ? _submit
                            : null,
                        child: Text(
                          t(
                            _edit != null
                                ? 'conversations.terminalChatSave'
                                : _session.chatReason == 'busy'
                                ? 'conversations.terminalChatQueued'
                                : 'conversations.send',
                          ),
                        ),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}

@visibleForTesting
bool canSubmitTerminalText(String text) {
  final body = text.trim();
  return body.isNotEmpty &&
      !body.startsWith('/') &&
      utf8.encode(text).length <= 16 * 1024;
}
