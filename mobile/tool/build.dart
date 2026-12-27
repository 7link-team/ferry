import 'dart:convert';
import 'dart:io';

String _version(String input) {
  final match = RegExp(
    r'^v?((0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})(?:-alpha|-beta)?)$',
  ).firstMatch(input);
  if (match == null ||
      match.groups([2, 3, 4]).any((v) => int.parse(v!) > 2147483647)) {
    throw const FormatException('Invalid client version');
  }
  return match[1]!;
}

List<String> buildArgs(
  List<String> args,
  String package,
  String cargo,
  Map<String, String> env, {
  String releases = '',
}) {
  final version = _version(package);
  final ref = env['GITHUB_REF'];
  if (_version(cargo) != version ||
      (ref != null &&
          ref.startsWith('refs/tags/') &&
          ref != 'refs/tags/v$version')) {
    throw const FormatException('Inconsistent release versions');
  }
  if (args.isEmpty ||
      !{'apk', 'ios', 'ipa', 'appbundle'}.contains(args.first) ||
      args.any(
        (a) =>
            a.startsWith('--build-name') ||
            a.startsWith('--build-number') ||
            a.startsWith('--dart-define') ||
            a.contains('CLIENT_VERSION') ||
            a == '--profile',
      ) ||
      args.contains('--debug') && args.contains('--release')) {
    throw const FormatException('Invalid or conflicting build arguments');
  }
  final number = args.contains('--debug')
      ? env['GITHUB_RUN_NUMBER'] ?? '1'
      : env['CLIENT_BUILD_NUMBER'];
  if (number == null ||
      !RegExp(r'^[1-9][0-9]{0,9}$').hasMatch(number) ||
      int.parse(number) > 2100000000 ||
      (args.first == 'ios' || args.first == 'ipa') && number.length > 4) {
    throw const FormatException('Missing or invalid native build number');
  }
  return [
    'build',
    ...args,
    '--dart-define=CLIENT_VERSION=$version',
    if (releases.isNotEmpty) '--dart-define=UPDATE_URL=$releases',
    '--build-name=${version.split('-').first}',
    '--build-number=$number',
  ];
}

Future<void> main(List<String> args) async {
  final package =
      jsonDecode(File('../package.json').readAsStringSync())['version']
          as String;
  final section = File('../Cargo.toml')
      .readAsStringSync()
      .split('[workspace.package]')
      .elementAt(1)
      .split(RegExp(r'^\s*\[', multiLine: true))
      .first;
  final cargo = RegExp(
    r'^version\s*=\s*"([^"]+)"\s*(?:#.*)?$',
    multiLine: true,
  ).allMatches(section).single[1]!;
  final releases =
      jsonDecode(File('brand/brand.json').readAsStringSync())['updateUrl']
          as String;
  final command = buildArgs(
    args,
    package,
    cargo,
    Platform.environment,
    releases: releases,
  );
  final child = await Process.start(
    Platform.isWindows ? 'flutter.bat' : 'flutter',
    command,
    mode: ProcessStartMode.inheritStdio,
  );
  exitCode = await child.exitCode;
}
