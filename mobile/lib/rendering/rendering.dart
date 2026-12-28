import 'dart:convert';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:markdown/markdown.dart' as md;
import '../contracts/api.dart';
import '../contracts/conversations.dart';
import '../contracts/json.dart';
import '../core/design/design.dart';

import 'mermaid.dart';
export 'mermaid.dart';

part 'markdown.dart';
part 'diff.dart';
part 'runs.dart';

String _limit(String text, [int max = 131072]) {
  if (text.length <= max) return text;
  final last = text.codeUnitAt(max - 1);
  return '${text.substring(0, last >= 0xd800 && last <= 0xdbff ? max - 1 : max)}…';
}

String _string(Object? value) => value is String ? _limit(value) : '';

Widget _scroll(Widget child) => ConstrainedBox(
  constraints: const BoxConstraints(maxHeight: 420),
  child: SingleChildScrollView(
    primary: false,
    child: SingleChildScrollView(
      primary: false,
      scrollDirection: Axis.horizontal,
      child: child,
    ),
  ),
);

class CodeBlock extends StatelessWidget {
  const CodeBlock(this.source, {super.key, this.language = ''});
  final String source, language;

  // Tokenize without a runtime grammar download or executing embedded markup.
  static final _tokens = RegExp(
    r'''//[^\n]*|#[^\n]*|"(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'|\b(?:class|interface|final|const|let|var|return|void|true|false|null|if|else|for|in|while|import|from|async|await|def|fn|function|pub|use|new|try|catch|throw|enum|extends|int|double|String|SELECT|FROM|WHERE)\b|\b\d+(?:\.\d+)?\b''',
  );
  @override
  Widget build(BuildContext context) {
    final p = AppTokens.of(context);
    final t = AppStrings.of(context).t;
    final text = _limit(source);
    final spans = <TextSpan>[];
    var offset = 0;
    for (final m in _tokens.allMatches(text).take(4096)) {
      final token = m[0]!;
      spans.add(TextSpan(text: text.substring(offset, m.start)));
      final color = switch (token[0]) {
        '/' || '#' => p.mutedForeground,
        '"' || "'" => p.success,
        _ => p.primary,
      };
      spans.add(
        TextSpan(
          text: token,
          style: TextStyle(color: color),
        ),
      );
      offset = m.end;
    }
    spans.add(TextSpan(text: text.substring(offset)));
    return Container(
      padding: const EdgeInsets.fromLTRB(10, 0, 6, 10),
      decoration: BoxDecoration(
        color: p.muted,
        borderRadius: BorderRadius.circular(p.radius),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              Expanded(child: Text(_limit(language, 64), style: AppType.time)),
              IconButton(
                tooltip: t('mobile.copy'),
                constraints: const BoxConstraints(minWidth: 44, minHeight: 44),
                onPressed: () async {
                  try {
                    await Clipboard.setData(ClipboardData(text: text));
                    if (context.mounted) {
                      Toast.show(context, t('mobile.copied'));
                    }
                  } on PlatformException {
                    if (context.mounted) {
                      Toast.show(context, t('mobile.unavailable'));
                    }
                  }
                },
                icon: const Icon(Icons.copy, size: 18),
              ),
            ],
          ),
          _scroll(
            Text.rich(
              TextSpan(children: spans),
              style: AppType.subtitle.copyWith(
                fontFamily: 'monospace',
                color: p.foreground,
              ),
              softWrap: false,
            ),
          ),
        ],
      ),
    );
  }
}

final _attachmentId = RegExp(r'^[0-9]{1,20}$');

bool _previewableAttachment(Json attachment) => const {
  'image/png',
  'image/jpeg',
  'image/webp',
  'image/gif',
  'image/avif',
}.contains(_string(attachment['mime']));

class AttachmentPreview extends StatelessWidget {
  const AttachmentPreview({
    super.key,
    required this.attachment,
    this.imageLoader,
    this.onOpen,
    this.imageInline = false,
  });
  final Json attachment;
  final bool imageInline;
  final Widget Function(String fileId, String name)? imageLoader;
  final ValueChanged<Json>? onOpen;
  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final name = _limit(_string(attachment['name']), 1024);
    final mime = _limit(_string(attachment['mime']), 128);
    final id = _string(attachment['file_id']);
    final text = _string(attachment['text']);
    final size = attachment['size'];
    final image = _previewableAttachment(attachment);
    final label = name.isEmpty ? t('mobile.attachment') : name;
    return AppCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          ListRow(
            title: label,
            subtitle: [
              if (mime.isNotEmpty) mime,
              if (size is int && size >= 0) '$size B',
            ].join(' · '),
            leading: Icon(image ? Icons.image_outlined : Icons.attach_file),
            onTap: onOpen == null ? null : () => onOpen!(attachment),
          ),
          if (image &&
              !imageInline &&
              imageLoader != null &&
              _attachmentId.hasMatch(id))
            ConstrainedBox(
              constraints: const BoxConstraints(maxHeight: 256),
              child: Semantics(
                image: true,
                label: label,
                child: imageLoader!(id, label),
              ),
            )
          else if (text.isNotEmpty)
            Text(
              _limit(text, 4096),
              maxLines: 8,
              overflow: TextOverflow.ellipsis,
            )
          else if (image && !imageInline)
            Text(t('mobile.previewUnavailable')),
        ],
      ),
    );
  }
}
