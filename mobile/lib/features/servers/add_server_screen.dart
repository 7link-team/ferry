import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import '../../contracts/api.dart';
import '../../contracts/providers.dart';
import '../../contracts/routes.dart';
import '../../core/design/design.dart' show AppStrings, pageHeader;
import 'server_text.dart';

class AddServerScreen extends ConsumerStatefulWidget {
  const AddServerScreen({super.key, this.onUpdates, this.onSaved});
  final ValueChanged<ServerProfile>? onSaved;
  final VoidCallback? onUpdates;
  @override
  ConsumerState<AddServerScreen> createState() => _AddState();
}

class _AddState extends ConsumerState<AddServerScreen> {
  String address = '';
  bool accepted = false, busy = false;
  Object? error;
  bool get insecure => address.toLowerCase().startsWith('http://');
  bool get enabled => !busy && address.isNotEmpty && (!insecure || accepted);
  Future<void> save() async {
    if (!enabled) return;
    setState(() {
      busy = true;
      error = null;
    });
    try {
      final repo = ref.read(serverRepositoryProvider);
      final profile = await repo.probe(
        address,
        allowHttp: insecure && accepted,
      );
      if (!mounted) return;
      await repo.save(profile);
      if (!mounted) return;
      if (widget.onSaved != null) {
        widget.onSaved!(profile);
      } else {
        context.go(Routes.login(profile.id));
      }
    } catch (e) {
      if (mounted) setState(() => error = e);
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    return Scaffold(
      appBar: pageHeader(
        context,
        t('mobile.addServer'),
        actions: [
          if (widget.onUpdates != null)
            IconButton(
              tooltip: t('mobile.updates.check'),
              onPressed: widget.onUpdates,
              icon: const Icon(Icons.system_update),
            ),
        ],
      ),
      body: SafeArea(
        child: Align(
          alignment: Alignment.topCenter,
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 720),
            child: ListView(
              padding: const EdgeInsets.all(20),
              children: [
                Text(t('mobile.serverAddress')),
                TextField(
                  enabled: !busy,
                  keyboardType: TextInputType.url,
                  decoration: InputDecoration(
                    hintText: t('mobile.serverAddressHint'),
                    hintMaxLines: 5,
                  ),
                  autocorrect: false,
                  onChanged: (value) => setState(() {
                    address = value.trim();
                    accepted = false;
                    error = null;
                  }),
                  onSubmitted: (_) => save(),
                ),
                if (insecure)
                  CheckboxListTile(
                    contentPadding: EdgeInsets.zero,
                    value: accepted,
                    title: Text(t('mobile.httpConsent')),
                    onChanged: busy
                        ? null
                        : (v) => setState(() => accepted = v == true),
                  ),
                const SizedBox(height: 16),
                if (busy) const LinearProgressIndicator(),
                if (error != null)
                  Text(
                    requestFailure(context, error!, probing: true),
                    style: TextStyle(
                      color: Theme.of(context).colorScheme.error,
                    ),
                  ),
                FilledButton(
                  onPressed: enabled ? save : null,
                  child: Text(
                    t(error == null ? 'common.save' : 'common.retry'),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
