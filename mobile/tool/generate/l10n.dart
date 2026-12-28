import 'dart:convert';
import 'dart:io';
import 'output.dart';

const locales = ['en-US', 'zh-CN', 'zh-TW', 'ja-JP', 'ko-KR', 'ms-MY'];
const directory = '../src/shared/i18n/locales';
Map<String, dynamic> read(String path) =>
    jsonDecode(File(path).readAsStringSync()) as Map<String, dynamic>;

void validate(String key, List<dynamic> values) {
  if (values.length != locales.length) {
    throw FormatException('$key requires six translations');
  }
  String? signature;
  for (final (i, value) in values.indexed) {
    if (value is! String || value.trim().isEmpty) {
      throw FormatException('$key missing ${locales[i]}');
    }
    // These help texts demonstrate localized template syntax, not UI arguments.
    final text = switch (key) {
      'notifications.templateHelp' => value.replaceFirst(
        RegExp(r'{{(variable_name|变量名|變數名稱)}}'),
        '{{example}}',
      ),
      'workflow-domain.runJsonHelp' => value.replaceFirst(
        RegExp(r'{{\s*\$json\.[^{}]+}}'),
        '{{example}}',
      ),
      _ => value,
    };
    final names = RegExp(
      r'{{\s*([^{}]+?)\s*}}',
    ).allMatches(text).map((m) => m[1]!).toSet().toList()..sort();
    signature ??= jsonEncode(names);
    if (jsonEncode(names) != signature) {
      throw FormatException(
        '$key ${locales[i]}: expected $signature, got $names',
      );
    }
  }
}

// Deployment-specific web setup and administration help is not shipped.
const excluded = {
  'agents.permissionHelp',
  'common-domain.auth.setupMachineShareWarning',
  'holes.targetSchemeHelp',
  'holes.targetTlsInsecureHelp',
  'models.cliNativeOnly',
  'models.cliNativeHelp',
  'models.cliFormatHelp',
  'models.executionHostsHelp',
  'notifications.channelLanguageHelp',
  'resource-domain.market.verifiedHelp',
  'resource-domain.market.declaredHelp',
  'resource-domain.monitor.redisDisabled',
  'resource-domain.monitor.redisKeyspace',
  'resource-domain.runner.localSuffix',
  'resource-domain.wizard.yamlHelp',
  'resource-domain.fileTools.help',
  'security.tokensHelp',
  'workflow-domain.hostCommandHelp',
  'workflow-domain.hostPreviewHelp',
};

Map<String, dynamic> flatten(
  Map<String, dynamic> source, [
  String prefix = '',
]) => {
  for (final entry in source.entries)
    if (entry.value is Map<String, dynamic>)
      ...flatten(entry.value, '$prefix${entry.key}.')
    else
      '$prefix${entry.key}': entry.value,
};

void main(List<String> args) {
  final table = <String, List<dynamic>>{};
  void add(String key, List<dynamic> values) {
    validate(key, values);
    if (excluded.contains(key)) return;
    if (table.containsKey(key)) throw FormatException('Duplicate $key');
    table[key] = values;
  }

  void columns(String prefix, Map<String, dynamic> data) {
    final maps = [
      for (final locale in locales)
        flatten(data[locale] as Map<String, dynamic>),
    ];
    for (final key in maps.expand((m) => m.keys).toSet()) {
      add('$prefix$key', [for (final map in maps) map[key]]);
    }
  }

  columns('', {
    for (final locale in locales) locale: read('$directory/$locale.json'),
  });
  final zh = read('$directory/insight-zh.json');
  final files = Directory(
    directory,
  ).listSync().whereType<File>().where((f) => f.path.endsWith('.json'));
  for (final file in files) {
    final ns = file.uri.pathSegments.last.split('.').first;
    if (locales.contains(ns) || ns == 'insight-zh') continue;
    final data = read(file.path);
    if (data.keys.any(locales.contains)) {
      columns('$ns.', data);
    } else {
      for (final MapEntry(:key, :value) in data.entries) {
        final row = List<dynamic>.of(value as List);
        if (ns == 'insight-domain') {
          // Older entries use the Chinese source text itself as their key.
          final source = RegExp(r'[\u4e00-\u9fff]').hasMatch(key) ? key : null;
          row.insert(1, zh[key] ?? source);
        }
        // The import wizard has a deployment-specific trigger identifier.
        if (ns == 'pipeline-convert' &&
            key.startsWith('note.trigger') &&
            key != 'note.trigger') {
          validate('$ns.$key', row);
          continue;
        }
        add('$ns.$key', row);
      }
    }
  }
  read('l10n/mobile.json').forEach((key, v) => add('mobile.$key', v as List));
  String quote(Object value) => jsonEncode(value).replaceAll(r'$', r'\$');
  final buffer = StringBuffer('const messages = <String,List<String>>{\n');
  for (final key in table.keys.toList()..sort()) {
    buffer.writeln('${quote(key)}: ${quote(table[key]!)},');
  }
  output(args, 'l10n/generated/l10n.dart', '$buffer};');
}
