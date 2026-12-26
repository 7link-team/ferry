import 'package:flutter/widgets.dart';
import 'generated/l10n.dart';

class AppStrings {
  const AppStrings(this.locale);
  final Locale locale;
  static const supportedLocales = [
    Locale('en', 'US'),
    Locale('zh', 'CN'),
    Locale('zh', 'TW'),
    Locale('ja', 'JP'),
    Locale('ko', 'KR'),
    Locale('ms', 'MY'),
  ];
  static AppStrings of(BuildContext context) =>
      AppStrings(Localizations.localeOf(context));
  int get _index {
    if (locale.languageCode == 'zh') {
      return locale.scriptCode == 'Hant' ||
              const {'TW', 'HK', 'MO'}.contains(locale.countryCode)
          ? 2
          : 1;
    }
    final i = supportedLocales.indexWhere(
      (v) => v.languageCode == locale.languageCode,
    );
    return i < 0 ? 0 : i;
  }

  static final _argument = RegExp(r'{{\s*([^{}]+?)\s*}}');
  String t(String key, [Map<String, Object?> args = const {}]) {
    final row = messages[key];
    if (row == null)
      throw ArgumentError.value(key, 'key', 'Unknown translation');
    final value = row[_index];
    if (args.isEmpty) return value;
    return value.replaceAllMapped(
      _argument,
      (m) => args[m[1]]?.toString() ?? m[0]!,
    );
  }
}
