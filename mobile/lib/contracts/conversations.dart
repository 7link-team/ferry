import '../core/network/protocol_names.dart';
import 'json.dart';

class ConversationSummary extends Model {
  const ConversationSummary(super.raw);
  String get id => str('id');
  String get title => str('title');
  String get kind => str('kind');
  String get state => str('state');
  int get unread => integer('unread');
  int get mentions => integer('mentions');

  /// Counts other members' items too. Never label it as "mine".
  int get pendingInRoom => integer('pending');
  Json get lastMessage => map('last_message');
  DateTime? get updatedAt => time('updated_at');
}

class ChatMessage extends Model {
  const ChatMessage(super.raw);
  String get id => str('id');
  String get role => str('role');
  String get text => str('prompt');
  String get senderName => str('sender_name');
  String get ownerId => str('owner_id');
  String? get turnId => optStr('turn_id');
  String? get replyTo => optStr('reply_to');
  List<Json> get attachments => list('attachments');
  bool get retracted => integer('retracted_at') > 0;
  bool get edited => integer('edited_at') > 0;
  DateTime? get createdAt => time('created_at');
}

class Decision extends Model {
  const Decision(this.requestId, super.raw);
  final String requestId;
  String get tool => str('tool');
  Json get input => map('input');
  bool? get allowed => raw['decision'] as bool?;
  String? get resolved =>
      raw['resolved'] is String ? raw['resolved'] as String : null;
  bool get endedUndecided => flag('ended_undecided');
  bool get isQuestion => tool == askUserTool;
}

class Turn extends Model {
  const Turn(super.raw);
  String get id => str('id');
  String get state => str('state');
  String get ownerId => str('owner_id');
  String get error => str('error');
  bool get canContinueMissingSession => flag('can_continue_missing_session');
  DateTime? get errorResetAt {
    final seconds = integer('error_reset_at');
    return seconds > 0 && seconds <= 8640000000000
        ? DateTime.fromMillisecondsSinceEpoch(seconds * 1000, isUtc: true)
        : null;
  }

  bool get active => const {'queued', 'running', 'waiting'}.contains(state);
  List<Decision> get decisions => [
    for (final e in map('decisions').entries) Decision(e.key, asJson(e.value)),
  ];
}

class RunNode extends Model {
  const RunNode(super.raw);
  String get id => str('id');
  String get kind => str('kind');
  String? get parent => optStr('parent');
  String get rootMessageId => str('root_message_id');
  String get turnId => str('turn_id');
  String get agentName => str('agent_name');
  String get state => str('state');
  String? get waiting => optStr('waiting');
  int get steps => integer('steps');
  bool get canSteer => flag('steer');
}

class LiveEvent extends Model {
  const LiveEvent(super.raw);
  int get sequence => integer('sequence');
  String get turnId => str('turn_id');
  Json get event => map('event');
  String get type => event['type']?.toString() ?? '';
}

class NativeGoal extends Model {
  const NativeGoal(super.raw, {this.agent = ''});
  final String agent;
  String get objective => str('objective');
  String get status => str('status');
}

class ConversationDetail extends Model {
  const ConversationDetail(super.raw);
  String get id => str('id');
  String get title => str('title');
  bool get hasEarlier => flag('has_earlier');
  List<ChatMessage> get messages => [
    for (final m in list('messages')) ChatMessage(m),
  ];
  List<Turn> get turns => [for (final t in list('turns')) Turn(t)];
  List<NativeGoal> get nativeGoals => [
    if (map('native_goal').isNotEmpty) NativeGoal(map('native_goal')),
    for (final agent in list('agents'))
      if (agent['native_goal'] is Map)
        NativeGoal(
          asJson(agent['native_goal']),
          agent: agent['name']?.toString() ?? '',
        ),
  ];
}

/// What the screen renders, kept current by the repository.
class ConversationView {
  const ConversationView({
    required this.detail,
    this.nodes = const [],
    this.events = const [],
    this.outbox = const [],
    this.stale = false,
    this.cachedAt,
  });
  final ConversationDetail detail;
  final List<RunNode> nodes;

  /// Deduplicated, ordered by sequence.
  final List<LiveEvent> events;
  final List<OutboxMessage> outbox;
  final bool stale;
  final DateTime? cachedAt;
}

enum OutboxState { sending, failed, maybeDelivered, discarding }

class OutboxMessage {
  const OutboxMessage({
    required this.clientId,
    required this.draft,
    required this.state,
    this.error,
  });
  final String clientId;
  final Draft draft;
  final OutboxState state;
  final String? error;
}

class DraftAttachment {
  const DraftAttachment({
    required this.localPath,
    required this.name,
    required this.size,
    this.uploaded,
  });
  final String localPath;
  final String name;
  final int size;
  final Json? uploaded;
}

class Draft {
  const Draft({
    this.text = '',
    this.replyTo,
    this.attachments = const [],
    this.agentIds = const [],
    this.mentionIds = const [],
  });
  final String text;
  final String? replyTo;
  final List<DraftAttachment> attachments;
  final List<String> agentIds;
  final List<String> mentionIds;
  bool get isEmpty => text.trim().isEmpty && attachments.isEmpty;
}

abstract interface class ConversationRepository {
  Future<Page<ConversationSummary>> list({
    int page = 1,
    String search = '',
    Map<String, String> filters = const {},
  });

  /// Emits the cached view first, then live updates. Cancelling stops the stream connection.
  Stream<ConversationView> watch(String conversationId);
  Future<void> refresh(String conversationId);
  Future<void> loadEarlier(String conversationId);
  Future<Json> create(Json body);

  /// Reuses `client_id` on retry, so the server never stores it twice.
  Future<void> send(String conversationId, Draft draft);
  Future<void> retry(String conversationId, String clientId);
  Future<void> discard(String conversationId, String clientId);
  Future<void> steer(String conversationId, String turnId, String text);
  Future<void> cancel(String conversationId, {String? turnId});
  Future<Json> fullEvent(String conversationId, int sequence);

  /// An instruction is accepted first. The decision is never replayed.
  Future<void> decide(
    String conversationId,
    String turnId,
    String requestId, {
    required bool allow,
    String instruction = '',
  });
  Future<void> resolveDecision(
    String conversationId,
    String turnId,
    String requestId, {
    required String action,
  });
  Future<void> answer(
    String conversationId,
    String turnId,
    String requestId, {
    required String action,
    String answer = '',
    String? optionId,
    List<Json>? nativeAnswers,
  });
}

const approvalInstructionLimit = 4096;

bool validApprovalInstruction(String text) =>
    text.length <= approvalInstructionLimit && !text.contains('\x00');

abstract interface class DraftStore {
  Future<Draft> read(String conversationId);
  Future<void> write(String conversationId, Draft draft);
  Future<int> unsentCount();
}

enum InboxKind {
  approval,
  endedApproval,
  question,
  actionCard,
  reminder,
  unknown,
}

/// Shape: docs/design/mobile-inbox-api.md.
class InboxItem extends Model {
  const InboxItem(super.raw);
  InboxKind get kind => switch (str('kind')) {
    'approval' => InboxKind.approval,
    'ended_approval' => InboxKind.endedApproval,
    'question' => InboxKind.question,
    'action_card' => InboxKind.actionCard,
    'reminder' => InboxKind.reminder,
    _ => InboxKind.unknown,
  };
  String get conversationId => str('conversation_id');
  String get conversationTitle => str('conversation_title');
  String get turnId => str('turn_id');
  String get requestId => str('request_id');
  Set<String> get actions => {
    for (final a in (raw['actions'] as List? ?? const [])) a.toString(),
  };
}

class Inbox extends Model {
  const Inbox(super.raw);
  List<InboxItem> get items => [for (final i in list('items')) InboxItem(i)];
  List<Json> get running => list('running');
  List<Json> get failed => list('failed');
  bool get truncated => flag('truncated');
}

abstract interface class InboxRepository {
  Stream<Inbox> watch();
  Future<void> refresh();
}
