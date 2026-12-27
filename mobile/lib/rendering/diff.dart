part of 'rendering.dart';

class _FilePatch {
  _FilePatch(this.name);
  String name;
  final lines = <String>[];
  int added = 0, removed = 0;
}

final _hunk = RegExp(r'^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@');
String _path(String line) =>
    _limit(line.split('\t').first.replaceFirst(RegExp(r'^[ab]/'), ''), 1024);

List<_FilePatch> _files(String patch, String fallback) {
  final lines = const LineSplitter().convert(_limit(patch, 524288));
  final result = <_FilePatch>[];
  _FilePatch? file;
  bool awaitingPaths = false;
  int oldLeft = 0, newLeft = 0;
  for (var i = 0; i < lines.length; i++) {
    final line = lines[i];
    if (line.startsWith('diff --git ')) {
      file = _FilePatch(_path(line.substring(11).split(' b/').last));
      result.add(file);
      awaitingPaths = true;
      oldLeft = newLeft = 0;
    } else if (oldLeft <= 0 &&
        newLeft <= 0 &&
        line.startsWith('--- ') &&
        i + 1 < lines.length &&
        lines[i + 1].startsWith('+++ ')) {
      final old = _path(line.substring(4));
      final next = _path(lines[++i].substring(4));
      final name = next == '/dev/null' ? old : next;
      if (file == null || !awaitingPaths) {
        file = _FilePatch(name);
        result.add(file);
      } else {
        file.name = name;
      }
      awaitingPaths = false;
    } else {
      if (file == null) {
        file = _FilePatch(fallback);
        result.add(file);
      }
      file.lines.add(line);
      final match = _hunk.firstMatch(line);
      if (match != null) {
        awaitingPaths = false;
        oldLeft = int.tryParse(match[2] ?? '') ?? 1;
        newLeft = int.tryParse(match[4] ?? '') ?? 1;
      } else if (line.startsWith('+')) {
        file.added++;
        newLeft--;
      } else if (line.startsWith('-')) {
        file.removed++;
        oldLeft--;
      } else if (line.startsWith(' ')) {
        oldLeft--;
        newLeft--;
      }
    }
    if (result.length >= 512 || i >= 16000) {
      file.lines.add('…');
      break;
    }
  }
  return result;
}

class UnifiedDiff extends StatelessWidget {
  const UnifiedDiff(this.patch, {super.key, this.fileName});
  final String patch;
  final String? fileName;
  @override
  Widget build(BuildContext context) {
    final t = AppStrings.of(context).t;
    final files = _files(patch, fileName ?? t('mobile.diff'));
    if (files.isEmpty) return Text(t('mobile.empty'));
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final (index, file) in files.indexed)
          _DiffCard(file, key: ValueKey((index, file.name))),
      ],
    );
  }
}

class _DiffCard extends StatefulWidget {
  const _DiffCard(this.file, {super.key});
  final _FilePatch file;
  @override
  State<_DiffCard> createState() => _DiffCardState();
}

class _DiffCardState extends State<_DiffCard> {
  bool open = false;
  @override
  Widget build(BuildContext context) {
    final p = AppTokens.of(context);
    final file = widget.file;
    return AppCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Semantics(
            expanded: open,
            button: true,
            child: InkWell(
              onTap: () => setState(() => open = !open),
              child: ConstrainedBox(
                constraints: const BoxConstraints(minHeight: 44),
                child: Row(
                  children: [
                    Icon(open ? Icons.expand_more : Icons.chevron_right),
                    Expanded(child: Text(file.name, style: AppType.subtitle)),
                    Flexible(
                      child: Wrap(
                        spacing: 6,
                        children: [
                          Text(
                            '+${file.added}',
                            style: TextStyle(color: p.success),
                          ),
                          Text(
                            '-${file.removed}',
                            style: TextStyle(color: p.destructive),
                          ),
                        ],
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
          if (open)
            _scroll(
              Text.rich(
                TextSpan(children: _numbered(file, p)),
                style: AppType.subtitle.copyWith(fontFamily: 'monospace'),
                softWrap: false,
              ),
            ),
        ],
      ),
    );
  }

  List<TextSpan> _numbered(_FilePatch file, AppTokens p) {
    int old = 1, next = 1;
    final spans = <TextSpan>[];
    for (final line in file.lines) {
      final h = _hunk.firstMatch(line);
      if (h != null) {
        old = int.tryParse(h[1]!) ?? 1;
        next = int.tryParse(h[3]!) ?? 1;
      }
      final plus = line.startsWith('+'),
          minus = line.startsWith('-'),
          contextLine = line.startsWith(' ');
      final left = (minus || contextLine ? (old++).toString() : '').padLeft(4);
      final right = (plus || contextLine ? (next++).toString() : '').padLeft(4);
      spans.add(
        TextSpan(
          text: '$left $right  $line\n',
          style: TextStyle(
            color: plus
                ? p.success
                : minus
                ? p.destructive
                : h != null
                ? p.primary
                : p.foreground,
          ),
        ),
      );
    }
    return spans;
  }
}
