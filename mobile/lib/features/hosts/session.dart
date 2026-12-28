import 'dart:async';
import 'dart:convert';
import 'package:flutter/foundation.dart';
import '../../contracts/api.dart';
import '../../core/design/design.dart';
import '../workflow/ops.dart';

abstract interface class TerminalPort implements Listenable {
  ConnectionStatus get status;
  String? get error;
  bool get ctrl;
  set onBytes(ValueChanged<Uint8List>? callback);
  Future<void> connect();
  void resize(int columns, int rows);
  void input(String data);
  void control();
  void disconnect();
}

typedef TerminalPaint =
    void Function({
      Uint8List? bytes,
      required bool reset,
      int? columns,
      int? rows,
    });

abstract interface class TerminalMirror {
  set onPaint(TerminalPaint? callback);
}

class TerminalSession extends ChangeNotifier implements TerminalPort {
  TerminalSession(this.api, this.scope, this.host);
  final ApiClient api;
  final ServerScope scope;
  final String host;
  ByteSocket? _socket;
  StreamSubscription<Object>? _subscription;
  int _generation = 0, _cols = 80, _rows = 24;
  @override
  ValueChanged<Uint8List>? onBytes;
  @override
  ConnectionStatus status = ConnectionStatus.offline;
  @override
  String? error;
  @override
  bool ctrl = false;
  void _reset() {
    _generation++;
    unawaited(_subscription?.cancel());
    _subscription = null;
    final socket = _socket;
    _socket = null;
    if (socket != null) unawaited(socket.close().catchError((Object _) {}));
    ctrl = false;
    status = ConnectionStatus.offline;
  }

  @override
  void disconnect() {
    _reset();
    notifyListeners();
  }

  @override
  Future<void> connect() async {
    _reset();
    final generation = _generation;
    error = null;
    status = ConnectionStatus.connecting;
    notifyListeners();
    final cols = _cols, rows = _rows;
    try {
      final socket = await api.socket(
        '/workspaces/${segment(scope.workspaceId)}/nodes/${segment(host)}/terminal-sessions',
        query: {'cols': '$cols', 'rows': '$rows'},
      );
      if (generation != _generation) {
        await socket.close();
        return;
      }
      _socket = socket;
      status = ConnectionStatus.online;
      _subscription = socket.frames.listen(
        (frame) {
          if (generation != _generation) return;
          if (frame is Uint8List) {
            onBytes?.call(frame);
            return;
          }
          try {
            final value = jsonDecode(frame as String);
            if (value is Map && value['type'] == 'error') {
              error = 'mobile.failed';
            }
          } catch (_) {
            error = 'mobile.failed';
          }
          disconnect();
        },
        onError: (Object e) {
          if (generation == _generation) {
            error = errorLabel(e);
            disconnect();
          }
        },
        onDone: () {
          if (generation == _generation) disconnect();
        },
      );
      if (cols != _cols || rows != _rows) resize(_cols, _rows);
      notifyListeners();
    } catch (e) {
      if (generation == _generation) {
        error = errorLabel(e);
        disconnect();
      }
    }
  }

  @override
  void resize(int columns, int rows) {
    if (columns <= 0 || rows <= 0) return;
    _cols = columns;
    _rows = rows;
    try {
      _socket?.sendText(
        jsonEncode({'type': 'resize', 'cols': columns, 'rows': rows}),
      );
    } catch (_) {
      disconnect();
    }
  }

  @override
  void control() {
    if (_socket != null) {
      ctrl = !ctrl;
      notifyListeners();
    }
  }

  @override
  void input(String data) {
    final socket = _socket;
    if (socket == null || data.isEmpty) return;
    if (ctrl) {
      ctrl = false;
      if (data.length == 1) {
        final unit = data.toUpperCase().codeUnitAt(0);
        if (unit >= 64 && unit <= 95) data = String.fromCharCode(unit & 31);
      }
      notifyListeners();
    }
    try {
      socket.sendBytes(utf8.encode(data));
    } catch (_) {
      disconnect();
    }
  }

  @override
  void dispose() {
    onBytes = null;
    _reset();
    super.dispose();
  }
}
