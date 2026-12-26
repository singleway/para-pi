part of 'conversation.dart';

Key _rowKey(ChatMessage message) => ValueKey((
  message.role,
  message.role == 'compaction' ? message : message.id ?? message,
));

/// Navigation changes the displayed rows only. The original transcript still
/// owns live events, pending prompts, approval responses and receipts.
extension _TimelineNavigation on _ConversationScreenState {
  void _prependHistory(List<TranscriptRow> rows) {
    if (_earlierRows.isEmpty) return;
    final seen = {
      for (final row in rows)
        if (row.message.id != null) (row.message.role, row.message.id),
    };
    rows.insertAll(
      0,
      _earlierRows.where(
        (row) =>
            row.message.id == null ||
            !seen.contains((row.message.role, row.message.id)),
      ),
    );
  }

  List<TranscriptRow> _displayRows(Transcript transcript) {
    final rows = transcript.timelineRows;
    if (!identical(transcript, _windowTranscript)) _prependHistory(rows);
    return rows;
  }

  void _locateKey(Key key, {ActivityAnchor? restore}) {
    _followRevision++;
    if (key != _revealedReply) _revealedReply = null;
    _locationRequest = null;
    _locationRevision++;
    _restoreReading = false;
    _pendingExpansion = null;
    _dragLayout = null;
    _highlightTimer?.cancel();
    _updateLocation(() {
      _scroll.anchor = restore;
      _historyAnchor = key;
      _showLatest = true;
      _manualReading = _minimal;
      _highlight = restore == null ? key : null;
    });
    if (_highlight != null) {
      _highlightTimer = Timer(_ConversationScreenState._highlightDuration, () {
        if (mounted) _updateLocation(() => _highlight = null);
      });
    }
    _rememberReading();
  }

  void _locateMessage(ChatMessage target, {ActivityAnchor? restore}) {
    final transcript = _windowTranscript ?? _transcript;
    if (transcript == null) return;
    final rows = _displayRows(transcript);
    final key = _rowKey(target);
    final index = rows.indexWhere((row) => _rowKey(row.message) == key);
    if (index < 0) return;
    // Reveal only the matched public text. The turn's saved disclosure state
    // and all hidden reasoning and tool outputs stay untouched.
    _revealedReply = _minimal && target.role == 'assistant' ? key : null;
    _locateKey(key, restore: restore);
  }

  Future<void> _locateQuestion(QuestionLocation location) async {
    if (location.message case final message?) {
      _locateMessage(message);
      return;
    }
    final entry = location.entryId;
    final leaf = location.leafId;
    if (entry == null || leaf == null) return;
    final displayed = _windowTranscript ?? _transcript;
    if (displayed != null) {
      for (final row in _displayRows(displayed)) {
        if (row.message.role == 'user' && row.message.id == entry) {
          _locateMessage(row.message);
          return;
        }
      }
    }
    await _readWindow(leaf, anchor: entry);
  }

  void _onWindowScroll(ScrollNotification notification) {
    final window = _readingWindow;
    final leaf = _windowLeaf;
    if (window == null || leaf == null || _locationRequest != null) return;
    final delta = switch (notification) {
      ScrollUpdateNotification(:final scrollDelta) => scrollDelta ?? 0.0,
      OverscrollNotification(:final overscroll) => overscroll,
      _ => 0.0,
    };
    final metrics = notification.metrics;
    if (delta < 0 &&
        metrics.extentBefore <= historyLoadDistance &&
        window.nextBeforeId != null) {
      unawaited(_readWindow(leaf, before: window.nextBeforeId));
    } else if (delta > 0 &&
        metrics.extentAfter <= historyLoadDistance &&
        window.nextAfterId != null) {
      unawaited(_readWindow(leaf, after: window.nextAfterId));
    }
  }

  Future<void> _readWindow(
    String leaf, {
    String? anchor,
    String? before,
    String? after,
    ActivityAnchor? restore,
  }) async {
    final generation = _generation;
    final request = Object();
    if (anchor != null) {
      _followRevision++;
      _pageRequest = null;
    }
    _updateLocation(() {
      _locationRequest = request;
      _showLatest = true;
    });
    try {
      final page = await widget.node.historicalMessages(
        _id,
        leafId: leaf,
        anchorId: anchor,
        beforeId: before,
        afterId: after,
      );
      if (!_current(generation) || request != _locationRequest) return;
      final window = anchor == null
          ? _readingWindow!.extend(page, earlier: before != null)
          : page;
      final projection = Transcript.fromSnapshot(
        SessionSnapshot(
          sessionId: _id,
          lastSeq: 0,
          messages: window.messages,
          events: const [],
          pendingDialogs: const [],
          hasMore: window.nextBeforeId != null,
        ),
      );
      final target = anchor == null
          ? null
          : projection.messages
                .where(
                  (message) =>
                      message.entryId == anchor &&
                      (restore == null
                          ? message.role == 'user'
                          : _rowKey(message) == restore.key),
                )
                .firstOrNull;
      if (anchor != null && target == null) {
        throw const NodeException('Missing history anchor.', status: 409);
      }
      final boundary = _historyCursor;
      final joined = boundary != null && boundary.leaf == leaf
          ? window.beforeSnapshot(boundary.before)
          : null;
      final prefix = joined == null
          ? null
          : Transcript.fromSnapshot(
              SessionSnapshot(
                sessionId: _id,
                lastSeq: 0,
                messages: joined.messages,
                events: const [],
                pendingDialogs: const [],
                hasMore: joined.nextBeforeId != null,
              ),
            );
      _updateLocation(() {
        if (joined != null && prefix != null) {
          _windowTranscript = null;
          _readingWindow = null;
          _windowLeaf = null;
          _prefix = joined;
          _earlierRows = prefix.timelineRows;
        } else {
          _readingWindow = window;
          _windowTranscript = projection;
          _windowLeaf = leaf;
        }
        _showLatest = true;
      });
      if (target != null) _locateMessage(target, restore: restore);
    } on NodeException catch (error) {
      if (!_current(generation) || request != _locationRequest) return;
      if (restore != null && (error.status == 404 || error.status == 409)) {
        _storeReading(null);
      }
      if (restore == null || error.authorizationLost) _actionFailed(error);
    } finally {
      if (mounted && request == _locationRequest) {
        _updateLocation(() => _locationRequest = null);
        _updateLatestShortcut();
      }
    }
  }
}
