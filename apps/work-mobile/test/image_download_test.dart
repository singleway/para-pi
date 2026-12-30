import 'dart:async';
import 'dart:convert';

// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/conversation/attachment_tile.dart';
import 'package:work_mobile/src/conversation/draft_attachment.dart';
import 'package:work_mobile/src/conversation/message_images.dart';
import 'package:work_mobile/src/conversation/transcript.dart';
import 'package:work_mobile/src/image_download.dart';
import 'package:work_mobile/src/raster_image.dart';

import 'content_actions_test.dart' show message, showContent;

const _channel = MethodChannel('para_pi/image_download');
const _png =
    'iVBORw0KGgoAAAANSUhEUgAAAAQAAAACCAIAAADwyuo0AAAAEElEQVR4nGMwXvUOjhiQOQC0ug5ZNh9CuQAAAABJRU5ErkJggg==';
final _bytes = base64Decode(_png);

List<MethodCall> _capture(WidgetTester t, Future<String> Function() save) {
  final calls = <MethodCall>[];
  final messenger = t.binding.defaultBinaryMessenger;
  messenger.setMockMethodCallHandler(_channel, (call) async {
    calls.add(call);
    return save();
  });
  addTearDown(() => messenger.setMockMethodCallHandler(_channel, null));
  return calls;
}

void main() {
  test(
    'download format follows the bytes without widening attachment support',
    () {
      expect(RasterImageFormat.detect(_bytes), RasterImageFormat.png);
      final jpeg = Uint8List.fromList([0xff, 0xd8, 0xff]);
      expect(RasterImageFormat.detect(jpeg)?.extension, 'jpg');
      expect(DraftAttachment.imageMime(jpeg), 'image/jpeg');
      for (final entry in {
        'GIF87a': 'gif',
        'GIF89a': 'gif',
        'RIFF0000WEBP': 'webp',
        'BM': 'bmp',
      }.entries) {
        final data = ascii.encode(entry.key);
        expect(RasterImageFormat.detect(data)?.extension, entry.value);
        expect(DraftAttachment.imageMime(data), isNull);
      }
      expect(RasterImageFormat.detect(ascii.encode('RIFF0000WAVE')), isNull);
      expect(RasterImageFormat.detect(Uint8List(0)), isNull);
    },
  );

  testWidgets(
    'long press on an attachment saves only that image, not the message',
    (t) async {
      final calls = _capture(t, () async => 'downloads');
      await showContent(
        t,
        ChatMessageTile(
          collapseActivity: true,
          message: message({
            'role': 'user',
            'content': [
              {'type': 'text', 'text': 'caption'},
              {'type': 'image', 'mimeType': 'image/png', 'data': _png},
            ],
          }),
        ),
      );
      await t.longPress(find.byType(MessageImage));
      await t.pumpAndSettle();
      expect(find.text('Image actions'), findsOneWidget);
      expect(find.text('Copy message text'), findsNothing);
      expect(find.byType(InteractiveViewer), findsNothing);
      expect(calls, isEmpty);
      await t.tap(find.text('Download image'));
      await t.pumpAndSettle();
      expect(calls.single.method, 'save');
      expect(calls.single.arguments, {
        'bytes': _bytes,
        'mime': 'image/png',
        'extension': 'png',
      });
      expect(find.text('Image saved to Downloads/ParaPi.'), findsOneWidget);
    },
  );

  testWidgets(
    'preview saves original bytes once while zoomed, cancellation keeps it open',
    (t) async {
      final pending = Completer<String>();
      final calls = _capture(t, () => pending.future);
      await showContent(
        t,
        MessageImage(bytes: _bytes, index: 0, multiple: false),
      );
      await t.tap(find.byType(MessageImage));
      await t.pumpAndSettle();
      await t.tap(find.byTooltip('Zoom in'));
      await t.pumpAndSettle();
      final button = find.byTooltip('Download image');
      await t.tap(button);
      await t.pump();
      await t.tap(button);
      await t.pump();
      expect(calls.single.arguments['bytes'], _bytes);
      pending.complete('cancelled');
      await t.pumpAndSettle();
      expect(find.text('Image saved.'), findsNothing);
      expect(find.textContaining('Could not save'), findsNothing);
      expect(find.byTooltip('Fit image'), findsOneWidget);
      await t.longPress(find.byType(InteractiveViewer));
      await t.pumpAndSettle();
      expect(find.text('Download image'), findsOneWidget);
      await t.tap(find.text('Download image'));
      await t.pumpAndSettle();
      expect(calls, hasLength(2));
      await t.tap(find.byTooltip('Close image'));
      await t.pumpAndSettle();
      expect(find.byType(InteractiveViewer), findsNothing);
    },
  );

  testWidgets('draft image keeps its original data, failure allows retry', (
    t,
  ) async {
    final file = await t.runAsync(
      () => DraftAttachment.fromBytes('test.jpg', _bytes),
    );
    var failed = false;
    final calls = _capture(t, () async {
      if (failed) return 'saved';
      failed = true;
      throw PlatformException(code: 'image_save_failed');
    });
    await t.pumpWidget(
      MaterialApp(
        home: Scaffold(body: AttachmentTile(file: file!, onRemove: null)),
      ),
    );
    await t.longPress(find.byType(Image));
    await t.pumpAndSettle();
    await t.tap(find.text('下载图片'));
    await t.pumpAndSettle();
    expect(find.text('图片下载失败，请重试。'), findsOneWidget);
    expect(calls.single.arguments['extension'], 'png');
    await t.pump(const Duration(seconds: 5));
    await t.tap(find.byType(Image));
    await t.pumpAndSettle();
    await t.tap(find.byTooltip('下载图片'));
    await t.pumpAndSettle();
    expect(find.text('图片已保存。'), findsOneWidget);
    expect(calls.last.arguments['bytes'], _bytes);
  });

  testWidgets('unsupported image bytes never reach the file provider', (
    t,
  ) async {
    final calls = _capture(t, () async => 'saved');
    await showContent(t, ImageDownloadButton(bytes: ascii.encode('<svg/>')));
    await t.tap(find.byTooltip('Download image'));
    await t.pumpAndSettle();
    expect(find.text('Unsupported image format.'), findsOneWidget);
    expect(calls, isEmpty);
  });
}
