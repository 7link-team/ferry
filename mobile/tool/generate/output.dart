import 'dart:io';

void output(List<String> args, String path, String source) {
  if (args.isNotEmpty && (args.length != 1 || args.single != '--check')) {
    throw ArgumentError('Expected only --check');
  }
  final file = File('lib/core/$path');
  final data =
      '// AUTO-GENERATED. Run dart tool/generate/${path.split('/').last} from mobile/.\n// dart format off\n$source\n';
  if (args.isNotEmpty) {
    if (!file.existsSync() || file.readAsStringSync() != data) {
      throw StateError('Stale $file');
    }
  } else {
    file.parent.createSync(recursive: true);
    file.writeAsStringSync(data);
  }
}
