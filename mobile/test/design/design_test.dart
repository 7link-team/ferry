import 'dart:io';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/core/design/design.dart';
import '../../tool/generate/theme.dart' as theme;
import '../../tool/generate/l10n.dart' as strings;

void expectInvalid(void Function() operation, String detail) {
  String? failure;
  try {
    operation();
  } on FormatException catch (error) {
    failure = error.message;
  }
  expect(
    failure?.contains(detail),
    true,
    reason: 'Expected $detail, got $failure',
  );
}

void main() {
  test('CSS resolves aliases, alpha, sRGB and cycles', () {
    expect(theme.color('oklch(0.627955 0.25768 29.234 / 0.5)'), 0x80ff0000);
    expect(
      theme.resolve('var(--a)', {'a': 'var(--b)', 'b': '#123456'}),
      '#123456',
    );
    expectInvalid(
      () => theme.resolve('var(--a)', {'a': 'var(--a)'}),
      'Invalid variable --a',
    );
  });
  test(
    'generation is current and rejects incomplete or inconsistent messages',
    () {
      theme.main(['--check']);
      strings.main(['--check']);
      expectInvalid(() => strings.validate('k', ['x']), 'six translations');
      expectInvalid(
        () => strings.validate('k', [...List.filled(5, '{{x}}'), '{{y}}']),
        'ms-MY',
      );
      expectInvalid(
        () => strings.validate('k', List.filled(6, '')),
        'missing en-US',
      );
      expect(AppStrings(const Locale('zh', 'TW')).t('common.retry'), '重試');
      expect(
        AppStrings(
          const Locale('ms', 'MY'),
        ).t('mobile.waitingFor', {'name': 'Ana'}),
        'Menunggu tindakan Ana',
      );
    },
  );
  test('concurrent appearance updates survive restart', () async {
    final dir = await Directory.systemTemp.createTemp();
    try {
      final file = File('${dir.path}/theme.json');
      final controller = await ThemeController.load(file);
      await Future.wait([
        controller.update(style: AppStyle.neoBrutalism),
        controller.update(mode: ThemeMode.dark),
      ]);
      final restored = await ThemeController.load(file);
      expect(restored.style, AppStyle.neoBrutalism);
      expect(restored.mode, ThemeMode.dark);
      await file.writeAsString('{');
      expect((await ThemeController.load(file)).mode, ThemeMode.system);
    } finally {
      await dir.delete(recursive: true);
    }
  });
  for (final style in AppStyle.values) {
    for (final brightness in Brightness.values) {
      test('$style $brightness typography and fallbacks', () {
        final data = buildTheme(style, brightness);
        final tokens = data.extension<AppTokens>()!;
        final (body, mono) = switch (style) {
          AppStyle.modern => ('Inter', 'Geist Mono'),
          AppStyle.neoBrutalism => ('Space Grotesk', 'Space Mono'),
        };
        for (final face in [
          data.textTheme.bodyLarge!,
          data.textTheme.labelLarge!,
          data.appBarTheme.titleTextStyle!,
        ]) {
          expect(face.fontFamily, body);
          expect(face.fontFamilyFallback, tokens.typography.bodyFallback);
        }
        expect(tokens.typography.mono.fontFamily, mono);
        expect(
          tokens.typography.mono.fontFamilyFallback,
          contains('monospace'),
        );
        expect(tokens.copyWith().typography, tokens.typography);
      });
      test('$style $brightness text and control contrast', () {
        final themeData = buildTheme(style, brightness);
        final scheme = themeData.colorScheme;
        final p = themeData.extension<AppTokens>()!;
        void check(Color ink, Color ground, double minimum) {
          final a = Color.alphaBlend(ink, ground).computeLuminance() + .05;
          final b = ground.computeLuminance() + .05;
          expect(
            (a > b ? a / b : b / a) >= minimum,
            true,
            reason: '$ink on $ground',
          );
        }

        final surfaces = {
          scheme.surface,
          scheme.surfaceContainerLow,
          themeData.cardTheme.color!,
          themeData.bottomSheetTheme.backgroundColor!,
        };
        if (style == AppStyle.modern) expect(surfaces.length, 4);
        for (final surface in {
          ...surfaces,
          p.muted,
          Color.alphaBlend(p.accent, p.background),
        }) {
          for (final text in [
            scheme.onSurface,
            scheme.onSurfaceVariant,
            scheme.error,
            p.success,
            p.warning,
          ]) {
            check(text, surface, 4.5);
          }
          check(
            themeData.inputDecorationTheme.enabledBorder!.borderSide.color,
            surface,
            3,
          );
          check(
            themeData.inputDecorationTheme.focusedBorder!.borderSide.color,
            surface,
            3,
          );
          check(
            themeData.outlinedButtonTheme.style!.side!.resolve({})!.color,
            surface,
            3,
          );
          check(
            themeData.filledButtonTheme.style!.side!.resolve({})!.color,
            surface,
            3,
          );
        }
        for (final ink in [p.success, p.warning, p.destructive]) {
          check(ink, p.statusTint(ink), 4.5);
          check(p.foreground, p.statusTint(ink), 4.5);
        }
        check(p.accentForeground, Color.alphaBlend(p.accent, p.card), 4.5);
        check(scheme.onPrimary, scheme.primary, 4.5);
        check(scheme.onError, scheme.error, 4.5);
      });
      testWidgets('$style $brightness 320px 200% Malay', (tester) async {
        tester.view.devicePixelRatio = 1;
        tester.view.physicalSize = const Size(320, 700);
        try {
          final data = buildTheme(style, brightness);
          expect(data.brightness, brightness);
          final tokens = data.extension<AppTokens>()!;
          expect(tokens.radius, 10);
          expect(tokens.buttonRadius, 8);
          if (style == AppStyle.modern) {
            expect(
              tokens.background.toARGB32(),
              brightness == Brightness.dark ? 0xff0a0a0a : 0xfffafafa,
            );
          } else {
            expect(tokens.primary.toARGB32(), 0xffff99c3);
            expect(tokens.primary.r > tokens.primary.b, true);
          }
          var count = 0;
          final t = AppStrings(const Locale('ms', 'MY')).t;
          final label = t('mobile.expired');
          await tester.pumpWidget(
            MaterialApp(
              theme: data,
              home: MediaQuery(
                data: const MediaQueryData(
                  size: Size(320, 700),
                  textScaler: TextScaler.linear(2),
                ),
                child: AppScaffold(
                  tabs: [
                    for (final id in [
                      'inbox',
                      'conversations',
                      'collaboration',
                      'workflow',
                      'more',
                      'hidden',
                      'denied',
                    ])
                      AppTab(
                        id: id,
                        label: id == 'hidden' || id == 'denied'
                            ? id
                            : t('mobile.$id'),
                        icon: Icons.home,
                        available: id != 'hidden',
                        permitted: id != 'denied',
                      ),
                  ],
                  selectedTab: 'inbox',
                  onTabSelected: (_) => count++,
                  body: SingleChildScrollView(
                    child: Column(
                      children: [
                        AppCard(
                          child: ListRow(
                            title: label,
                            subtitle: label,
                            time: '23:59',
                            trailing: StatusLabel(
                              icon: Icons.info,
                              label: label,
                            ),
                          ),
                        ),
                        AppButton(
                          label: label,
                          onPressed: () => count++,
                          loading: true,
                        ),
                        TextInput(label: label),
                        const Skeleton(),
                        const ConnectionBanner(
                          status: ConnectionStatus.offline,
                        ),
                        SegmentedControl<int>(
                          options: {1: label, 2: label},
                          value: 1,
                          onChanged: (_) => count++,
                        ),
                        EmptyState(title: label),
                        ErrorState(message: label, onRetry: () => count++),
                      ],
                    ),
                  ),
                ),
              ),
            ),
          );
          expect(find.text('hidden'), findsNothing);
          expect(find.text('denied'), findsNothing);
          final segment = find.byType(OutlinedButton).first;
          final button = tester.widget<OutlinedButton>(segment);
          expect(button.style!.side!.resolve({})!.color, tokens.input);
          final time = tester.widget<Text>(find.text('23:59'));
          expect(time.style!.fontFamily, tokens.typography.mono.fontFamily);
          expect(tester.takeException(), null);
          await tester.ensureVisible(find.byType(AppButton).last);
          await tester.pumpAndSettle();
          await tester.tap(find.byType(AppButton).last);
          expect(count, 1);
          expect(
            tester.getSize(find.byType(AppButton).last).height >= 44,
            true,
          );
          expect(tester.takeException(), null);
        } finally {
          tester.view.reset();
        }
      });
      testWidgets('$style $brightness 201 rows at 320px and double text', (
        tester,
      ) async {
        tester.view.devicePixelRatio = 1;
        tester.view.physicalSize = const Size(320, 700);
        addTearDown(tester.view.reset);
        final label = const AppStrings(Locale('ms', 'MY')).t('common.retry');
        var taps = 0;
        await tester.pumpWidget(
          MaterialApp(
            theme: buildTheme(style, brightness),
            home: MediaQuery(
              data: const MediaQueryData(
                size: Size(320, 700),
                textScaler: TextScaler.linear(2),
              ),
              child: AppScaffold(
                body: ListView.builder(
                  itemCount: 201,
                  itemBuilder: (_, index) => ListRow(
                    title: index == 200 ? 'W' * 120 : 'Item $index',
                    trailing: index == 200
                        ? AppButton(label: label, onPressed: () => taps++)
                        : null,
                  ),
                ),
              ),
            ),
          ),
        );
        expect(find.byType(AppButton), findsNothing);
        await tester.scrollUntilVisible(
          find.byType(AppButton),
          550,
          maxScrolls: 100,
        );
        await tester.pumpAndSettle();
        final action = find.byType(AppButton);
        expect(find.bySemanticsLabel(label), findsOneWidget);
        final rect = tester.getRect(action);
        expect(rect.width, greaterThanOrEqualTo(44));
        expect(rect.height, greaterThanOrEqualTo(44));
        expect(rect.left, greaterThanOrEqualTo(0));
        expect(rect.right, lessThanOrEqualTo(320));
        await tester.tap(action);
        expect(taps, 1);
        expect(tester.takeException(), isNull);
      });
    }
  }
  testWidgets('drag sheet from half to full', (tester) async {
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Builder(
            builder: (context) => TextButton(
              onPressed: () => AppSheet.show<void>(
                context,
                child: const SizedBox(height: 900),
              ),
              child: const Text('open'),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    final sheet = find.byType(SingleChildScrollView);
    final h = tester.getSize(sheet).height;
    await tester.drag(sheet, const Offset(0, -350));
    await tester.pumpAndSettle();
    expect(tester.getSize(sheet).height > h * 1.8, true);
  });
}
