import 'dart:io';
import 'package:path/path.dart' as p;
import 'package:uuid/uuid.dart';
import '../../contracts/api.dart';
import '../../contracts/conversations.dart';
import 'local_store.dart';

/// The picker owns its input. Only the encrypted copy is retained by drafts.
class AttachmentStaging {
  AttachmentStaging(this.store, this.scope);
  final DriftLocalStore store;
  final ServerScope scope;
  Future<DraftAttachment> stage(File source, {String? name}) async {
    final dir = store.directory!;
    await dir.create(recursive: true);
    final file = File(p.join(dir.path, '${const Uuid().v4()}.stage'));
    final epoch = store.epoch(scope.key);
    final length = await source.length();
    try {
      await store.writeDocument(scope.key, 'staged', file.path, {
        'path': file.path,
      });
      await store.withAttachment(file, true, (db) {
        final input = source.openSync();
        try {
          db.execute('BEGIN');
          var remaining = length;
          while (remaining > 0) {
            final bytes = input.readSync(262144);
            if (bytes.isEmpty) {
              throw const FileSystemException('Incomplete attachment');
            }
            db.execute('INSERT INTO chunks VALUES(?)', [bytes]);
            remaining -= bytes.length;
          }
          db.execute('COMMIT');
        } finally {
          input.closeSync();
        }
      });
      if (epoch != store.epoch(scope.key)) {
        throw const ApiException(ApiErrorKind.cancelled);
      }
      return DraftAttachment(
        localPath: file.path,
        name: name ?? p.basename(source.path),
        size: length,
      );
    } catch (_) {
      if (await file.exists()) await file.delete();
      await store.deleteDocument(scope.key, 'staged', file.path);
      rethrow;
    }
  }

  Future<void> remove(String path) async {
    if (await store.readDocument(scope.key, 'staged', path) == null) return;
    final file = File(path);
    if (p.dirname(path) != store.directory?.path || !path.endsWith('.stage')) {
      throw StateError('Invalid attachment');
    }
    if (await file.exists()) await file.delete();
    await store.deleteDocument(scope.key, 'staged', path);
  }

  Future<T> withUploadFile<T>(
    DraftAttachment attachment,
    Future<T> Function(String) upload,
  ) async {
    final epoch = store.epoch(scope.key);
    final path = attachment.localPath;
    if (await store.readDocument(scope.key, 'staged', path) == null) {
      throw const FileSystemException('Missing attachment');
    }
    // ApiClient.upload accepts a filesystem path only. Remove on every exit;
    // opening the store also clears abandoned uploads after a process death.
    final dir = await Directory(
      p.join(store.directory!.path, 'upload'),
    ).create(recursive: true);
    final temp = File(p.join(dir.path, const Uuid().v4()));
    try {
      await store.withAttachment(File(path), false, (db) {
        final output = temp.openSync(mode: FileMode.write);
        try {
          final count =
              db.select('SELECT count(*) AS n FROM chunks').single['n'] as int;
          for (var i = 1; i <= count; i++) {
            output.writeFromSync(
              db.select('SELECT data FROM chunks WHERE rowid=?', [
                    i,
                  ]).single['data']
                  as List<int>,
            );
          }
          if (output.lengthSync() != attachment.size) {
            throw const FileSystemException('Incomplete attachment');
          }
        } finally {
          output.closeSync();
        }
      });
      if (epoch != store.epoch(scope.key)) {
        throw const ApiException(ApiErrorKind.cancelled);
      }
      return await upload(temp.path);
    } finally {
      if (await temp.exists()) await temp.delete();
    }
  }
}
