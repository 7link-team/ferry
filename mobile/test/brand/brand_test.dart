import 'dart:convert';
import 'dart:io';
import 'package:flutter_test/flutter_test.dart';
import '../../tool/brand/apply.dart';
import '../../tool/brand/check.dart';

void main() {
  final neutral =
      jsonDecode(File('brand/test/brand.json').readAsStringSync()) as Map;
  late Directory root;
  File file(String path) => File('${root.path}/$path');
  setUp(() {
    root = Directory.systemTemp.createTempSync('brand_test_');
  });
  tearDown(() => root.deleteSync(recursive: true));

  test('switching brands replaces both identities and images reproducibly', () {
    const catalog = 'ios/Runner/Assets.xcassets';
    for (final set in ['AppIcon.appiconset', 'LaunchImage.imageset']) {
      final path = '$catalog/$set/Contents.json';
      file(path).parent.createSync(recursive: true);
      File(path).copySync(file(path).path);
    }
    final icon = file('$catalog/AppIcon.appiconset/Icon-App-1024x1024@1x.png');
    final launcher = file(
      'android/app/src/main/res/mipmap-xxxhdpi/ic_launcher.png',
    );
    final splash = file('$catalog/LaunchImage.imageset/LaunchImage@3x.png');
    applyBrand(root, Directory('brand'));
    final before = [
      for (final f in [icon, launcher, splash]) f.readAsBytesSync(),
    ];
    applyBrand(root, Directory('brand/test'));
    final properties = file(
      'brand/generated/brand.properties',
    ).readAsStringSync();
    expect(
      properties,
      'applicationId=${neutral["applicationId"]}\ndeepLinkScheme=${neutral["deepLinkScheme"]}\n',
    );
    final strings = file(
      'brand/generated/res/values/strings.xml',
    ).readAsStringSync();
    expect(strings.contains(neutral['displayName'] as String), true);
    expect(strings.contains(neutral['updateUrl'] as String), true);
    final settings = file('brand/generated/Brand.xcconfig').readAsStringSync();
    for (final key in [
      'applicationId',
      'displayName',
      'deepLinkScheme',
      'updateUrl',
    ]) {
      expect(
        settings.replaceAll(r'/$()/', '//').contains(neutral[key] as String),
        true,
      );
    }
    for (final (i, f) in [icon, launcher, splash].indexed) {
      final bytes = f.readAsBytesSync();
      expect(base64Encode(bytes) != base64Encode(before[i]), true);
      expect(bytes.buffer.asByteData().getUint32(16), [1024, 192, 288][i]);
    }
    expect(icon.readAsBytesSync()[25], 2);
    const res = 'android/app/src/main/res';
    // The adaptive icon continues the corner colour of the test artwork.
    expect(
      file('$res/values/ic_launcher_background.xml').readAsStringSync(),
      contains('#183459'),
    );
    expect(
      file(
        '$res/mipmap-xxxhdpi/ic_launcher_foreground.png',
      ).readAsBytesSync().buffer.asByteData().getUint32(16),
      288,
    );
    Map<String, List<int>> snapshot() => {
      for (final f in root.listSync(recursive: true).whereType<File>())
        f.path: f.readAsBytesSync(),
    };
    final once = snapshot();
    applyBrand(root, Directory('brand/test'));
    expect(snapshot(), once);
    applyBrand(root, Directory('brand'));
    expect(icon.readAsBytesSync(), before.first);
  });

  test('invalid scheme rejected before any output', () {
    final config = jsonDecode(File('brand/test/brand.json').readAsStringSync());
    config['deepLinkScheme'] = 'x\nBAD=1';
    file('brand.json').writeAsStringSync(jsonEncode(config));
    try {
      applyBrand(root, root);
      throw StateError("Invalid scheme accepted");
    } on FormatException catch (error) {
      expect(error.message, "Invalid deepLinkScheme");
    }
    expect(root.listSync().length, 1);
  });

  test('only exact allowed paths can contain the configured brand', () {
    for (final path in [
      'brand/name',
      'lib/core/network/protocol_names.dart',
      'test/fixtures/data.json',
      'lib/contracts/api.dart',
      'test/brand/source.dart',
      'tool/brand/apply.dart',
    ]) {
      file(path)
        ..createSync(recursive: true)
        ..writeAsStringSync(
          'My${neutral['displayName'].toString().toUpperCase()}App',
        );
    }
    expect(
      violations(root, [neutral['displayName'] as String]).toList()..sort(),
      [
        'lib/contracts/api.dart',
        'test/brand/source.dart',
        'tool/brand/apply.dart',
      ],
    );
  });
}
