part of 'conversation.dart';

final _btwCommand = RegExp(r'^/btw(?:\s|$)');

String? _btwArgs(String text) {
  final command = text.trimLeft();
  return _btwCommand.hasMatch(command) ? command.substring(4).trim() : null;
}

extension _SideQuestions on _ConversationScreenState {
  bool get _btwCapable =>
      !_isAcp && _access?.commands.contains('execute_command') == true;

  Widget? _btwSuggestions(BuildContext context, String text) {
    if (!_btwCapable) return null;
    final value = text.trimLeft();
    if (!value.startsWith('/')) return null;
    final commands = value == '/btw' || value.startsWith('/btw ')
        ? const ['status', 'cancel', 'new ', 'clear']
        : const ['btw '];
    return Padding(
      padding: const EdgeInsets.fromLTRB(18, 0, 18, 4),
      child: Material(
        color: Theme.of(context).colorScheme.surfaceContainer,
        borderRadius: workControlRadius,
        clipBehavior: Clip.antiAlias,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          children: [
            for (final command in commands)
              InkWell(
                onTap: () {
                  final next = command == 'btw '
                      ? '/btw '
                      : command == 'new '
                      ? '/btw new '
                      : '/btw $command';
                  _draft.value = TextEditingValue(
                    text: next,
                    selection: TextSelection.collapsed(offset: next.length),
                  );
                  _draftFocus.requestFocus();
                },
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 12,
                    vertical: 8,
                  ),
                  child: Row(
                    children: [
                      const Icon(LucideIcons300.circleHelp, size: 16),
                      const SizedBox(width: 8),
                      Text(
                        '/$command',
                        style: Theme.of(context).textTheme.bodyMedium,
                      ),
                      const Spacer(),
                      Text(
                        command == 'btw '
                            ? context.tr('旁问', 'Side question')
                            : context.tr('旁问控制', 'Side chat control'),
                        style: Theme.of(context).textTheme.labelSmall,
                      ),
                    ],
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }

  Future<void> _submitBtw() async {
    final args = _btwArgs(_draft.text);
    if (args == null ||
        _composing ||
        _submission.sending ||
        _submission._restoring) {
      return;
    }
    if (_submission._attachments.isNotEmpty ||
        _submission._readingAttachments ||
        _submission._reclaimedImages.isNotEmpty ||
        _submission._missingFiles) {
      showWorkNotice(
        context,
        context.tr(
          '旁问只支持文字，请先移除附件。',
          'Remove attachments before sending a side question.',
        ),
      );
      return;
    }
    await _openBtw(args, revision: _submission.draftRevision);
  }

  void _dismissBtw() {
    final route = _btwRoute;
    _btwRoute = null;
    if (route == null) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (route.isActive) route.navigator?.removeRoute(route);
    });
  }

  Future<void> _openBtw(String args, {int? revision}) async {
    if (_btwRoute != null || !mounted) return;
    if (!_caughtUp || !_active || _hidden) {
      _showOfflineSend();
      return;
    }
    if (!_btwCapable) {
      showWorkNotice(context, _btwUnavailable(context));
      return;
    }
    final node = widget.node;
    final id = _id;
    final submission = _submission;
    _draftFocus.unfocus();
    late final MaterialPageRoute<void> route;
    route = MaterialPageRoute<void>(
      fullscreenDialog: true,
      builder: (_) => _BtwPanel(
        node: node,
        id: id,
        initial: args,
        generation: () => _generation,
        connected: () =>
            mounted &&
            _btwRoute == route &&
            route.isCurrent &&
            _active &&
            !_hidden &&
            _caughtUp &&
            _btwCapable,
        draftCurrent: () =>
            revision == null || submission.draftRevision == revision,
        accepted: () {
          if (revision != null && submission.draftRevision == revision) {
            submission._consume(revision, const []);
          }
        },
        authorizationLost: widget.authorizationLost,
      ),
    );
    _btwRoute = route;
    try {
      await Navigator.of(context).push(route);
    } finally {
      if (_btwRoute == route) _btwRoute = null;
    }
  }
}

String _btwUnavailable(BuildContext context) => context.tr(
  '当前会话不支持 /btw，请确认节点已加载 rpi-btw 扩展。',
  'This conversation does not support /btw. Check that the node has loaded rpi-btw.',
);

/// The extension returns a status header followed by the question and Markdown.
/// Never interpret words in the answer as a request to keep polling.
final _btwHeader = RegExp(
  r'^BTW · (\w+) · queued (\d+)(?: · recent history only)?$',
);

class _BtwPanel extends StatefulWidget {
  const _BtwPanel({
    required this.node,
    required this.id,
    required this.initial,
    required this.generation,
    required this.connected,
    required this.draftCurrent,
    required this.accepted,
    required this.authorizationLost,
  });
  final WorkNode node;
  final String id;
  final String initial;
  final int Function() generation;
  final bool Function() connected;
  final bool Function() draftCurrent;
  final VoidCallback accepted;
  final VoidCallback authorizationLost;

  @override
  State<_BtwPanel> createState() => _BtwPanelState();
}

class _BtwPanelState extends State<_BtwPanel> with WidgetsBindingObserver {
  final _input = WorkDraftController();
  final _builders = chatPreviewBuilders();
  Timer? _timer;
  String _content = '';
  String? _error;
  int? _supportedGeneration;
  int _queued = 0;
  String? _status;
  bool _running = false;
  bool _busy = false;
  bool _foreground = true;
  int _request = 0;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) unawaited(_run(widget.initial, initial: true));
    });
  }

  @override
  void dispose() {
    _timer?.cancel();
    WidgetsBinding.instance.removeObserver(this);
    _input.dispose();
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.paused ||
        state == AppLifecycleState.hidden ||
        state == AppLifecycleState.detached) {
      _foreground = false;
      _timer?.cancel();
    } else if (state == AppLifecycleState.resumed && !_foreground) {
      _foreground = true;
      if (!_busy && _running) _poll();
    }
  }

  void _poll([int retries = 0]) {
    _timer?.cancel();
    if (!_foreground || !_running) return;
    _timer = Timer(const Duration(milliseconds: 900), () {
      if (!mounted || !_foreground) return;
      if (!widget.connected() && retries < 16) {
        _poll(retries + 1);
      } else {
        unawaited(_run('status', polling: true));
      }
    });
  }

  void _show(String text) {
    final end = text.indexOf('\n');
    final header = _btwHeader.firstMatch(
      end < 0 ? text : text.substring(0, end).trimRight(),
    );
    _status = header?[1];
    _queued = int.tryParse(header?[2] ?? '') ?? 0;
    _running =
        _queued > 0 || const {'running', 'queued', 'started'}.contains(_status);
    _content = header == null ? text : text.substring(header.end).trim();
  }

  Future<void> _run(
    String args, {
    bool initial = false,
    bool polling = false,
    bool fromInput = false,
  }) async {
    if (_busy || !_foreground) return;
    if (!widget.connected()) {
      setState(
        () => _error = context.tr(
          '请在会话重连后刷新旁问。',
          'Refresh after the conversation reconnects.',
        ),
      );
      return;
    }
    _timer?.cancel();
    final generation = widget.generation();
    final request = ++_request;
    bool current() =>
        mounted &&
        _request == request &&
        _foreground &&
        widget.connected() &&
        widget.generation() == generation;
    final submitted = _input.text;
    setState(() {
      _busy = !polling;
      _error = null;
    });
    try {
      if (_supportedGeneration != generation || !polling) {
        final supported = await widget.node.hasBtwCommand(widget.id);
        if (!mounted || !current()) return;
        if (!supported) {
          _running = false;
          _error = _btwUnavailable(context);
          return;
        }
        _supportedGeneration = generation;
      }
      bool canSend() =>
          current() &&
          (!initial || widget.draftCurrent()) &&
          (!fromInput || submitted == _input.text);
      if (!canSend()) return;
      final text = await widget.node.btw(widget.id, args, isCurrent: canSend);
      if (!mounted || !current()) return;
      if (initial) widget.accepted();
      if (fromInput && _input.text == submitted) _input.clear();
      if (args == 'hide' || args == 'clear') {
        Navigator.pop(context);
        return;
      }
      if (args.isEmpty || args == 'show') {
        final status = await widget.node.btw(
          widget.id,
          'status',
          isCurrent: current,
        );
        if (!current()) return;
        _show(status);
      } else if (const {'status', 'help', 'cancel'}.contains(args)) {
        _show(text);
      } else {
        _running = true;
        _status = 'running';
        if (text.startsWith('BTW question queued')) {
          _queued++;
        } else {
          _queued = 0;
          _content = args;
        }
      }
      _poll();
    } on NodeException catch (error) {
      if (!mounted || !current()) return;
      if (error.authorizationLost) {
        widget.authorizationLost();
        return;
      }
      _error = error.outcomeUnknown
          ? context.tr(
              '未确认旁问是否送达，请先刷新状态，避免重复提交。',
              'Delivery is uncertain. Refresh before sending again.',
            )
          : workNodeErrorLabel(context, error);
    } finally {
      if (mounted && _request == request) {
        setState(() {
          _busy = false;
          if (!current()) {
            _error = context.tr(
              '连接已变化，请刷新旁问状态。',
              'Connection changed. Refresh the side question.',
            );
          }
        });
      }
    }
  }

  void _ask() {
    final text = _input.text.trim();
    if (text.isEmpty || !_input.value.composing.isCollapsed) return;
    // The extension reserves these literal arguments for destructive operations.
    if (text == 'clear' ||
        text == 'cancel' ||
        RegExp(r'^new\s').hasMatch(text)) {
      setState(
        () => _error = context.tr(
          '这是旁问控制命令。如需执行，请在前面加上 /btw。',
          'This is a side chat command. Prefix it with /btw to run it.',
        ),
      );
      return;
    }
    unawaited(_run(_btwArgs(text) ?? text, fromInput: true));
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Scaffold(
      appBar: AppBar(
        title: Text(context.tr('旁问', 'Side question')),
        leading: IconButton(
          tooltip: context.tr('关闭旁问', 'Close side question'),
          onPressed: () => Navigator.pop(context),
          icon: const Icon(LucideIcons300.x),
        ),
        actions: [
          if (_content.isNotEmpty)
            IconButton(
              tooltip: context.tr('复制旁问内容', 'Copy side question'),
              icon: const Icon(LucideIcons300.copy),
              onPressed: () => copyWorkContent(context, _content),
            ),
          IconButton(
            tooltip: context.tr('刷新旁问状态', 'Refresh side question'),
            icon: const Icon(LucideIcons300.refreshCw),
            onPressed: _busy ? null : () => _run('status'),
          ),
          if (_running)
            IconButton(
              tooltip: context.tr('停止旁问', 'Stop side question'),
              icon: const Icon(LucideIcons300.square),
              onPressed: _busy ? null : () => _run('cancel'),
            ),
        ],
      ),
      body: SafeArea(
        child: Center(
          child: ConstrainedBox(
            constraints: BoxConstraints(
              maxWidth: WorkPreferences.of(context).messageWidth,
            ),
            child: Column(
              children: [
                if (_busy) const LinearProgressIndicator(),
                if (_busy || _running)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(16, 8, 16, 0),
                    child: Row(
                      children: [
                        const WorkRunningDot(),
                        const SizedBox(width: 8),
                        Text(
                          _busy
                              ? context.tr('正在提交旁问…', 'Sending side question…')
                              : context.tr(
                                  '正在生成旁问回答…',
                                  'Generating side answer…',
                                ),
                          style: theme.textTheme.bodySmall,
                        ),
                      ],
                    ),
                  ),
                Expanded(
                  child: SingleChildScrollView(
                    padding: const EdgeInsets.all(16),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        if (_running)
                          Text(
                            _queued == 0
                                ? context.tr('正在回答旁问…', 'Answering…')
                                : context.tr(
                                    '正在回答，另有 $_queued 条排队中。',
                                    'Answering · $_queued queued',
                                  ),
                            style: theme.textTheme.bodySmall,
                          ),
                        if (!_running && _status == 'cancelled')
                          Text(
                            context.tr('旁问已停止', 'Side question stopped'),
                            style: theme.textTheme.bodySmall,
                          ),
                        if (!_running && _status == 'failed')
                          Text(
                            context.tr('旁问失败', 'Side question failed'),
                            style: TextStyle(color: theme.colorScheme.error),
                          ),
                        if (_error case final error?)
                          Text(
                            error,
                            style: TextStyle(color: theme.colorScheme.error),
                          ),
                        if (_content.isNotEmpty)
                          SelectionArea(
                            contextMenuBuilder: workReadOnlyMenu,
                            child: WorkReplySelection(
                              child: MarkdownBody(
                                data: _content,
                                builders: _builders,
                              ),
                            ),
                          )
                        else if (!_busy &&
                            _error == null &&
                            !_running &&
                            _status == 'idle')
                          Text(
                            context.tr(
                              '在这里提问，不会打断主任务，也不会写入主对话。',
                              'Ask here without interrupting the main task or adding to its transcript.',
                            ),
                          ),
                      ],
                    ),
                  ),
                ),
                Padding(
                  padding: const EdgeInsets.fromLTRB(12, 6, 8, 10),
                  child: Row(
                    children: [
                      Expanded(
                        child: TextField(
                          controller: _input,
                          contextMenuBuilder: workEditableMenu,
                          minLines: 1,
                          maxLines: 3,
                          decoration: InputDecoration(
                            hintText: context.tr(
                              '输入旁问或追问',
                              'Ask a side question',
                            ),
                          ),
                        ),
                      ),
                      IconButton(
                        tooltip: context.tr('提交旁问', 'Submit side question'),
                        onPressed: _busy ? null : _ask,
                        icon: const Icon(LucideIcons300.arrowUp),
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
