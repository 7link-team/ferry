import 'dart:convert';
import 'dart:io';

void main() {
  final root = File.fromUri(Platform.script).parent.parent.parent;
  final config = jsonDecode(
    File('${root.path}/brand/brand.json').readAsStringSync(),
  );
  final files = Process.runSync(
    'git',
    ['ls-files', '--cached', '--others', '--exclude-standard', '-z', '--', '.'],
    workingDirectory: root.path,
    stdoutEncoding: utf8,
  );
  if (files.exitCode != 0) throw StateError(files.stderr.toString());
  final paths = (files.stdout as String)
      .split('\x00')
      .where((path) => path.isNotEmpty);
  for (final path in violations(root, [
    config['displayName'],
    config['applicationId'],
    config['deepLinkScheme'],
  ], paths)) {
    stderr.writeln('Brand reference outside allowlist: $path');
    exitCode = 1;
  }
}

Iterable<String> violations(
  Directory root,
  List<String> words, [
  Iterable<String>? paths,
]) sync* {
  final pattern = RegExp(
    words.map(RegExp.escape).join('|'),
    caseSensitive: false,
  );
  paths ??= root
      .listSync(recursive: true, followLinks: false)
      .whereType<File>()
      .map((f) => f.path.substring(root.path.length + 1).replaceAll('\\', '/'));
  for (final path in paths) {
    if (path.startsWith('brand/') ||
        path == 'lib/core/network/protocol_names.dart' ||
        path.startsWith('test/fixtures/')) {
      continue;
    }
    final file = File('${root.path}/$path');
    if (!file.existsSync()) continue;
    final bytes = file.readAsBytesSync();
    if (pattern.hasMatch(path) ||
        (!bytes.contains(0) &&
            pattern.hasMatch(utf8.decode(bytes, allowMalformed: true)))) {
      yield path;
    }
  }
}
