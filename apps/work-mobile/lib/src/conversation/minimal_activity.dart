part of 'conversation.dart';

class _MinimalActivity extends StatelessWidget {
  const _MinimalActivity({
    required this.turn,
    required this.trace,
    required this.finished,
    required this.open,
    required this.toggle,
    required this.stopping,
    required this.waiting,
  });

  final MinimalTurn turn;
  final ExecutionTrace trace;
  final Duration? finished;
  final bool open;
  final VoidCallback toggle;
  bool get live => turn.live;
  final bool stopping;
  final bool waiting;

  String _title(BuildContext context) {
    if (!live) {
      final elapsed = (finished ?? turn.duration)?.compactToolTime;
      return elapsed == null
          ? context.tr('执行过程', 'Activity')
          : context.tr('已用时 $elapsed', 'Worked for $elapsed');
    }
    if (waiting) return context.tr('等待确认', 'Waiting for input');
    if (stopping) return context.tr('正在停止…', 'Stopping…');
    final tool = turn.activeTool;
    if (tool == null) {
      if (turn.thinking) return context.tr('正在思考', 'Thinking');
      if (turn.answer != null) return context.tr('正在回复', 'Responding');
      return context.tr('正在处理', 'Working');
    }
    return switch (toolKind(tool.toolName)) {
      ToolKind.shell => context.tr('正在运行命令', 'Running command'),
      ToolKind.read => context.tr('正在读取文件', 'Reading file'),
      ToolKind.write || ToolKind.edit => context.tr('正在编辑文件', 'Editing file'),
      ToolKind.search => context.tr('正在搜索', 'Searching'),
      _ =>
        displayToolName(tool.toolName) ?? context.tr('工具运行中', 'Tools running'),
    };
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final style = theme.textTheme.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );
    final count = turn.calls;
    final detail = [
      context.tr('执行过程', 'Activity'),
      if (count > 0)
        context.tr(
          '$count 次工具调用',
          count == 1 ? '1 tool call' : '$count tool calls',
        ),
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
          onTap: turn.hasProcess ? toggle : null,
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
                if (live)
                  _ElapsedLabel(
                    running: true,
                    elapsed: () => trace.runningDuration,
                    tenthsUntil: 1,
                    label: (_, elapsed) => elapsed == null
                        ? const SizedBox.shrink()
                        : Text(elapsed.compactToolTime, style: style),
                  ),
                if (turn.hasProcess) WorkDisclosureChevron(expanded: open),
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
  const _TurnChanges({required this.turn, required this.openFile});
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
        initiallyExpanded: count <= 3,
        tilePadding: const EdgeInsets.symmetric(horizontal: 12),
        minTileHeight: 44,
        shape: const Border(),
        collapsedShape: const Border(),
        trailing: const WorkDisclosureChevron(),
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
              style: theme.textTheme.labelLarge,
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
