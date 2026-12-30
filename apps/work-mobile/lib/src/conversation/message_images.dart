import 'dart:typed_data';

// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import '../image_download.dart';
import '../work_language.dart';
import '../work_theme.dart';

class MessageImage extends StatelessWidget {
  const MessageImage({
    super.key,
    required this.bytes,
    required this.index,
    required this.multiple,
    this.label,
    this.inline = false,
  });

  final Uint8List bytes;
  final int index;
  final bool multiple;
  final String? label;
  final bool inline;

  static Widget _image(
    Uint8List bytes, {
    bool fullscreen = false,
    bool multiple = false,
  }) {
    final side = fullscreen
        ? 2400
        : multiple
        ? 384
        : 840;
    return Image(
      image: ResizeImage(
        MemoryImage(bytes),
        width: side,
        height: side,
        policy: ResizeImagePolicy.fit,
      ),
      fit: multiple && !fullscreen ? BoxFit.cover : BoxFit.contain,
      errorBuilder: (context, _, _) => Center(
        widthFactor: 1,
        heightFactor: 1,
        child: Text(
          context.tr('[图片附件]', '[Image attachment]'),
          style: TextStyle(color: fullscreen ? Colors.white : null),
        ),
      ),
    );
  }

  static void showPreview(
    BuildContext context,
    Uint8List bytes, {
    bool inline = false,
  }) {
    // A wide screenshot already fills most of the conversation width. Fitting
    // it to a portrait display leaves the text almost the same size.
    final preview = inline ? context.size : null;
    showDialog<void>(
      context: context,
      builder: (context) => Dialog.fullscreen(
        backgroundColor: Colors.black,
        child: LayoutBuilder(
          builder: (context, constraints) {
            final size = constraints.biggest;
            return _ImageViewer(
              key: ValueKey(size),
              size: size,
              magnify:
                  preview != null &&
                  preview.aspectRatio > 1.3 &&
                  preview.width >= size.width * 0.6 &&
                  size.height > size.width,
              bytes: bytes,
            );
          },
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) => Semantics(
    button: true,
    label: label ?? context.tr('查看图片 ${index + 1}', 'View image ${index + 1}'),
    child: GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: () => showPreview(context, bytes, inline: inline),
      onLongPress: () => showImageDownload(context, bytes),
      child: ClipRRect(
        borderRadius: workControlRadius,
        child: ConstrainedBox(
          constraints: multiple
              ? const BoxConstraints.tightFor(width: 96, height: 96)
              : const BoxConstraints(
                  minWidth: 64,
                  minHeight: 64,
                  maxWidth: 280,
                  maxHeight: 240,
                ),
          child: _image(bytes, multiple: multiple),
        ),
      ),
    ),
  );
}

class _ImageViewer extends StatefulWidget {
  const _ImageViewer({
    super.key,
    required this.size,
    required this.magnify,
    required this.bytes,
  });

  final Size size;
  final bool magnify;
  final Uint8List bytes;

  @override
  State<_ImageViewer> createState() => _ImageViewerState();
}

class _ImageViewerState extends State<_ImageViewer> {
  Offset get _center => widget.size.center(Offset.zero);
  late final _transform = TransformationController(
    widget.magnify ? _zoomAt(_center) : Matrix4.identity(),
  );
  Offset? _doubleTap;

  Matrix4 _zoomAt(Offset point) =>
      Matrix4.diagonal3Values(2, 2, 2)
        ..setTranslationRaw(-point.dx, -point.dy, 0);

  bool get _zoomed => _transform.value.getMaxScaleOnAxis() > 1.001;

  void _toggle(Offset point) {
    _transform.value = _zoomed ? Matrix4.identity() : _zoomAt(point);
  }

  @override
  void dispose() {
    _transform.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => Stack(
    fit: StackFit.expand,
    children: [
      GestureDetector(
        onLongPress: () => showImageDownload(context, widget.bytes),
        onDoubleTapDown: (details) => _doubleTap = details.localPosition,
        onDoubleTap: () => _toggle(_doubleTap ?? _center),
        child: InteractiveViewer(
          transformationController: _transform,
          minScale: 1,
          maxScale: 6,
          child: MessageImage._image(widget.bytes, fullscreen: true),
        ),
      ),
      SafeArea(
        child: Align(
          alignment: AlignmentDirectional.topEnd,
          child: Padding(
            padding: const EdgeInsets.all(8),
            child: IconButtonTheme(
              data: IconButtonThemeData(
                style: IconButton.styleFrom(
                  backgroundColor: Colors.black54,
                  foregroundColor: Colors.white,
                ),
              ),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                spacing: 8,
                children: [
                  ImageDownloadButton(bytes: widget.bytes),
                  ValueListenableBuilder(
                    valueListenable: _transform,
                    builder: (context, _, _) => IconButton.filled(
                      tooltip: _zoomed
                          ? context.tr('查看全图', 'Fit image')
                          : context.tr('放大图片', 'Zoom in'),
                      onPressed: () => _toggle(_center),
                      icon: Icon(
                        _zoomed
                            ? LucideIcons300.minimize2
                            : LucideIcons300.zoomIn,
                      ),
                    ),
                  ),
                  IconButton.filled(
                    tooltip: context.tr('关闭图片', 'Close image'),
                    onPressed: () => Navigator.pop(context),
                    icon: const Icon(LucideIcons300.x),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    ],
  );
}
