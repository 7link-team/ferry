import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/features/conversations/data/native_questions.dart';

void main() {
  test(
    'native draft requires at least one nonblank reply within the byte limit',
    () {
      final questions = NativeQuestion.fromInput({
        'questions': [
          {'header': 'First', 'question': 'Which one?', 'options': []},
          {'header': 'Next', 'question': 'Why?', 'options': []},
        ],
      })!;
      final draft = NativeQuestionDraft(questions);
      expect(draft.canSend, isFalse);
      draft.replies[1] = const NativeQuestionReply(text: '  \n');
      expect(draft.canSend, isFalse);
      draft.replies[1] = NativeQuestionReply(text: 'é' * 2048);
      expect(draft.canSend, isTrue);
      draft.replies[0] = NativeQuestionReply(text: 'é' * 2049);
      expect(draft.canSend, isFalse);
      expect(validQuestionText('a\x00b'), isFalse);
    },
  );

  test(
    'native single choice and text replace each other; multi combines them',
    () {
      const reply = NativeQuestionReply(text: 'notes', options: [0]);
      expect(reply.choose(1, multiple: false).toJson(), {
        'options': [1],
        'text': '',
      });
      expect(reply.type('new', multiple: false).toJson(), {
        'options': [],
        'text': 'new',
      });
      expect(reply.choose(1, multiple: true).toJson(), {
        'options': [0, 1],
        'text': 'notes',
      });
      expect(reply.choose(0, multiple: true).toJson(), {
        'options': [],
        'text': 'notes',
      });
    },
  );
}
