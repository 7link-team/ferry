import 'dart:async';
import 'dart:convert';
import 'package:flutter/material.dart';
import '../../../contracts/api.dart';
import '../../../contracts/conversations.dart';
import '../../../contracts/json.dart';
import '../../../core/design/design.dart';

part 'controls.dart';

enum MediaSource { photo, camera, files }

typedef ComposerPicker = Future<List<DraftAttachment>> Function(MediaSource);
typedef StartRecording = Future<VoiceCapture> Function();
typedef VoiceCapture = ({
  Future<DraftAttachment> Function() finish,
  Future<void> Function() cancel,
  Future<void> Function() release,
});

/// Open the staged file via staging.withUploadFile and return its server descriptor.
typedef ComposerUpload =
    Future<Json> Function(DraftAttachment, void Function(int sent, int total));

/// For agents use the room membership id, not the agent definition id.
class MentionTarget {
  const MentionTarget(
    this.id,
    this.name, {
    this.agent = false,
    this.enabled = true,
  });
  final String id, name;
  final bool agent, enabled;
}

/// Pass both providers' values for scope. Null resource ceilings are unlimited.
class Composer extends StatefulWidget {
  Composer({
    required this.scope,
    required this.view,
    required this.store,
    required this.repository,
    required this.online,
    required this.canSend,
    required this.hasApproval,
    required this.pick,
    required this.startRecording,
    required this.upload,
    this.cancelUpload,
    this.targets = const [],
    this.reply,
    this.onReplyCleared,
    this.onTyping,
    this.fileCount,
    this.fileUploadBytes,
    this.agentPromptBytes,
  }) : super(key: ValueKey((scope, view.detail.id)));
  final ServerScope scope;
  final ConversationView view;
  final DraftStore store;
  final ConversationRepository repository;
  final bool online, canSend, hasApproval;
  final ComposerPicker pick;
  final StartRecording startRecording;
  final ComposerUpload upload;
  final Future<void> Function(DraftAttachment)? cancelUpload;
  final List<MentionTarget> targets;
  final ChatMessage? reply;
  final VoidCallback? onReplyCleared;
  final ValueChanged<bool>? onTyping;
  final int? fileCount, fileUploadBytes, agentPromptBytes;
  @override
  State<Composer> createState() => _ComposerState();
}

class _File {
  _File(this.data);
  DraftAttachment data;
  double? progress;
  String? error;
  bool removing = false;
}

class _ComposerState extends State<Composer> with WidgetsBindingObserver {
  final input = TextEditingController();
  final focus = FocusNode();
  final files = <_File>[];
  final people = <String>{}, agents = <String>{}, operations = <String>{};
  Timer? timer;
  Future<void> writes = Future.value();
  String? replyId, error, after, uncertain;
  bool loading = true,
      readFailed = false,
      dirty = false,
      tools = false,
      paused = false,
      collapsed = false,
      busy = false,
      picking = false,
      foreground = true;
  VoiceCapture? voice;
  String previous = '';
  String get id => widget.view.detail.id;
  bool get group => widget.view.detail.str('kind') == 'group';
  bool get composing =>
      input.value.isComposingRangeValid && !input.value.composing.isCollapsed;
  bool get connected =>
      widget.view.detail.str("state") == "active" &&
      widget.online &&
      widget.canSend &&
      !widget.view.stale &&
      foreground;
  bool get editable =>
      widget.canSend && !busy && voice == null && !loading && !readFailed;
  bool get ready =>
      editable &&
      connected &&
      !picking &&
      !composing &&
      !draft.isEmpty &&
      files.every(
        (f) => f.data.uploaded != null && f.progress == null && !f.removing,
      );
  List<Turn> get queued => widget.view.detail.turns
      .where((t) => t.ownerId == widget.scope.userId && t.state == "queued")
      .toList();
  Turn? get current =>
      widget.view.detail.turns
          .where(
            (t) =>
                t.ownerId == widget.scope.userId &&
                (t.state == "running" ||
                    t.state == "waiting" ||
                    t.state == "stopping"),
          )
          .firstOrNull ??
      queued.firstOrNull;
  bool get steerable =>
      current?.state == 'running' &&
      widget.view.nodes.any((n) => n.turnId == current?.id && n.canSteer) &&
      files.isEmpty &&
      replyId == null &&
      agents.isEmpty &&
      people.isEmpty;
  Draft get draft => Draft(
    text: input.text,
    replyTo: replyId,
    attachments: [for (final f in files) f.data],
    agentIds: agents.toList(),
    mentionIds: people.toList(),
  );

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    input.addListener(changed);
    focus.addListener(focusChanged);
    collapsed = widget.hasApproval;
    load();
  }

  void focusChanged() {
    widget.onTyping?.call(focus.hasFocus);
    setState(() {});
  }

  Future<void> load() async {
    setState(() {
      loading = true;
      readFailed = false;
    });
    try {
      final saved = await widget.store.read(id);
      if (!mounted) return;
      previous = saved.text;
      input.text = previous;
      replyId = widget.reply?.id ?? saved.replyTo;
      people.addAll(saved.mentionIds);
      agents.addAll(saved.agentIds);
      files.addAll(saved.attachments.map(_File.new));
      setState(() => loading = false);
      if (replyId != saved.replyTo) schedule();
    } catch (_) {
      if (mounted)
        setState(() {
          loading = false;
          readFailed = true;
        });
    }
  }

  @override
  void didUpdateWidget(Composer oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.reply != null &&
        widget.reply?.id != oldWidget.reply?.id &&
        !loading) {
      replyId = widget.reply!.id;
      schedule();
    }
    if (widget.hasApproval && !oldWidget.hasApproval) collapsed = true;
    if (!widget.canSend && oldWidget.canSend) {
      cancelVoice();
      flush();
    }
    if (after == null) return;
    if (!connected) {
      paused = true;
      return;
    }
    if (!paused && current == null) {
      final finished = widget.view.detail.turns
          .where((t) => t.id == after)
          .firstOrNull;
      if (finished?.state != 'completed' || !ready) {
        paused = true;
        return;
      }
      final queued = after;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted || after != queued || paused || current != null) return;
        if (ready) {
          submit();
        } else {
          setState(() => paused = true);
        }
      });
    }
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    foreground = state == AppLifecycleState.resumed;
    if (!foreground) {
      if (after != null) paused = true;
      flush();
      if (state == AppLifecycleState.paused) cancelVoice();
    }
    setState(() {});
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    flush();
    cancelVoice();
    input.dispose();
    focus.dispose();
    super.dispose();
  }

  void changed() {
    if (loading) return;
    if (!composing) {
      for (final target in widget.targets) {
        final selected = target.agent ? agents : people;
        if (selected.contains(target.id) &&
            !RegExp(
              '@' + RegExp.escape(target.name) + r'(?![\p{L}\p{N}_])',
              unicode: true,
            ).hasMatch(input.text)) {
          selected.remove(target.id);
          schedule();
        }
      }
    }
    if (input.text != previous) {
      previous = input.text;
      if (previous != uncertain) uncertain = null;
      schedule();
    }
    setState(() {});
  }

  void schedule() {
    dirty = true;
    timer?.cancel();
    timer = Timer(const Duration(milliseconds: 300), flush);
  }

  void flush() {
    timer?.cancel();
    if (dirty) save();
  }

  // Serialize snapshots. Read back staged paths for the atomic draft/outbox handoff.
  Future<bool> save() {
    timer?.cancel();
    dirty = false;
    final store = widget.store,
        room = id,
        snapshot = draft,
        items = files.toList();
    final task = writes.then((_) async {
      await store.write(
        room,
        Draft(
          text: snapshot.text,
          replyTo: snapshot.replyTo,
          agentIds: snapshot.agentIds,
          mentionIds: snapshot.mentionIds,
          attachments: [for (final item in items) item.data],
        ),
      );
      if (items.isNotEmpty) {
        final saved = await store.read(room);
        if (saved.attachments.length != items.length)
          throw StateError('attachments');
        for (var i = 0; i < items.length; i++) {
          if (items[i].data.uploaded == null)
            items[i].data = saved.attachments[i];
        }
      }
    });
    writes = task.catchError((Object _) {
      if (mounted)
        setState(() {
          dirty = true;
          error = 'mobile.draftSaveFailed';
        });
    });
    return task.then((_) => true, onError: (Object _) => false);
  }

  String failure(Object e) => switch (e) {
    ApiException(kind: ApiErrorKind.forbidden) => 'mobile.forbidden',
    ApiException(kind: ApiErrorKind.tooLarge) => 'mobile.tooLarge',
    ApiException(kind: ApiErrorKind.timeout) => 'mobile.timeout',
    _ => 'mobile.failed',
  };
  void report(String key) {
    if (mounted) setState(() => error = key);
  }

  void clearReply() {
    replyId = null;
    widget.onReplyCleared?.call();
  }

  Future<void> submit({bool steer = false}) async {
    if (!ready || steer && !steerable) return;
    if (widget.fileCount != null && files.length > widget.fileCount!) {
      report('mobile.tooManyFiles');
      return;
    }
    final turn = current;
    final text = input.text.trim();
    final limit = steer ? 63 * 1024 : widget.agentPromptBytes;
    final bytes =
        utf8.encode(steer ? text : input.text).length +
        files.fold<int>(0, (n, f) => n + utf8.encode(f.data.name).length);
    if (input.text.contains('\x00') || limit != null && bytes > limit) {
      report('mobile.messageInvalid');
      return;
    }
    if (!group && turn != null && !steer) {
      setState(() {
        after = turn.id;
        paused = false;
        collapsed = widget.hasApproval;
      });
      flush();
      return;
    }
    final seq = widget.view.events.lastOrNull?.sequence ?? 0;
    setState(() {
      busy = true;
      after = null;
      error = null;
    });
    final sent = draft;
    try {
      if (!await save() ||
          !mounted ||
          !connected ||
          composing ||
          replyId != sent.replyTo ||
          input.text != sent.text)
        return;
      if (steer && (!steerable || current?.id != turn?.id)) return;
      if (steer) {
        await widget.repository.steer(id, turn!.id, text);
      } else {
        await widget.repository.send(id, draft);
      }
      if (!mounted) return;
      reset(sent);
      await save();
    } catch (e) {
      if (!mounted) return;
      if (steer && e is ApiException && e.maybeDelivered) {
        uncertain = input.text;
        try {
          await widget.repository.refresh(id);
        } catch (_) {}
        if (!mounted) return;
        await WidgetsBinding.instance.endOfFrame;
        if (!mounted) return;
        if (widget.view.events.any(
          (event) =>
              event.sequence > seq &&
              event.turnId == turn?.id &&
              event.type == 'steer' &&
              event.event['text'] == text &&
              event.event['state'] != 'failed',
        )) {
          reset(sent);
          await save();
        }
      } else if (!steer) {
        // A failed send may already have moved this draft to the outbox.
        try {
          final saved = await widget.store.read(id);
          if (!mounted) return;
          if (saved.isEmpty) {
            reset(sent);
          } else {
            report(failure(e));
          }
        } catch (_) {
          report('mobile.unsent');
        }
      } else {
        report(failure(e));
      }
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  void reset(Draft sent) {
    files.clear();
    agents.clear();
    people.clear();
    uncertain = null;
    if (sent.replyTo != null && replyId == sent.replyTo) clearReply();
    input.clear();
  }

  Future<void> action(
    String key,
    Future<void> Function() run, {
    bool local = false,
  }) async {
    if (!widget.canSend || !local && !connected || !operations.add(key)) return;
    setState(() => error = null);
    try {
      await run();
    } catch (e) {
      report(failure(e));
    } finally {
      if (mounted) setState(() => operations.remove(key));
    }
  }

  void cancelVoice() {
    final capture = voice;
    voice = null;
    if (capture != null) unawaited(capture.cancel().catchError((Object _) {}));
  }

  Future<void> media([MediaSource? source]) async {
    if (picking || busy || !widget.canSend) return;
    setState(() {
      picking = true;
      error = null;
    });
    VoiceCapture? finished;
    try {
      final List<DraftAttachment> picked;
      if (source != null) {
        picked = await widget.pick(source);
      } else if (voice == null) {
        final capture = await widget.startRecording();
        if (!mounted || !widget.canSend || !foreground) {
          await capture.cancel();
          return;
        }
        voice = capture;
        return;
      } else {
        final capture = voice!;
        voice = null;
        finished = capture;
        picked = [await capture.finish()];
      }
      if (!mounted || !widget.canSend) return;
      final added = <_File>[];
      for (final file in picked) {
        final name = file.name.replaceAll(RegExp(r'[/\\\r\n\x00]'), '_');
        if (name.isEmpty ||
            utf8.encode(name).length > 255 ||
            RegExp(r'[\x00-\x1f\x7f-\x9f]').hasMatch(name) ||
            file.size < 0) {
          error = 'mobile.invalidAttachment';
          continue;
        }
        if (widget.fileUploadBytes != null &&
            file.size > widget.fileUploadBytes!) {
          error = 'mobile.tooLarge';
          continue;
        }
        if (widget.fileCount != null && files.length >= widget.fileCount!) {
          error = 'mobile.tooManyFiles';
          break;
        }
        final item = _File(
          DraftAttachment(
            localPath: file.localPath,
            name: name,
            size: file.size,
          ),
        );
        files.add(item);
        added.add(item);
      }
      if (added.isEmpty) return;
      setState(() {});
      if (!await save()) {
        if (finished != null) files.removeWhere(added.contains);
        return;
      }
      if (finished != null) {
        await finished.release();
        finished = null;
      }
      for (final item in added) {
        if (!mounted || !connected) break;
        await upload(item);
      }
    } catch (e) {
      report(
        e is ApiException && e.kind == ApiErrorKind.forbidden
            ? (source == null
                  ? 'mobile.microphoneDenied'
                  : 'mobile.mediaDenied')
            : failure(e),
      );
    } finally {
      if (finished != null) {
        try {
          await finished.release();
        } catch (_) {
          report('mobile.failed');
        }
      }
      if (mounted) setState(() => picking = false);
    }
  }

  Future<void> removeAttachment(_File item) async {
    if (item.removing) return;
    redraw(() => item.removing = true);
    try {
      // A purely local selection has no server state while offline.
      if (connected && item.data.localPath.endsWith('.stage')) {
        await widget.cancelUpload?.call(item.data);
      }
      if (!mounted) return;
      redraw(() => files.remove(item));
      await save();
    } catch (e) {
      if (mounted) redraw(() => item.error = failure(e));
    } finally {
      if (mounted) redraw(() => item.removing = false);
    }
  }

  Future<void> upload(_File item) async {
    if (!connected ||
        item.removing ||
        item.progress != null ||
        !files.contains(item) ||
        item.data.uploaded != null)
      return;
    if (widget.fileUploadBytes != null &&
        item.data.size > widget.fileUploadBytes!) {
      setState(() => item.error = 'mobile.tooLarge');
      return;
    }
    setState(() {
      item.progress = 0;
      item.error = null;
    });
    try {
      final data = item.data;
      final result = await widget.upload(data, (sent, total) {
        if (mounted && item.progress != null && total > 0)
          setState(() => item.progress = (sent / total).clamp(0, 1));
      });
      if (!mounted || !files.contains(item)) return;
      if (result['file_id'] == null) throw const FormatException();
      item.data = DraftAttachment(
        localPath: data.localPath,
        name: data.name,
        size: data.size,
        uploaded: result,
      );
      await save();
    } catch (e) {
      item.error = failure(e);
    } finally {
      if (mounted) setState(() => item.progress = null);
    }
  }

  void redraw(VoidCallback fn) => setState(fn);
  @override
  Widget build(BuildContext context) => controls(context);
}
