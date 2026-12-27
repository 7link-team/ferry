import 'package:flutter/material.dart';

import '../../../core/design/design.dart';
import '../data/native_questions.dart';

class NativeQuestionFields extends StatelessWidget {
  const NativeQuestionFields({
    super.key,
    required this.questions,
    this.draft,
    this.onChanged,
  });

  final List<NativeQuestion> questions;
  final NativeQuestionDraft? draft;
  final VoidCallback? onChanged;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    spacing: 12,
    children: [
      for (final (index, question) in questions.indexed)
        Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 8,
          children: [
            if (question.header.isNotEmpty)
              Semantics(
                header: true,
                child: Text(question.header, style: AppType.title),
              ),
            Text(question.prompt),
            for (final (choice, option) in question.options.indexed)
              if (draft case final answers?)
                Semantics(
                  selected: answers.replies[index].options.contains(choice),
                  child: OutlinedButton(
                    style: OutlinedButton.styleFrom(
                      minimumSize: const Size(48, 48),
                      padding: AppType.rowPadding,
                    ),
                    onPressed: onChanged == null
                        ? null
                        : () {
                            answers.replies[index] = answers.replies[index]
                                .choose(choice, multiple: question.multiple);
                            onChanged!();
                          },
                    child: Row(
                      children: [
                        ExcludeSemantics(
                          child: Icon(
                            question.multiple
                                ? answers.replies[index].options.contains(
                                        choice,
                                      )
                                      ? Icons.check_box
                                      : Icons.check_box_outline_blank
                                : answers.replies[index].options.contains(
                                    choice,
                                  )
                                ? Icons.radio_button_checked
                                : Icons.radio_button_off,
                          ),
                        ),
                        const SizedBox(width: 8),
                        Expanded(child: _OptionText(option)),
                      ],
                    ),
                  ),
                )
              else
                _OptionText(option),
            if (draft case final answers?)
              _QuestionText(
                key: ValueKey(index),
                header: question.header,
                text: answers.replies[index].text,
                onChanged: onChanged == null
                    ? null
                    : (value) {
                        answers.replies[index] = answers.replies[index].type(
                          value,
                          multiple: question.multiple,
                        );
                        onChanged!();
                      },
              ),
          ],
        ),
    ],
  );
}

class _OptionText extends StatelessWidget {
  const _OptionText(this.option);
  final Map<String, dynamic> option;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Text(option['label']?.toString() ?? ''),
      if (option['description'] case final String description
          when description.isNotEmpty)
        Text(description, style: AppType.subtitle),
    ],
  );
}

class _QuestionText extends StatefulWidget {
  const _QuestionText({
    super.key,
    required this.header,
    required this.text,
    this.onChanged,
  });
  final String header, text;
  final ValueChanged<String>? onChanged;

  @override
  State<_QuestionText> createState() => _QuestionTextState();
}

class _QuestionTextState extends State<_QuestionText> {
  late final controller = TextEditingController(text: widget.text);

  @override
  void didUpdateWidget(_QuestionText oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (controller.text != widget.text) controller.text = widget.text;
  }

  @override
  void dispose() {
    controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final label = t('conversations.questionResponse');
    return Semantics(
      label: widget.header.isEmpty ? label : '${widget.header}, $label',
      child: TextField(
        controller: controller,
        enabled: widget.onChanged != null,
        onChanged: widget.onChanged,
        minLines: 1,
        maxLines: 4,
        maxLength: questionTextLimit,
        decoration: InputDecoration(
          labelText: label,
          hintText: t('mobile.answerHint'),
          errorText: validQuestionText(widget.text)
              ? null
              : t('mobile.questionAnswerInvalid'),
          errorMaxLines: 3,
        ),
      ),
    );
  }
}
