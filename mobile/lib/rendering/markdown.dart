part of 'rendering.dart';

typedef MarkdownImageLoader = Widget Function(Uri source, String alt);

class ChatMarkdown extends StatefulWidget {
  const ChatMarkdown(this.text, {super.key, this.onLink, this.imageLoader});
  final String text;
  final ValueChanged<Uri>? onLink;
  final MarkdownImageLoader? imageLoader;
  @override
  State<ChatMarkdown> createState() => _ChatMarkdownState();
}

// Keep fenced content together even across blank lines and incomplete streams.
Iterable<String> _segments(String text) sync* {
  var lines = <String>[];
  String? marker;
  final fence = RegExp(r'^[ ]{0,3}(\x60{3,}|~{3,})');
  for (final line in const LineSplitter().convert(text)) {
    final match = fence.firstMatch(line);
    if (marker != null) {
      lines.add(line);
      if (match != null &&
          match[1]!.startsWith(marker) &&
          line.substring(match.end).trim().isEmpty) {
        yield lines.join('\n');
        lines = [];
        marker = null;
      }
      continue;
    }
    if (match != null || line.trim().isEmpty) {
      if (lines.isNotEmpty) yield lines.join('\n');
      lines = [];
      if (match == null) continue;
      marker = match[1];
    }
    lines.add(line);
  }
  if (lines.isNotEmpty) yield lines.join('\n');
}

class _ChatMarkdownState extends State<ChatMarkdown> {
  Map<String, _Block> _cache = {};
  @override
  void didUpdateWidget(ChatMarkdown oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.onLink != widget.onLink ||
        oldWidget.imageLoader != widget.imageLoader) {
      _cache = {};
    }
  }

  @override
  Widget build(BuildContext context) {
    final next = <String, _Block>{};
    final children = <Widget>[];
    for (final text in _segments(_limit(widget.text))) {
      if (children.length >= 512) {
        children.add(const Text('…'));
        break;
      }
      // Identical widget instances short-circuit Element.updateChild. Cache only
      // the current message so edits and retractions release old content.
      children.add(
        next[text] =
            _cache[text] ?? _Block(text, widget.onLink, widget.imageLoader),
      );
    }
    _cache = next;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 8,
      children: children,
    );
  }
}

Uri? _web(String? raw) {
  if (raw == null ||
      raw.length > 2048 ||
      RegExp(r'[\x00-\x20\\\x7f]').hasMatch(raw)) {
    return null;
  }
  final uri = Uri.tryParse(raw);
  if (uri == null ||
      !{'http', 'https'}.contains(uri.scheme) ||
      uri.host.isEmpty ||
      uri.userInfo.isNotEmpty) {
    return null;
  }
  return uri;
}

class _Block extends StatelessWidget {
  const _Block(this.text, this.onLink, this.imageLoader);
  final String text;
  final ValueChanged<Uri>? onLink;
  final MarkdownImageLoader? imageLoader;

  @override
  Widget build(BuildContext context) {
    final first = RegExp(r'^[ ]{0,3}(\x60{3,}|~{3,})([^\n]*)').firstMatch(text);
    if (first != null) {
      final lang = first[2]!.trim().split(RegExp(r'\s+')).first;
      final lines = text.split('\n').skip(1).toList();
      if (lines.isNotEmpty &&
          lines.last.trim().startsWith(first[1]!) &&
          lines.last.trim().replaceAll(first[1]![0], '').isEmpty) {
        lines.removeLast();
      }
      final source = lines.join('\n');
      return switch (lang.toLowerCase()) {
        'mermaid' => MermaidBlock(source),
        'diff' || 'patch' => UnifiedDiff(source),
        _ => CodeBlock(source, language: lang),
      };
    }
    // Bound recursive constructs before parsing, including repeated list
    // markers on a single line. Oversized input remains inert plain text.
    if (text.length > 32768 ||
        RegExp(
          r'^[ \t]{16}|^(?:[ \t]*(?:>|[-*+] |\d+\. )){9}',
          multiLine: true,
        ).hasMatch(text) ||
        RegExp(r'[\[\]*_~<>]').allMatches(text).length > 512 ||
        RegExp(r'\|').allMatches(text).length > 2048 ||
        RegExp(
              r'^\s*(?:[-*+]|\d+[.)])\s',
              multiLine: true,
            ).allMatches(text).length >
            512) {
      return Text(text, style: AppType.chat);
    }
    final nodes = md.Document(
      extensionSet: md.ExtensionSet.gitHubWeb,
      encodeHtml: false,
    ).parseLines(text.split('\n'));
    return _content(context, nodes, 0);
  }

  Widget _content(BuildContext context, List<md.Node> nodes, int depth) {
    final p = AppTokens.of(context);
    if (depth > 10) return const Text('…');
    final children = <Widget>[];
    final inline = <InlineSpan>[];
    void flush() {
      if (inline.isEmpty) return;
      children.add(
        Text.rich(TextSpan(children: List.of(inline)), style: AppType.chat),
      );
      inline.clear();
    }

    for (final node in nodes) {
      if (node is! md.Element) {
        inline.add(TextSpan(text: node.textContent));
        continue;
      }
      final body = node.children ?? const <md.Node>[];
      switch (node.tag) {
        case 'p':
          flush();
          children.add(_content(context, body, depth + 1));
        case 'blockquote':
          flush();
          children.add(
            Container(
              padding: const EdgeInsets.only(left: 10),
              decoration: BoxDecoration(
                border: Border(left: BorderSide(color: p.border, width: 3)),
              ),
              child: _content(context, body, depth + 1),
            ),
          );
        case 'ul':
        case 'ol':
          flush();
          var index = int.tryParse(node.attributes['start'] ?? '') ?? 1;
          for (final item in body.whereType<md.Element>()) {
            final parts = item.children ?? const <md.Node>[];
            final task =
                parts.firstOrNull is md.Element &&
                (parts.first as md.Element).tag == 'input';
            children.add(
              Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  if (!task)
                    Text(
                      node.tag == 'ul' ? '• ' : '$index. ',
                      style: AppType.chat,
                    ),
                  Expanded(child: _content(context, parts, depth + 1)),
                ],
              ),
            );
            index++;
          }
        case 'pre':
          flush();
          children.add(CodeBlock(node.textContent));
        case 'table':
          flush();
          final rows = body
              .whereType<md.Element>()
              .expand(
                (section) =>
                    section.children?.whereType<md.Element>() ??
                    const <md.Element>[],
              )
              .toList();
          final columns = rows.firstOrNull?.children?.length ?? 0;
          if (columns == 0 || columns > 24 || columns * rows.length > 2048) {
            children.add(Text(text));
            break;
          }
          children.add(
            _scroll(
              Table(
                defaultColumnWidth: const FixedColumnWidth(160),
                border: TableBorder.all(color: p.border, width: p.borderWidth),
                children: [
                  for (final row in rows)
                    TableRow(
                      decoration: row == rows.first
                          ? BoxDecoration(color: p.muted)
                          : null,
                      children: [
                        for (var i = 0; i < columns; i++)
                          Padding(
                            padding: const EdgeInsets.all(6),
                            child: _content(context, switch (row.children
                                ?.elementAtOrNull(i)) {
                              md.Element(:final children) =>
                                children ?? const <md.Node>[],
                              _ => const <md.Node>[],
                            }, depth + 1),
                          ),
                      ],
                    ),
                ],
              ),
            ),
          );
        case 'hr':
          flush();
          children.add(const Divider());
        default:
          inline.add(_span(context, node, depth + 1));
      }
    }
    flush();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 4,
      children: children,
    );
  }

  InlineSpan _span(BuildContext context, md.Node node, int depth) {
    if (depth > 12) return const TextSpan(text: '…');
    if (node is! md.Element) return TextSpan(text: node.textContent);
    final p = AppTokens.of(context);
    switch (node.tag) {
      case 'input':
        final checked = node.attributes.containsKey('checked');
        return WidgetSpan(
          child: Semantics(
            checked: checked,
            child: Icon(
              checked
                  ? Icons.check_box_outlined
                  : Icons.check_box_outline_blank,
              size: 22,
            ),
          ),
        );
      case 'br':
        return const TextSpan(text: '\n');
      case 'a':
        final uri = _web(node.attributes['href']);
        final label = node.textContent;
        if (uri == null || onLink == null) return TextSpan(text: label);
        return WidgetSpan(
          alignment: PlaceholderAlignment.middle,
          child: TextButton(
            style: TextButton.styleFrom(
              minimumSize: const Size(44, 44),
              padding: const EdgeInsets.symmetric(horizontal: 4),
            ),
            onPressed: () => onLink!(uri),
            child: Text(
              label.isEmpty ? uri.toString() : label,
              style: AppType.chat.copyWith(
                decoration: TextDecoration.underline,
              ),
            ),
          ),
        );
      case 'img':
        final uri = _web(node.attributes['src']);
        final alt = node.attributes['alt'] ?? '';
        if (uri == null || imageLoader == null) return TextSpan(text: alt);
        return WidgetSpan(
          child: Semantics(
            image: true,
            label: alt,
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxHeight: 256),
              child: imageLoader!(uri, alt),
            ),
          ),
        );
    }
    final style = switch (node.tag) {
      'strong' ||
      'h1' ||
      'h2' ||
      'h3' ||
      'h4' ||
      'h5' ||
      'h6' => const TextStyle(fontWeight: FontWeight.bold),
      'em' => const TextStyle(fontStyle: FontStyle.italic),
      'del' => const TextStyle(decoration: TextDecoration.lineThrough),
      'code' => TextStyle(fontFamily: 'monospace', backgroundColor: p.muted),
      _ => null,
    };
    return TextSpan(
      style: style,
      children: [
        for (final child in node.children ?? const <md.Node>[])
          _span(context, child, depth + 1),
      ],
    );
  }
}
