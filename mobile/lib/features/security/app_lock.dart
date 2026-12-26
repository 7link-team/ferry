import 'dart:async';
import 'dart:convert';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:local_auth/local_auth.dart';
import '../../contracts/providers.dart';
import '../../contracts/storage.dart';
import '../../core/design/design.dart';

final deviceCheckProvider = Provider<Future<bool> Function(String)>((ref) {
  final auth = LocalAuthentication();
  return (reason) =>
      auth.authenticate(localizedReason: reason, biometricOnly: false);
});
final appLockProvider = NotifierProvider<LockController, LockState>(
  LockController.new,
);
const delays = [0, 1, 5, 15];

class LockState {
  const LockState({
    this.minutes,
    this.approvals = false,
    this.loading = false,
    this.locked = false,
    this.busy = false,
    this.error,
  });
  final int? minutes;
  final bool approvals, loading, locked, busy;
  final String? error;
  bool get enabled => minutes != null;
  LockState update({bool? locked, bool busy = false, String? error}) =>
      LockState(
        minutes: minutes,
        approvals: approvals,
        locked: locked ?? this.locked,
        busy: busy,
        error: error,
      );
}

class LockController extends Notifier<LockState> {
  static const _key = 'app_lock';
  late SecretStore _store;
  Timer? _timer;
  DateTime? _left;
  int _epoch = 0;
  bool _inactive = false;
  Completer<void>? _resumed;
  @override
  LockState build() {
    _store = ref.watch(secretStoreProvider);
    ref.onDispose(() {
      _timer?.cancel();
      _resumed?.complete();
      _resumed = null;
    });
    Future.microtask(load);
    return const LockState(loading: true, locked: true);
  }

  Future<void> load() async {
    if (!ref.mounted) return;
    state = const LockState(loading: true, locked: true);
    try {
      final raw = await _store.read(_key);
      if (!ref.mounted) return;
      if (raw == null) {
        state = const LockState();
        return;
      }
      final data = jsonDecode(raw) as Map;
      final minutes = data['minutes'] as int;
      if (!delays.contains(minutes)) throw const FormatException();
      state = LockState(
        minutes: minutes,
        approvals: data['approvals'] as bool,
        locked: true,
      );
    } catch (_) {
      if (ref.mounted) {
        state = const LockState(
          locked: true,
          error: 'mobile.storageUnavailable',
        );
      }
    }
  }

  void lifecycle(AppLifecycleState phase) {
    _inactive = phase != AppLifecycleState.resumed;
    if (phase == AppLifecycleState.inactive) {
      _resumed ??= Completer<void>();
      return;
    }
    _resumed?.complete();
    _resumed = null;
    if (_inactive) {
      if (_left != null) return;
      _epoch++;
      _left = DateTime.now();
      if (state.enabled) {
        final delay = Duration(minutes: state.minutes!);
        if (delay == Duration.zero) {
          _lock();
        } else {
          _timer = Timer(delay, _lock);
        }
      }
    } else {
      _timer?.cancel();
      final left = _left;
      _left = null;
      if (left != null && state.enabled) {
        final elapsed = DateTime.now().difference(left);
        if (elapsed.isNegative ||
            elapsed >= Duration(minutes: state.minutes!)) {
          _lock();
        }
      }
    }
  }

  void _lock() {
    if (state.enabled && !state.locked) {
      state = state.update(locked: true, busy: state.busy);
    }
  }

  Future<bool> _check(Future<bool> Function() verify) async {
    if (state.busy || state.loading || _inactive) return false;
    final epoch = _epoch;
    state = state.update(busy: true);
    var passed = false;
    try {
      passed = await verify();
      // A system credential dialog can finish before the resumed event.
      if (passed && _resumed != null) await _resumed!.future;
    } catch (_) {
      passed = false;
    }
    if (!ref.mounted) return false;
    passed = passed && epoch == _epoch && !_inactive;
    state = state.update(error: passed ? null : 'mobile.unlockFailed');
    return passed;
  }

  Future<void> unlock(String reason, {Future<bool> Function()? signIn}) async {
    if (!state.enabled || !state.locked) return;
    if (await _check(signIn ?? () => ref.read(deviceCheckProvider)(reason))) {
      state = state.update(locked: false);
    }
  }

  /// Call once per explicit approval tap. The caller rechecks scope and request
  /// validity after awaiting this result, before issuing its single write.
  Future<bool> beforeApproval(String reason) async {
    if (state.loading || state.busy || state.locked || _inactive) return false;
    if (!state.approvals) return true;
    return await _check(() => ref.read(deviceCheckProvider)(reason)) &&
        !state.locked;
  }

  Future<void> configure(int? minutes, bool approvals, String reason) async {
    if (state.busy || state.loading || state.locked || _inactive) return;
    if (minutes != null && !delays.contains(minutes)) return;
    if ((minutes == null || !state.enabled || state.approvals && !approvals) &&
        !await _check(() => ref.read(deviceCheckProvider)(reason))) {
      return;
    }
    state = state.update(busy: true);
    try {
      if (minutes == null) {
        await _store.delete(_key);
      } else {
        await _store.write(
          _key,
          jsonEncode({'minutes': minutes, 'approvals': approvals}),
        );
      }
      if (ref.mounted) {
        state = LockState(
          minutes: minutes,
          approvals: minutes != null && approvals,
          locked: minutes != null && (state.locked || _inactive),
        );
      }
    } catch (_) {
      if (ref.mounted) state = state.update(error: 'mobile.storageUnavailable');
    }
  }
}

/// Install in MaterialApp.builder inside ProviderScope. Use the supplied
/// shield Navigator context for a fresh same-account login, never logout.
class AppLock extends ConsumerStatefulWidget {
  const AppLock({super.key, required this.child, required this.onSignIn});
  final Widget child;
  final Future<bool> Function(BuildContext) onSignIn;
  @override
  ConsumerState<AppLock> createState() => _AppLockState();
}

class _AppLockState extends ConsumerState<AppLock> with WidgetsBindingObserver {
  bool inactive = false;
  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    final phase = WidgetsBinding.instance.lifecycleState;
    inactive = phase != null && phase != AppLifecycleState.resumed;
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    ref.read(appLockProvider.notifier).lifecycle(state);
    setState(() => inactive = state != AppLifecycleState.resumed);
  }

  @override
  Widget build(BuildContext context) {
    final lock = ref.watch(appLockProvider);
    final hidden = lock.locked || lock.enabled && inactive;
    return Stack(
      fit: StackFit.expand,
      children: [
        ExcludeFocus(
          excluding: hidden,
          child: Offstage(offstage: hidden, child: widget.child),
        ),
        if (lock.locked)
          HeroControllerScope.none(
            child: ScaffoldMessenger(
              child: Navigator(
                onGenerateRoute: (_) => MaterialPageRoute<void>(
                  builder: (context) => _Shield(onSignIn: widget.onSignIn),
                ),
              ),
            ),
          ),
        if (inactive && hidden)
          ColoredBox(color: AppTokens.of(context).background),
      ],
    );
  }
}

class _Shield extends ConsumerWidget {
  const _Shield({required this.onSignIn});
  final Future<bool> Function(BuildContext) onSignIn;
  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final lock = ref.watch(appLockProvider);
    final controller = ref.read(appLockProvider.notifier);
    final t = AppStrings.of(context).t;
    // Reading the setting takes a moment on every start, also when no lock is
    // set: cover the content without claiming that the app is locked.
    if (lock.loading) return const AppScaffold(body: SizedBox());
    return AppScaffold(
      body: Center(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(24),
          child: Column(
            children: [
              const Icon(Icons.lock_outline, size: 44),
              Text(
                t('mobile.locked'),
                style: Theme.of(context).textTheme.headlineSmall,
              ),
              if (lock.error != null)
                Semantics(liveRegion: true, child: Text(t(lock.error!))),
              if (!lock.enabled)
                AppButton(label: t('common.retry'), onPressed: controller.load)
              else ...[
                AppButton(
                  label: t('mobile.unlock'),
                  onPressed: lock.busy
                      ? null
                      : () => controller.unlock(t('mobile.unlock')),
                ),
                const SizedBox(height: 16),
                Text(t('mobile.lockHelp')),
                TextButton(
                  onPressed: lock.busy
                      ? null
                      : () => controller.unlock(
                          t('mobile.unlock'),
                          signIn: () => onSignIn(context),
                        ),
                  child: Text(t('mobile.lockRecovery')),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}
