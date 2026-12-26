import 'dart:convert';
import 'dart:io';

void main(List<String> args) {
  final root = File.fromUri(Platform.script).parent.parent.parent;
  applyBrand(
    root,
    args.isEmpty ? Directory('${root.path}/brand') : Directory(args.single),
    helper: File.fromUri(Platform.script.resolve('images.mjs')).path,
  );
}

void applyBrand(
  Directory root,
  Directory source, {
  String helper = 'tool/brand/images.mjs',
}) {
  final config =
      jsonDecode(File('${source.path}/brand.json').readAsStringSync()) as Map;
  String field(String key, String pattern) {
    final value = config[key];
    if (value is! String || !RegExp(pattern).hasMatch(value)) {
      throw FormatException('Invalid $key');
    }
    return value;
  }

  final id = field(
    'applicationId',
    r'^[A-Za-z][A-Za-z0-9]*(\.[A-Za-z][A-Za-z0-9]*)+$',
  );
  final scheme = field('deepLinkScheme', r'^[a-z][a-z0-9+.\-]*$');
  final name = field('displayName', r'^[^\x00-\x1f"$\\]+$');
  if (name.trim().isEmpty || name.contains('//')) {
    throw FormatException('Invalid displayName');
  }
  final url = field('updateUrl', r'^https://[^\s"$\\]+$');
  if (Uri.parse(url).host.isEmpty) throw FormatException('Invalid updateUrl');
  final images = Process.runSync('node', [
    helper,
    root.absolute.path,
    for (final key in ['icon', 'splash'])
      File('${source.path}/${field(key, r"^.+\.png$")}').absolute.path,
  ]);
  if (images.exitCode != 0) throw StateError(images.stderr.toString());

  void write(String path, String data) {
    final file = File('${root.path}/brand/generated/$path');
    file.parent.createSync(recursive: true);
    file.writeAsStringSync(data);
  }

  String xml(String value) => const HtmlEscape(
    HtmlEscapeMode.element,
  ).convert(value.replaceAll("'", r"\'"));
  write('brand.properties', 'applicationId=$id\ndeepLinkScheme=$scheme\n');
  write('res/values/strings.xml', '''<?xml version="1.0" encoding="utf-8"?>
<resources>
    <string name="app_name" translatable="false" formatted="false">"${xml(name)}"</string>
    <string name="update_url" translatable="false" formatted="false">"${xml(url)}"</string>
</resources>
''');
  // An empty expansion prevents xcconfig from treating URL slashes as comments.
  write('Brand.xcconfig', '''CLIENT_ID = $id
CLIENT_NAME = $name
CLIENT_SCHEME = $scheme
CLIENT_UPDATE_URL = ${url.replaceAll('//', r'/$()/')}
''');
}
