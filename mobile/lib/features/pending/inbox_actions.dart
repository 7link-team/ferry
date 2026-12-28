import 'package:flutter_riverpod/flutter_riverpod.dart';
import '../../contracts/api.dart';
import '../../contracts/conversations.dart';
import '../../contracts/json.dart';
import '../../contracts/providers.dart';

const actionLabels = {
  InboxKind.approval: {'allow': 'mobile.allow', 'deny': 'mobile.deny'},
  InboxKind.endedApproval: {
    'resumed': 'mobile.openConversation',
    'dismissed': 'mobile.dismiss',
  },
  InboxKind.question: {
    'continue': 'mobile.submit',
    'abandon': 'mobile.abandon',
  },
  InboxKind.actionCard: {
    'submit': 'conversations.actionCardCreateGroup',
    'reject': 'conversations.actionCardReject',
    'feedback': 'conversations.actionCardSendFeedback',
  },
  InboxKind.reminder: {
    'complete': 'conversations.reminderComplete',
    'snooze': 'conversations.reminderSnooze',
    'cancel': 'conversations.reminderCancel',
  },
};

typedef InboxChoice = ({
  InboxItem item,
  String action,
  String answer,
  String? option,
  List<Json>? nativeAnswers,
});

/// One dispatch per confirmed choice. Only the two operations missing from
/// ConversationRepository use the workspace API directly.
Future<void> submitChoice(
  WidgetRef ref,
  ServerScope scope,
  InboxChoice choice,
) async {
  final (:item, :action, :answer, :option, :nativeAnswers) = choice;
  if (!item.actions.contains(action) ||
      actionLabels[item.kind]?[action] == null) {
    throw const ApiException(ApiErrorKind.invalid);
  }
  final id = item.conversationId;
  final turn = item.turnId;
  final request = item.requestId;
  final base = '/workspaces/${scope.workspaceId}/conversations/$id';
  ConversationRepository chats() =>
      ref.read(conversationRepositoryProvider(scope));
  ApiClient client() => ref.read(apiClientProvider(scope.serverId));
  switch (item.kind) {
    case InboxKind.approval:
      await chats().decide(
        id,
        turn,
        request,
        allow: action == 'allow',
        instruction: answer,
      );
    case InboxKind.endedApproval:
      await chats().resolveDecision(id, turn, request, action: action);
    case InboxKind.question:
      await chats().answer(
        id,
        turn,
        request,
        action: action,
        answer: answer,
        optionId: option,
        nativeAnswers: nativeAnswers,
      );
    case InboxKind.actionCard:
      final feedback = action == 'feedback';
      if (feedback &&
          (answer.trim().isEmpty || !validApprovalInstruction(answer))) {
        throw const ApiException(ApiErrorKind.invalid);
      }
      final resource = feedback ? 'feedback' : 'decisions';
      await client().send(
        'POST',
        '$base/action-cards/${item.str('card_id')}/$resource',
        body: feedback
            ? {'text': answer.trim()}
            : {'submit': action == 'submit'},
      );
    case InboxKind.reminder:
      final version = item.raw['version'];
      if (version is! int) throw const ApiException(ApiErrorKind.invalid);
      await client().send(
        'PATCH',
        '$base/reminders/${item.str('reminder_id')}',
        body: {'operation': action, 'version': version},
      );
    case InboxKind.unknown:
      throw const ApiException(ApiErrorKind.invalid);
  }
}
