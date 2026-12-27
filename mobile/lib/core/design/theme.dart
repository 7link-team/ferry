import 'dart:convert';
import 'dart:io';
import 'dart:ui' show lerpDouble;
import 'package:flutter/material.dart';
import 'generated/theme.dart';

enum AppStyle {
  modern(AppType.modern),
  neoBrutalism(AppType.neoBrutalism);

  const AppStyle(this.typography);
  final AppType typography;
}

final class AppType {
  const AppType._(this.bodyFamily, this.bodyFallback, this.mono);
  static const modern = AppType._(
    'Inter',
    ['Inter Latin Extended'],
    TextStyle(
      fontFamily: 'Geist Mono',
      fontFamilyFallback: ['Geist Mono Latin Extended', 'monospace'],
    ),
  );
  static const neoBrutalism = AppType._(
    'Space Grotesk',
    [],
    TextStyle(fontFamily: 'Space Mono', fontFamilyFallback: ['monospace']),
  );

  final String bodyFamily;
  // Leave CJK glyph selection to the engine's locale-aware system fallback.
  final List<String> bodyFallback;
  final TextStyle mono;
  static const rowPadding = EdgeInsets.fromLTRB(12, 9, 12, 11);
  static const title = TextStyle(
    fontSize: 16,
    height: 21 / 16,
    fontWeight: FontWeight.w600,
  );
  static const subtitle = TextStyle(fontSize: 14, height: 19 / 14);
  static const time = TextStyle(fontSize: 13, height: 17 / 13);
  static const chat = TextStyle(fontSize: 17, height: 24 / 17);
  static const composer = TextStyle(fontSize: 16, height: 22 / 16);
}

class AppTokens extends ThemeExtension<AppTokens> {
  const AppTokens({
    this.typography = AppType.modern,
    required this.background,
    required this.foreground,
    required this.card,
    required this.primary,
    required this.primaryForeground,
    required this.muted,
    required this.mutedForeground,
    required this.border,
    required this.input,
    required this.ring,
    required this.success,
    required this.warning,
    required this.destructive,
    required this.destructiveForeground,
    required this.accent,
    required this.accentForeground,
    required this.radius,
    required this.buttonRadius,
    required this.borderWidth,
  });
  final AppType typography;
  final Color background;
  final Color foreground;
  final Color card;
  final Color primary;
  final Color primaryForeground;
  final Color muted;
  final Color mutedForeground;
  final Color border;
  final Color input;
  final Color ring;
  final Color success;
  final Color warning;
  final Color destructive;
  final Color destructiveForeground;
  final Color accent;
  final Color accentForeground;
  final double radius;
  final double buttonRadius;
  final double borderWidth;
  Color statusTint(Color ink) => Color.lerp(card, ink, .09)!;
  static AppTokens of(BuildContext context) =>
      Theme.of(context).extension<AppTokens>()!;
  factory AppTokens.fromPalette(
    Map<String, num> p, [
    AppType typography = AppType.modern,
  ]) => AppTokens(
    typography: typography,
    background: Color(p['background']!.toInt()),
    foreground: Color(p['foreground']!.toInt()),
    card: Color(p['card']!.toInt()),
    primary: Color(p['primary']!.toInt()),
    primaryForeground: Color(p['primary-foreground']!.toInt()),
    muted: Color(p['muted']!.toInt()),
    mutedForeground: Color(p['muted-foreground']!.toInt()),
    border: Color(p['border']!.toInt()),
    input: Color(p['input']!.toInt()),
    ring: Color(p['ring']!.toInt()),
    success: Color(p['success']!.toInt()),
    warning: Color(p['warning']!.toInt()),
    destructive: Color(p['destructive']!.toInt()),
    destructiveForeground: Color(p['destructive-foreground']!.toInt()),
    accent: Color(p['accent']!.toInt()),
    accentForeground: Color(p['accent-foreground']!.toInt()),
    radius: p['radius']!.toDouble(),
    buttonRadius: p['button-radius']!.toDouble(),
    borderWidth: p['border-width']!.toDouble(),
  );
  @override
  AppTokens copyWith({
    Color? background,
    Color? foreground,
    Color? card,
    Color? primary,
    Color? primaryForeground,
    Color? muted,
    Color? mutedForeground,
    Color? border,
    Color? input,
    Color? ring,
    Color? success,
    Color? warning,
    Color? destructive,
    Color? destructiveForeground,
    Color? accent,
    Color? accentForeground,
    double? radius,
    double? buttonRadius,
    double? borderWidth,
  }) => AppTokens(
    typography: typography,
    background: background ?? this.background,
    foreground: foreground ?? this.foreground,
    card: card ?? this.card,
    primary: primary ?? this.primary,
    primaryForeground: primaryForeground ?? this.primaryForeground,
    muted: muted ?? this.muted,
    mutedForeground: mutedForeground ?? this.mutedForeground,
    border: border ?? this.border,
    input: input ?? this.input,
    ring: ring ?? this.ring,
    success: success ?? this.success,
    warning: warning ?? this.warning,
    destructive: destructive ?? this.destructive,
    destructiveForeground: destructiveForeground ?? this.destructiveForeground,
    accent: accent ?? this.accent,
    accentForeground: accentForeground ?? this.accentForeground,
    radius: radius ?? this.radius,
    buttonRadius: buttonRadius ?? this.buttonRadius,
    borderWidth: borderWidth ?? this.borderWidth,
  );
  @override
  AppTokens lerp(AppTokens? other, double t) {
    if (other == null) return this;
    return AppTokens(
      typography: t < .5 ? typography : other.typography,
      background: Color.lerp(background, other.background, t)!,
      foreground: Color.lerp(foreground, other.foreground, t)!,
      card: Color.lerp(card, other.card, t)!,
      primary: Color.lerp(primary, other.primary, t)!,
      primaryForeground: Color.lerp(
        primaryForeground,
        other.primaryForeground,
        t,
      )!,
      muted: Color.lerp(muted, other.muted, t)!,
      mutedForeground: Color.lerp(mutedForeground, other.mutedForeground, t)!,
      border: Color.lerp(border, other.border, t)!,
      input: Color.lerp(input, other.input, t)!,
      ring: Color.lerp(ring, other.ring, t)!,
      success: Color.lerp(success, other.success, t)!,
      warning: Color.lerp(warning, other.warning, t)!,
      destructive: Color.lerp(destructive, other.destructive, t)!,
      destructiveForeground: Color.lerp(
        destructiveForeground,
        other.destructiveForeground,
        t,
      )!,
      accent: Color.lerp(accent, other.accent, t)!,
      accentForeground: Color.lerp(
        accentForeground,
        other.accentForeground,
        t,
      )!,
      radius: lerpDouble(radius, other.radius, t)!,
      buttonRadius: lerpDouble(buttonRadius, other.buttonRadius, t)!,
      borderWidth: lerpDouble(borderWidth, other.borderWidth, t)!,
    );
  }
}

// Mobile surface hierarchy and legibility adjustments over generated web tokens.
AppTokens _mobileTokens(AppStyle style, Brightness brightness) {
  final base = AppTokens.fromPalette(
    palettes['${style.name}.${brightness.name}']!,
    style.typography,
  );
  final dark = brightness == Brightness.dark;
  final modern = style == AppStyle.modern;
  Color ink(Color color) => Color.lerp(
    color,
    base.foreground,
    dark
        ? .12
        : modern
        ? .42
        : .58,
  )!;
  final edge = Color.lerp(base.background, base.foreground, .53)!;
  return base.copyWith(
    mutedForeground: modern
        ? Color.lerp(base.background, base.foreground, .69)
        : null,
    input: modern ? edge : null,
    ring: modern ? base.primary : null,
    borderWidth: modern ? 0 : null,
    success: ink(base.success),
    warning: ink(base.warning),
    destructive: ink(base.destructive),
    destructiveForeground: dark ? base.background : base.card,
    accent: modern ? Color.lerp(base.background, base.foreground, .09) : null,
  );
}

ThemeData buildTheme(AppStyle style, Brightness brightness) {
  final p = _mobileTokens(style, brightness);
  final modern = style == AppStyle.modern;
  final dark = brightness == Brightness.dark;
  final panel = modern
      ? Color.lerp(p.background, p.foreground, dark ? .03 : .04)!
      : p.card;
  final sheet = modern
      ? Color.lerp(p.background, p.foreground, dark ? .085 : .016)!
      : p.card;
  final scheme =
      ColorScheme.fromSeed(
        seedColor: p.primary,
        brightness: brightness,
      ).copyWith(
        primary: p.primary,
        onPrimary: p.primaryForeground,
        primaryContainer: p.accent,
        onPrimaryContainer: p.accentForeground,
        secondary: p.muted,
        onSecondary: p.foreground,
        surface: p.background,
        surfaceContainerLow: panel,
        surfaceContainer: p.card,
        surfaceContainerHigh: sheet,
        surfaceTint: Colors.transparent,
        onSurface: p.foreground,
        surfaceContainerHighest: p.muted,
        onSurfaceVariant: p.mutedForeground,
        outline: p.input,
        outlineVariant: p.border,
        error: p.destructive,
        onError: p.destructiveForeground,
      );
  final base = ThemeData(
    fontFamily: p.typography.bodyFamily,
    fontFamilyFallback: p.typography.bodyFallback,
    colorScheme: scheme,
    extensions: [p],
    scaffoldBackgroundColor: p.background,
    dividerColor: p.border,
    dividerTheme: DividerThemeData(
      color: p.border,
      thickness: p.borderWidth,
      space: 1,
    ),
    bottomSheetTheme: BottomSheetThemeData(
      backgroundColor: sheet,
      modalBackgroundColor: sheet,
    ),
  );
  final shape = RoundedRectangleBorder(
    borderRadius: BorderRadius.circular(p.buttonRadius),
  );
  return base.copyWith(
    appBarTheme: AppBarThemeData(
      centerTitle: false,
      backgroundColor: p.card,
      foregroundColor: p.foreground,
      scrolledUnderElevation: 0,
      titleTextStyle: base.textTheme.titleMedium!
          .merge(AppType.title)
          .copyWith(fontSize: 17, color: p.foreground),
      shape: Border(
        bottom: BorderSide(color: p.border, width: p.borderWidth),
      ),
    ),
    textTheme: base.textTheme.copyWith(
      titleMedium: base.textTheme.titleMedium!.merge(AppType.title),
      bodyMedium: base.textTheme.bodyMedium!.merge(AppType.subtitle),
      bodyLarge: base.textTheme.bodyLarge!.merge(AppType.chat),
      bodySmall: base.textTheme.bodySmall!.merge(AppType.time),
    ),
    cardTheme: CardThemeData(
      elevation: 0,
      color: p.card,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(p.radius),
        side: BorderSide(color: p.border, width: p.borderWidth),
      ),
    ),
    filledButtonTheme: FilledButtonThemeData(
      style: FilledButton.styleFrom(shape: shape).copyWith(
        side: WidgetStateProperty.resolveWith(
          (states) => BorderSide(
            color: states.contains(WidgetState.disabled)
                ? p.border
                : modern
                ? p.primary
                : p.input,
          ),
        ),
      ),
    ),
    outlinedButtonTheme: OutlinedButtonThemeData(
      style: OutlinedButton.styleFrom(
        shape: shape,
        side: BorderSide(color: p.input),
        foregroundColor: p.foreground,
      ),
    ),
    textButtonTheme: TextButtonThemeData(
      style: TextButton.styleFrom(foregroundColor: p.foreground),
    ),
    inputDecorationTheme: InputDecorationThemeData(
      enabledBorder: OutlineInputBorder(
        borderRadius: BorderRadius.circular(p.buttonRadius),
        borderSide: BorderSide(color: p.input),
      ),
      border: OutlineInputBorder(
        borderRadius: shape.borderRadius.resolve(TextDirection.ltr),
      ),
      focusedBorder: OutlineInputBorder(
        borderRadius: BorderRadius.circular(p.buttonRadius),
        borderSide: BorderSide(color: p.ring, width: 2),
      ),
    ),
  );
}

typedef _Appearance = ({AppStyle style, ThemeMode mode, List<String> order});

class ThemeController extends ChangeNotifier {
  ThemeController._(this._file, this._current) : _saved = _current;
  final File _file;
  _Appearance _current, _saved;
  AppStyle get style => _current.style;
  ThemeMode get mode => _current.mode;
  List<String> get order => _current.order;
  int _revision = 0;
  Future<void> _pending = Future.value();
  bool _closed = false;

  static Future<ThemeController> load(File file) async {
    if (await file.exists()) {
      try {
        final data = jsonDecode(await file.readAsString());
        if (data is Map) {
          final style = AppStyle.values
              .where((v) => v.name == data['style'])
              .firstOrNull;
          final mode = ThemeMode.values
              .where((v) => v.name == data['mode'])
              .firstOrNull;
          return ThemeController._(file, (
            style: style ?? AppStyle.modern,
            mode: mode ?? ThemeMode.system,
            order: data['order'] is List
                ? List<String>.unmodifiable(
                    (data['order'] as List).whereType<String>(),
                  )
                : const <String>[],
          ));
        }
      } on FormatException {
        // Corrupt preferences can be replaced on the next explicit change.
      }
    }
    return ThemeController._(file, (
      style: AppStyle.modern,
      mode: ThemeMode.system,
      order: const <String>[],
    ));
  }

  Future<void> update({AppStyle? style, ThemeMode? mode, List<String>? order}) {
    final revision = ++_revision;
    final next = (
      style: style ?? this.style,
      mode: mode ?? this.mode,
      order: order == null ? this.order : List<String>.unmodifiable(order),
    );
    _current = next;
    final write = _pending.then((_) async {
      try {
        await _file.parent.create(recursive: true);
        final temp = File('${_file.path}.tmp');
        await temp.writeAsString(
          jsonEncode({
            'style': next.style.name,
            'mode': next.mode.name,
            'order': next.order,
          }),
          flush: true,
        );
        await temp.rename(_file.path);
        _saved = next;
      } on FileSystemException {
        // A later snapshot includes these choices and owns the final result.
        if (revision != _revision) return;
        _current = _saved;
        if (!_closed) notifyListeners();
        rethrow;
      }
    });
    // The caller receives this write's error. Later changes remain independent.
    _pending = write.catchError((Object _) {});
    if (!_closed) notifyListeners();
    return write;
  }

  @override
  void dispose() {
    _closed = true;
    super.dispose();
  }
}
