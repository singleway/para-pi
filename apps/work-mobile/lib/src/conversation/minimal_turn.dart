part of 'transcript.dart';

const _fileArgumentKeys = ['path', 'filePath', 'file_path', 'file'];

// Match the desktop file identity rule. Preserve spaces in filenames and
// reject control characters instead of joining unrelated paths after trimming.
String? _singleFileTarget(ChatMessage message) {
  final args = _structuredArgs(message);
  if (args == null ||
      args['redacted'] == true ||
      normalizeToolName(message.toolName) == 'apply_patch') {
    return null;
  }
  for (final key in _fileArgumentKeys) {
    final path = args[key];
    if (path is! String || path.isEmpty) continue;
    if (path.trim().isEmpty ||
        path.codeUnits.any((c) => c < 0x20 || (c >= 0x7f && c <= 0x9f))) {
      return null;
    }
    return path;
  }
  return null;
}

/// Only completed operations with explicit, unredacted single-file targets
/// can be summarized by file count. Unknown or failed calls retain their count.
String minimalGroupSummary(BuildContext context, List<TranscriptRow> rows) {
  final kind = rows.first.message.minimalToolKind;
  final count = rows.length;
  String fallback() =>
      toolGroupSummary(context, rows.map((row) => row.message.toolName));
  if (rows.any(
    (row) =>
        row.message.toolStatus != 'Completed' ||
        row.message.minimalToolKind != kind,
  )) {
    return fallback();
  }
  if (kind == ToolKind.shell) {
    return context.tr('已运行 $count 条命令', 'Ran $count commands');
  }
  if (kind == ToolKind.search) {
    return context.tr('已搜索 $count 次', 'Ran $count searches');
  }
  if (kind != ToolKind.read &&
      kind != ToolKind.write &&
      kind != ToolKind.edit) {
    return fallback();
  }
  final paths = <String>{};
  for (final row in rows) {
    final path = _singleFileTarget(row.message);
    if (path == null) return fallback();
    paths.add(path);
  }
  final files = paths.length;
  return kind == ToolKind.read
      ? context.tr(
          '已查看 $files 个文件',
          files == 1 ? 'Read 1 file' : 'Read $files files',
        )
      : context.tr(
          '已修改 $files 个文件',
          files == 1 ? 'Edited 1 file' : 'Edited $files files',
        );
}

/// A view over the existing timeline, including turn boundaries that have no tile.
class MinimalTurn {
  MinimalTurn._(this.rows, this.live) {
    for (final row in rows) {
      final message = row.message;
      if (message.isTool) {
        if (message.toolStatus == 'Failed') failed = true;
        if (message.toolStatus == 'Running' ||
            message.toolStatus == 'Pending') {
          toolRunning = true;
        }
        if (message.toolStatus == 'Completed' &&
            (toolKind(message.toolName) == ToolKind.edit ||
                toolKind(message.toolName) == ToolKind.write)) {
          final path = _singleFileTarget(message);
          final diff = message._completeToolPatch == null
              ? null
              : message._diff?.code;
          final patches =
              diff?.filePatches ?? const <String, WorkCodeContent>{};
          if (patches.isEmpty && path != null) {
            final change = files.putIfAbsent(path, TurnFileChange.new);
            if (diff?.completePatch != null) {
              change.add(diff!);
            } else {
              change.complete = false;
            }
          }
          for (final entry in patches.entries) {
            files.putIfAbsent(entry.key, TurnFileChange.new).add(entry.value);
          }
        }
      } else if (message.role == 'assistant' &&
          message.text.trim().isNotEmpty) {
        // Keep the latest public text through tool calls until a new reply arrives.
        answer = message;
      }
    }
  }

  static Iterable<MinimalTurn> split(
    List<TranscriptRow> rows, {
    required bool running,
  }) sync* {
    var first = 0;
    for (var i = 1; i < rows.length; i++) {
      if (!rows[i].message.startsTurn) continue;
      yield MinimalTurn._(rows.sublist(first, i), false);
      first = i;
    }
    if (rows.isNotEmpty) yield MinimalTurn._(rows.sublist(first), running);
  }

  final List<TranscriptRow> rows;
  final bool live;
  final files = SplayTreeMap<String, TurnFileChange>();
  int get added => files.values.fold(0, (sum, file) => sum + file.added);
  int get removed => files.values.fold(0, (sum, file) => sum + file.removed);
  bool get completeCounts => files.values.every((file) => file.complete);
  bool failed = false;
  ChatMessage? answer;
  bool toolRunning = false;

  Object get key {
    final first = rows.first.message;
    // An older-history window can begin in the middle of a running tool.
    return first.isTool ? (first.role, first.id) : first._displayIdentity;
  }

  bool get thinking =>
      rows.last.message._hasThinking && rows.last.message.text.isEmpty;
  late final bool hasProcess = rows.any(
    (row) => row.message._hasThinking || hides(row.message),
  );
  bool get showHeader => live || hasProcess;
  bool get showChanges => !live && files.isNotEmpty;
  bool hides(ChatMessage message) =>
      (message.isTool &&
          !(toolKind(message.toolName) == ToolKind.question &&
              !message.groupWithTools)) ||
      (message.role == 'assistant' &&
          !identical(message, answer) &&
          message._failure == null);

  Duration? get duration {
    final first = rows.first.message;
    if (!first.startsTurn) return null;
    final start = first._timestamp;
    final end = answer?._timestamp;
    if (start is! int || end is! int || end <= start) return null;
    return Duration(milliseconds: end - start);
  }
}

class TurnFileChange {
  final patches = <WorkCodeContent>[];
  int added = 0;
  int removed = 0;
  bool complete = true;

  void add(WorkCodeContent patch) {
    patches.add(patch);
    added += patch.added;
    removed += patch.removed;
  }
}
