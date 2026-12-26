import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/routes.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/features/settings/appearance.dart';

class _Unwritable implements File {
  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
  @override
  Future<bool> exists() async => false;
  @override
  Directory get parent => throw const FileSystemException();
}

void main() {
  test(
    'fixed More, stale and duplicate ids, new entries and permission changes',
    () {
      const saved = [
        'missing',
        Routes.files,
        Routes.more,
        Routes.hosts,
        Routes.files,
        Routes.workflow,
      ];
      final available = defaultNavigationOrder.where(
        (id) => id != Routes.hosts,
      );
      final layout = navigationLayout(saved, available);
      expect(layout.bottom, [
        Routes.files,
        Routes.workflow,
        Routes.inbox,
        Routes.conversations,
        Routes.more,
      ]);
      expect(layout.overflow, [
        Routes.collaboration,
        Routes.knowledge,
        Routes.alerts,
      ]);
      expect(navigationLayout([], []).bottom, [Routes.more]);
      expect(navigationLayout([], defaultNavigationOrder).bottom, [
        Routes.inbox,
        Routes.conversations,
        Routes.collaboration,
        Routes.workflow,
        Routes.more,
      ]);
      final moved = layout.move(0, 2);
      expect(moved.take(4), [
        Routes.workflow,
        Routes.hosts,
        Routes.inbox,
        Routes.files,
      ]);
      expect(navigationLayout(moved, defaultNavigationOrder).bottom, [
        Routes.workflow,
        Routes.hosts,
        Routes.inbox,
        Routes.files,
        Routes.more,
      ]);
      expect(layout.bottom.first, Routes.files);
    },
  );
  test(
    'changes are immediate, persist together, and order resets independently',
    () async {
      final dir = await Directory.systemTemp.createTemp();
      try {
        final file = File('${dir.path}/preferences.json');
        final c = await ThemeController.load(file);
        expect(c.style, AppStyle.modern);
        final save = c.update(
          order: [Routes.alerts],
          style: AppStyle.neoBrutalism,
        );
        expect(c.order.first, Routes.alerts);
        expect(c.style, AppStyle.neoBrutalism);
        await Future.wait([save, c.update(mode: ThemeMode.dark)]);
        final restored = await ThemeController.load(file);
        expect(restored.order, [Routes.alerts]);
        expect(restored.mode, ThemeMode.dark);
        await restored.update(order: const []);
        final reset = await ThemeController.load(file);
        expect(
          navigationLayout(reset.order, defaultNavigationOrder).bottom.first,
          Routes.inbox,
        );
        expect(reset.style, AppStyle.neoBrutalism);
      } finally {
        await dir.delete(recursive: true);
      }
    },
  );
  testWidgets(
    '320px 200% Malay: controls reachable and failed writes roll back',
    (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(320, 640);
      try {
        final c = await ThemeController.load(_Unwritable());
        final changes = <List<String>>[];
        c.addListener(() => changes.add(c.order));
        const locale = Locale('ms', 'MY');
        final t = const AppStrings(locale).t;
        await tester.pumpWidget(
          MaterialApp(
            locale: locale,
            supportedLocales: AppStrings.supportedLocales,
            localizationsDelegates: GlobalMaterialLocalizations.delegates,
            theme: buildTheme(c.style, Brightness.light),
            home: MediaQuery(
              data: const MediaQueryData(
                size: Size(320, 640),
                textScaler: TextScaler.linear(2),
              ),
              child: AppearanceScreen(
                controller: c,
                tabs: [
                  for (final id in defaultNavigationOrder)
                    AppTab(
                      id: id,
                      label: '${t("mobile.appearance")} $id',
                      icon: Icons.home,
                      available: id != Routes.hosts,
                      permitted: true,
                    ),
                ],
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
        await tester.ensureVisible(find.text(t('theme.neoBrutalism')));
        await tester.tap(find.text(t('theme.neoBrutalism')));
        await tester.pumpAndSettle();
        expect(c.style, AppStyle.modern);
        expect(find.text(t('mobile.appearanceSaveFailed')), findsOneWidget);
        final down = find.byTooltip(
          t('mobile.moveDown', {
            'name': '${t("mobile.appearance")} ${Routes.inbox}',
          }),
        );
        await tester.scrollUntilVisible(
          down,
          150,
          scrollable: find.byType(Scrollable).first,
        );
        await tester.pumpAndSettle();
        // The tooltip wraps the painted button; the button itself is the touch target.
        final target = find.ancestor(
          of: down,
          matching: find.byType(IconButton),
        );
        expect(tester.getSize(target).height, greaterThanOrEqualTo(44));
        expect(tester.getSize(target).width, greaterThanOrEqualTo(44));
        await tester.tap(down);
        await tester.pumpAndSettle();
        expect(
          changes.any((order) => order.firstOrNull == Routes.conversations),
          true,
        );
        expect(c.order, const <String>[]);
        expect(find.byType(ReorderableDragStartListener), findsWidgets);
        expect(tester.takeException(), null);
      } finally {
        tester.view.reset();
      }
    },
  );
}
