import 'dart:convert';

import '../../../contracts/json.dart';

const questionTextLimit = 4096;

bool validQuestionText(String text) =>
    !text.contains('\x00') && utf8.encode(text).length <= questionTextLimit;

class NativeQuestion extends Model {
  const NativeQuestion(super.raw);

  static List<NativeQuestion>? fromInput(Json input) =>
      input['questions'] is List
      ? [
          for (final raw in input['questions'] as List)
            NativeQuestion(asJson(raw)),
        ]
      : null;

  String get header => str('header');
  String get prompt => str('question');
  bool get multiple => flag('multiSelect');
  List<Json> get options => list('options');
}

class NativeQuestionReply {
  const NativeQuestionReply({this.options = const [], this.text = ''});

  final List<int> options;
  final String text;

  bool get hasAnswer => options.isNotEmpty || text.trim().isNotEmpty;

  NativeQuestionReply choose(int choice, {required bool multiple}) =>
      NativeQuestionReply(
        options: options.contains(choice)
            ? options.where((option) => option != choice).toList()
            : multiple
            ? [...options, choice]
            : [choice],
        text: multiple ? text : '',
      );

  NativeQuestionReply type(String value, {required bool multiple}) =>
      NativeQuestionReply(options: multiple ? options : const [], text: value);

  Json toJson() => {'options': options, 'text': text};
}

class NativeQuestionDraft {
  NativeQuestionDraft(List<NativeQuestion> questions)
    : replies = List.filled(questions.length, const NativeQuestionReply());

  final List<NativeQuestionReply> replies;

  bool get canSend =>
      replies.any((reply) => reply.hasAnswer) &&
      replies.every((reply) => validQuestionText(reply.text));

  List<Json> toJson() => [for (final reply in replies) reply.toJson()];
}
