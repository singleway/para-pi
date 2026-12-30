// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import 'raster_image.dart';
import 'work_context_menu.dart';
import 'work_language.dart';
import 'work_notice.dart';

const _channel = MethodChannel('para_pi/image_download');
// A system document picker can serve only one pending export at a time.
final _saving = ValueNotifier<Uint8List?>(null);

String _label(BuildContext context) => context.tr('下载图片', 'Download image');

Future<void> showImageDownload(BuildContext context, Uint8List bytes) async {
  if (_saving.value != null) return;
  final save = await showWorkContextMenu<bool>(
    context,
    title: context.tr('图片操作', 'Image actions'),
    items: [
      WorkMenuItem(
        value: true,
        label: _label(context),
        icon: LucideIcons300.download,
      ),
    ],
  );
  if (save == true && context.mounted) await _download(context, bytes);
}

Future<void> _download(BuildContext context, Uint8List bytes) async {
  if (_saving.value != null) return;
  final format = RasterImageFormat.detect(bytes);
  if (format == null) {
    showWorkNotice(
      context,
      context.tr('不支持下载此图片格式。', 'Unsupported image format.'),
    );
    return;
  }
  _saving.value = bytes;
  String? result;
  try {
    // Export the loaded bytes, including animation and metadata. Never send
    // project paths, credentials or URLs to a file provider.
    result = await _channel.invokeMethod<String>('save', {
      'bytes': bytes,
      'mime': format.mime,
      'extension': format.extension,
    });
  } on PlatformException {
    result = null;
  } on MissingPluginException {
    result = null;
  } finally {
    _saving.value = null;
  }
  if (!context.mounted || result == 'cancelled') return;
  showWorkNotice(context, switch (result) {
    'downloads' => context.tr(
      '图片已保存到「下载/ParaPi」。',
      'Image saved to Downloads/ParaPi.',
    ),
    'saved' => context.tr('图片已保存。', 'Image saved.'),
    _ => context.tr('图片下载失败，请重试。', 'Could not save the image. Try again.'),
  });
}

class ImageDownloadButton extends StatelessWidget {
  const ImageDownloadButton({super.key, required this.bytes});
  final Uint8List bytes;

  @override
  Widget build(BuildContext context) => ValueListenableBuilder<Uint8List?>(
    valueListenable: _saving,
    builder: (context, pending, _) => IconButton.filled(
      tooltip: _label(context),
      onPressed: pending == null ? () => _download(context, bytes) : null,
      icon: identical(pending, bytes)
          ? const SizedBox.square(
              dimension: 20,
              child: CircularProgressIndicator(strokeWidth: 2),
            )
          : const Icon(LucideIcons300.download),
    ),
  );
}
