import 'package:flutter/material.dart';
import '../../core/design/design.dart';
import '../workflow/ops.dart';
import '../workflow/view.dart';
import 'session.dart';
export 'session.dart';

typedef TerminalBuilder =
    Widget Function(BuildContext context, TerminalPort port);

class HostTerminalScreen extends StatelessWidget {
  const HostTerminalScreen({
    super.key,
    required this.id,
    required this.terminalBuilder,
  });
  final String id;
  final TerminalBuilder terminalBuilder;
  @override
  Widget build(BuildContext context) => OpsShell(
    title: label(context, 'mobile.terminal'),
    permissions: const {'hosts.terminal'},
    body: (repo, rights, online, pageTitle) => AppScaffold(
      appBar: pageHeader(context, pageTitle),
      body: _Terminal(
        key: ValueKey(id),
        repo: repo,
        id: id,
        online: online,
        builder: terminalBuilder,
      ),
    ),
  );
}

class _Terminal extends StatefulWidget {
  const _Terminal({
    super.key,
    required this.repo,
    required this.id,
    required this.online,
    required this.builder,
  });
  final OpsRepository repo;
  final String id;
  final bool online;
  final TerminalBuilder builder;
  @override
  State<_Terminal> createState() => _TerminalState();
}

class _TerminalState extends State<_Terminal> {
  late final session = TerminalSession(
    widget.repo.api,
    widget.repo.scope,
    widget.id,
  );
  @override
  void initState() {
    super.initState();
    if (widget.online) session.connect();
  }

  @override
  void didUpdateWidget(_Terminal old) {
    super.didUpdateWidget(old);
    if (!widget.online && old.online) session.disconnect();
  }

  @override
  void dispose() {
    session.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    return ListenableBuilder(
      listenable: session,
      builder: (context, child) {
        final active = session.status == ConnectionStatus.online;
        final connecting = session.status == ConnectionStatus.connecting;
        final failure = session.error;
        return LayoutBuilder(
          builder: (context, size) => Column(
            children: [
              Expanded(
                child: Semantics(
                  label: t('mobile.terminal'),
                  child: widget.builder(context, session),
                ),
              ),
              ConstrainedBox(
                constraints: BoxConstraints(maxHeight: size.maxHeight * .48),
                child: SingleChildScrollView(
                  child: Column(
                    children: [
                      if (failure != null) Text(t(failure)),
                      if (!active)
                        Text(
                          t(
                            !widget.online
                                ? 'mobile.offline'
                                : connecting
                                ? 'mobile.connecting'
                                : 'mobile.disconnected',
                          ),
                        ),
                      if (!active && !connecting)
                        AppButton(
                          label: t('mobile.reconnect'),
                          onPressed: widget.online ? session.connect : null,
                        ),
                      if (active)
                        Wrap(
                          children: [
                            for (final entry in const {
                              'Esc': '\x1b',
                              'Ctrl': '',
                              'Tab': '\t',
                              '←': '\x1b[D',
                              '↑': '\x1b[A',
                              '↓': '\x1b[B',
                              '→': '\x1b[C',
                            }.entries)
                              Semantics(
                                toggled: entry.key == 'Ctrl'
                                    ? session.ctrl
                                    : null,
                                child: TextButton(
                                  style: TextButton.styleFrom(
                                    minimumSize: const Size(48, 48),
                                    backgroundColor:
                                        entry.key == 'Ctrl' && session.ctrl
                                        ? AppTokens.of(context).muted
                                        : null,
                                  ),
                                  onPressed: entry.key == 'Ctrl'
                                      ? session.control
                                      : () => session.input(entry.value),
                                  child: Text(entry.key),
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
      },
    );
  }
}
