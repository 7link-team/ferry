import 'dart:async';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import '../../../contracts/api.dart';
import '../../../contracts/json.dart';
import '../../../contracts/providers.dart';
import '../../../core/design/design.dart';
import 'worktrees.dart';

class WorktreeField extends ConsumerStatefulWidget {
  const WorktreeField({
    super.key,
    required this.scope,
    required this.host,
    required this.agent,
    required this.onCreated,
    required this.onLock,
  });
  final ServerScope scope;
  final String host, agent;
  final ValueChanged<String> onCreated;
  final ValueChanged<bool> onLock;
  @override
  ConsumerState<WorktreeField> createState() => _Field();
}

class _Field extends ConsumerState<WorktreeField> {
  final directory = TextEditingController();
  final start = TextEditingController(text: 'HEAD');
  Timer? timer;
  int revision = 0;
  Json? preview;
  String? error;
  bool probing = false, saving = false;
  TreeWrite? retry;
  String get endpoint =>
      '/workspaces/${widget.scope.workspaceId}/conversations/worktrees';
  ApiClient get api => ref.read(apiClientProvider(widget.scope.serverId));
  bool get available =>
      ref.read(activeScopeProvider) == widget.scope &&
      ref.read(onlineProvider).value == true &&
      (ref
              .read(activeWorkspaceProvider)
              ?.permissions
              .containsAll(createPermissions) ??
          false);
  @override
  void dispose() {
    timer?.cancel();
    directory.dispose();
    start.dispose();
    super.dispose();
  }

  void changed([String? _]) {
    timer?.cancel();
    final ticket = ++revision;
    setState(() {
      preview = null;
      error = null;
      probing = available && validProbe(directory.text, start.text);
      if (!probing && directory.text.isNotEmpty) {
        error = 'mobile.worktree.unsupported';
      }
    });
    if (!probing) return;
    timer = Timer(const Duration(milliseconds: 300), () async {
      if (!mounted || ticket != revision || !available) return;
      try {
        final result = await api.send(
          'POST',
          '$endpoint/probe',
          body: {
            'host_id': widget.host,
            'agent_ids': [widget.agent],
            'cwd': directory.text,
            'start_ref': start.text,
          },
        );
        if (!mounted || ticket != revision) return;
        if (result['supported'] == true &&
            validOid(result['head_oid']) &&
            result['probe_token'] is String &&
            result['probe_token'] != '') {
          preview = result;
        } else {
          error = reasonKey(result['reason']);
        }
      } catch (e) {
        if (mounted && ticket == revision) error = errorKey(e);
      } finally {
        if (mounted && ticket == revision) setState(() => probing = false);
      }
    });
  }

  Future<void> submit() async {
    if (!available || saving || preview == null) return;
    final request =
        retry ??
        TreeWrite(endpoint, {
          'kind': 'private',
          'title': '',
          'agent_id': widget.agent,
          'host_id': widget.host,
          'cwd': directory.text,
          'worktree': {
            'probe_token': preview!['probe_token'],
            'start_ref': start.text,
            'start_oid': preview!['head_oid'],
          },
        });
    widget.onLock(true);
    setState(() {
      saving = true;
      error = null;
    });
    try {
      final result = await request.send(api);
      final id = result['id'];
      if (id is! String || id.isEmpty) throw const FormatException();
      if (mounted && ref.read(activeScopeProvider) == widget.scope) {
        widget.onCreated(id);
      }
    } catch (e) {
      if (!mounted) return;
      retry = uncertain(e) ? request : null;
      widget.onLock(retry != null);
      setState(() {
        saving = false;
        error = errorKey(e);
        if (retry == null) preview = null;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final online = ref.watch(onlineProvider).value == true;
    final workspace = ref.watch(activeWorkspaceProvider);
    if (ref.watch(activeScopeProvider) != widget.scope ||
        workspace?.id != widget.scope.workspaceId ||
        !workspace!.permissions.containsAll(createPermissions)) {
      return Text(t('mobile.forbidden'));
    }
    final locked = saving || retry != null;
    ref.listen(onlineProvider, (_, next) {
      if (next.value != true && !locked) {
        timer?.cancel();
        revision++;
        setState(() {
          preview = null;
          probing = false;
          error = 'common.refresh';
        });
      }
    });
    final refs = asJsonList(preview?['refs']);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 8,
      children: [
        TextInput(
          label: t('conversations.directory'),
          controller: directory,
          enabled: !locked,
          onChanged: changed,
        ),
        TextInput(
          label: t('mobile.worktree.ref'),
          controller: start,
          enabled: !locked,
          onChanged: changed,
        ),
        if (!online) const ConnectionBanner(status: ConnectionStatus.offline),
        if (probing)
          Semantics(label: t('common.loading'), child: const Skeleton()),
        if (preview != null) ...[
          if (refs.isNotEmpty)
            ExpansionTile(
              title: Text(t('mobile.worktree.ref')),
              children: [
                for (final item in refs)
                  ListRow(
                    title: item['name'].toString(),
                    subtitle: item['oid'].toString(),
                    onTap: locked
                        ? null
                        : () {
                            start.text = item['name'].toString();
                            changed();
                          },
                  ),
              ],
            ),
          AppCard(
            child: Text(
              '${preview!['relative_dir'] == '' ? '.' : preview!['relative_dir']}\n${preview!['head_oid']}',
            ),
          ),
        ],
        if (error != null) Semantics(liveRegion: true, child: Text(t(error!))),
        if (error != null && retry == null)
          AppButton(
            label: t('common.retry'),
            onPressed: online && validProbe(directory.text, start.text)
                ? changed
                : null,
          ),
        AppButton(
          label: t(retry == null ? 'mobile.newConversation' : 'common.retry'),
          loading: saving,
          onPressed: online && !saving && preview != null ? submit : null,
        ),
      ],
    );
  }
}
