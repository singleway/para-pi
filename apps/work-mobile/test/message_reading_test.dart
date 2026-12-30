// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/conversation/draft_attachment.dart';
import 'package:work_mobile/src/conversation/minimal_activity.dart';
import 'package:work_mobile/src/conversation/transcript.dart';
import 'package:work_mobile/src/work_controls.dart';
import 'package:work_mobile/src/node/work_node.dart';
import 'package:work_mobile/src/work_preferences.dart';

import 'content_actions_test.dart'
    show captureCopies, chooseMessageAction, message, showContent;

void main() {
  testWidgets(
    'minimal messages offer direct actions without an overflow menu',
    (t) async {
      final copies = captureCopies(t);
      String? edited, branched;
      const source = '**Hello** `world`';
      await showContent(
        t,
        Column(
          children: [
            ChatMessageTile(
              message: message({
                'role': 'user',
                'entryId': 'question',
                'content': 'prompt',
              }),
              collapseActivity: true,
              onEditInComposer: (v) => edited = v,
              onBranchFromQuestion: (v) => branched = v,
            ),
            ChatMessageTile(
              message: message({'role': 'assistant', 'content': source}),
              collapseActivity: true,
            ),
          ],
        ),
        preferences: const WorkPreferences(
          minimalActivity: true,
          userAvatar: 'person',
          assistantAvatar: 'bot',
        ),
      );
      expect(find.byTooltip('Message actions'), findsNothing);
      expect(find.byTooltip('Reply actions'), findsNothing);
      for (final action in [
        'Copy message',
        'Edit in composer',
        'Branch from this question',
        'Copy reply as Markdown',
      ]) {
        await t.tap(find.byTooltip(action));
        await t.pumpAndSettle();
      }
      expect(edited, 'prompt');
      expect(branched, 'question');
      expect(copies, ['prompt', source]);
      await chooseMessageAction(t, 'assistant', 'Copy plain text');
      expect(copies.last, 'Hello world');
    },
  );

  testWidgets(
    'minimal stream holds unfinished table and fence markers until complete',
    (t) async {
      final tr = Transcript.fromSnapshot(
        const SessionSnapshot(
          sessionId: 'chat',
          lastSeq: 0,
          status: 'running',
          messages: [],
          events: [],
          pendingDialogs: [],
          hasMore: false,
        ),
      );
      var seq = 0;
      Future<String> append(String delta) async {
        tr.apply(
          WireEvent(
            type: 'message_update',
            seq: ++seq,
            data: {'eventType': 'text_delta', 'delta': delta},
          ),
        );
        await showContent(
          t,
          SingleChildScrollView(
            child: ChatMessageTile(
              message: tr.streamingReply!,
              collapseActivity: true,
            ),
          ),
          preferences: const WorkPreferences(minimalActivity: true),
        );
        return t.widget<MarkdownBody>(find.byType(MarkdownBody)).data;
      }

      const header = '| Name | Result |\n';
      expect(await append('$header| -'), header);
      expect(await append('-- | --- |'), header);
      expect(
        await append('\n| a | ok |\n\n```text\n| a | b |\n| --- | --- |'),
        endsWith('| --- | --- |'),
      );
      expect(await append('\n``'), endsWith('| --- | --- |\n'));
      expect(tr.streamingReply!.text, endsWith('``'));
      expect(await append('`\n\ncomplete'), tr.streamingReply!.text);
      expect(find.text('complete'), findsOneWidget);
    },
  );

  testWidgets(
    'minimal groups count distinct known paths and fall back for failures',
    (t) async {
      await showContent(t, const SizedBox());
      final context = t.element(find.byType(Scaffold));
      TranscriptRow call(
        String id,
        String name,
        String path, {
        bool failed = false,
        bool redacted = false,
      }) => (
        message: message({
          'role': 'toolResult',
          'toolCallId': id,
          'toolName': name,
          'arguments': {'path': path, if (redacted) 'redacted': true},
          'isError': failed,
          'content': 'done',
        }),
        previousTodoUpdates: const <ChatMessage>[],
      );
      final a = call('a', 'read', 'lib/a.dart');
      final b = call('b', 'read', 'lib/a.dart');
      expect(minimalGroupSummary(context, [a, b]), 'Read 1 file');
      expect(
        minimalGroupSummary(context, [a, call('space', 'read', 'lib/a.dart ')]),
        'Read 2 files',
      );
      for (final uncertain in [
        call('masked', 'read', 'lib/a.dart', redacted: true),
        call('control', 'read', 'lib/\na.dart'),
        call('empty', 'read', ''),
      ]) {
        expect(minimalGroupSummary(context, [a, uncertain]), 'Read files ×2');
      }
      expect(
        minimalGroupSummary(context, [a, b, call('c', 'read', 'test/a.dart')]),
        'Read 2 files',
      );
      expect(
        minimalGroupSummary(context, [
          a,
          call('d', 'read', 'lib/a.dart', failed: true),
        ]),
        'Read files ×2',
      );
      expect(
        minimalGroupSummary(context, [
          call('1', 'bash', ''),
          call('2', 'bash', ''),
        ]),
        'Ran 2 commands',
      );
    },
  );

  testWidgets(
    'minimal branches fade without moving and honor disabled animations',
    (t) async {
      final opacityValue = AnimationController(
        vsync: t,
        duration: workDisclosureDuration,
      );
      addTearDown(opacityValue.dispose);
      Future<void> render(bool reduce) async {
        await t.pumpWidget(
          MaterialApp(
            home: MediaQuery(
              data: MediaQueryData(disableAnimations: reduce),
              child: Scaffold(
                body: ActivityBranch(
                  opacity: opacityValue,
                  child: const WorkDisclosureChevron(
                    expanded: true,
                    animate: true,
                  ),
                ),
              ),
            ),
          ),
        );
      }

      await render(false);
      final branch = find.byType(ActivityBranch);
      final opacity = find.descendant(
        of: branch,
        matching: find.byType(FadeTransition),
      );
      final y = t.getTopLeft(branch).dy;
      opacityValue.forward();
      await t.pump();
      await t.pump(workDisclosureDuration ~/ 2);
      expect(
        t.widget<FadeTransition>(opacity).opacity.value,
        inExclusiveRange(0, 1),
      );
      expect(t.getTopLeft(branch).dy, y);
      await t.pumpAndSettle();
      expect(t.widget<FadeTransition>(opacity).opacity.value, 1);
      expect(find.byType(AnimatedRotation), findsOneWidget);
      await render(true);
      expect(opacity, findsNothing);
      expect(find.byType(AnimatedRotation), findsNothing);
    },
  );

  test(
    'restore keeps over-limit text intact and accepts eight files',
    () async {
      for (final count in [8, 9, 200]) {
        final text = [
          'draft',
          for (var i = 0; i < count; i++) '[附件：$i.txt]\nitem$i',
        ].join('\n');
        final original = message({'role': 'user', 'content': text});
        final draft = await original.restoreDraft();
        expect(draft.attachments, hasLength(count == 8 ? 8 : 0));
        expect(draft.text, count == 8 ? 'draft' : text);
        expect(DraftAttachment.promptText(draft.text, draft.attachments), text);
      }
    },
  );

  for (final reading in [false, true]) {
    for (final compact in [false, true]) {
      testWidgets(
        'user stays right after avatar toggles (reading: $reading, compact: $compact)',
        (t) async {
          final prompt = message({'role': 'user', 'content': 'Hi'});
          final reply = message({'role': 'assistant', 'content': 'OK'});
          for (final avatar in ['none', 'star', 'none']) {
            await showContent(
              t,
              SizedBox(
                width: 340,
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    ChatMessageTile(message: prompt, compact: compact),
                    ChatMessageTile(message: reply, compact: compact),
                  ],
                ),
              ),
              preferences: WorkPreferences(
                readingLayout: reading,
                userAvatar: avatar,
                assistantAvatar: 'terminal',
              ),
            );
            final row = t.getRect(find.byType(ChatMessageTile).first);
            expect(
              t.getRect(find.widgetWithText(SelectableText, 'Hi')).right,
              closeTo(row.right - (reading ? 0 : 16), 1),
            );
            expect(
              t.getCenter(find.byTooltip('Copy message')).dx,
              greaterThan(row.center.dx),
            );
            expect(
              t.getRect(find.byIcon(Icons.terminal)).left,
              closeTo(row.left, 1),
            );
            if (avatar == 'star') {
              expect(
                t.getCenter(find.byIcon(Icons.star_outline)).dx,
                greaterThan(row.center.dx),
              );
            } else {
              expect(find.byIcon(Icons.star_outline), findsNothing);
            }
          }
        },
      );
    }
  }

  testWidgets('reply actions preserve Markdown and quote every line', (
    t,
  ) async {
    final copies = captureCopies(t);
    const source = '**Title**\n\n- `first`\n- second';
    String? quote;
    await showContent(
      t,
      ChatMessageTile(
        message: message({'role': 'assistant', 'content': source}),
        onQuoteInComposer: (s) => quote = s,
      ),
    );
    await chooseMessageAction(t, 'assistant', 'Copy plain text');
    await t.tap(find.byTooltip('Copy reply as Markdown'));
    await t.pumpAndSettle();
    expect(copies, ['Title\n\n• first\n• second', source]);
    await chooseMessageAction(t, 'assistant', 'Quote in composer');
    expect(quote, '> **Title**\n> \n> - `first`\n> - second\n\n');
  });

  testWidgets('ask again recovers real images and serialized text files', (
    t,
  ) async {
    const pixel =
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jD1sAAAAASUVORK5CYII=';
    const source = ' ask \n[附件：a.txt]\n exact\n';
    final prompt = message({
      'role': 'user',
      'content': [
        {'type': 'text', 'text': source},
        {'type': 'image', 'data': pixel, 'mimeType': 'image/png'},
      ],
    });
    ChatMessage? selected;
    await showContent(
      t,
      ChatMessageTile(
        message: prompt,
        onRestoreInComposer: (m) => selected = m,
      ),
    );
    await chooseMessageAction(t, 'user', 'Ask again');
    final draft = await t.runAsync(() => selected!.restoreDraft());
    expect(draft!.text, ' ask ');
    expect(draft.attachments.first.imageBlock()['data'], pixel);
    expect(draft.attachments.last.text, ' exact\n');
    expect(DraftAttachment.promptText(draft.text, draft.attachments), source);
    final missing = message({
      'role': 'user',
      'content': [
        {'type': 'image', 'mimeType': 'image/png'},
      ],
    });
    await expectLater(missing.restoreDraft(), throwsFormatException);
    final partial = message({
      'role': 'user',
      'content': [
        {'type': 'text', 'text': 'caption'},
        {'type': 'text', 'redacted': true, 'text': 'unavailable'},
      ],
    });
    await expectLater(partial.restoreDraft(), throwsFormatException);
  });

  testWidgets(
    'reading layout shows only supplied times and keeps long replies complete',
    (t) async {
      await showContent(
        t,
        SingleChildScrollView(
          child: Column(
            children: [
              ChatMessageTile(
                message: message({
                  'role': 'user',
                  'timestamp': '2025-01-02T11:30:00',
                  'content': 'Question',
                }),
              ),
              for (final id in ['a', 'b'])
                ChatMessageTile(
                  message: message({'role': 'assistant', 'content': id * 1200}),
                ),
            ],
          ),
        ),
        preferences: const WorkPreferences(
          readingLayout: true,
          showMessageTime: true,
          userAvatar: 'star',
          assistantAvatar: 'terminal',
        ),
      );
      expect(find.text('2025-01-02 11:30'), findsOneWidget);
      expect(find.byIcon(Icons.star_outline), findsOneWidget);
      expect(find.byIcon(Icons.terminal), findsNWidgets(2));
      expect(find.text('You'), findsOneWidget);
      expect(find.text('Collapse reply'), findsNothing);
      expect(find.text('Expand reply'), findsNothing);
      expect(
        t
            .widgetList<MarkdownBody>(find.byType(MarkdownBody))
            .map((body) => body.data),
        ['a' * 1200, 'b' * 1200],
      );
    },
  );

  testWidgets('replies share styles until the theme or typography changes', (
    t,
  ) async {
    final replies = [
      for (final value in ['first', 'second'])
        message({'role': 'assistant', 'content': value}),
    ];
    Future<MarkdownStyleSheet> render(
      ThemeData theme,
      WorkPreferences prefs,
    ) async {
      await showContent(
        t,
        Theme(
          data: theme,
          child: Column(
            children: [
              for (final reply in replies) ChatMessageTile(message: reply),
            ],
          ),
        ),
        preferences: prefs,
      );
      final bodies = t.widgetList<MarkdownBody>(find.byType(MarkdownBody));
      expect(bodies.map((body) => body.data), ['first', 'second']);
      expect(bodies.last.styleSheet, same(bodies.first.styleSheet));
      return bodies.first.styleSheet!;
    }

    final light = ThemeData.light();
    final dark = ThemeData.dark();
    const initial = WorkPreferences();
    final original = await render(light, initial);
    expect(
      await render(light.copyWith(), initial.copyWith(showMessageTime: true)),
      same(original),
    );
    final larger = initial.copyWith(messageFontSize: 20);
    expect((await render(light, larger)).p!.fontSize, 20);
    final spaced = larger.copyWith(messageLineHeight: 2);
    final updated = await render(light, spaced);
    expect(updated.p!.height, 2);
    final night = await render(dark, spaced);
    for (final style in [updated, night]) {
      expect(style.code!.backgroundColor!.a, inExclusiveRange(0, 1));
    }
    expect(night.code!.backgroundColor, isNot(updated.code!.backgroundColor));
    expect(night.p!.fontSize, 20);
    expect(night.p!.height, 2);
    expect((await render(light, initial)).p, original.p);
  });

  testWidgets('unchanged history uses the latest project link handlers', (
    t,
  ) async {
    final reply = message({
      'role': 'assistant',
      'content':
          '[Guide](guide.md)\n\n`lib/main.dart:3`\n\n'
          'lib/file_name.dart:42\n\n'
          '[app.js:7](docs/app.js:9)',
    });
    final opened = <String>[];
    Future<void> render(String project) => showContent(
      t,
      ChatMessageTile(
        message: reply,
        openProjectLink: (href) {
          opened.add('$project/$href');
          return true;
        },
      ),
    );
    await render('old');
    final body = t.widget<MarkdownBody>(find.byType(MarkdownBody));
    await render('new');
    expect(t.widget<MarkdownBody>(find.byType(MarkdownBody)), same(body));
    await t.tap(find.text('Guide', findRichText: true));
    await t.tap(find.text('lib/main.dart:3'));
    await t.tap(find.text('lib/file_name.dart:42', findRichText: true));
    await t.tap(find.text('app.js:7', findRichText: true));
    expect(opened, [
      'new/guide.md',
      'new/lib/main.dart#L3',
      'new/lib/file_name.dart#L42',
      'new/docs/app.js:9',
    ]);
  });

  testWidgets(
    'streaming reuses closed code but updates growing code and preferences',
    (t) async {
      final copies = captureCopies(t);
      final transcript = Transcript.fromSnapshot(
        SessionSnapshot(
          sessionId: 'session',
          status: 'running',
          lastSeq: 0,
          messages: const [],
          events: const [],
          pendingDialogs: const [],
          hasMore: false,
        ),
      );
      var seq = 0;
      const wrapped = WorkPreferences(wrapCode: true);
      Future<void> render(
        String delta, [
        WorkPreferences prefs = wrapped,
      ]) async {
        if (delta.isNotEmpty) {
          transcript.apply(
            WireEvent(
              type: 'message_update',
              seq: ++seq,
              data: {'eventType': 'text_delta', 'delta': delta},
            ),
          );
        }
        await showContent(
          t,
          SingleChildScrollView(
            child: ChatMessageTile(message: transcript.streamingReply!),
          ),
          preferences: prefs,
        );
      }

      MarkdownBody body() => t.widget<MarkdownBody>(find.byType(MarkdownBody));
      Text line() => t.widget<Text>(find.text('final x = 1;'));

      await render('```dart\nfinal x');
      expect(find.text('final x'), findsOneWidget);
      await render(' = 1;\nprint(x);\n```\n\nDone');
      expect(find.text('final x'), findsNothing);
      final closed = line();
      final previous = body();
      await render(' now');
      expect(body().data, endsWith('Done now'));
      expect(body().styleSheet, same(previous.styleSheet));
      expect(body().builders, same(previous.builders));
      expect(line(), same(closed));
      await t.tap(find.byTooltip('Copy code'));
      await t.pumpAndSettle();
      expect(copies, ['final x = 1;\nprint(x);\n']);

      await render('', wrapped.copyWith(messageFontSize: 20));
      expect(body().styleSheet!.p!.fontSize, 20);
      await render('', wrapped.copyWith(codeFontSize: 18));
      expect(line().style!.fontSize, 18);
      expect(find.text('2  '), findsOneWidget);
      await render('', wrapped.copyWith(showCodeLineNumbers: false));
      expect(find.text('2  '), findsNothing);
      expect(find.text('final x = 1;\nprint(x);'), findsOneWidget);
      await render('', wrapped.copyWith(wrapCode: false));
      expect(find.text('1\n2'), findsOneWidget);
    },
  );

  testWidgets('wrapped phone code keeps a compact toolbar above the first line', (
    t,
  ) async {
    const source =
        '请先下载并完整阅读 RPI 收录 Skill https://rpi.bigfisharc.cn/skills/rpi-catalog-submission.md，然后提交。';
    final copies = captureCopies(t);
    await showContent(
      t,
      SizedBox(
        width: 300,
        child: SingleChildScrollView(
          child: ChatMessageTile(
            message: message({
              'role': 'assistant',
              'content': '```text\n$source\n```',
            }),
          ),
        ),
      ),
      preferences: const WorkPreferences(wrapCode: true),
    );
    final copy = find.byTooltip('Copy code');
    final fullscreen = find.byTooltip('Fullscreen code');
    final code = find.text(source);
    final block = find
        .ancestor(of: copy, matching: find.byType(Container))
        .first;
    expect(t.getCenter(copy).dy, t.getCenter(fullscreen).dy);
    expect(
      t.getTopLeft(code).dy - t.getTopLeft(block).dy,
      lessThanOrEqualTo(34),
    );
    expect(t.getBottomRight(copy).dy, lessThanOrEqualTo(t.getTopLeft(code).dy));
    expect(t.getSize(code).height, greaterThan(42));
    expect(find.text('1  '), findsOneWidget);
    expect(find.text('2  '), findsNothing);
    await t.tap(copy);
    await t.pumpAndSettle();
    expect(copies, ['$source\n']);
    expect(t.takeException(), isNull);
  });

  testWidgets(
    'wrapped fenced code opens fullscreen and copies without gutter',
    (t) async {
      final copies = captureCopies(t);
      const source = 'a < b && b > c\n  more  \n';
      await showContent(
        t,
        ChatMessageTile(
          message: message({
            'role': 'assistant',
            'content': '```dart\n$source```',
          }),
        ),
        preferences: const WorkPreferences(wrapCode: true, codeFontSize: 18),
      );
      expect(t.widget<Text>(find.text('  more  ')).style!.fontSize, 18);
      await t.tap(find.byTooltip('Fullscreen code'));
      await t.pumpAndSettle();
      await t.tap(find.byTooltip('Wrap code').last);
      await t.pumpAndSettle();
      await t.tap(find.byTooltip('Copy code').last);
      await t.pumpAndSettle();
      expect(copies, [source]);
    },
  );
}
