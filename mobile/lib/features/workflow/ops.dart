import 'dart:convert';
import '../../contracts/api.dart';
import '../../contracts/json.dart';
import '../../contracts/storage.dart';

String segment(String id) {
  if (id.isEmpty || id == '.' || id == '..') {
    throw const ApiException(ApiErrorKind.invalid);
  }
  return Uri.encodeComponent(id);
}

class OpsRow extends Model {
  const OpsRow(super.raw);
  String get id => str('id');
  String get state => str('state');
  String get name => str('name');
  String get host => [
    str('host_name'),
    str('host_id'),
    str('target_name'),
    str('target_ref'),
  ].firstWhere((s) => s.isNotEmpty && s != '0', orElse: () => '');
  List<OpsRow> rows(String key) => list(key).map(OpsRow.new).toList();
  OpsRow get definition {
    final value = raw['definition'];
    if (value is String) {
      try {
        return OpsRow(asJson(jsonDecode(value)));
      } on FormatException {
        return const OpsRow({});
      }
    }
    return OpsRow(asJson(value));
  }
}

class OpsPage extends Page<OpsRow> {
  const OpsPage({
    required super.items,
    required super.total,
    required super.page,
    this.cachedAt,
  });
  final DateTime? cachedAt;
}

class OpsAction {
  const OpsAction(this.path, [this.body = const {}, this.allows = false]);
  final String path;
  final Json body;

  /// Lets something go ahead that waited for a person.
  final bool allows;
  factory OpsAction.approve(String run, String job) => OpsAction(
    'pipeline-runs/${segment(run)}/jobs/${segment(job)}/approvals',
    const {},
    true,
  );
  factory OpsAction.review(String id, bool approve) => OpsAction(
    'holes/${segment(id)}/reviews',
    {'decision': approve ? 'approved' : 'rejected'},
    approve,
  );
}

class OpsRepository {
  OpsRepository(this.api, this.store, this.scope, {this.beforeAllow});

  /// Asked before an approval is sent; false sends nothing.
  final Future<bool> Function()? beforeAllow;
  final ApiClient api;
  final LocalStore store;
  final ServerScope scope;
  String get base => '/workspaces/${segment(scope.workspaceId)}';
  bool _sending = false, _needsRefresh = false;
  bool get locked => _sending || _needsRefresh;
  Future<OpsRow?> submit(OpsAction action) async {
    if (locked) return null;
    _sending = true;
    if (action.allows && beforeAllow != null) {
      final allowed = await beforeAllow!().catchError((Object _) => false);
      if (!allowed) {
        _sending = false;
        return null;
      }
    }
    try {
      return OpsRow(
        await api.send('POST', '$base/${action.path}', body: action.body),
      );
    } finally {
      _sending = false;
      _needsRefresh = true;
    }
  }

  Future<OpsRow> detail(String path, {Map<String, String>? query}) async {
    final startedAfterWrite = _needsRefresh;
    final result = OpsRow(await api.get('$base/$path', query: query));
    if (startedAfterWrite) _needsRefresh = false;
    return result;
  }

  Future<OpsPage> page(
    String path,
    int number, {
    required bool online,
    Map<String, String> filters = const {},
  }) async {
    const collection = 'ops.lists';
    final key = jsonEncode([path, number, filters]);
    OpsPage decode(OpsRow row, {DateTime? at}) => OpsPage(
      items: row.rows('items'),
      total: row.integer('total'),
      page: number,
      cachedAt: at,
    );
    if (online) {
      try {
        final result = await detail(
          path,
          query: {'page': '$number', 'page_size': '25', ...filters},
        );
        // Definitions and run inputs are never needed in read-only list snapshots.
        final snapshot = {
          'at': DateTime.now().millisecondsSinceEpoch,
          'total': result.integer('total'),
          'items': [
            for (final row in result.list('items'))
              {
                for (final k in [
                  'id',
                  'name',
                  'rule_name',
                  'state',
                  'message',
                  'triggered_at',
                  'number',
                  'pipeline_name',
                  'host_name',
                  'created_at',
                  'started_at',
                  'description',
                  'connection',
                  'agent_version',
                  'path',
                  'size',
                  'lifecycle',
                  'node_id',
                ])
                  if (row.containsKey(k)) k: row[k],
              },
          ],
        };
        try {
          await store.writeDocument(scope.key, collection, key, snapshot);
        } on Exception {
          /* A cache failure cannot invalidate a live response. */
        }
        return decode(result);
      } on ApiException catch (e) {
        if (!{
          ApiErrorKind.network,
          ApiErrorKind.timeout,
          ApiErrorKind.unavailable,
        }.contains(e.kind)) {
          if ({
            ApiErrorKind.unauthorized,
            ApiErrorKind.forbidden,
            ApiErrorKind.notFound,
          }.contains(e.kind)) {
            await store.deleteDocument(scope.key, collection, key);
          }
          rethrow;
        }
      }
    }
    final cached = await store.readDocument(scope.key, collection, key);
    if (cached == null) throw const ApiException(ApiErrorKind.network);
    final snapshot = OpsRow(cached);
    return decode(snapshot, at: snapshot.time('at'));
  }
}

class RunLog {
  final chunks = <int, String>{};
  int cursor = 0;
  Future<void> update(
    OpsRepository repo,
    String run, {
    required bool Function() visible,
  }) async {
    while (visible()) {
      final page = await repo.detail(
        'pipeline-runs/${segment(run)}/logs',
        query: {'after': '$cursor'},
      );
      final next = page.integer('next_seq');
      final items = page.rows('items');
      for (final row in items) {
        chunks[row.integer('seq')] = row.str('chunk');
      }
      if (next <= cursor) break;
      cursor = next;
      if (items.length < 200) break;
    }
  }
}

String errorLabel(Object error) => switch (error) {
  ApiException(kind: ApiErrorKind.forbidden) => 'mobile.forbidden',
  ApiException(kind: ApiErrorKind.notFound) => 'mobile.notFound',
  ApiException(kind: ApiErrorKind.network) => 'mobile.offline',
  ApiException(kind: ApiErrorKind.timeout) => 'mobile.timeout',
  _ => 'mobile.unavailable',
};
