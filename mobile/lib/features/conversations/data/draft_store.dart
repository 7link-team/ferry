import 'dart:io';
import '../../../contracts/api.dart';
import '../../../contracts/conversations.dart';
import '../../../contracts/json.dart';
import '../../../contracts/storage.dart';
import '../../../core/storage/attachments.dart';
import '../../../core/storage/local_store.dart';

Json encodeDraft(Draft draft) => {
  'text': draft.text,
  'reply_to': draft.replyTo,
  'agents': draft.agentIds,
  'mentions': draft.mentionIds,
  'attachments': [
    for (final a in draft.attachments)
      {
        'path': a.localPath,
        'name': a.name,
        'size': a.size,
        'uploaded': a.uploaded,
      },
  ],
};
Draft decodeDraft(Json row) => Draft(
  text: row['text'] as String? ?? '',
  replyTo: row['reply_to'] as String?,
  agentIds: List<String>.from(row['agents'] as List? ?? []),
  mentionIds: List<String>.from(row['mentions'] as List? ?? []),
  attachments: [
    for (final a in asJsonList(row['attachments']))
      DraftAttachment(
        localPath: a['path'] as String,
        name: a['name'] as String,
        size: a['size'] as int,
        uploaded: a['uploaded'] == null ? null : asJson(a['uploaded']),
      ),
  ],
);

class LocalDraftStore implements DraftStore {
  LocalDraftStore(this.store, this.scope);
  final LocalStore store;
  final ServerScope scope;
  AttachmentStaging get staging =>
      AttachmentStaging(store as DriftLocalStore, scope);
  @override
  Future<Draft> read(String conversationId) async => decodeDraft(
    await store.readDocument(scope.key, 'drafts', conversationId) ?? {},
  );

  Future<Draft> prepare(Draft input) async {
    final files = <DraftAttachment>[];
    final created = <String>[];
    try {
      for (final a in input.attachments) {
        if (a.uploaded != null ||
            await store.readDocument(scope.key, 'staged', a.localPath) !=
                null) {
          files.add(a);
          continue;
        }
        if (a.localPath.endsWith('.stage')) {
          throw const FileSystemException('Unknown staged attachment');
        }
        final file = await staging.stage(File(a.localPath), name: a.name);
        files.add(file);
        created.add(file.localPath);
      }
      return Draft(
        text: input.text,
        replyTo: input.replyTo,
        agentIds: input.agentIds,
        mentionIds: input.mentionIds,
        attachments: files,
      );
    } catch (_) {
      for (final path in created) {
        await staging.remove(path);
      }
      rethrow;
    }
  }

  Future<void> release(Draft previous) async {
    if (previous.attachments.isEmpty || store is! DriftLocalStore) return;
    final refs = <String>{
      for (final row in [
        ...await store.documents(scope.key, 'drafts'),
        ...await store.documents(scope.key, 'outbox'),
      ])
        for (final a in asJsonList(row['attachments'])) a['path'] as String,
    };
    for (final a in previous.attachments) {
      if (!refs.contains(a.localPath)) await staging.remove(a.localPath);
    }
  }

  Future<void> _pending = Future.value();
  @override
  Future<void> write(String conversationId, Draft draft) {
    final db = store;
    final epoch = db is DriftLocalStore ? db.epoch(scope.key) : 0;
    void check() {
      if (db is DriftLocalStore && db.epoch(scope.key) != epoch) {
        throw const ApiException(ApiErrorKind.cancelled);
      }
    }

    final task = _pending.then((_) async {
      check();
      final old = await read(conversationId);
      check();
      if (draft.isEmpty &&
          draft.replyTo == null &&
          draft.mentionIds.isEmpty &&
          draft.agentIds.isEmpty) {
        await store.deleteDocument(scope.key, 'drafts', conversationId);
      } else {
        final prepared = await prepare(draft);
        check();
        await store.writeDocument(
          scope.key,
          'drafts',
          conversationId,
          encodeDraft(prepared),
        );
      }
      await release(old);
    });
    _pending = task.catchError((Object _) {});
    return task;
  }

  @override
  Future<int> unsentCount() async {
    await _pending;
    return (await store.documents(scope.key, 'drafts')).length +
        (await store.documents(scope.key, 'outbox')).length;
  }
}
