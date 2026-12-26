import 'package:flutter/widgets.dart';

import '../../contracts/api.dart';
import '../../core/design/design.dart' show AppStrings;

String requestFailure(
  BuildContext context,
  Object error, {
  bool probing = false,
}) {
  final t = AppStrings.of(context).t;
  if (error is! ApiException) return t('mobile.failed');
  if (error.message.isNotEmpty) return error.message;
  return t(switch (error.kind) {
    ApiErrorKind.network => 'mobile.cannotConnect',
    ApiErrorKind.timeout => 'mobile.timeout',
    ApiErrorKind.forbidden => 'mobile.forbidden',
    ApiErrorKind.unavailable => 'mobile.unavailable',
    ApiErrorKind.unauthorized => 'mobile.signInFailed',
    ApiErrorKind.invalid when probing => 'mobile.invalidAddress',
    _ => 'mobile.failed',
  });
}
