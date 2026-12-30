import 'dart:convert';
import 'dart:typed_data';

/// Identify supported rasters by their file signatures, never by a URL or label.
enum RasterImageFormat {
  png('image/png', 'png'),
  jpeg('image/jpeg', 'jpg'),
  gif('image/gif', 'gif'),
  webp('image/webp', 'webp'),
  bmp('image/bmp', 'bmp');

  const RasterImageFormat(this.mime, this.extension);
  final String mime;
  final String extension;
  static final mediaTypes = Set<String>.unmodifiable(
    values.map((format) => format.mime),
  );

  static RasterImageFormat? detect(Uint8List bytes) {
    bool starts(List<int> signature, {int offset = 0}) {
      if (bytes.length < offset + signature.length) return false;
      for (var i = 0; i < signature.length; i++) {
        if (bytes[offset + i] != signature[i]) return false;
      }
      return true;
    }

    if (starts(const [137, 80, 78, 71, 13, 10, 26, 10])) return png;
    if (starts(const [255, 216, 255])) return jpeg;
    if (starts(ascii.encode('GIF87a')) || starts(ascii.encode('GIF89a'))) {
      return gif;
    }
    if (starts(ascii.encode('RIFF')) &&
        starts(ascii.encode('WEBP'), offset: 8)) {
      return webp;
    }
    if (starts(ascii.encode('BM'))) return bmp;
    return null;
  }
}
