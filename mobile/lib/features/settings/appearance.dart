import 'dart:io';

import 'package:flutter/material.dart';

import '../../contracts/routes.dart';
import '../../core/design/design.dart';

const defaultNavigationOrder = [
  Routes.inbox,
  Routes.conversations,
  Routes.collaboration,
  Routes.workflow,
  Routes.hosts,
  Routes.files,
  Routes.knowledge,
  Routes.alerts,
];

class NavigationLayout {
  NavigationLayout._(this._order, this.entries);
  final List<String> _order;
  final List<String> entries;
  List<String> get bottom => [...entries.take(4), Routes.more];
  List<String> get overflow => entries.skip(4).toList();

  /// Move among visible entries only. Hidden destinations keep their slots.
  List<String> move(int from, int to) {
    final visible = entries.toList();
    visible.insert(to, visible.removeAt(from));
    var index = 0;
    return [
      for (final id in _order)
        if (entries.contains(id)) visible[index++] else id,
    ];
  }
}

NavigationLayout navigationLayout(
  Iterable<String> saved,
  Iterable<String> available,
) {
  final order = <String>{
    ...saved.where(defaultNavigationOrder.contains),
    ...defaultNavigationOrder,
  };
  final allowed = available.toSet();
  return NavigationLayout._(
    order.toList(),
    List.unmodifiable(order.where(allowed.contains)),
  );
}

class AppearanceScreen extends StatelessWidget {
  const AppearanceScreen({
    super.key,
    required this.controller,
    required this.tabs,
  });
  final ThemeController controller;
  final List<AppTab> tabs;

  @override
  Widget build(BuildContext context) => AppScaffold(
    body: ListenableBuilder(
      listenable: controller,
      builder: (context, _) {
        final t = AppStrings.of(context).t;
        final tabsById = {
          for (final tab in tabs)
            if (tab.available && tab.permitted) tab.id: tab,
        };
        final layout = navigationLayout(controller.order, tabsById.keys);
        Future<void> save({
          AppStyle? style,
          ThemeMode? mode,
          List<String>? order,
        }) async {
          try {
            await controller.update(style: style, mode: mode, order: order);
          } on FileSystemException {
            if (context.mounted) {
              Toast.show(context, t('mobile.appearanceSaveFailed'));
            }
          }
        }

        void move(int from, int to) {
          if (from != to) save(order: layout.move(from, to));
        }

        final p = AppTokens.of(context);
        return ReorderableListView.builder(
          padding: const EdgeInsets.fromLTRB(12, 8, 12, 24),
          buildDefaultDragHandles: false,
          header: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  if (Navigator.canPop(context)) const BackButton(),
                  Expanded(
                    child: Semantics(
                      header: true,
                      child: Text(
                        t('theme.appearance'),
                        style: Theme.of(context).textTheme.headlineSmall,
                      ),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              AppCard(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 8,
                  children: [
                    Text(t('theme.label'), style: AppType.title),
                    SegmentedControl<AppStyle>(
                      options: {
                        for (final style in AppStyle.values)
                          style: t('theme.${style.name}'),
                      },
                      value: controller.style,
                      onChanged: (style) => save(style: style),
                    ),
                    const Divider(),
                    Text(t('mobile.appearanceMode'), style: AppType.title),
                    SegmentedControl<ThemeMode>(
                      options: {
                        for (final mode in ThemeMode.values)
                          mode: t('mobile.${mode.name}'),
                      },
                      value: controller.mode,
                      onChanged: (mode) => save(mode: mode),
                    ),
                  ],
                ),
              ),
              const SizedBox(height: 16),
              Text(t('mobile.navigationOrder'), style: AppType.title),
              if (layout.entries.isNotEmpty)
                Text(
                  t('mobile.navigationHint'),
                  style: AppType.subtitle.copyWith(color: p.mutedForeground),
                ),
              const SizedBox(height: 8),
            ],
          ),
          itemCount: layout.entries.length,
          onReorderItem: move,
          itemBuilder: (context, index) {
            final tab = tabsById[layout.entries[index]]!;
            final args = {'name': tab.label};
            final actions = Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                IconButton(
                  tooltip: t('mobile.moveUp', args),
                  onPressed: index == 0 ? null : () => move(index, index - 1),
                  icon: const Icon(Icons.arrow_upward),
                ),
                IconButton(
                  tooltip: t('mobile.moveDown', args),
                  onPressed: index + 1 == layout.entries.length
                      ? null
                      : () => move(index, index + 1),
                  icon: const Icon(Icons.arrow_downward),
                ),
                ReorderableDragStartListener(
                  index: index,
                  child: const SizedBox.square(
                    dimension: 48,
                    child: Icon(Icons.drag_handle),
                  ),
                ),
              ],
            );
            final name = Row(
              children: [
                Icon(tab.icon, size: 20),
                const SizedBox(width: 8),
                Expanded(child: Text(tab.label, style: AppType.title)),
              ],
            );
            return Material(
              key: ValueKey(tab.id),
              color: p.card,
              child: Column(
                children: [
                  Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 8,
                      vertical: 4,
                    ),
                    child: LayoutBuilder(
                      builder: (context, c) =>
                          c.maxWidth <
                              MediaQuery.textScalerOf(context).scale(300)
                          ? Column(
                              crossAxisAlignment: CrossAxisAlignment.end,
                              children: [name, actions],
                            )
                          : Row(
                              children: [
                                Expanded(child: name),
                                actions,
                              ],
                            ),
                    ),
                  ),
                  const Divider(),
                ],
              ),
            );
          },
          footer: Padding(
            padding: const EdgeInsets.only(top: 12),
            child: OutlinedButton(
              onPressed: controller.order.isEmpty
                  ? null
                  : () => save(order: const []),
              child: Text(
                t('mobile.restoreOrder'),
                textAlign: TextAlign.center,
              ),
            ),
          ),
        );
      },
    ),
  );
}
