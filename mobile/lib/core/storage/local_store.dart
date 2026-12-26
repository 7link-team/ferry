import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'dart:isolate';

import 'package:drift/drift.dart';
import 'package:drift/native.dart';
import 'package:path/path.dart' as p;
import 'package:path_provider/path_provider.dart';
import 'package:sqlite3/sqlite3.dart' as sql;
import '../../contracts/json.dart';
import '../../contracts/storage.dart';

class _Database extends GeneratedDatabase {
  _Database(super.executor);
  @override
  int get schemaVersion => 1;
  @override
  Iterable<TableInfo<Table, Object?>> get allTables => const [];
  @override
  MigrationStrategy get migration => MigrationStrategy(
    onCreate: (m) async {
      await customStatement('''CREATE TABLE documents(
 scope TEXT NOT NULL, collection TEXT NOT NULL, id TEXT NOT NULL,
 body TEXT NOT NULL, touched INTEGER NOT NULL,
 PRIMARY KEY(scope,collection,id)) WITHOUT ROWID''');
      await customStatement('''CREATE TABLE events(
 scope TEXT NOT NULL, room TEXT NOT NULL, seq INTEGER NOT NULL,
 body TEXT NOT NULL, PRIMARY KEY(scope,room,seq)) WITHOUT ROWID''');
    },
  );
}

// A regular SQLite build silently accepts unknown pragmas. Require both the
// extension and an unreadable unkeyed file before storing application data.
void _unlock(sql.Database db, String key) {
  db.execute("PRAGMA key = '$key'");
  final cipher = db.select('PRAGMA cipher');
  if (cipher.isEmpty || cipher.single.values.first.toString().isEmpty) {
    throw StateError('Encryption unavailable');
  }
  db.execute('PRAGMA temp_store=MEMORY');
  db.select('SELECT count(*) FROM sqlite_master');
}

void _verify(File file) {
  final probe = sql.sqlite3.open(file.path, mode: sql.OpenMode.readOnly);
  try {
    try {
      probe.select('SELECT count(*) FROM sqlite_master');
    } on sql.SqliteException catch (e) {
      if (e.resultCode == 26) return;
      rethrow;
    }
    throw StateError('Database is readable without a key');
  } finally {
    probe.close();
  }
}

class DriftLocalStore implements LocalStore {
  DriftLocalStore._(QueryExecutor executor, this._key, this.directory)
    : _db = _Database(executor);
  DriftLocalStore.memory() : this._(NativeDatabase.memory(), null, null);
  final _Database _db;
  final String? _key;
  final Directory? directory;
  int _lastUse = 0;
  int _timestamp() =>
      _lastUse = max(_lastUse + 1, DateTime.now().microsecondsSinceEpoch);
  final _epochs = <String, int>{};
  int epoch(String scope) {
    var result = _epochs[''] ?? 0;
    var prefix = '';
    for (final part in scope.split('/')) {
      prefix = prefix.isEmpty ? part : '$prefix/$part';
      result += _epochs[prefix] ?? 0;
    }
    return result;
  }

  // A process death must never leave a gap between saving to the outbox
  // and removing the matching draft. Preserve concurrent composer changes.
  Future<void> enqueue(
    String scope,
    String id,
    Json draft,
    Json row,
  ) => _db.transaction(() async {
    await writeDocument(scope, 'outbox', row['client_id'] as String, row);
    await _db.customStatement(
      "DELETE FROM documents WHERE scope=? AND collection='drafts' AND id=? AND body=?",
      [scope, id, jsonEncode(draft)],
    );
  });
  static const _secret = 'database.key';
  static Future<DriftLocalStore> open(SecretStore secrets, {File? file}) async {
    file ??= File(
      p.join((await getApplicationSupportDirectory()).path, 'client.db'),
    );
    await file.parent.create(recursive: true);
    var key = await secrets.read(_secret);
    if (key == null) {
      if (await file.exists() && await file.length() > 0) {
        throw StateError('Database key lost');
      }
      final rng = Random.secure();
      key = List.generate(
        32,
        (_) => rng.nextInt(256).toRadixString(16).padLeft(2, '0'),
      ).join();
      await secrets.write(_secret, key);
      if (await secrets.read(_secret) != key) {
        throw StateError('Database key unavailable');
      }
    }
    if (!RegExp(r'^[a-f0-9]{64}$').hasMatch(key)) {
      throw StateError('Invalid database key');
    }
    final password = key;
    final dir = Directory(p.join(file.parent.path, 'client.attachments'));
    final store = DriftLocalStore._(
      NativeDatabase(file, setup: (db) => _unlock(db, password)),
      password,
      dir,
    );
    try {
      await store._db.customSelect('SELECT count(*) FROM sqlite_master').get();
      _verify(file);
      final temp = Directory(p.join(dir.path, 'upload'));
      if (await temp.exists()) await temp.delete(recursive: true);
      return store;
    } catch (_) {
      await store.close();
      rethrow;
    }
  }

  Future<void> close() => _db.close();

  // Keep the database key private even when staging large files.
  Future<void> withAttachment(
    File file,
    bool create,
    void Function(sql.Database) use,
  ) {
    final key = _key;
    if (key == null ||
        p.dirname(file.path) != directory?.path ||
        !p.basename(file.path).endsWith('.stage')) {
      throw StateError('Invalid staging file');
    }
    return Isolate.run(() {
      final db = sql.sqlite3.open(
        file.path,
        mode: create ? sql.OpenMode.readWriteCreate : sql.OpenMode.readOnly,
      );
      try {
        _unlock(db, key);
        if (create) {
          db.execute('CREATE TABLE chunks(data BLOB NOT NULL)');
          _verify(file);
        }
        use(db);
      } finally {
        db.close();
      }
    });
  }

  Future<List<QueryRow>> _rows(String query, List<String> args) => _db
      .customSelect(
        query,
        variables: [for (final arg in args) Variable.withString(arg)],
      )
      .get();
  Json _decode(QueryRow row) => asJson(jsonDecode(row.read<String>('body')));
  @override
  Future<Json?> readDocument(String scope, String collection, String id) async {
    final rows = await _rows(
      'SELECT body FROM documents WHERE scope=? AND collection=? AND id=?',
      [scope, collection, id],
    );
    if (rows.isEmpty) return null;
    if (collection == 'rooms') {
      await _db.customStatement(
        'UPDATE documents SET touched=? WHERE scope=? AND collection=? AND id=?',
        [_timestamp(), scope, collection, id],
      );
    }
    return _decode(rows.single);
  }

  @override
  Future<void> writeDocument(
    String scope,
    String collection,
    String id,
    Json value,
  ) => _db.customStatement(
    'INSERT OR REPLACE INTO documents VALUES(?,?,?,?,?)',
    [scope, collection, id, jsonEncode(value), _timestamp()],
  );
  @override
  Future<void> deleteDocument(
    String scope,
    String collection,
    String id,
  ) => _db.transaction(() async {
    await _db.customStatement(
      'DELETE FROM documents WHERE scope=? AND collection=? AND id=?',
      [scope, collection, id],
    );
    if (collection == 'rooms') {
      await _db.customStatement('DELETE FROM events WHERE scope=? AND room=?', [
        scope,
        id,
      ]);
      await _db.customStatement(
        "DELETE FROM documents WHERE scope=? AND collection='cursors' AND id=?",
        [scope, id],
      );
    }
  });
  @override
  Future<List<Json>> documents(
    String scope,
    String collection,
  ) async => (await _rows(
    'SELECT body FROM documents WHERE scope=? AND collection=? ORDER BY touched,id',
    [scope, collection],
  )).map(_decode).toList();
  @override
  Future<void> appendEvents(
    String scope,
    String conversationId,
    List<Json> events,
    int cursor,
  ) => _db.transaction(() async {
    for (final event in events) {
      final n = event['sequence'];
      if (n is! int || n <= 0) {
        throw const FormatException('Invalid event sequence');
      }
      await _db.customStatement(
        'INSERT OR IGNORE INTO events VALUES(?,?,?,?)',
        [scope, conversationId, n, jsonEncode(event)],
      );
    }
    if (cursor > await this.cursor(scope, conversationId)) {
      await writeDocument(scope, 'cursors', conversationId, {'cursor': cursor});
    }
  });
  @override
  Future<List<Json>> events(String scope, String conversationId) async =>
      (await _rows(
        'SELECT body FROM events WHERE scope=? AND room=? ORDER BY seq',
        [scope, conversationId],
      )).map(_decode).toList();
  @override
  Future<int> cursor(String scope, String conversationId) async =>
      (await readDocument(scope, 'cursors', conversationId))?['cursor']
          as int? ??
      0;

  @override
  Future<void> clearScope(String scopePrefix) async {
    final prefix = scopePrefix.replaceFirst(RegExp(r'/+$'), '');
    _epochs[prefix] = (_epochs[prefix] ?? 0) + 1;
    final where = prefix.isEmpty ? '1' : "(scope=? OR instr(scope,? || '/')=1)";
    final args = prefix.isEmpty ? <String>[] : [prefix, prefix];
    await _db.transaction(() async {
      final staged = await _rows(
        "SELECT body FROM documents WHERE $where AND collection='staged'",
        args,
      );
      for (final row in staged) {
        final path = _decode(row)['path'] as String;
        if (directory != null &&
            p.dirname(path) == directory!.path &&
            path.endsWith('.stage')) {
          final f = File(path);
          if (await f.exists()) await f.delete();
        }
      }
      for (final table in ['documents', 'events']) {
        await _db.customStatement('DELETE FROM $table WHERE $where', args);
      }
    });
  }

  @override
  Future<void> trim({
    required int maxBytesPerServer,
  }) => _db.transaction(() async {
    // Account for encoded bytes, keep room, cursor and events together.
    final List<QueryRow> rows = await _db.customSelect(
      """SELECT scope, bucket, id, sum(bytes) AS size, max(touched) AS last_use FROM (
 SELECT scope, CASE WHEN collection='cursors' THEN 'rooms' ELSE collection END AS bucket,id,
 length(CAST(body AS BLOB)) AS bytes,touched FROM documents
 WHERE collection IN ('rooms','cursors','inbox','lists')
 UNION ALL SELECT scope,'rooms',room,length(CAST(body AS BLOB)),0 FROM events
 ) GROUP BY scope,bucket,id ORDER BY last_use ASC""",
    ).get();
    final totals = <String, int>{};
    for (final row in rows) {
      final server = row.read<String>('scope').split('/').first;
      final int size = row.read<int>('size');
      totals[server] = (totals[server] ?? 0) + size;
    }
    for (final row in rows) {
      final scope = row.read<String>('scope');
      final server = scope.split('/').first;
      if (totals[server]! <= maxBytesPerServer) continue;
      await deleteDocument(
        scope,
        row.read<String>('bucket'),
        row.read<String>('id'),
      );
      final int size = row.read<int>('size');
      totals[server] = totals[server]! - size;
    }
  });
}
