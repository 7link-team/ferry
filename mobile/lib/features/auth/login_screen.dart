import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../contracts/api.dart';
import '../../contracts/json.dart';
import '../../contracts/providers.dart';
import '../../contracts/routes.dart';
import '../../core/design/design.dart' show AppStrings, pageHeader, ListRow;
import '../servers/server_text.dart';
import 'login_challenge.dart';
import 'auth_repository.dart' show isRecoveryCode;

final _profiles = StreamProvider.autoDispose<List<ServerProfile>>(
  (ref) => ref.watch(serverRepositoryProvider).watch(),
  retry: (_, _) => null,
);

class LoginScreen extends ConsumerStatefulWidget {
  const LoginScreen({super.key, required this.serverId, this.onSignedIn});
  final String serverId;
  final VoidCallback? onSignedIn;
  @override
  ConsumerState<LoginScreen> createState() => _LoginState();
}

class _LoginState extends ConsumerState<LoginScreen> {
  final email = TextEditingController(),
      password = TextEditingController(),
      code = TextEditingController();
  bool busy = false, recovery = false, expired = false;
  Object? error;
  Json? challenge;
  String? otp;
  String answer = '';
  String get id => widget.serverId;
  AuthRepository get repo => ref.read(authRepositoryProvider);
  String get address => email.text.trim();
  bool get ready {
    if (busy || expired) return false;
    if (otp != null) {
      final value = code.text.trim();
      return recovery
          ? isRecoveryCode(value)
          : RegExp(r'^[0-9]{6}$').hasMatch(value);
    }
    if (challenge != null) {
      return challenge!['kind'] == 'select'
          ? answer.length == 3
          : answer.trim().isNotEmpty;
    }
    return address.isNotEmpty && password.text.isNotEmpty;
  }

  @override
  void dispose() {
    email.dispose();
    password.dispose();
    code.dispose();
    super.dispose();
  }

  @override
  void didUpdateWidget(LoginScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (id != oldWidget.serverId) {
      email.clear();
      password.clear();
      busy = false;
      reset();
    }
  }

  void reset() {
    challenge = null;
    otp = null;
    answer = '';
    code.clear();
    error = null;
    expired = false;
    recovery = false;
  }

  void applyChallenge(Json data) {
    answer = '';
    challenge = data['required'] == true ? data : null;
  }

  Future<void> run({bool refresh = false}) async {
    if (busy || (!refresh && !ready)) return;
    final serverId = id;
    bool active() => mounted && serverId == id;
    setState(() {
      busy = true;
      error = null;
    });
    try {
      if (refresh) {
        final data = await repo.requestChallenge(serverId, {'email': address});
        if (active()) applyChallenge(data);
        return;
      }
      LoginResult result;
      if (otp != null) {
        result = await repo.submitOtp(
          serverId,
          otpToken: otp!,
          code: code.text,
        );
      } else {
        String? token;
        if (challenge case final data?) {
          final proof = await repo.verifyChallenge(serverId, {
            'email': address,
            if (data['kind'] == 'turnstile')
              'turnstile_token': answer
            else ...{
              'login_challenge_id': data['id'],
              'login_challenge_answer': answer.trim(),
            },
          });
          if (!active()) return;
          token = proof.detail['login_verification_token'] as String;
          challenge = null;
          answer = '';
        }
        result = await repo.login(
          serverId,
          email: address,
          password: password.text,
          challengeToken: token,
        );
      }
      if (!mounted || serverId != id) return;
      switch (result.step) {
        case LoginStep.done:
          password.clear();
          reset();
          if (widget.onSignedIn != null) {
            widget.onSignedIn!();
          } else {
            context.go(Routes.inbox);
          }
        case LoginStep.challenge:
          applyChallenge(result.detail);
        case LoginStep.otp:
          password.clear();
          otp = result.detail['otp_token'] as String;
      }
    } catch (e) {
      if (!active()) return;
      error = e;
      if (otp != null) {
        code.clear();
        expired = e is ApiException && (e.status == 410 || e.status == 429);
      } else if (e is ApiException && e.status == 428 && challenge != null) {
        answer = '';
        try {
          final next = await repo.requestChallenge(serverId, {
            'email': address,
          });
          if (active()) applyChallenge(next);
        } catch (failure) {
          if (active()) error = failure;
        }
      }
    } finally {
      if (active()) setState(() => busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final label = t(
      otp != null
          ? 'otp.confirm'
          : challenge != null
          ? 'resource-domain.loginGuard.verify'
          : 'common-domain.auth.signIn',
    );
    final profile = ref
        .watch(_profiles)
        .value
        ?.where((p) => p.id == id)
        .firstOrNull;
    return Scaffold(
      appBar: pageHeader(
        context,
        t(otp != null ? 'otp.loginTitle' : 'common-domain.auth.signIn'),
      ),
      body: SafeArea(
        child: Align(
          alignment: Alignment.topCenter,
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 720),
            child: ListView(
              padding: const EdgeInsets.all(20),
              children: [
                ListRow(
                  leading: const Icon(Icons.dns_outlined),
                  title: profile != null && profile.name.isNotEmpty
                      ? profile.name
                      : id,
                  subtitle: profile?.baseUrl.toString(),
                ),
                const SizedBox(height: 16),
                if (otp != null) ...[
                  Text(t('otp.loginHelp')),
                  const SizedBox(height: 16),
                  Text(t(recovery ? 'otp.recoveryCode' : 'otp.code')),
                  TextField(
                    controller: code,
                    enabled: !busy && !expired,
                    autocorrect: false,
                    enableSuggestions: false,
                    obscureText: true,
                    keyboardType: recovery
                        ? TextInputType.text
                        : TextInputType.number,
                    maxLength: recovery ? 128 : 6,
                    onChanged: (_) => setState(() {}),
                    onSubmitted: (_) => run(),
                  ),
                  TextButton(
                    onPressed: busy || expired
                        ? null
                        : () => setState(() {
                            recovery = !recovery;
                            code.clear();
                            error = null;
                          }),
                    child: Text(t(recovery ? 'otp.useOtp' : 'otp.useRecovery')),
                  ),
                ] else if (challenge case final data?) ...[
                  Text(address),
                  LoginChallenge(
                    key: ObjectKey(data),
                    data: data,
                    answer: answer,
                    busy: busy,
                    origin: data['kind'] == 'turnstile'
                        ? ref.read(apiClientProvider(id)).server.baseUrl.origin
                        : null,
                    onAnswer: (value) => setState(() => answer = value),
                  ),
                  TextButton(
                    onPressed: busy ? null : () => run(refresh: true),
                    child: Text(t('resource-domain.loginGuard.refresh')),
                  ),
                ] else ...[
                  Text(t('common-domain.auth.email')),
                  TextField(
                    controller: email,
                    enabled: !busy,
                    autocorrect: false,
                    keyboardType: TextInputType.emailAddress,
                    textInputAction: TextInputAction.next,
                    onChanged: (_) => setState(() {}),
                  ),
                  const SizedBox(height: 16),
                  Text(t('common-domain.auth.password')),
                  TextField(
                    controller: password,
                    enabled: !busy,
                    obscureText: true,
                    autocorrect: false,
                    enableSuggestions: false,
                    onChanged: (_) => setState(() {}),
                    onSubmitted: (_) => run(),
                  ),
                ],
                const SizedBox(height: 16),
                if (busy) const LinearProgressIndicator(),
                if (error != null)
                  Semantics(
                    liveRegion: true,
                    child: Text(
                      requestFailure(context, error!),
                      style: TextStyle(
                        color: Theme.of(context).colorScheme.error,
                      ),
                    ),
                  ),
                FilledButton(onPressed: ready ? run : null, child: Text(label)),
                if (otp != null || challenge != null)
                  TextButton(
                    onPressed: busy ? null : () => setState(reset),
                    child: Text(t('common.cancel')),
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
