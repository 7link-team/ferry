import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/foundation.dart';

import '../../../contracts/api.dart';
import '../../../contracts/json.dart';
import '../../hosts/session.dart';
import '../../../core/design/design.dart';

String terminalEndpoint(ServerScope scope) =>
    '/workspaces/${scope.workspaceId}/terminal-conversations';

class TerminalConversationSession extends ChangeNotifier
    implements TerminalPort, TerminalMirror {
  TerminalConversationSession(
    this.api,
    this.endpoint,
    this.generation,
    this.phase,
  );

  final TerminalConnectionApi api;
  final String endpoint;
  final int generation;
  String phase;
  String? connectionId;
  String? chatReason;
  Json? receipt;
  int historyRevision = 0;
  bool revoked = false;
  bool occupied = false;
  bool ready = false;
  bool _visible = false;
  bool _active = false;
  bool _disposed = false;
  bool _releasing = false;
  bool _acquiring = false;
  int _version = 0, _next = 0, _cols = 80, _rows = 24;
  int? _epoch, _rendered, _snapshotSequence, _snapshotParts;
  int _snapshotPart = 0;
  final _snapshot = BytesBuilder(copy: false);
  final _pending = <int, bool>{};
  ByteSocket? _socket;
  StreamSubscription<Object>? _subscription;
  Timer? _renewal, _retry;

  @override
  TerminalPaint? onPaint;
  @override
  ValueChanged<Uint8List>? onBytes;
  @override
  ConnectionStatus status = ConnectionStatus.offline;
  @override
  String? error;
  @override
  bool ctrl = false;
  bool get writer => _epoch != null && !_releasing;
  bool get canTake =>
      _visible &&
      ready &&
      phase == 'running' &&
      !occupied &&
      !writer &&
      !_acquiring &&
      !_releasing;

  void setVisible(bool visible) {
    if (_visible == visible) return;
    _visible = visible;
    if (!visible) release();
    notifyListeners();
  }

  @override
  Future<void> connect() async {
    _active = true;
    if (_disposed ||
        revoked ||
        _socket != null ||
        status == ConnectionStatus.connecting)
      return;
    final version = ++_version;
    status = ConnectionStatus.connecting;
    notifyListeners();
    try {
      final socket = await api.terminalSocket('$endpoint/stream');
      if (version != _version || _disposed || !_active) {
        await socket.close();
        return;
      }
      _socket = socket;
      status = ConnectionStatus.online;
      _subscription = socket.frames.listen(
        (value) {
          if (version != _version) return;
          try {
            _frame(asJson(jsonDecode(value as String)));
          } catch (_) {
            _rendered = null;
            _lost(version);
          }
        },
        onError: (Object _) => _lost(version),
        onDone: () => _lost(version),
      );
      if (!_send('subscribe', {'after': _rendered})) return;
      _renewal = Timer.periodic(const Duration(seconds: 1), (_) {
        if (writer) _send('renew', {'epoch': _epoch});
      });
      notifyListeners();
    } on ApiException catch (failure) {
      if (version != _version) return;
      if (const {
        ApiErrorKind.unauthorized,
        ApiErrorKind.forbidden,
        ApiErrorKind.notFound,
      }.contains(failure.kind)) {
        revoke();
      } else {
        _lost(version);
      }
    } catch (_) {
      _lost(version);
    }
  }

  void _lost(int version) {
    if (version != _version || _disposed) return;
    _close();
    notifyListeners();
    if (_active && !revoked) {
      _retry = Timer(const Duration(seconds: 1), connect);
    }
  }

  bool _send(String type, [Json fields = const {}]) {
    final socket = _socket;
    if (socket == null) return false;
    try {
      socket.sendText(
        jsonEncode({'type': type, 'generation': generation, ...fields}),
      );
      return true;
    } catch (_) {
      _lost(_version);
      return false;
    }
  }

  void _apply(
    int sequence, {
    Uint8List? bytes,
    bool reset = false,
    int? cols,
    int? rows,
  }) {
    final paint = onPaint;
    if (paint == null) throw const FormatException('Terminal unavailable');
    paint(bytes: bytes, reset: reset, columns: cols, rows: rows);
    _rendered = sequence;
    ready = phase == 'running';
    _send('ack', {'seq': sequence});
  }

  void _frame(Json frame) {
    if (frame['generation'] != generation) {
      revoke();
      return;
    }
    switch (frame['type']) {
      case 'state':
        final previous = phase;
        phase = frame['phase'] as String;
        if (phase == 'running') {
          ready = _rendered != null;
          if (previous != 'running') _send('subscribe', {'after': _rendered});
        } else {
          ready = false;
          release();
        }
      case 'chat_state':
        connectionId = frame['connection_id'] as String;
        final chat = asJson(frame['chat']);
        chatReason = chat['reason'] as String?;
        receipt = chat['receipt'] == null ? null : asJson(chat['receipt']);
      case 'history_changed':
        historyRevision++;
      case 'writer_state':
        final incoming = frame['epoch'] as int?;
        occupied = frame['occupied'] == true;
        _acquiring = false;
        if (_releasing && incoming != null) break;
        _releasing = false;
        if (incoming != _epoch) {
          if (_pending.containsValue(true)) error = 'terminalInputUnknown';
          _pending.clear();
          _epoch = incoming;
          _next = 0;
          if (incoming != null) {
            if (_visible && phase == 'running') {
              error = null;
              _resize();
            } else {
              release();
            }
          }
        }
      case 'input_result':
        if (frame['epoch'] != _epoch) return;
        _pending.remove(frame['seq']);
        if (frame['status'] == 'unknown') {
          error = 'terminalInputUnknown';
          release();
        } else if (frame['status'] == 'rejected') {
          error = 'terminalInputRejected';
        }
      case 'gap':
        ready = false;
        _rendered = null;
        _snapshotSequence = null;
        _snapshot.clear();
      case 'snapshot':
        final seq = frame['seq'] as int;
        final part = frame['part'] as int;
        final parts = frame['parts'] as int;
        final bytes = (frame['bytes'] as List).cast<int>();
        if (part == 0) {
          _snapshot.clear();
          _snapshotSequence = seq;
          _snapshotParts = parts;
          _snapshotPart = 0;
          ready = false;
        }
        if (_snapshotSequence != seq ||
            _snapshotParts != parts ||
            _snapshotPart != part ||
            part >= parts ||
            _snapshot.length + bytes.length > 2 * 1024 * 1024) {
          throw const FormatException('Invalid terminal snapshot');
        }
        _snapshot.add(bytes);
        if (++_snapshotPart == parts) {
          final payload = _snapshot.takeBytes();
          _snapshotSequence = null;
          if (payload.length < 5)
            throw const FormatException('Empty terminal snapshot');
          final header = ByteData.sublistView(payload, 0, 4);
          _apply(
            seq,
            bytes: Uint8List.sublistView(payload, 4),
            reset: true,
            cols: header.getUint16(0, Endian.little),
            rows: header.getUint16(2, Endian.little),
          );
        }
      case 'output':
      case 'resize':
        final seq = frame['seq'] as int;
        if (_rendered == null || seq != _rendered! + 1) {
          throw const FormatException('Missing terminal output');
        }
        if (frame['type'] == 'output') {
          _apply(
            seq,
            bytes: Uint8List.fromList((frame['bytes'] as List).cast<int>()),
          );
        } else {
          _apply(seq, cols: frame['cols'] as int, rows: frame['rows'] as int);
        }
      case 'revoked':
        revoke();
        return;
    }
    notifyListeners();
  }

  void revoke() {
    if (revoked || _disposed) return;
    revoked = true;
    _active = false;
    _close();
    onPaint?.call(reset: true);
    notifyListeners();
  }

  void acquire() {
    if (!canTake) return;
    _acquiring = true;
    _send('acquire');
    notifyListeners();
  }

  void release() {
    if (!writer) return;
    _releasing = true;
    _send('release', {'epoch': _epoch});
    ctrl = false;
    notifyListeners();
  }

  @override
  void input(String data) {
    if (!writer || !_visible || !ready || phase != 'running' || data.isEmpty)
      return;
    final size = utf8.encode(data).length;
    if (size > 4096 || _pending.length >= 32) {
      error = 'terminalInputRejected';
      notifyListeners();
      return;
    }
    if (ctrl && data.length == 1) {
      final code = data.toUpperCase().codeUnitAt(0);
      if (code >= 64 && code <= 95) data = String.fromCharCode(code & 31);
      ctrl = false;
      notifyListeners();
    }
    final seq = ++_next;
    _pending[seq] = true;
    _send('input', {'epoch': _epoch, 'seq': seq, 'text': data});
  }

  @override
  void control() {
    if (!writer) return;
    ctrl = !ctrl;
    notifyListeners();
  }

  @override
  void resize(int columns, int rows) {
    _cols = columns.clamp(20, 300).toInt();
    _rows = rows.clamp(5, 120).toInt();
    _resize();
  }

  void _resize() {
    if (!writer ||
        !ready ||
        !_visible ||
        phase != 'running' ||
        _pending.length >= 32)
      return;
    final seq = ++_next;
    _pending[seq] = false;
    _send('resize', {
      'epoch': _epoch,
      'seq': seq,
      'cols': _cols,
      'rows': _rows,
    });
  }

  void _close() {
    _version++;
    _retry?.cancel();
    _renewal?.cancel();
    final subscription = _subscription;
    _subscription = null;
    unawaited(subscription?.cancel());
    final socket = _socket;
    _socket = null;
    if (socket != null) unawaited(socket.close().catchError((Object _) {}));
    if (_pending.containsValue(true)) error = 'terminalInputUnknown';
    _pending.clear();
    status = ConnectionStatus.offline;
    ready = occupied = _acquiring = _releasing = ctrl = false;
    _epoch = null;
    connectionId = chatReason = null;
    receipt = null;
    _snapshot.clear();
    _snapshotSequence = null;
  }

  @override
  void disconnect() {
    _active = false;
    _close();
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    disconnect();
    super.dispose();
  }
}
