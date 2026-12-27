# Mobile UI

Import `package:mobile_client/core/design/design.dart` (includes strings).
Use `final t = AppStrings.of(context).t;` then `t('common.retry')` or
`t('mobile.waitingFor', {'name': name})`. Pass AppStrings.supportedLocales
and GlobalMaterialLocalizations.delegates to MaterialApp. No custom delegate needed.
See mobile/l10n/mobile.json for mobile.* keys (order en-US, zh-CN, zh-TW, ja-JP,
ko-KR, ms-MY). Shared keys retain their web namespaces.

## Constructors

Named arguments, optional groups in brackets. Labels, titles, messages, times and
subtitles are strings. Icons are IconData. Callbacks are synchronous UI events.
Use null to disable buttons. Parents own async locks and error handling.

- AppScaffold(body, [appBar, floatingActionButton, tabs, selectedTab, onTabSelected]).
  Body scrolls under caller control. Shell supplies List<AppTab>, selected string ID
  and ValueChanged<String>. AppTab(id, label, icon, available, permitted) requires
  both flags. Shell owns branch stacks, redirection and permission evaluation.
- ListRow(title, [subtitle, time, leading, trailing, onTap, onLongPress]).
  Leading and trailing are widgets. Long press fires after 400 ms.
- StatusLabel(icon, label, [color]), AppCard(child, [padding]).
- AppButton(label, onPressed, [icon, loading]). TextInput(label, [controller,
  focusNode, hint, error, obscureText, enabled, keyboardType, textInputAction,
  onChanged, onSubmitted, minLines, maxLines, suffixIcon]).
- AppSheet.show<T>(context, child: content) returns Future<T?>. Supply a
  shrink-wrapped child. The sheet owns vertical scrolling and snaps at half/full.
- Skeleton([height, width]), EmptyState(title, [message, icon, action]),
  ErrorState(message, onRetry, [retryLabel]).
- ConnectionBanner(status, [onRetry]) takes ConnectionStatus.online (hidden),
  connecting, reconnecting, offline or expired.
- SegmentedControl<T>(options, value, onChanged) takes Map<T,String>.
- SwipeRow(child, action) reveals an action widget without executing it.
  Toast.show(context, message) uses the nearest ScaffoldMessenger.
  Haptics.selection() and Haptics.impact() return Future<void>.

## Appearance

Listen to `await ThemeController.load(file)` with ListenableBuilder. Supply an app-private
File in application support, shared across servers. Load once before presenting the shell.
Use `update(style: AppStyle.neoBrutalism, mode: ThemeMode.dark, order: ids)` with any
subset of fields. Changes notify synchronously. Writes are serialized and replace the
file atomically. If the latest write fails, the last saved snapshot is restored and
the caller receives a FileSystemException. The screen displays the localized error.
Use buildTheme(controller.style, brightness) for each brightness and controller.mode
for themeMode. Defaults to modern/system. Read AppTokens.of(context) for background,
foreground, card, primary, muted, mutedForeground, border, success, warning,
destructive, radius, buttonRadius and borderWidth. AppType.title, subtitle, time,
chat and composer inherit the theme's body font. Use `AppTokens.of(context).typography.mono`
for code and times. Modern uses Inter and Geist Mono with Latin Extended fallbacks.
NeoBrutalism uses Space Grotesk and Space Mono. CJK uses platform locale fallback.
The TTFs in `assets/fonts` were unpacked offline from the same-named web WOFF2
files under `src/shared/theme` using Windows DirectWrite UnpackFontFile.
Variable faces are bundled once. Space Mono uses regular and bold.

The generated palettes remain the web base. In theme.dart, modern uses neutral
surfaces (ColorScheme.surface for pages, surfaceContainerLow for panels,
surfaceContainer for cards, surfaceContainerHigh for sheets), physical hairlines
and AppType.rowPadding for compact rows. Use AppTokens.statusTint with success,
warning or destructive ink. Use input and ring for interactive boundaries and
border for decorative separators. neoBrutalism keeps its contrasting edges and
colored primary fills. Theme names come from theme.modern and theme.neoBrutalism.

## Navigation and settings

Import `package:mobile_client/features/settings/appearance.dart`. Register
`AppearanceScreen(controller: controller, tabs: tabs)` at Routes.appearance
under More → Settings. Pass the full localized AppTab catalog using Routes
constants as IDs, including the available and permitted flags.

Listen to the same controller in the shell and More. Call
`navigationLayout(controller.order, tabs.where((t) => t.available && t.permitted).map((t) => t.id))`.
Map bottom (includes fixed Routes.more) and overflow (top of More) back to tabs.
Keep branch navigators keyed by ID and the active route independent of slot index.
Highlight More when the current entry moves into overflow, keeping its stack open.
Only the display order changes. Hidden entries keep their slots on edits.
An empty saved list restores defaultNavigationOrder without changing theme or mode.

From mobile/ run `dart tool/generate/theme.dart` and `dart tool/generate/l10n.dart`.
Append --check to either to verify without writing.
