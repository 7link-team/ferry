import 'dart:convert';
import 'package:uuid/uuid.dart';
import '../../../contracts/api.dart';
import '../../../contracts/json.dart';

bool supportsTrees(Json host) => host['supports_agent_worktree'] == true;
const createPermissions = {
  'conversations.create',
  'ai-agents.read',
  'ai-agents.use',
  'hosts.update',
  'hosts.files',
};
const kinds = ['cumulative', 'staged', 'unstaged', 'untracked'];
const reasons = {
  'host_offline': 'common-domain.dashboard.offline',
  'login_required': 'agents.logged_out',
  'read_only': 'agents.read_only',
  'stale_preview': 'common.refresh',
  'runner_upgrade': 'mobile.worktree.unsupported',
  'unsupported_runtime': 'mobile.worktree.unsupported',
  'binding_changed': 'mobile.worktree.identity',
  'worktree_not_ready': 'mobile.worktree.prepare',
};
const treeReasons = {
  'notRepo',
  'bare',
  'empty',
  'missing',
  'unsafe',
  'unsupported',
  'identity',
  'busy',
  'failed',
  'noGit',
  'prepare',
  'occupied',
  'cross_volume',
  'diverged',
  'protected',
};
String reasonKey(Object? code) =>
    reasons[code] ??
    'mobile.worktree.${treeReasons.contains(code) ? code : 'failed'}';
String errorKey(Object e) => switch (e) {
  ApiException(kind: ApiErrorKind.forbidden) => 'mobile.forbidden',
  ApiException(kind: ApiErrorKind.unauthorized) => 'mobile.expired',
  ApiException(kind: ApiErrorKind.network) => 'mobile.offline',
  ApiException(kind: ApiErrorKind.timeout) => 'mobile.timeout',
  ApiException(kind: ApiErrorKind.conflict) => 'common.refresh',
  _ => 'mobile.worktree.failed',
};
bool uncertain(Object e) =>
    e is! ApiException ||
    e.status == null ||
    e.status == 408 ||
    e.status! < 400 ||
    e.status! >= 500;
final _oid = RegExp(r'^(?:[a-f0-9]{40}|[a-f0-9]{64})$');
bool validOid(Object? value) => value is String && _oid.hasMatch(value);
bool validProbe(String cwd, String ref) =>
    RegExp(r'^(?:/|[A-Za-z]:[\\/])').hasMatch(cwd) &&
    !cwd.contains('\x00') &&
    utf8.encode(cwd).length <= 4096 &&
    utf8.encode(ref).length <= 255 &&
    (ref == 'HEAD' ||
        validOid(ref) ||
        (RegExp(r'^refs/(heads|remotes)/.+$').hasMatch(ref) &&
            !RegExp(
              r'[\x00-\x20\x7f~^:?*\\\[]|\.\.|@\{|//|/\.|\.lock(/|$)|[./]$',
            ).hasMatch(ref)));

class Tree extends Model {
  Tree(super.raw, {this.page = 1});
  final int page;
  Json get op => map('operation');
  String get id => str('id');
  String get state => str('state');
  bool get current => raw['current'] == true;
  bool get supported => raw['recycle_supported'] == true;
  bool get validVersion =>
      raw['version'] is int &&
      integer('version') > 0 &&
      integer('version') <= 9007199254740991;
  String? get status {
    if (!const {
      'pending',
      'ready',
      'failed',
      'removed',
      'orphaned',
      'recycling',
      'recycled',
      'restoring',
    }.contains(state)) {
      return null;
    }
    for (final row in [raw, op]) {
      if (row.containsKey('error_code') &&
          !reasons.containsKey(row['error_code']) &&
          !treeReasons.contains(row['error_code'])) {
        return null;
      }
    }
    if (raw['operation'] != null) {
      final action = op['action'];
      if (!const {
            'create',
            'commit',
            'remove',
            'recycle',
            'restore',
          }.contains(action) ||
          (op.containsKey('recheck_only') &&
              (action != 'remove' || op['recheck_only'] is! bool))) {
        return null;
      }
      switch (op['state']) {
        case 'recovering':
          return 'recovering';
        case 'pending':
        case 'issued':
          return switch (action) {
            'remove' => 'recovering',
            'recycle' => 'recycling',
            'restore' => 'restoring',
            'create' => 'prepare',
            'commit' when op['index_kind'] == 'stage' => 'staging',
            'commit' when op['index_kind'] == 'unstage' => 'unstaging',
            _ => 'committing',
          };
        case 'succeeded':
        case 'failed':
          break;
        default:
          return null;
      }
    }
    return switch (state) {
      'pending' => 'prepare',
      'orphaned' => 'orphan',
      _ => state,
    };
  }

  bool get mutable =>
      !flag('removing') &&
      validVersion &&
      const {'ready', 'failed', 'recycled'}.contains(status);
  bool canCommit(Json diff, String message) {
    final text = message.trim();
    final files = asJsonList(diff['files']);
    return mutable &&
        current &&
        state == 'ready' &&
        validOid(diff['head_oid']) &&
        diff['head_oid'] == raw['head_oid'] &&
        diff['index_token'] is String &&
        diff['index_token'] != '' &&
        diff['truncated'] == false &&
        files.length <= 200 &&
        diff['files'] is List &&
        files.length == (diff['files'] as List).length &&
        files.every((f) => kinds.contains(f['kind'])) &&
        files.any((f) => f['kind'] == 'staged') &&
        text.isNotEmpty &&
        !text.contains('\x00') &&
        text.runes.length <= 500 &&
        !text.runes.any((c) => c >= 0xd800 && c <= 0xdfff);
  }
}

/// One immutable confirmation, retained until a definitive response.
class TreeWrite {
  TreeWrite(this.path, Json payload, {this.method = 'POST'})
    : body = Map.unmodifiable({...payload, 'request_id': const Uuid().v4()});
  factory TreeWrite.action(String path, String action, Json payload) {
    if (action == 'recheck') {
      return TreeWrite(path, {
        ...payload,
        'confirm': true,
        'recheck_only': true,
      }, method: 'DELETE');
    }
    return TreeWrite('$path/$action', {
      ...payload,
      if (action == 'recycle' || action == 'restore') 'confirm': true,
    });
  }
  final String path, method;
  final Json body;
  Future<Json> send(ApiClient api) => api.send(method, path, body: body);
}

Future<List<Tree>> readTrees(
  ApiClient api,
  String path, {
  String? head,
  int? targetPage,
}) async {
  final rows = <Tree>[];
  final ids = <String>{};
  bool found = false;
  for (int page = 1; ; page++) {
    final result = await api.get(
      path,
      query: {
        'page': '$page',
        'page_size': '100',
        if (page == targetPage && head != null) 'refresh_head': head,
      },
    );
    final items = result['items'],
        total = result['total'],
        size = result['page_size'];
    if (items is! List ||
        total is! int ||
        size is! int ||
        size <= 0 ||
        result['page'] != page) {
      throw const FormatException();
    }
    for (final item in items) {
      final tree = Tree(asJson(item), page: page);
      if (tree.id.isEmpty || !ids.add(tree.id)) throw const FormatException();
      if (tree.id == head && page == targetPage) found = true;
      rows.add(tree);
    }
    if (items.isEmpty || page * size >= total) break;
  }
  if (head != null && !found) throw const FormatException();
  return rows;
}
