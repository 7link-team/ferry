import 'dart:convert';
import 'dart:math' as math;
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:xterm/xterm.dart';

import '../features/hosts/session.dart';

/// Draws a host session. The session owns the connection; this only turns bytes
/// into a screen and key presses into input.
class LiveTerminal extends StatefulWidget {
  const LiveTerminal({
    super.key,
    required this.port,
    this.autofocus = true,
    this.readOnly = false,
    this.focusNode,
  });
  final TerminalPort port;
  final bool autofocus;
  final bool readOnly;
  final FocusNode? focusNode;
  @override
  State<LiveTerminal> createState() => _LiveTerminalState();
}

class _LiveTerminalState extends State<LiveTerminal> {
  late Terminal terminal = _newTerminal();

  Terminal _newTerminal() => Terminal(
    maxLines: 5000,
    onOutput: (data) {
      if (!_painting && !widget.readOnly) widget.port.input(data);
    },
    onResize: (columns, rows, _, _) {
      if (!_painting) widget.port.resize(columns, rows);
    },
  );
  // Output is split at arbitrary byte positions, also inside a character.
  late ByteConversionSink bytes = _decoder();
  bool _painting = false;
  final _horizontal = ScrollController();
  (int, int)? _preferredSize;

  ByteConversionSink _decoder() => const Utf8Decoder(
    allowMalformed: true,
  ).startChunkedConversion(_Screen(terminal));

  void _paint({Uint8List? bytes, bool reset = false, int? columns, int? rows}) {
    _painting = true;
    try {
      final resized =
          columns != null &&
          rows != null &&
          (columns != terminal.viewWidth || rows != terminal.viewHeight);
      if (reset || resized) {
        setState(() {
          if (reset) {
            terminal = _newTerminal();
            this.bytes = _decoder();
          }
          if (columns != null && rows != null) terminal.resize(columns, rows);
        });
      }
      if (bytes != null) this.bytes.add(bytes);
    } finally {
      _painting = false;
    }
  }

  void _attach(TerminalPort port) {
    if (port is TerminalMirror) {
      (port as TerminalMirror).onPaint = _paint;
    } else {
      port.onBytes = bytes.add;
    }
  }

  void _detach(TerminalPort port) {
    if (port is TerminalMirror) {
      (port as TerminalMirror).onPaint = null;
    } else {
      port.onBytes = null;
    }
  }

  @override
  void initState() {
    super.initState();
    _attach(widget.port);
  }

  @override
  void didUpdateWidget(LiveTerminal oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.port == widget.port) return;
    _detach(oldWidget.port);
    _attach(widget.port);
  }

  @override
  void dispose() {
    _detach(widget.port);
    _horizontal.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final mirror = widget.port is TerminalMirror;
    final view = TerminalView(
      terminal,
      key: ValueKey(terminal),
      autoResize: !mirror,
      autofocus: widget.autofocus,
      readOnly: widget.readOnly,
      focusNode: widget.focusNode,
      // Phone keyboards report deletion only through text changes.
      deleteDetection: true,
      keyboardType: TextInputType.visiblePassword,
      padding: const EdgeInsets.all(4),
    );
    if (!mirror) return view;
    return LayoutBuilder(
      builder: (context, size) {
        // Fit requests use the available space, while the mirror renders the
        // dimensions confirmed by the Runner and scrolls locally if needed.
        final measure = TextPainter(
          text: TextSpan(
            text: 'mmmmmmmmmm',
            style: const TerminalStyle().toTextStyle(),
          ),
          textDirection: TextDirection.ltr,
          textScaler: MediaQuery.textScalerOf(context),
        )..layout();
        final cellWidth = measure.width / 10;
        final cellHeight = measure.height;
        measure.dispose();
        if (cellWidth <= 0 || cellHeight <= 0) return view;
        final preferred = (
          (size.maxWidth - 8) ~/ cellWidth,
          (size.maxHeight - 8) ~/ cellHeight,
        );
        if (_preferredSize != preferred) {
          _preferredSize = preferred;
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (mounted && _preferredSize == preferred) {
              widget.port.resize(preferred.$1, preferred.$2);
            }
          });
        }
        final width = math.max(
          size.maxWidth,
          terminal.viewWidth * cellWidth + 8,
        );
        return Scrollbar(
          controller: _horizontal,
          thumbVisibility: width > size.maxWidth,
          notificationPredicate: (notification) =>
              notification.metrics.axis == Axis.horizontal,
          child: SingleChildScrollView(
            controller: _horizontal,
            scrollDirection: Axis.horizontal,
            child: SizedBox(width: width, height: size.maxHeight, child: view),
          ),
        );
      },
    );
  }
}

class _Screen implements Sink<String> {
  _Screen(this.terminal);
  final Terminal terminal;
  @override
  void add(String data) => terminal.write(data);
  @override
  void close() {}
}
