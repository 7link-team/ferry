import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/app/terminal_view.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/features/hosts/session.dart';
import 'package:xterm/xterm.dart';

class _Port extends ChangeNotifier implements TerminalPort {
  final typed = <String>[];
  final sizes = <(int, int)>[];
  @override
  ValueChanged<Uint8List>? onBytes;
  @override
  ConnectionStatus get status => ConnectionStatus.online;
  @override
  String? get error => null;
  @override
  bool get ctrl => false;
  @override
  Future<void> connect() async {}
  @override
  void resize(int columns, int rows) => sizes.add((columns, rows));
  @override
  void input(String data) => typed.add(data);
  @override
  void control() {}
  @override
  void disconnect() {}
}

void main() {
  testWidgets('split characters, input, size and detach', (tester) async {
    final port = _Port();
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(body: LiveTerminal(port: port)),
      ),
    );
    await tester.pump();
    expect(port.sizes, isNotEmpty);
    // One byte at a time cuts every multi-byte character.
    for (final byte in utf8.encode('你好 ok')) {
      port.onBytes!(Uint8List.fromList([byte]));
    }
    await tester.pump();
    final view = tester.widget<TerminalView>(find.byType(TerminalView));
    expect(view.terminal.buffer.getText(), contains('你好 ok'));
    view.terminal.textInput('ls');
    expect(port.typed, ['ls']);
    await tester.pumpWidget(const SizedBox());
    expect(port.onBytes, null);
  });
}
