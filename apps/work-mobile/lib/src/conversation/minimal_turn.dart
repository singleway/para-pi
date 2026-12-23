part of 'transcript.dart';

/// A view over the existing timeline, including turn boundaries that have no tile.
class MinimalTurn {
  MinimalTurn._(this.rows, this.live) {
    for (final row in rows) {
      final message = row.message;
      if (message.isTool) {
        calls += 1 + row.previousTodoUpdates.length;
        if (message.toolStatus == 'Failed') failed = true;
        if (message.toolStatus == 'Running' ||
            message.toolStatus == 'Pending') {
          activeTool = message;
        }
        if (message.toolStatus == 'Completed' &&
            (toolKind(message.toolName) == ToolKind.edit ||
                toolKind(message.toolName) == ToolKind.write)) {
          final path = _toolField(_structuredArgs(message), const [
            'path',
            'filePath',
            'file_path',
            'file',
          ]);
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
        answer = null;
      } else if (message.role == 'assistant' &&
          message.text.trim().isNotEmpty) {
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
  int calls = 0;
  int get added => files.values.fold(0, (sum, file) => sum + file.added);
  int get removed => files.values.fold(0, (sum, file) => sum + file.removed);
  bool get completeCounts => files.values.every((file) => file.complete);
  bool failed = false;
  ChatMessage? answer;
  ChatMessage? activeTool;

  Object get key => rows.first.message._displayIdentity;
  bool get thinking =>
      rows.last.message._hasThinking && rows.last.message.text.isEmpty;
  bool get hasProcess =>
      rows.any((row) => row.message._hasThinking || hides(row.message));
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
