import 'dart:io';
import 'dart:math';
import 'output.dart';

String resolve(
  String value,
  Map<String, String> vars, [
  Set<String> stack = const {},
]) {
  return value.replaceAllMapped(RegExp(r'var\(\s*--([\w-]+)\s*\)'), (m) {
    final name = m[1]!;
    if (stack.contains(name) || !vars.containsKey(name)) {
      throw FormatException('Invalid variable --$name in $stack');
    }
    return resolve(vars[name]!, vars, {...stack, name});
  });
}

int color(String css) {
  if (RegExp(r'^#[\da-fA-F]{6}$').hasMatch(css)) {
    return 0xff000000 | int.parse(css.substring(1), radix: 16);
  }
  final match = RegExp(r'^oklch\(([^)]+)\)$').firstMatch(css);
  if (match == null) throw FormatException('Unsupported color $css');
  final values = match[1]!.split('/').map((v) => v.trim()).toList();
  final channels = values.first.split(RegExp(r'\s+'));
  if (channels.length != 3 || values.length > 2) throw FormatException(css);
  double unit(String v) => v.endsWith('%')
      ? double.parse(v.substring(0, v.length - 1)) / 100
      : double.parse(v);
  final light = unit(channels[0]),
      chroma = double.parse(channels[1]),
      hue = double.parse(channels[2].replaceFirst('deg', '')) * pi / 180;
  final a = chroma * cos(hue), b = chroma * sin(hue);
  // OKLab to linear sRGB, then transfer and clip to display gamut.
  double cube(double x) => x * x * x;
  final l = cube(light + .3963377774 * a + .2158037573 * b);
  final m = cube(light - .1055613458 * a - .0638541728 * b);
  final s = cube(light - .0894841775 * a - 1.291485548 * b);
  int byte(num v) => (v.clamp(0, 1) * 255).round();
  int rgb(double x) =>
      byte(x <= .0031308 ? 12.92 * x : 1.055 * pow(x, 1 / 2.4) - .055);
  return byte(values.length == 2 ? unit(values.last) : 1) << 24 |
      rgb(4.0767416621 * l - 3.3077115913 * m + .2309699292 * s) << 16 |
      rgb(-1.2684380046 * l + 2.6097574011 * m - .3413193965 * s) << 8 |
      rgb(-.0041960863 * l - .7034186147 * m + 1.707614701 * s);
}

double pixels(String value) {
  final product = RegExp(
    r'^calc\(([\d.]+(?:rem|px))\s*\*\s*([\d.]+)\)$',
  ).firstMatch(value);
  if (product != null) return pixels(product[1]!) * double.parse(product[2]!);
  final size = RegExp(r'^([\d.]+)(rem|px)$').firstMatch(value);
  if (size == null) throw FormatException(value);
  return double.parse(size[1]!) * (size[2] == 'rem' ? 16 : 1);
}

String read(String path) => File(
  '../src/$path.css',
).readAsStringSync().replaceAll(RegExp(r'/\*.*?\*/', dotAll: true), '');
Map<String, String> variables(String css, String selector) {
  final result = <String, String>{};
  for (final block in RegExp(r'([^{}]+)\{([^{}]*)\}').allMatches(css)) {
    if (block[1]!.trim() != selector) continue;
    for (final m in RegExp(r'--([\w-]+):\s*([^;]+);').allMatches(block[2]!)) {
      result[m[1]!] = m[2]!.trim();
    }
  }
  return result;
}

void main(List<String> args) {
  final style = read('style');
  final modern = read('shared/theme/themes');
  final neoBrutalism =
      read('shared/theme/raft/tokens.generated') +
      read('shared/theme/raft/theme');
  final result = StringBuffer("const palettes = <String,Map<String,num>>{\n");
  for (final name in ['modern', 'neoBrutalism']) {
    final css = name == 'modern' ? modern : neoBrutalism;
    final selector = '[data-theme="$name"]';
    for (final dark in [false, true]) {
      final vars = {
        ...variables(style, ':root'),
        if (dark) ...variables(style, '.dark'),
        'radius-md': RegExp(r'--radius-md:\s*([^;]+);').firstMatch(style)![1]!,
        ...variables(css, selector),
        if (dark) ...variables(css, '$selector.dark'),
        if (name == 'neoBrutalism') ...variables(css, '$selector:root'),
      };
      result.writeln("'$name.${dark ? 'dark' : 'light'}':{");
      for (final key in [
        'background',
        'foreground',
        'card',
        'primary',
        'primary-foreground',
        'muted',
        'muted-foreground',
        'border',
        'input',
        'ring',
        'success',
        'warning',
        'destructive',
        'destructive-foreground',
        'accent',
        'accent-foreground',
      ]) {
        final hex = color(
          resolve('var(--$key)', vars),
        ).toRadixString(16).padLeft(8, '0');
        result.writeln("'$key': 0x$hex,");
      }
      for (final key in ['radius', 'button-radius', 'border-width']) {
        result.writeln("'$key': ${pixels(resolve('var(--$key)', vars))},");
      }
      result.writeln('},');
    }
  }
  output(args, 'design/generated/theme.dart', '$result};');
}
