import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:webview_flutter/webview_flutter.dart';

import '../../contracts/json.dart';
import '../../core/design/design.dart' show AppStrings;

class LoginChallenge extends StatefulWidget {
  const LoginChallenge({
    super.key,
    required this.data,
    required this.answer,
    required this.busy,
    required this.origin,
    required this.onAnswer,
  });
  final Json data;
  final String answer;
  final bool busy;
  final String? origin;
  final ValueChanged<String> onAnswer;
  @override
  State<LoginChallenge> createState() => _ChallengeState();
}

class _ChallengeState extends State<LoginChallenge> {
  WebViewController? web;
  Uint8List? image;
  bool failed = false;
  String get kind => widget.data['kind']?.toString() ?? '';
  @override
  void initState() {
    super.initState();
    if (kind == 'turnstile') {
      loadWidget();
    } else {
      try {
        final source = UriData.parse(widget.data['image'] as String);
        if (source.mimeType == 'image/bmp') image = source.contentAsBytes();
      } catch (_) {
        failed = true;
      }
    }
  }

  Future<void> loadWidget() async {
    final key = widget.data['site_key'];
    if (key is! String || !RegExp(r'^[A-Za-z0-9_-]+$').hasMatch(key)) {
      failed = true;
      return;
    }
    try {
      final controller = WebViewController();
      await controller.setJavaScriptMode(JavaScriptMode.unrestricted);
      await controller.addJavaScriptChannel(
        'Proof',
        onMessageReceived: (message) {
          if (!mounted) return;
          final token = message.message;
          if (token == '!') {
            setState(() => failed = true);
          }
          if (!widget.busy) widget.onAnswer(token == '!' ? '' : token);
        },
      );
      await controller.setNavigationDelegate(
        NavigationDelegate(
          onNavigationRequest: (request) {
            if (!request.isMainFrame) return NavigationDecision.navigate;
            final url = Uri.tryParse(request.url);
            return url != null &&
                    (url.scheme == 'https' || url.scheme == 'http') &&
                    url.hasAuthority &&
                    url.origin == widget.origin
                ? NavigationDecision.navigate
                : NavigationDecision.prevent;
          },
        ),
      );
      await controller.loadHtmlString('''
 <!doctype html><html><head><meta name="viewport" content="width=device-width,initial-scale=1">
 <style>body{margin:0}</style></head><body><div id="check"></div>
 <script>
 function start(){
 turnstile.render('#check',{sitekey:${jsonEncode(key)},action:'login',size:'compact',
 callback:value=>Proof.postMessage(value),
 'error-callback':()=>Proof.postMessage('!'),
 'expired-callback':()=>Proof.postMessage('')});
 }
 </script><script src="https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit&onload=start" onerror="Proof.postMessage('!')"></script>
 </body></html>
 ''', baseUrl: widget.origin);
      if (mounted) setState(() => web = controller);
    } catch (_) {
      if (mounted) setState(() => failed = true);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    String label(String key) => t('resource-domain.loginGuard.$key');
    if (failed ||
        !{'image', 'math', 'select', 'slider', 'turnstile'}.contains(kind) ||
        kind != 'turnstile' && image == null) {
      return Text(label('unavailable'));
    }
    final position = double.tryParse(widget.answer) ?? 0;
    final path = asJson(widget.data['slider_path']);
    final top =
        (path['start_y'] as num? ?? 28) +
        position * (path['slope'] as num? ?? 0);
    final choices =
        (widget.data['choices'] as List?)?.whereType<String>() ??
        const <String>[];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(label(kind)),
        const SizedBox(height: 12),
        if (kind == 'turnstile')
          SizedBox(
            height: 160,
            child: web == null
                ? const Center(child: CircularProgressIndicator())
                : WebViewWidget(controller: web!),
          )
        else ...[
          Center(
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 280),
              child: AspectRatio(
                aspectRatio: 280 / 80,
                child: LayoutBuilder(
                  builder: (context, size) {
                    final scale = size.maxWidth / 280;
                    return Stack(
                      fit: StackFit.expand,
                      children: [
                        Image.memory(
                          image!,
                          fit: BoxFit.fill,
                          errorBuilder: (_, _, _) => Text(label('unavailable')),
                        ),
                        if (kind == 'slider')
                          Positioned(
                            left: position * scale,
                            top: top * scale,
                            width: 24 * scale,
                            height: 24 * scale,
                            child: DecoratedBox(
                              decoration: BoxDecoration(
                                border: Border.all(
                                  color: Theme.of(context).colorScheme.primary,
                                  width: 2,
                                ),
                                color: Theme.of(
                                  context,
                                ).colorScheme.primary.withValues(alpha: 0.3),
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
          if (kind == 'select') ...[
            Wrap(
              spacing: 8,
              children: [
                for (final choice in choices)
                  OutlinedButton(
                    onPressed:
                        widget.busy ||
                            widget.answer.length >= 3 ||
                            widget.answer.contains(choice)
                        ? null
                        : () => widget.onAnswer(widget.answer + choice),
                    child: Text(choice),
                  ),
              ],
            ),
            Text('${label("selectionOrder")}  ${widget.answer}'),
            TextButton(
              onPressed: widget.busy ? null : () => widget.onAnswer(''),
              child: Text(label('clear')),
            ),
          ] else if (kind == 'slider')
            Slider(
              value: position,
              max: 256,
              divisions: 256,
              onChanged: widget.busy
                  ? null
                  : (v) => widget.onAnswer(v.round().toString()),
            )
          else ...[
            Text(label('answer')),
            TextField(
              enabled: !widget.busy,
              maxLength: 32,
              onChanged: widget.onAnswer,
              autocorrect: false,
              keyboardType: kind == 'math'
                  ? TextInputType.number
                  : TextInputType.text,
            ),
          ],
        ],
      ],
    );
  }
}
