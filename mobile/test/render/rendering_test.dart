import 'dart:async';
import 'dart:convert';
import '../chat/recording.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile_client/contracts/api.dart';
import 'package:mobile_client/contracts/conversations.dart';
import 'package:mobile_client/contracts/json.dart';
import 'package:mobile_client/core/design/design.dart';
import 'package:mobile_client/rendering/rendering.dart';

class _Repository implements ConversationRepository {
  @override
  dynamic noSuchMethod(Invocation invocation) =>
      throw UnsupportedError(invocation.memberName.toString());
  final calls = <int>[];
  final result = Completer<Json>();
  @override
  Future<Json> fullEvent(String conversationId, int sequence) {
    expect(conversationId, 'c');
    calls.add(sequence);
    return result.future;
  }
}

final theme = buildTheme(AppStyle.modern, Brightness.light);
Widget host(Widget child) => MaterialApp(
  theme: theme,
  home: Scaffold(
    body: MediaQuery(
      data: const MediaQueryData(textScaler: TextScaler.linear(2)),
      child: SizedBox(width: 320, child: SingleChildScrollView(child: child)),
    ),
  ),
);

LiveEvent event(int seq, Json data) => LiveEvent({
  'sequence': seq,
  'turn_id': 't',
  'event': {'type': 'tool', 'item_id': 'a', ...data},
});

void main() {
  test('quoted command decodes once and plain paths remain literal', () {
    const command =
        'echo "hi"\n'
        r'C:\temp\new';
    expect(commandText(jsonEncode(command)), command);
    expect(commandText(command), command);
    expect(commandText(['git', 'status']), 'git status');
  });
  testWidgets(
    'successful command folds to one readable line and opens plain details',
    (tester) async {
      final data = jsonDecode(recording) as Json;
      final events = asJsonList(
        data['rows'],
      ).map(LiveEvent.new).where((e) => e.type == 'tool').toList();
      await tester.pumpWidget(host(ToolRunGroup(events: events)));
      expect(find.textContaining('commandExecution'), findsNothing);
      expect(find.text('Input'), findsNothing);
      await tester.tap(find.textContaining('Command'));
      await tester.pumpAndSettle();
      final blocks = tester
          .widgetList<CodeBlock>(find.byType(CodeBlock))
          .map((b) => b.source);
      expect(blocks.first, contains(r'C:\WINDOWS'));
      expect(blocks.last, 'hello\n');
      expect(blocks.first, isNot(contains(r'C:\\WINDOWS')));
    },
  );
  testWidgets('git metadata stays with its hunk, including header-like content', (
    tester,
  ) async {
    await tester.pumpWidget(
      host(
        const UnifiedDiff(
          'diff --git a/x b/x\nindex 01..02 100644\n--- a/x\n+++ b/x\n@@ -2 +2 @@\n--- text\n+++ text',
        ),
      ),
    );
    expect(find.text('x'), findsOneWidget);
    expect(find.text('+1'), findsOneWidget);
    expect(find.text('-1'), findsOneWidget);
  });

  testWidgets('latest action and input are scoped to the correct tool', (
    tester,
  ) async {
    await tester.pumpWidget(
      host(
        ToolRunGroup(
          events: [
            event(1, {
              'name': 'Read',
              'input': {'path': 'first'},
            }),
            event(2, {
              'item_id': 'b',
              'name': 'Write',
              'input': {'path': 'second'},
            }),
          ],
        ),
      ),
    );
    expect(find.text('Write second'), findsOneWidget);
    expect(find.text('Input'), findsNothing);
    await tester.tap(find.text('Write second'));
    await tester.pump();
    expect(find.text('Input'), findsNWidgets(2));
    expect(find.textContaining('first', findRichText: true), findsOneWidget);
  });

  testWidgets('image previews use only validated attachment IDs', (
    tester,
  ) async {
    final ids = <String>[];
    Widget preview(String id) => AttachmentPreview(
      attachment: {'file_id': id, 'name': 'capture', 'mime': 'image/png'},
      imageLoader: (id, name) {
        ids.add(id);
        return Text('image $name');
      },
    );
    await tester.pumpWidget(host(preview('file:///private')));
    expect(ids.isEmpty, true);
    await tester.pumpWidget(host(preview('123')));
    expect(ids, ['123']);
    expect(find.text('image capture'), findsOneWidget);
  });
  testWidgets('stream updates only rebuild the changed block', (tester) async {
    var builds = 0;
    Widget loader(Uri url, String alt) {
      builds++;
      return Text(alt);
    }

    Widget message(String tail) => ChatMarkdown(
      '![diagram](https://example.org/a)\n\n$tail',
      imageLoader: loader,
    );
    await tester.pumpWidget(host(message('one')));
    expect(builds, 1);
    final first = tester.widget(find.text('diagram'));
    await tester.pumpWidget(host(message('one two')));
    expect(builds, 1);
    expect(identical(tester.widget(find.text('diagram')), first), true);
    expect(find.text('one two', findRichText: true), findsOneWidget);
    await tester.pumpWidget(host(message('edited')));
    expect(find.text('one two', findRichText: true), findsNothing);
  });

  testWidgets('only safe link taps reach caller; no raw image or active tasks', (
    tester,
  ) async {
    final links = <Uri>[];
    await tester.pumpWidget(
      host(
        ChatMarkdown(
          '[ok](https://example.org) [bad](javascript:alert) ![x](file:///secret)\n\n<img src="https://example.org">\n\n> quote\n\n- [x] done\n- [ ] next\n\n|A|B|\n|---|---|\n|1|2|',
          onLink: links.add,
          imageLoader: (uri, alt) => throw StateError('unsafe image'),
        ),
      ),
    );
    expect(links.isEmpty, true);
    expect(find.byType(Image), findsNothing);
    expect(find.byType(Table), findsOneWidget);
    expect(find.byIcon(Icons.check_box_outlined), findsOneWidget);
    expect(find.byType(TextButton), findsOneWidget);
    expect(tester.getSize(find.byType(TextButton)).shortestSide >= 44, true);
    await tester.tap(find.text('ok'));
    expect(links.single.host, 'example.org');
    expect(tester.takeException(), null);
  });

  testWidgets('copy preserves code; offline colours and diagram fallback', (
    tester,
  ) async {
    String? copied;
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') copied = call.arguments['text'];
        return null;
      },
    );
    try {
      final source = 'final a = 12; // ${'x' * 400}';
      await tester.pumpWidget(host(CodeBlock(source, language: 'dart')));
      final code = tester.widget<Text>(find.text(source));
      final spans = (code.textSpan! as TextSpan).children!;
      expect(
        spans.whereType<TextSpan>().any(
          (s) => s.text == 'final' && s.style?.color != null,
        ),
        true,
      );
      await tester.tap(find.byTooltip('Copy'));
      await tester.pump();
      expect(copied, source);
    } finally {
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        null,
      );
    }
    await tester.pumpWidget(
      host(const ChatMarkdown('~~~mermaid\ngraph TD\nA-->B\n~~~')),
    );
    await tester.pumpAndSettle();
    expect(find.byType(MermaidBlock), findsOneWidget);
    // The renderer never becomes ready here, so its 8 s limit shows the source.
    await tester.pump(const Duration(seconds: 9));
    await tester.pump();
    expect(find.textContaining('A-->B', findRichText: true), findsOneWidget);
  });

  testWidgets('two independent lazy diffs, paired numbers, bounded scrolling', (
    tester,
  ) async {
    final diff =
        '--- a/one\n+++ b/one\n@@ -7 +9 @@\n-old\n+new\n--- a/two\n+++ b/two\n@@ -0,0 +1,201 @@\n'
        '${'+row\n' * 201}';
    await tester.pumpWidget(host(UnifiedDiff(diff)));
    expect(find.textContaining('-old', findRichText: true), findsNothing);
    expect(find.textContaining('+201'), findsOneWidget);
    await tester.tap(find.text('one'));
    await tester.pump();
    expect(
      find.textContaining(RegExp(r'7\s+-old'), findRichText: true),
      findsOneWidget,
    );
    expect(
      find.textContaining(RegExp(r'9\s+\+new'), findRichText: true),
      findsOneWidget,
    );
    expect(find.textContaining('+row', findRichText: true), findsNothing);
    await tester.tap(find.text('one'));
    await tester.pump();
    await tester.tap(find.text('two'));
    await tester.pump();
    expect(
      tester.getSize(find.byType(SingleChildScrollView).at(1)).height <= 420,
      true,
    );
    expect(tester.takeException(), null);
  });

  testWidgets(
    'failure opens on update; full output uses output sequence once',
    (tester) async {
      final repo = _Repository();
      final events = [
        event(1, {
          'name': 'Bash',
          'input': {'command': 'pwd', '_sealed': 'hidden'},
          'state': 'running',
        }),
      ];
      Widget group() => ToolRunGroup(
        events: List.of(events),
        loadFull: (seq) => repo.fullEvent('c', seq),
      );
      await tester.pumpWidget(host(group()));
      expect(find.text('Input'), findsNothing);
      events.addAll([
        event(2, {
          'output': {'text': 'head', 'truncated': true},
        }),
        event(3, {'state': 'failed', 'duration_ms': 15}),
      ]);
      await tester.pumpWidget(host(group()));
      expect(find.text('Input'), findsOneWidget);
      expect(find.textContaining('hidden', findRichText: true), findsNothing);
      expect(find.textContaining('15 ms'), findsOneWidget);
      expect(repo.calls.isEmpty, true);
      final button = find.text('View full output');
      await tester.ensureVisible(button);
      await tester.tap(button);
      await tester.pump();
      expect(repo.calls, [2]);
      expect(find.byType(CircularProgressIndicator), findsOneWidget);
      repo.result.complete({
        'sequence': 2,
        'event': {
          'output': {'text': 'complete'},
        },
      });
      await tester.pumpAndSettle();
      expect(find.text('complete', findRichText: true), findsOneWidget);
      expect(repo.calls, [2]);
    },
  );
  for (final kind in [
    ApiErrorKind.network,
    ApiErrorKind.forbidden,
    ApiErrorKind.server,
  ]) {
    testWidgets('full output handles $kind without retry', (tester) async {
      var calls = 0;
      await tester.pumpWidget(
        host(
          ToolRunGroup(
            events: [
              event(1, {
                'state': 'failed',
                'output': {'truncated': true},
              }),
            ],
            loadFull: (seq) async {
              calls++;
              throw ApiException(kind);
            },
          ),
        ),
      );
      final button = find.text('View full output');
      await tester.ensureVisible(button);
      await tester.tap(button);
      await tester.pumpAndSettle();
      expect(calls, 1);
      final key = kind == ApiErrorKind.network
          ? 'offline'
          : kind == ApiErrorKind.forbidden
          ? 'forbidden'
          : 'unavailable';
      expect(
        find.text(const AppStrings(Locale('en')).t('mobile.$key')),
        findsOneWidget,
      );
    });
  }
  testWidgets('deep cyclic trees, long attachments, empty and hostile text', (
    tester,
  ) async {
    final nodes = List.generate(
      205,
      (i) => RunNode({
        'id': '$i',
        'parent': ((i + 1) % 205).toString(),
        'agent_name': 'node$i',
        'state': 'running',
      }),
    );
    await tester.pumpWidget(host(SubagentTree(nodes: nodes)));
    expect(find.text('node204'), findsOneWidget);
    await tester.pumpWidget(
      host(AttachmentPreview(attachment: {'name': 'x' * 900, 'text': 'note'})),
    );
    expect(find.text('note'), findsOneWidget);
    await tester.pumpWidget(host(ChatMarkdown('> ' * 5000 + 'deep')));
    expect(tester.takeException(), null);
    await tester.pumpWidget(host(const SubagentTree(nodes: [])));
    expect(find.text('Nothing here yet'), findsOneWidget);
  });
}
