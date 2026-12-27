import 'dart:convert';
import '../../contracts/api.dart';
import '../../contracts/json.dart';
import '../../contracts/storage.dart';

const kinds = ['requirement', 'task', 'defect'];
const statuses = ['todo', 'in_progress', 'review', 'done', 'closed'];
const priorities = ['urgent', 'high', 'medium', 'low'];
const severities = ['critical', 'major', 'minor'];

class Entry extends Model {
  const Entry(super.raw);
  String get id => str('id');
  String get kind => str('kind');
  String get title => str('title');
}

class WorkItem extends Entry {
  const WorkItem(super.raw);
  String get status => str('status');
  List<Entry> get moves => list(
    'next',
  ).map(Entry.new).where((e) => e.str('key').isNotEmpty).toList();
  bool get goal => kind == 'goal';
}

class Goal extends Entry {
  const Goal(super.raw);
  String? get percent => map('progress')['percent']?.toString();
}

class LibraryFile extends Entry {
  const LibraryFile(super.raw);
  String get name => str('name');
  bool get folder => kind == 'directory';
}

class Document extends Entry {
  const Document(super.raw);
  String get body => str('body');
}

class Batch<T> {
  const Batch(this.rows, {this.next, this.cachedAt});
  final List<T> rows;
  final String? next;
  final DateTime? cachedAt;
}

String segment(String id) {
  if (!RegExp(r'^[0-9]+$').hasMatch(id)) throw ArgumentError.value(id);
  return id;
}

bool disconnected(Object? error) =>
    error is ApiException &&
    const {ApiErrorKind.network, ApiErrorKind.timeout}.contains(error.kind);

/// Shared only by the three work features. Mutations and detail reads bypass storage.
class WorkRepository {
  WorkRepository(this.api, this.store, this.scope, {this.online = true});
  final ApiClient api;
  final LocalStore store;
  final ServerScope scope;
  final bool online;
  String get base => '/workspaces/${Uri.encodeComponent(scope.workspaceId)}';
  void requireOnline() {
    if (!online) throw const ApiException(ApiErrorKind.network);
  }

  Future<Batch<T>> _list<T>(
    String path,
    Map<String, String> query,
    T Function(Json) decode, {
    int? page,
    bool cursor = false,
  }) async {
    const collection = 'work-lists';
    final key = jsonEncode([path, query]);
    late Json data;
    DateTime? stamp;
    try {
      requireOnline();
      data = await api.get('$base/$path', query: query);
    } on ApiException catch (e) {
      if (!disconnected(e)) {
        if (e.kind == ApiErrorKind.forbidden ||
            e.kind == ApiErrorKind.notFound) {
          await store.deleteDocument(scope.key, collection, key);
        }
        rethrow;
      }
      final saved = await store.readDocument(scope.key, collection, key);
      if (saved == null) rethrow;
      stamp = Entry(saved).time('at');
      if (stamp == null) rethrow;
      data = asJson(saved['page']);
    }
    final response = Entry(data);
    final rows = response.list('items').map(decode).toList();
    if (stamp == null) {
      try {
        await store.writeDocument(scope.key, collection, key, {
          'at': DateTime.now().millisecondsSinceEpoch,
          'page': data,
        });
      } catch (_) {
        // A full cache must not hide a successful network read.
      }
    }
    String? next;
    if (rows.isNotEmpty) {
      if (page != null && page * 100 < response.integer('total')) {
        next = '${page + 1}';
      }
      if (cursor &&
          response.str('next_after').isNotEmpty &&
          response.str('next_after') != query['after']) {
        next = response.str('next_after');
      }
    }
    return Batch(rows, next: next, cachedAt: stamp);
  }

  Future<Batch<T>> _numbered<T>(
    String path,
    String? cursor,
    Map<String, String> filters,
    T Function(Json) decode,
  ) {
    final page = int.parse(cursor ?? '1');
    return _list(
      path,
      {'page': '$page', 'page_size': '100', ...filters},
      decode,
      page: page,
    );
  }

  Future<Batch<WorkItem>> items({
    bool mine = false,
    String kind = '',
    String status = '',
    String priority = '',
    String query = '',
    String? cursor,
  }) async {
    final batch = await _numbered('work-items', cursor, {
      if (mine) ...{
        'assignee_kind': 'user',
        'assignee_id': scope.userId,
        'sort': 'due_date',
      },
      if (kind.isNotEmpty) 'kind': kind,
      if (status.isNotEmpty) 'status': status,
      if (priority.isNotEmpty) 'priority': priority,
      if (query.isNotEmpty) 'q': query,
    }, WorkItem.new);
    if (!mine) return batch;
    return Batch(
      batch.rows.where((e) => !['done', 'closed'].contains(e.status)).toList(),
      next: batch.next,
      cachedAt: batch.cachedAt,
    );
  }

  Future<Batch<Goal>> goals(String? objective, String? cursor) => _numbered(
    objective == null
        ? 'okr-objectives'
        : 'okr-objectives/${segment(objective)}/key-results',
    cursor,
    {},
    Goal.new,
  );
  Future<Batch<LibraryFile>> files(String? folder, String? after) => _list(
    folder == null ? 'files' : 'files/${segment(folder)}/items',
    {'limit': '100', 'after': ?after},
    LibraryFile.new,
    cursor: true,
  );
  Future<Batch<Document>> documents(String query) => _list(
    query.isEmpty ? 'knowledge-docs' : 'knowledge-search',
    query.isEmpty ? {} : {'q': query, 'limit': '50'},
    Document.new,
  );
  Future<Document> document(String id) async {
    requireOnline();
    return Document(await api.get('$base/knowledge-docs/${segment(id)}'));
  }

  Future<WorkItem> item(String id) async {
    requireOnline();
    return WorkItem(await api.get('$base/work-items/${segment(id)}'));
  }

  Future<Batch<Entry>> links(String id) =>
      _list('work-items/${segment(id)}/links', {}, Entry.new);
  Future<Batch<Entry>> history(String id) =>
      _list('work-items/${segment(id)}/events', {}, Entry.new);
  Future<WorkItem> move(WorkItem item, String key) async {
    requireOnline();
    if (item.goal || !item.moves.any((e) => e.str('key') == key)) {
      throw ArgumentError.value(key);
    }
    return WorkItem(
      await api.send(
        'POST',
        '$base/work-items/${segment(item.id)}/transition',
        body: {'to': key},
      ),
    );
  }

  Future<WorkItem> create(
    String kind,
    String title,
    String description,
    String priority,
    String severity,
  ) async {
    requireOnline();
    if (!kinds.contains(kind) ||
        title.trim().isEmpty ||
        title.trim().runes.length > 200 ||
        description.runes.length > 100000 ||
        !priorities.contains(priority) ||
        (kind == 'defect' && !severities.contains(severity))) {
      throw ArgumentError();
    }
    return WorkItem(
      await api.send(
        'POST',
        '$base/work-items',
        body: {
          'title': title.trim(),
          'kind': kind,
          'description': description,
          'priority': priority,
          if (kind == 'defect') 'severity': severity,
        },
      ),
    );
  }
}
