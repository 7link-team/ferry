import 'package:intl/intl.dart' show DateFormat;
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import '../l10n/l10n.dart';
import 'theme.dart';
export '../l10n/l10n.dart';
export 'theme.dart';

class AppTab {
  const AppTab({
    required this.id,
    required this.label,
    required this.icon,
    required this.available,
    required this.permitted,
  });
  final String id, label;
  final IconData icon;
  final bool available, permitted;
}

AppBar pageHeader(
  BuildContext context,
  String title, {
  String? subtitle,
  List<Widget> actions = const [],
  VoidCallback? onRefresh,
  bool showRefresh = false,
}) {
  final secondary = subtitle != null && subtitle.isNotEmpty;
  return AppBar(
    centerTitle: false,
    titleSpacing: 14,
    toolbarHeight: secondary
        ? MediaQuery.textScalerOf(context).scale(44).clamp(60, 104).toDouble()
        : 56,
    title: Tooltip(
      message: secondary ? '$title\n$subtitle' : title,
      excludeFromSemantics: true,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(
            title,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: AppType.title.copyWith(fontSize: 17),
          ),
          if (secondary)
            Text(
              subtitle,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: AppType.time.copyWith(
                color: Theme.of(context).colorScheme.onSurfaceVariant,
              ),
            ),
        ],
      ),
    ),
    actions: [
      if (showRefresh || onRefresh != null)
        IconButton(
          tooltip: AppStrings.of(context).t('common.refresh'),
          onPressed: onRefresh,
          icon: const Icon(Icons.refresh),
        ),
      ...actions,
    ],
  );
}

class AppScaffold extends StatelessWidget {
  const AppScaffold({
    super.key,
    required this.body,
    this.appBar,
    this.floatingActionButton,
    this.tabs = const [],
    this.selectedTab,
    this.onTabSelected,
  });
  final Widget body;
  final PreferredSizeWidget? appBar;
  final Widget? floatingActionButton;
  final List<AppTab> tabs;
  final String? selectedTab;
  final ValueChanged<String>? onTabSelected;

  @override
  Widget build(BuildContext context) {
    final visible = tabs
        .where((tab) => tab.available && tab.permitted)
        .toList();
    final limit = MediaQuery.sizeOf(context).width >= 768
        ? 720.0
        : double.infinity;
    return Scaffold(
      appBar: appBar,
      floatingActionButton: floatingActionButton,
      body: SafeArea(
        child: Align(
          alignment: Alignment.topCenter,
          child: Container(
            constraints: BoxConstraints(maxWidth: limit),
            width: double.infinity,
            child: body,
          ),
        ),
      ),
      bottomNavigationBar: visible.isEmpty
          ? null
          : SafeArea(
              top: false,
              child: Center(
                heightFactor: 1,
                child: ConstrainedBox(
                  constraints: BoxConstraints(
                    maxWidth: limit,
                    maxHeight: MediaQuery.sizeOf(context).height * .3,
                  ),
                  child: SingleChildScrollView(
                    primary: false,
                    child: LayoutBuilder(
                      builder: (context, c) {
                        final columns =
                            (c.maxWidth /
                                    MediaQuery.textScalerOf(context).scale(52))
                                .floor()
                                .clamp(1, visible.length);
                        return Wrap(
                          alignment: WrapAlignment.center,
                          children: [
                            for (final tab in visible)
                              SizedBox(
                                width: c.maxWidth / columns,
                                child: Semantics(
                                  selected: selectedTab == tab.id,
                                  button: true,
                                  child: InkWell(
                                    onTap: onTabSelected == null
                                        ? null
                                        : () => onTabSelected!(tab.id),
                                    child: Container(
                                      constraints: const BoxConstraints(
                                        minHeight: 48,
                                      ),
                                      padding: const EdgeInsets.symmetric(
                                        vertical: 6,
                                      ),
                                      child: Column(
                                        mainAxisSize: MainAxisSize.min,
                                        children: [
                                          Container(
                                            padding: const EdgeInsets.symmetric(
                                              horizontal: 10,
                                              vertical: 2,
                                            ),
                                            decoration: BoxDecoration(
                                              color: selectedTab == tab.id
                                                  ? Theme.of(context)
                                                        .colorScheme
                                                        .primaryContainer
                                                  : null,
                                              borderRadius:
                                                  BorderRadius.circular(20),
                                            ),
                                            child: Icon(
                                              tab.icon,
                                              size: 21,
                                              color: selectedTab == tab.id
                                                  ? Theme.of(
                                                      context,
                                                    ).colorScheme.onSurface
                                                  : Theme.of(context)
                                                        .colorScheme
                                                        .onSurfaceVariant,
                                            ),
                                          ),
                                          Padding(
                                            padding: const EdgeInsets.symmetric(
                                              horizontal: 2,
                                            ),
                                            child: FittedBox(
                                              fit: BoxFit.scaleDown,
                                              child: Text(
                                                tab.label,
                                                maxLines: 1,
                                                style: Theme.of(context)
                                                    .textTheme
                                                    .labelSmall
                                                    ?.copyWith(
                                                      fontWeight:
                                                          selectedTab == tab.id
                                                          ? FontWeight.w700
                                                          : FontWeight.w500,
                                                      letterSpacing: 0,
                                                    ),
                                              ),
                                            ),
                                          ),
                                        ],
                                      ),
                                    ),
                                  ),
                                ),
                              ),
                          ],
                        );
                      },
                    ),
                  ),
                ),
              ),
            ),
    );
  }
}

class StatusLabel extends StatelessWidget {
  const StatusLabel({
    super.key,
    required this.icon,
    required this.label,
    this.color,
  });
  final IconData icon;
  final String label;
  final Color? color;
  @override
  Widget build(BuildContext context) => Wrap(
    crossAxisAlignment: WrapCrossAlignment.center,
    spacing: 5,
    children: [
      Icon(icon, size: 16, color: color),
      Text(label, style: AppType.subtitle.copyWith(color: color)),
    ],
  );
}

class ListRow extends StatelessWidget {
  const ListRow({
    super.key,
    required this.title,
    this.subtitle,
    this.time,
    this.leading,
    this.trailing,
    this.onTap,
    this.onLongPress,
  });
  final String title;
  final String? subtitle, time;
  final Widget? leading, trailing;
  final VoidCallback? onTap, onLongPress;
  @override
  Widget build(BuildContext context) {
    final info = Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(title, style: AppType.title),
        if (subtitle != null)
          Text(
            subtitle!,
            style: AppType.subtitle.copyWith(
              color: Theme.of(context).colorScheme.onSurfaceVariant,
            ),
          ),
      ],
    );
    final end = Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.end,
      children: [
        if (time != null)
          Text(
            time!,
            style: AppType.time.merge(
              Theme.of(context).extension<AppTokens>()?.typography.mono,
            ),
          ),
        ?trailing,
      ],
    );
    final row = InkWell(
      onTap: onTap,
      child: Container(
        constraints: const BoxConstraints(minHeight: 44),
        padding: AppType.rowPadding,
        child: LayoutBuilder(
          builder: (context, c) {
            if (c.maxWidth < MediaQuery.textScalerOf(context).scale(230)) {
              return Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [?leading, info, end],
              );
            }
            return Row(
              spacing: 8,
              children: [
                if (leading != null)
                  ConstrainedBox(
                    constraints: BoxConstraints(maxWidth: c.maxWidth * .22),
                    child: leading,
                  ),
                Expanded(child: info),
                if (time != null || trailing != null)
                  ConstrainedBox(
                    constraints: BoxConstraints(maxWidth: c.maxWidth * .38),
                    child: end,
                  ),
              ],
            );
          },
        ),
      ),
    );
    if (onLongPress == null) return row;
    return Semantics(
      onLongPress: onLongPress,
      child: RawGestureDetector(
        excludeFromSemantics: true,
        gestures: {
          LongPressGestureRecognizer:
              GestureRecognizerFactoryWithHandlers<LongPressGestureRecognizer>(
                () => LongPressGestureRecognizer(
                  duration: const Duration(milliseconds: 400),
                ),
                (r) => r.onLongPress = onLongPress,
              ),
        },
        child: row,
      ),
    );
  }
}

class AppCard extends StatelessWidget {
  const AppCard({
    super.key,
    required this.child,
    this.padding = const EdgeInsets.all(12),
  });
  final Widget child;
  final EdgeInsetsGeometry padding;
  @override
  Widget build(BuildContext context) => Card(
    clipBehavior: Clip.antiAlias,
    child: Padding(padding: padding, child: child),
  );
}

class AppButton extends StatelessWidget {
  const AppButton({
    super.key,
    required this.label,
    required this.onPressed,
    this.icon,
    this.loading = false,
    this.secondary = false,
  });
  final String label;
  final VoidCallback? onPressed;
  final IconData? icon;
  final bool loading;

  /// Outlined, for everything beside the one main action.
  final bool secondary;
  @override
  Widget build(BuildContext context) => secondary
      ? OutlinedButton(
          onPressed: loading ? null : onPressed,
          style: OutlinedButton.styleFrom(
            minimumSize: const Size(44, 44),
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
          ),
          child: _content(context),
        )
      : FilledButton(
          onPressed: loading ? null : onPressed,
          style: FilledButton.styleFrom(
            minimumSize: const Size(44, 44),
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
          ),
          child: _content(context),
        );

  Widget _content(BuildContext context) => Wrap(
    alignment: WrapAlignment.center,
    crossAxisAlignment: WrapCrossAlignment.center,
    spacing: 6,
    children: [
      if (loading)
        Icon(
          Icons.hourglass_top,
          semanticLabel: AppStrings.of(context).t('common.loading'),
        )
      else if (icon != null)
        Icon(icon),
      Text(label, textAlign: TextAlign.center),
    ],
  );
}

class TextInput extends StatelessWidget {
  const TextInput({
    super.key,
    required this.label,
    this.controller,
    this.focusNode,
    this.hint,
    this.error,
    this.obscureText = false,
    this.enabled = true,
    this.keyboardType,
    this.textInputAction,
    this.onChanged,
    this.onSubmitted,
    this.minLines,
    this.maxLines = 1,
    this.suffixIcon,
  });
  final String label;
  final String? hint, error;
  final TextEditingController? controller;
  final FocusNode? focusNode;
  final bool obscureText, enabled;
  final TextInputType? keyboardType;
  final TextInputAction? textInputAction;
  final ValueChanged<String>? onChanged, onSubmitted;
  final int? minLines, maxLines;
  final Widget? suffixIcon;
  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    mainAxisSize: MainAxisSize.min,
    children: [
      Text(label),
      Semantics(
        label: label,
        child: TextField(
          controller: controller,
          focusNode: focusNode,
          enabled: enabled,
          keyboardType: keyboardType,
          textInputAction: textInputAction,
          obscureText: obscureText,
          onChanged: onChanged,
          onSubmitted: onSubmitted,
          minLines: minLines,
          maxLines: maxLines,
          style: AppType.composer,
          decoration: InputDecoration(
            hintText: hint,
            error: error == null
                ? null
                : Text(
                    error!,
                    style: TextStyle(
                      color: Theme.of(context).colorScheme.error,
                    ),
                  ),
            suffixIcon: suffixIcon,
          ),
        ),
      ),
    ],
  );
}

abstract final class AppSheet {
  static Future<T?> show<T>(
    BuildContext context, {
    required Widget child,
    double initialSize = .5,
  }) => showModalBottomSheet<T>(
    context: context,
    useSafeArea: true,
    // Above the tab bar too: the tabs must not stay reachable beside a sheet.
    useRootNavigator: true,
    isScrollControlled: true,
    enableDrag: false,
    constraints: const BoxConstraints(maxWidth: 720),
    builder: (context) => Padding(
      padding: EdgeInsets.only(bottom: MediaQuery.viewInsetsOf(context).bottom),
      child: DraggableScrollableSheet(
        expand: false,
        minChildSize: .5,
        initialChildSize: initialSize,
        maxChildSize: 1,
        snap: true,
        shouldCloseOnMinExtent: false,
        builder: (context, controller) => SafeArea(
          top: false,
          child: SingleChildScrollView(
            controller: controller,
            physics: const AlwaysScrollableScrollPhysics(),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              mainAxisSize: MainAxisSize.min,
              children: [
                Center(
                  child: Container(
                    margin: const EdgeInsets.symmetric(vertical: 10),
                    height: 4,
                    width: 36,
                    decoration: BoxDecoration(
                      color: Theme.of(context).colorScheme.outline,
                      borderRadius: BorderRadius.circular(2),
                    ),
                  ),
                ),
                child,
              ],
            ),
          ),
        ),
      ),
    ),
  );
}

class Skeleton extends StatelessWidget {
  const Skeleton({super.key, this.width = double.infinity, this.height = 20});
  final double width, height;
  @override
  Widget build(BuildContext context) => Semantics(
    label: AppStrings.of(context).t('common.loading'),
    child: Container(
      width: width,
      height: height,
      decoration: BoxDecoration(
        color: Theme.of(context).colorScheme.surfaceContainerHighest,
        borderRadius: BorderRadius.circular(6),
      ),
    ),
  );
}

class EmptyState extends StatelessWidget {
  const EmptyState({
    super.key,
    required this.title,
    this.message,
    this.icon = Icons.inbox_outlined,
    this.action,
  });
  final String title;
  final String? message;
  final IconData icon;
  final Widget? action;
  @override
  Widget build(BuildContext context) => Center(
    child: SingleChildScrollView(
      primary: false,
      padding: const EdgeInsets.all(16),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        spacing: 10,
        children: [
          Icon(
            icon,
            size: 26,
            color: Theme.of(context).colorScheme.onSurfaceVariant,
          ),
          Text(
            title,
            textAlign: TextAlign.center,
            style: AppType.subtitle.copyWith(
              color: Theme.of(context).colorScheme.onSurfaceVariant,
            ),
          ),
          if (message != null) Text(message!, textAlign: TextAlign.center),
          ?action,
        ],
      ),
    ),
  );
}

class ErrorState extends StatelessWidget {
  const ErrorState({
    super.key,
    required this.message,
    required this.onRetry,
    this.retryLabel,
  });
  final String message;
  final VoidCallback? onRetry;
  final String? retryLabel;
  @override
  Widget build(BuildContext context) => EmptyState(
    icon: Icons.error_outline,
    title: message,
    action: AppButton(
      label: retryLabel ?? AppStrings.of(context).t('common.retry'),
      onPressed: onRetry,
    ),
  );
}

enum ConnectionStatus { online, connecting, reconnecting, offline, expired }

class ConnectionBanner extends StatelessWidget {
  const ConnectionBanner({super.key, required this.status, this.onRetry});
  final ConnectionStatus status;
  final VoidCallback? onRetry;
  @override
  Widget build(BuildContext context) {
    if (status == ConnectionStatus.online) return const SizedBox.shrink();
    final t = AppStrings.of(context).t;
    final theme = Theme.of(context);
    final tokens = theme.extension<AppTokens>();
    return Semantics(
      liveRegion: true,
      child: Material(
        color: switch (status) {
          ConnectionStatus.expired when tokens != null => tokens.statusTint(
            tokens.destructive,
          ),
          ConnectionStatus.offline when tokens != null => tokens.statusTint(
            tokens.warning,
          ),
          _ => theme.colorScheme.surfaceContainerLow,
        },
        child: Padding(
          padding: const EdgeInsets.all(8),
          child: Wrap(
            crossAxisAlignment: WrapCrossAlignment.center,
            spacing: 8,
            children: [
              StatusLabel(
                icon: switch (status) {
                  ConnectionStatus.offline => Icons.cloud_off,
                  ConnectionStatus.expired => Icons.lock_outline,
                  _ => Icons.sync,
                },
                label: t('mobile.${status.name}'),
              ),
              if (onRetry != null)
                AppButton(
                  label: t(
                    status == ConnectionStatus.expired
                        ? 'mobile.signIn'
                        : 'common.retry',
                  ),
                  onPressed: onRetry,
                ),
            ],
          ),
        ),
      ),
    );
  }
}

class SegmentedControl<T> extends StatelessWidget {
  const SegmentedControl({
    super.key,
    required this.options,
    required this.value,
    required this.onChanged,
  });
  final Map<T, String> options;
  final T value;
  final ValueChanged<T>? onChanged;
  @override
  Widget build(BuildContext context) => Wrap(
    spacing: 4,
    runSpacing: 4,
    children: [
      for (final option in options.entries)
        Semantics(
          selected: option.key == value,
          child: OutlinedButton(
            style: OutlinedButton.styleFrom(
              minimumSize: const Size(44, 44),
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
              shape: const StadiumBorder(),
              side: BorderSide(color: Theme.of(context).colorScheme.outline),
              backgroundColor: option.key == value
                  ? Theme.of(context).colorScheme.primaryContainer
                  : null,
              foregroundColor: Theme.of(context).colorScheme.onSurface,
            ),
            onPressed: onChanged == null ? null : () => onChanged!(option.key),
            child: Text(option.value, textAlign: TextAlign.center),
          ),
        ),
    ],
  );
}

abstract final class Toast {
  static void show(BuildContext context, String message) =>
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          content: SingleChildScrollView(primary: false, child: Text(message)),
        ),
      );
}

abstract final class Haptics {
  static Future<void> selection() => HapticFeedback.selectionClick();
  static Future<void> impact() => HapticFeedback.lightImpact();
}

class SwipeRow extends StatefulWidget {
  const SwipeRow({super.key, required this.child, required this.action});
  final Widget child, action;
  @override
  State<SwipeRow> createState() => _SwipeRowState();
}

class _SwipeRowState extends State<SwipeRow> {
  bool open = false;
  double distance = 0;
  @override
  Widget build(BuildContext context) => GestureDetector(
    onHorizontalDragStart: (_) => distance = 0,
    onHorizontalDragUpdate: (d) => distance += d.delta.dx,
    onHorizontalDragEnd: (_) {
      if (distance.abs() > 32) setState(() => open = distance < 0);
    },
    child: Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        Row(
          children: [
            Expanded(child: widget.child),
            IconButton(
              tooltip: MaterialLocalizations.of(context).moreButtonTooltip,
              onPressed: () => setState(() => open = !open),
              icon: Icon(open ? Icons.expand_less : Icons.more_horiz),
            ),
          ],
        ),
        if (open) Align(alignment: Alignment.centerRight, child: widget.action),
      ],
    ),
  );
}

/// Date and time the way the chosen language writes them, in device time.
String formatMoment(BuildContext context, DateTime time) {
  final locale = AppStrings.of(context).locale.toString();
  return DateFormat.yMMMd(locale).add_Hm().format(time.toLocal());
}
