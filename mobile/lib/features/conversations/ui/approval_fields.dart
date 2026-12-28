import 'package:flutter/material.dart';
import '../../../contracts/conversations.dart';
import '../../../core/design/design.dart';

class ApprovalActions extends StatelessWidget {
  const ApprovalActions({
    super.key,
    required this.text,
    required this.onDecision,
    this.allow = true,
    this.deny = true,
  });

  final String text;
  final ValueChanged<bool>? onDecision;
  final bool allow;
  final bool deny;

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final active = validApprovalInstruction(text) ? onDecision : null;
    return Row(
      spacing: 8,
      children: [
        if (allow)
          Expanded(
            child: FilledButton(
              style: FilledButton.styleFrom(
                minimumSize: const Size(48, 48),
                padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 8),
              ),
              onPressed: active == null ? null : () => active(true),
              child: Text(t('mobile.allow'), textAlign: TextAlign.center),
            ),
          ),
        if (deny)
          Expanded(
            child: OutlinedButton(
              style: OutlinedButton.styleFrom(
                minimumSize: const Size(48, 48),
                padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 8),
                foregroundColor: AppTokens.of(context).destructive,
              ),
              onPressed: active == null ? null : () => active(false),
              child: Text(t('mobile.deny'), textAlign: TextAlign.center),
            ),
          ),
      ],
    );
  }
}

class ApprovalInstructionField extends StatelessWidget {
  const ApprovalInstructionField({
    super.key,
    required this.text,
    required this.onChanged,
  });

  final String text;
  final ValueChanged<String>? onChanged;

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    return TextFormField(
      initialValue: text,
      enabled: onChanged != null,
      minLines: 1,
      maxLines: 4,
      maxLength: approvalInstructionLimit,
      onChanged: onChanged,
      decoration: InputDecoration(
        labelText: t('conversations.decisionInstruction'),
        counterText: '',
        errorText: validApprovalInstruction(text)
            ? null
            : t('mobile.messageInvalid'),
        errorMaxLines: 3,
      ),
    );
  }
}
