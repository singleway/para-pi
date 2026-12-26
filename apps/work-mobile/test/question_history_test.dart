import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
// Match the framework Material widgets used by the app.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/conversation/question_history.dart';
import 'package:work_mobile/src/conversation/transcript.dart';
import 'package:work_mobile/src/node/work_node.dart';
import 'package:work_mobile/src/work_code_view.dart';
import 'package:work_mobile/src/work_preferences.dart';

import 'support/node_tls.dart';

void main() {
  test(
    'native history sends opaque cursors and rejects a changed leaf',
    () async {
      final requests = <Map<String, String>>[];
      final authenticated = <bool>[];
      final node = await _historyNode(requests, authenticated);
      final first = await node.questionSummaries(session);
      expect(first.questions.single.entryId, anchor);
      expect(first.questions.single.hasImages, isTrue);
      final second = await node.questionSummaries(
        session,
        beforeId: first.nextBeforeId,
        leafId: first.leafId,
      );
      expect(second.questions.single.entryId, 'older');
      final window = await node.historicalMessages(
        session,
        anchorId: anchor,
        leafId: first.leafId!,
      );
      expect(window.nextBeforeId, anchor);
      expect(window.nextAfterId, 'reply');
      await expectLater(
        node.historicalMessages(session, afterId: 'after', leafId: leaf),
        throwsA(isA<NodeException>()),
      );
      expect(authenticated, everyElement(isTrue));
      expect(requests, [
        {'limit': '10', 'role': 'user'},
        {'limit': '10', 'role': 'user', 'beforeId': anchor, 'leafId': leaf},
        {'limit': '48', 'anchorId': anchor, 'leafId': leaf},
        {'limit': '48', 'afterId': 'after', 'leafId': leaf},
      ]);
    },
  );

  test('snapshot cursors read adjacent pages and reject overlaps', () async {
    final node = await _historyNode();
    final initial = await node.snapshot(session, limit: 80);
    expect(initial.historyCursor, (leaf: leaf, before: anchor));
    final older = await node.historicalMessages(
      session,
      leafId: leaf,
      beforeId: anchor,
    );
    final current = await node.historicalMessages(
      session,
      anchorId: anchor,
      leafId: leaf,
    );
    final joined = current.extend(older, earlier: true);
    expect(joined.messages.first['entryId'], 'older');
    expect(joined.messages.last['entryId'], 'reply');
    expect(joined.nextBeforeId, isNull);
    expect(joined.nextAfterId, 'reply');
    expect(joined.beforeSnapshot(anchor)!.messages.single['entryId'], 'older');
    expect(joined.beforeSnapshot('missing'), isNull);
    final newer = await node.historicalMessages(
      session,
      afterId: 'reply',
      leafId: leaf,
    );
    final full = joined.extend(newer, earlier: false);
    expect(full.nextAfterId, isNull);
    expect(full.messages.map((m) => m['entryId']), [
      'older',
      anchor,
      'step',
      'result',
      'reply',
      'newer',
    ]);
    expect(
      () => full.extend(older, earlier: true),
      throwsA(isA<NodeException>()),
    );
    expect((await node.snapshot(session, limit: 1)).historyCursor, isNull);
  });

  testWidgets('forks from a native question and closes only on success', (
    tester,
  ) async {
    final node = (await tester.runAsync(_historyNode))!;
    final forkedIds = <String>[];
    final openHistory = find.text('打开提问历史');
    final fork = find.text('从此提问创建分支');
    await tester.pumpWidget(
      MaterialApp(
        home: Builder(
          builder: (context) => Scaffold(
            body: TextButton(
              onPressed: () => showQuestionHistory(
                context,
                node: node,
                sessionId: session,
                nativeHistory: true,
                messages: const [],
                forkFromQuestion: (entryId) async {
                  forkedIds.add(entryId);
                  final title = await showDialog<String>(
                    context: context,
                    builder: (dialogContext) => AlertDialog(
                      title: const Text('分支名称'),
                      actions: [
                        TextButton(
                          onPressed: () => Navigator.pop(dialogContext),
                          child: const Text('取消'),
                        ),
                        TextButton(
                          onPressed: () => Navigator.pop(dialogContext, '分支'),
                          child: const Text('创建'),
                        ),
                      ],
                    ),
                  );
                  if (title == null) throw const QuestionHistoryForkCancelled();
                  if (forkedIds.length == 2) throw StateError('Fork failed');
                  if (!context.mounted) return;
                  unawaited(
                    Navigator.of(context).push<void>(
                      MaterialPageRoute<void>(
                        builder: (_) =>
                            Scaffold(appBar: AppBar(title: Text(title))),
                      ),
                    ),
                  );
                },
              ),
              child: const Text('打开提问历史'),
            ),
          ),
        ),
      ),
    );

    Future<void> load(Finder target, Finder ready) async {
      await tester.runAsync(() async {
        await tester.tap(target);
        for (var attempt = 0; attempt < 100; attempt++) {
          await tester.pump(const Duration(milliseconds: 50));
          if (ready.evaluate().isNotEmpty) return;
          await Future<void>.delayed(const Duration(milliseconds: 10));
        }
        expect(ready, findsOneWidget);
      });
      await tester.pumpAndSettle();
    }

    final question = find.text('fixture question');
    await load(openHistory, question);
    expect(fork, findsNothing);
    await load(find.text('更早的提问'), find.text('older question'));
    await load(find.text('older question'), find.text('older reply'));
    expect(fork, findsNothing);
    await tester.pageBack();
    await tester.pumpAndSettle();
    await load(find.text('更新的提问'), question);
    await load(question, fork);

    await tester.tap(fork);
    await tester.pumpAndSettle();
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    expect(fork, findsOneWidget);
    expect(find.text('fixture reply'), findsOneWidget);

    await tester.tap(fork);
    await tester.pumpAndSettle();
    await tester.tap(find.text('创建'));
    await tester.pumpAndSettle();
    expect(fork, findsOneWidget);
    expect(find.text('无法从此提问创建分支。'), findsOneWidget);

    await tester.tap(fork);
    await tester.pumpAndSettle();
    await tester.tap(find.text('创建'));
    await tester.pumpAndSettle();
    expect(forkedIds, [anchor, anchor, anchor]);
    expect(find.text('分支'), findsOneWidget);
    await tester.pageBack();
    await tester.pumpAndSettle();
    expect(openHistory, findsOneWidget);
  });

  for (final native in [false, true]) {
    testWidgets(
      'minimal history folds the selected turn and preserves its position (native: $native)',
      (t) async {
        final node = native ? (await t.runAsync(_historyNode))! : _UnusedNode();
        final messages = Transcript.fromSnapshot(
          SessionSnapshot(
            sessionId: session,
            lastSeq: 0,
            messages: _turn,
            events: const [],
            pendingDialogs: const [],
            hasMore: false,
          ),
        ).messages;
        await t.pumpWidget(
          WorkPreferencesScope(
            preferences: const WorkPreferences(
              minimalActivity: true,
              messageFontSize: 18,
            ),
            child: MaterialApp(
              home: Builder(
                builder: (context) => Scaffold(
                  body: TextButton(
                    onPressed: () => showQuestionHistory(
                      context,
                      node: node,
                      sessionId: session,
                      nativeHistory: native,
                      messages: messages,
                      initialQuestion: native
                          ? (entryId: anchor, leafId: leaf)
                          : null,
                      forkFromQuestion: (_) async => fail('Unexpected fork'),
                    ),
                    child: const Text('open'),
                  ),
                ),
              ),
            ),
          ),
        );
        if (native) {
          await t.runAsync(() async {
            await t.tap(find.text('open'));
            for (
              var i = 0;
              i < 100 && find.text('fixture reply').evaluate().isEmpty;
              i++
            ) {
              await t.pump(const Duration(milliseconds: 50));
              await Future<void>.delayed(const Duration(milliseconds: 10));
            }
          });
        } else {
          await t.tap(find.text('open'));
          await t.pumpAndSettle();
          await t.tap(find.text('fixture question'));
        }
        await t.pumpAndSettle();
        final header = find.text('已用时 6 s');
        expect(t.widget<Text>(header).style?.fontSize, 18);
        expect(find.text('从此提问创建分支'), native ? findsOneWidget : findsNothing);
        expect(find.text('fixture reply'), findsOneWidget);
        expect(find.text('已更改 1 个文件'), findsOneWidget);
        expect(find.text('demo.dart'), findsNothing);
        expect(find.text('编辑文件'), findsNothing);
        expect(find.text('思考过程'), findsNothing);
        final y = t.getTopLeft(header).dy;
        await t.tap(header);
        await t.pumpAndSettle();
        expect(t.getTopLeft(header).dy, closeTo(y, 1));
        expect(find.text('编辑文件'), findsOneWidget);
        expect(find.text('思考过程'), findsOneWidget);
        expect(find.text('reviewing'), findsNothing);
        expect(find.byType(WorkCodeView), findsNothing);
        await t.tap(find.text('思考过程'));
        await t.pumpAndSettle();
        expect(find.text('reviewing'), findsOneWidget);
        expect(find.byType(WorkCodeView), findsNothing);
        await t.tap(header);
        await t.pumpAndSettle();
        expect(t.getTopLeft(header).dy, closeTo(y, 1));
        expect(find.text('编辑文件'), findsNothing);
        expect(find.text('fixture reply'), findsOneWidget);
        if (native) {
          await t.runAsync(() async {
            await t.tap(find.text('更新的消息'));
            for (
              var i = 0;
              i < 100 && find.text('newer question').evaluate().isEmpty;
              i++
            ) {
              await t.pump(const Duration(milliseconds: 50));
              await Future<void>.delayed(const Duration(milliseconds: 10));
            }
          });
          await t.pumpAndSettle();
          expect(find.text('newer question'), findsOneWidget);
          expect(find.text('fixture reply'), findsOneWidget);
          expect(find.text('从此提问创建分支'), findsOneWidget);
          expect(t.getTopLeft(header).dy, closeTo(y, 1));
        }
      },
    );
  }

  testWidgets('history window loads older messages at the scroll edge', (
    tester,
  ) async {
    final messages = [
      for (var turn = 1; turn <= 40; turn++) ...[
        {'role': 'user', 'content': 'question $turn'},
        {'role': 'assistant', 'content': 'reply $turn'},
      ],
    ];
    await tester.pumpWidget(
      MaterialApp(
        home: Builder(
          builder: (context) => Scaffold(
            body: TextButton(
              onPressed: () => showQuestionHistory(
                context,
                node: _UnusedNode(),
                sessionId: 'session',
                nativeHistory: false,
                messages: Transcript.fromSnapshot(
                  SessionSnapshot(
                    sessionId: 'session',
                    lastSeq: 0,
                    messages: messages,
                    events: const [],
                    pendingDialogs: const [],
                    hasMore: true,
                  ),
                ).messages,
              ),
              child: const Text('打开提问历史'),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('打开提问历史'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('question 40'));
    await tester.pumpAndSettle();
    expect(find.text('question 1'), findsNothing);

    await tester.drag(find.byType(CustomScrollView), const Offset(0, -6000));
    await tester.pumpAndSettle();
    expect(find.text('更早的消息'), findsNothing);
  });

  testWidgets('legacy questions page locally and return to the live route', (
    tester,
  ) async {
    final transcript = Transcript.fromSnapshot(
      SessionSnapshot(
        sessionId: 'session',
        lastSeq: 0,
        messages: [
          for (var turn = 1; turn <= 11; turn++) ...[
            {'role': 'user', 'content': 'question $turn'},
            {'role': 'assistant', 'content': 'reply $turn'},
          ],
        ],
        events: const [],
        pendingDialogs: const [],
        hasMore: true,
      ),
    );
    await tester.pumpWidget(
      MaterialApp(
        home: Builder(
          builder: (context) => Scaffold(
            body: TextButton(
              onPressed: () => showQuestionHistory(
                context,
                node: _UnusedNode(),
                sessionId: 'session',
                nativeHistory: false,
                messages: transcript.messages,
                forkFromQuestion: (_) async => fail('Legacy ID used to fork'),
              ),
              child: const Text('打开提问历史'),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('打开提问历史'));
    await tester.pumpAndSettle();
    expect(find.text('question 11'), findsOneWidget);
    expect(find.text('question 1'), findsNothing);
    await tester.tap(find.text('更早的提问'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('question 1'));
    await tester.pumpAndSettle();
    expect(find.text('reply 1'), findsOneWidget);
    expect(find.text('从此提问创建分支'), findsNothing);
    await tester.tap(find.text('返回最新消息'));
    await tester.pumpAndSettle();
    expect(find.text('打开提问历史'), findsOneWidget);
    expect(find.byType(ChatMessageTile), findsNothing);
  });
}

const session = 'history-fixture';
const leaf = 'leaf /?&';
const anchor = 'question /?&';

const _turn = <Json>[
  {
    'entryId': anchor,
    'role': 'user',
    'content': 'fixture question',
    'timestamp': 1000,
  },
  {
    'entryId': 'step',
    'role': 'assistant',
    'content': [
      {'type': 'thinking', 'thinking': 'reviewing'},
      {
        'type': 'toolCall',
        'id': 'call',
        'name': 'edit',
        'arguments': {'path': 'demo.dart'},
      },
    ],
  },
  {
    'entryId': 'result',
    'role': 'toolResult',
    'toolCallId': 'call',
    'toolName': 'edit',
    'isError': false,
    'content': 'ok',
    'details': {
      'patch': '--- a/demo.dart\n+++ b/demo.dart\n@@ -1 +1 @@\n-old\n+new\n',
    },
  },
  {
    'entryId': 'reply',
    'role': 'assistant',
    'content': 'fixture reply',
    'timestamp': 7000,
  },
];

Future<WorkNode> _historyNode([
  List<Map<String, String>>? requests,
  List<bool>? authenticated,
]) async {
  const nodeId = 'node-fixture';
  final cookieName =
      'para_pi_desktop_${sha256.convert(utf8.encode('mobile-tls:$nodeId')).toString().substring(0, 16)}';
  final token = 'a' * 64;
  final tls = await NodeTls.start();
  final server = tls.server;
  addTearDown(() => server.close(force: true));
  server.listen((request) async {
    final response = request.response;
    final endpoint = request.uri.pathSegments.last;
    final query = request.uri.queryParameters;
    if (endpoint == 'redeem') {
      await request.drain<void>();
      response.cookies.add(
        Cookie(cookieName, token)
          ..path = '/'
          ..secure = true,
      );
    }
    if (endpoint.startsWith('message-')) {
      requests?.add(query);
      authenticated?.add(
        request.method == 'GET' &&
            request.uri.pathSegments[3] == session &&
            request.headers.value('x-rpi-web') == '1' &&
            request.headers.value(HttpHeaders.cookieHeader) ==
                '$cookieName=$token',
      );
    }
    const older = 'older';
    final payload = switch (endpoint) {
      'health' => {'sharingEnabled': true, 'nodeId': nodeId},
      'auth' || 'redeem' => {'authenticated': true},
      'snapshot' => {
        'sessionId': session,
        'firstId': query['limit'] == '1' ? 'bad' : anchor,
        'lastId': 'reply',
        'leafId': leaf,
        'hasMore': true,
        'messages': _turn,
      },
      'message-summaries' => {
        'filtered': true,
        'role': 'user',
        'leafId': leaf,
        'firstId': query.containsKey('beforeId') ? older : anchor,
        'lastId': query.containsKey('beforeId') ? older : anchor,
        'hasMore': !query.containsKey('beforeId'),
        'nextBeforeId': query.containsKey('beforeId') ? null : anchor,
        'messages': [
          {
            'entryId': query.containsKey('beforeId') ? older : anchor,
            'role': 'user',
            'preview': query.containsKey('beforeId')
                ? 'older question'
                : 'fixture question',
            'timestamp': 0,
            'hasImages': true,
          },
        ],
      },
      'message-window' when query['afterId'] == 'reply' => {
        'leafId': leaf,
        'firstId': 'newer',
        'lastId': 'newer',
        'hasMoreBefore': true,
        'nextBeforeId': 'newer',
        'hasMoreAfter': false,
        'messages': [
          {'entryId': 'newer', 'role': 'user', 'content': 'newer question'},
        ],
      },
      'message-window'
          when query['anchorId'] == older || query['beforeId'] == anchor =>
        {
          'leafId': leaf,
          'firstId': older,
          'lastId': older,
          'hasMoreBefore': false,
          'hasMoreAfter': false,
          'messages': [
            {'entryId': older, 'role': 'assistant', 'content': 'older reply'},
          ],
        },
      'message-window' => {
        'leafId': query.containsKey('afterId') ? 'changed' : leaf,
        'firstId': anchor,
        'lastId': 'reply',
        'nextBeforeId': anchor,
        'nextAfterId': 'reply',
        'hasMoreBefore': true,
        'hasMoreAfter': true,
        'messages': _turn,
      },
      _ => throw StateError('Unexpected endpoint: $endpoint'),
    };
    response.headers.contentType = ContentType.json;
    response.write(jsonEncode(payload));
    await response.close();
  });

  final node = await tls.connect(nodeId);
  addTearDown(node.close);
  return node;
}

class _UnusedNode extends Fake implements WorkNode {}
