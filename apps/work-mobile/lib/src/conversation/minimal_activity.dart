// Match the Material widgets used by the transcript.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart' show RenderAbstractViewport;
import 'package:flutter/scheduler.dart' show SchedulerPhase;
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import '../work_code_view.dart';
import '../work_controls.dart';
import '../work_language.dart';
import '../work_preferences.dart';
import '../work_theme.dart';
import 'execution_trace.dart' show CompactToolTime;
import 'tool_icons.dart';
import 'transcript.dart';

/// Preload when the reader is within one control height of the page edge.
const historyLoadDistance = 48.0;

/// A disclosure keeps its position even when the list below it is lazy.
typedef ActivityAnchor = ({Key key, double top});

/// Flutter's viewport anchor only covers positions inside the screen. When
/// tapping a footer below a long answer its row can begin above the viewport.
/// Restore that portion with the initial offset of the newly centered list.
class ActivityScrollController extends ScrollController {
  ActivityScrollController(TickerProvider vsync)
    : _disclosure = AnimationController(
        vsync: vsync,
        duration: workDisclosureDuration,
      ),
      super(keepScrollOffset: false);

  // Pinning a header replaces the reversed list with a centered viewport.
  // Keep the tapped arrow's animation above both lists, scoped to its key.
  final AnimationController _disclosure;
  Key? _tapped;

  void _toggle(BuildContext context, Key key, bool open) {
    if (MediaQuery.disableAnimationsOf(context)) {
      _disclosure.stop();
      _tapped = null;
      return;
    }
    if (_tapped != key || !_disclosure.isAnimating) {
      _disclosure.value = open ? 1 : 0;
    }
    _tapped = key;
    _disclosure.animateTo(open ? 0 : 1, curve: Curves.easeOutCubic);
  }

  // Only fade new children of the tapped disclosure. Scrolling or rebuilding
  // an already visible branch must not start another transition.
  Widget branch(Key parent, Widget child) => ActivityBranch(
    opacity: _tapped == parent && _disclosure.isAnimating ? _disclosure : null,
    child: child,
  );

  Widget _arrow(Key key, bool open) => WorkDisclosureChevron(
    expanded: open,
    animate: true,
    progress: _tapped == key && _disclosure.isAnimating ? _disclosure : null,
  );

  @override
  void dispose() {
    _disclosure.dispose();
    super.dispose();
  }

  ActivityAnchor? anchor;

  @override
  double get initialScrollOffset =>
      (-(anchor?.top ?? 0.0)).clamp(0.0, double.infinity);
}

ActivityAnchor? activityAnchor(BuildContext context, Key key) {
  final box = context.findRenderObject();
  final viewport = RenderAbstractViewport.maybeOf(box);
  if (box is! RenderBox || viewport == null) return null;
  return (key: key, top: box.localToGlobal(Offset.zero, ancestor: viewport).dy);
}

// Restoring a saved ExpansionTile also invokes onExpansionChanged during
// layout. Only a user action should move the timeline's origin.
void pinActivityRow(
  BuildContext context,
  Key key,
  ValueChanged<ActivityAnchor?> pin,
) {
  if (WidgetsBinding.instance.schedulerPhase ==
      SchedulerPhase.persistentCallbacks) {
    return;
  }
  final anchor = activityAnchor(context, key);
  if (anchor != null) pin(anchor);
}

/// Keep the same order, visibility and file actions in the live and historical
/// timelines. Each host supplies its own lazy rows and available message actions.
void addMinimalTurn(
  MinimalTurn turn, {
  required bool open,
  required ActivityScrollController scroll,
  required void Function(Key, WidgetBuilder) addItem,
  required void Function(TranscriptRow, WidgetBuilder? footer, Key? parent)
  addMessage,
  required void Function(ActivityAnchor?) toggle,
  required bool Function(String?)? openFile,
  required ValueChanged<ActivityAnchor?> pin,
  required Set<Key> openGroups,
  Key? revealReply,
  bool waiting = false,
  bool stopping = false,
  bool finishing = false,
  Duration? finished,
  Widget Function(TextStyle?)? clock,
}) {
  final process = ValueKey(('process', turn.key));
  void header() {
    final key = process;
    addItem(
      key,
      (context) => _MinimalActivity(
        turn: turn,
        open: open,
        waiting: waiting,
        finishing: finishing,
        arrow: scroll._arrow(key, open),
        stopping: stopping,
        finished: finished,
        clock: clock,
        toggle: (header) {
          scroll._toggle(header, key, open);
          toggle(activityAnchor(header, key));
        },
      ),
    );
  }

  final answer = turn.answer;
  final fileKey = ValueKey(('turn-files', turn.key));
  Widget changes(BuildContext rowContext) => _TurnChanges(
    turn: turn,
    openFile: openFile,
    pin: () => pinActivityRow(
      rowContext,
      answer == null ? fileKey : ValueKey((answer.role, answer.id ?? answer)),
      pin,
    ),
  );
  var needsHeader = turn.showHeader;
  for (var i = 0; i < turn.rows.length; i++) {
    final row = turn.rows[i];
    final message = row.message;
    if (needsHeader && (message.role == 'assistant' || message.isTool)) {
      needsHeader = false;
      header();
    }
    if ((open ? message.minimalToolKind : null) case final kind?) {
      var end = i + 1;
      while (end < turn.rows.length &&
          turn.rows[end].message.minimalToolKind == kind) {
        end++;
      }
      if (end > i + 1) {
        final key = ValueKey(('tool-group', turn.key, message.id ?? message));
        final calls = turn.rows.sublist(i, end);
        final expanded = openGroups.contains(key);
        addItem(
          key,
          (context) => scroll.branch(
            process,
            _ToolGroup(
              calls: calls,
              kind: kind,
              expanded: expanded,
              arrow: scroll._arrow(key, expanded),
              toggle: () {
                scroll._toggle(context, key, expanded);
                if (expanded) {
                  openGroups.remove(key);
                } else {
                  openGroups.add(key);
                }
                pin(activityAnchor(context, key));
              },
            ),
          ),
        );
        if (expanded) {
          for (final call in calls) {
            addMessage(call, null, key);
          }
        }
        i = end - 1;
        continue;
      }
    }
    final selected =
        revealReply != null &&
        message.role == 'assistant' &&
        revealReply == ValueKey((message.role, message.id ?? message));
    if (open || selected || !turn.hides(message)) {
      addMessage(
        row,
        turn.showChanges && identical(message, answer) ? changes : null,
        open && !selected && turn.hides(message) ? process : null,
      );
    }
  }
  if (needsHeader) header();
  if (turn.showChanges && answer == null) {
    addItem(fileKey, changes);
  }
}

/// Draw the guide without animating row heights. A newly opened branch can
/// span multiple viewports, so only its opacity changes during the transition.
class ActivityBranch extends StatelessWidget {
  const ActivityBranch({super.key, required this.child, this.opacity});
  final Animation<double>? opacity;
  final Widget child;
  static const _inset = 8.0;

  @override
  Widget build(BuildContext context) {
    final line = Container(
      margin: const EdgeInsetsDirectional.only(start: _inset),
      padding: const EdgeInsetsDirectional.only(start: _inset),
      decoration: BoxDecoration(
        border: BorderDirectional(
          start: BorderSide(
            color: Theme.of(context).colorScheme.outlineVariant,
          ),
        ),
      ),
      child: child,
    );
    if (MediaQuery.disableAnimationsOf(context)) return line;
    return FadeTransition(
      opacity: opacity ?? const AlwaysStoppedAnimation(1.0),
      child: line,
    );
  }
}

class _ToolGroup extends StatelessWidget {
  const _ToolGroup({
    required this.calls,
    required this.kind,
    required this.expanded,
    required this.toggle,
    required this.arrow,
  });
  final List<TranscriptRow> calls;
  final ToolKind kind;
  final bool expanded;
  final VoidCallback toggle;
  final Widget arrow;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final states = calls.map((row) => row.message.toolStatus).toSet();
    final running = states.contains('Running') || states.contains('Pending');
    final status = const [
      'Failed',
      'Cancelled',
      'Unknown',
    ].where(states.contains).firstOrNull;
    return Semantics(
      button: true,
      expanded: expanded,
      child: InkWell(
        onTap: toggle,
        borderRadius: workControlRadius,
        child: Padding(
          padding: const EdgeInsetsDirectional.fromSTEB(12, 0, 8, 0),
          child: ConstrainedBox(
            constraints: const BoxConstraints(minHeight: 44),
            child: Row(
              spacing: 8,
              children: [
                Icon(
                  kind.icon,
                  size: 16,
                  color: theme.colorScheme.onSurfaceVariant,
                ),
                Expanded(
                  child: Text(
                    minimalGroupSummary(context, calls),
                    style: theme.textTheme.bodyMedium?.copyWith(
                      fontSize: WorkPreferences.of(context).messageFontSize,
                    ),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                if (status != null)
                  ToolStatusIcon(kind: kind.icon, status: status),
                if (running)
                  const SizedBox.square(dimension: 14, child: WorkRunningDot()),
                arrow,
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _MinimalActivity extends StatelessWidget {
  const _MinimalActivity({
    required this.turn,
    required this.clock,
    required this.finished,
    required this.open,
    required this.toggle,
    required this.arrow,
    required this.stopping,
    required this.waiting,
    required this.finishing,
  });

  final MinimalTurn turn;
  final Widget Function(TextStyle?)? clock;
  final Duration? finished;
  final bool open;
  final ValueChanged<BuildContext> toggle;
  final Widget arrow;
  bool get live => turn.live;
  final bool stopping;
  final bool waiting;
  final bool finishing;

  String _title(BuildContext context) {
    if (!live) {
      final elapsed = (finished ?? turn.duration)?.compactToolTime;
      return elapsed == null
          ? context.tr('执行过程', 'Activity')
          : context.tr('已用时 $elapsed', 'Worked for $elapsed');
    }
    if (waiting) return context.tr('等待确认', 'Waiting for input');
    if (stopping) return context.tr('正在停止…', 'Stopping…');
    if (finishing) return context.tr('正在收尾', 'Finishing');
    if (turn.thinking) return context.tr('正在思考', 'Thinking');
    if (turn.answer != null && !turn.toolRunning) {
      return context.tr('正在回复', 'Responding');
    }
    return context.tr('正在处理', 'Working');
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final style = theme.textTheme.bodyMedium?.copyWith(
      fontSize: WorkPreferences.of(context).messageFontSize,
      color: theme.colorScheme.onSurfaceVariant,
    );
    final detail = [
      context.tr('执行过程', 'Activity'),
      if (turn.failed) context.tr('有工具失败', 'Some tools failed'),
    ].join(' · ');
    return Tooltip(
      message: detail,
      child: Semantics(
        expanded: turn.hasProcess ? open : null,
        button: turn.hasProcess,
        child: InkWell(
          key: ValueKey((live ? 'live-process' : 'process-summary', turn.key)),
          borderRadius: workControlRadius,
          onTap: turn.hasProcess ? () => toggle(context) : null,
          child: ConstrainedBox(
            constraints: const BoxConstraints(minHeight: 40),
            child: Row(
              spacing: 6,
              children: [
                if (live)
                  const SizedBox.square(dimension: 14, child: WorkRunningDot()),
                Flexible(
                  child: Text(
                    _title(context),
                    style: style,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                if (live && clock != null) clock!(style),
                if (turn.hasProcess) arrow,
                if (!live) const Expanded(child: Divider()),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _TurnChanges extends StatelessWidget {
  const _TurnChanges({
    required this.turn,
    required this.openFile,
    required this.pin,
  });
  final VoidCallback pin;
  final MinimalTurn turn;
  final bool Function(String?)? openFile;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final count = turn.files.length;
    final dark = theme.brightness == Brightness.dark;
    Widget counts(int added, int removed) => Text.rich(
      TextSpan(
        children: [
          TextSpan(
            text: '+$added',
            style: TextStyle(color: Color(dark ? 0xff7ee787 : 0xff116329)),
          ),
          TextSpan(
            text: ' −$removed',
            style: TextStyle(color: Color(dark ? 0xffffa198 : 0xffb42318)),
          ),
        ],
      ),
      style: theme.textTheme.labelMedium,
    );
    return Card(
      margin: const EdgeInsets.symmetric(vertical: 8),
      clipBehavior: Clip.antiAlias,
      child: ExpansionTile(
        key: PageStorageKey(('turn-files', turn.key)),
        onExpansionChanged: (_) => pin(),
        expansionAnimationStyle: AnimationStyle.noAnimation,
        tilePadding: const EdgeInsets.symmetric(horizontal: 12),
        minTileHeight: 44,
        shape: const Border(),
        collapsedShape: const Border(),
        trailing: const WorkDisclosureChevron(animate: true),
        title: Wrap(
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: 8,
          children: [
            Icon(
              LucideIcons300.fileCode,
              size: 15,
              color: colors.onSurfaceVariant,
            ),
            Text(
              context.tr(
                '已更改 $count 个文件',
                count == 1 ? '1 file changed' : '$count files changed',
              ),
              style: theme.textTheme.labelLarge?.copyWith(
                fontSize: WorkPreferences.of(context).messageFontSize,
              ),
            ),
            if (turn.completeCounts) ...[
              if (turn.files.values.any((file) => file.patches.length > 1))
                Text(
                  context.tr('累计', 'Total edits'),
                  style: theme.textTheme.labelSmall,
                ),
              counts(turn.added, turn.removed),
            ],
          ],
        ),
        children: [
          const Divider(),
          for (final entry in turn.files.entries)
            Builder(
              builder: (context) {
                final file = entry.value;
                final path = entry.key;
                final name = path.split(RegExp(r'[/\\]')).last;
                final directory = path.substring(0, path.length - name.length);
                return ListTile(
                  dense: true,
                  contentPadding: const EdgeInsets.symmetric(horizontal: 12),
                  title: Text(
                    name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                  subtitle: directory.isEmpty
                      ? null
                      : Text(
                          directory,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                  trailing: Row(
                    mainAxisSize: MainAxisSize.min,
                    spacing: 6,
                    children: [
                      if (file.complete) counts(file.added, file.removed),
                      if (file.patches.isNotEmpty || openFile != null)
                        const WorkDisclosureChevron(expanded: false),
                    ],
                  ),
                  onTap: file.patches.isEmpty
                      ? openFile == null
                            ? null
                            : () => openFile!(path)
                      : () => showWorkPanel<void>(
                          context,
                          title: name,
                          builder: (context) => Column(
                            crossAxisAlignment: CrossAxisAlignment.stretch,
                            children: [
                              Text(path, style: theme.textTheme.bodySmall),
                              if (!file.complete)
                                Text(
                                  context.tr(
                                    '部分改动没有记录差异。',
                                    'Some edits have no recorded diff.',
                                  ),
                                ),
                              for (final patch in file.patches)
                                WorkCodeView(
                                  code: patch,
                                  path: path,
                                  previewTitle: counts(
                                    patch.added,
                                    patch.removed,
                                  ),
                                ),
                            ],
                          ),
                        ),
                );
              },
            ),
        ],
      ),
    );
  }
}
