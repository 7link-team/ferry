part of 'conversation_repository.dart';

extension _Outbox on LiveConversationRepository {
  Future<List<Json>> _outbox(String id) async => (await store.documents(
    scope.key,
    'outbox',
  )).where((row) => row['room'] == id).toList();
  Future<Json?> _find(String id, String clientId) async {
    final row = await store.readDocument(scope.key, 'outbox', clientId);
    return row?['room'] == id ? row : null;
  }

  Future<void> _remove(Json row) async {
    await store.deleteDocument(scope.key, 'outbox', row['client_id'] as String);
    await drafts.release(decodeDraft(row));
  }

  Future<void> _enqueue(String id, Draft draft) async {
    final epoch = _epoch;
    _check(epoch);
    if (draft.isEmpty) throw const ApiException(ApiErrorKind.invalid);
    final prepared = await drafts.prepare(draft);
    final clientId = const Uuid().v4();
    final row = {
      'room': id,
      'client_id': clientId,
      ...encodeDraft(prepared),
      'state': 'sending',
    };
    _check(epoch);
    final db = store;
    if (db is DriftLocalStore) {
      await db.enqueue(scope.key, id, encodeDraft(draft), row);
    } else {
      await store.writeDocument(scope.key, 'outbox', clientId, row);
      if (jsonEncode(await store.readDocument(scope.key, 'drafts', id)) ==
          jsonEncode(encodeDraft(draft))) {
        await store.deleteDocument(scope.key, 'drafts', id);
      }
    }
    await _deliver(row);
  }

  Future<void> _retry(String id, String clientId) async {
    final row = await _find(id, clientId);
    if (row == null) throw const ApiException(ApiErrorKind.notFound);
    await _deliver(row);
  }

  Future<void> _deliver(Json row) async {
    final id = row['room'] as String;
    final key = row['client_id'] as String;
    final epoch = _epoch;
    if (!_sending.add(key)) throw const ApiException(ApiErrorKind.conflict);
    var posted = false;
    Future<void> save() async {
      _check(epoch);
      if (await _find(id, key) == null) {
        throw const ApiException(ApiErrorKind.cancelled);
      }
      await store.writeDocument(scope.key, 'outbox', key, row);
    }

    try {
      try {
        row['state'] = 'sending';
        row.remove('error');
        await save();
        await _publish(id);
        var cached = await store.readDocument(scope.key, 'rooms', id);
        if (cached == null) {
          await refresh(id);
          cached = await store.readDocument(scope.key, 'rooms', id);
        }
        final kind = asJson(cached?['detail'])['kind'];
        if (kind != 'group' && kind != 'private') {
          throw const FormatException('Missing room kind');
        }
        final group = kind == 'group';
        final draft = decodeDraft(row);
        final attachments = asJsonList(row['attachments']);
        for (var i = 0; i < attachments.length; i++) {
          final file = draft.attachments[i];
          if (file.uploaded != null) continue;
          _check(epoch);
          final uploaded = await drafts.staging.withUploadFile(
            file,
            (path) => api.upload(
              '${_room(id)}/files',
              filePath: path,
              fileName: file.name,
              onProgress: (sent, total) =>
                  onProgress?.call(key, i, sent, total),
            ),
          );
          if (uploaded['file_id'] == null) {
            throw const FormatException('Missing file id');
          }
          attachments[i]['uploaded'] = uploaded;
          await save();
        }
        _check(epoch);
        posted = true;
        await api.send(
          'POST',
          "${_room(id)}/${group ? 'messages' : 'turns'}",
          body: {
            'client_id': key,
            'prompt': draft.text,
            'attachments': [for (final file in attachments) file['uploaded']],
            if (draft.replyTo != null) 'reply_to': draft.replyTo,
            if (group) 'agents': draft.agentIds,
            if (group) 'mentions': draft.mentionIds,
          },
        );
      } catch (error) {
        final uncertain =
            posted && error is ApiException && error.maybeDelivered;
        row['state'] = uncertain ? 'maybeDelivered' : 'failed';
        row['error'] = error is ApiException
            ? error.code ?? error.kind.name
            : 'invalid';
        if (epoch == _epoch && !_disposed && await _find(id, key) != null) {
          await save();
        }
        if (posted && epoch == _epoch && !_disposed) await _reconcile(id);
        rethrow;
      }
      _check(epoch);
      await _remove(row);
      await _publish(id);
      await _reconcile(id);
    } finally {
      _sending.remove(key);
      if (row['state'] != 'sending' && epoch == _epoch && !_disposed) {
        await _publish(id, stale: true);
      }
    }
  }
}
