import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:xterm/xterm.dart';

import '../features/hosts/session.dart';

/// Draws a host session. The session owns the connection; this only turns bytes
/// into a screen and key presses into input.
class LiveTerminal extends StatefulWidget {
  const LiveTerminal({super.key, required this.port});
  final TerminalPort port;
  @override
  State<LiveTerminal> createState() => _LiveTerminalState();
}

class _LiveTerminalState extends State<LiveTerminal> {
  late final Terminal terminal = Terminal(
    maxLines: 5000,
    onOutput: (data) => widget.port.input(data),
    onResize: (columns, rows, _, _) => widget.port.resize(columns, rows),
  );
  // Output is split at arbitrary byte positions, also inside a character.
  late final ByteConversionSink bytes = const Utf8Decoder(
    allowMalformed: true,
  ).startChunkedConversion(_Screen(terminal));

  @override
  void initState() {
    super.initState();
    widget.port.onBytes = bytes.add;
  }

  @override
  void didUpdateWidget(LiveTerminal oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.port == widget.port) return;
    oldWidget.port.onBytes = null;
    widget.port.onBytes = bytes.add;
  }

  @override
  void dispose() {
    widget.port.onBytes = null;
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => TerminalView(
    terminal,
    autofocus: true,
    // Phone keyboards report deletion only through text changes.
    deleteDetection: true,
    keyboardType: TextInputType.visiblePassword,
    padding: const EdgeInsets.all(4),
  );
}

class _Screen implements Sink<String> {
  _Screen(this.terminal);
  final Terminal terminal;
  @override
  void add(String data) => terminal.write(data);
  @override
  void close() {}
}
