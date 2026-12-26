//! Incremental recovery for remote desktop sessions. Persisted entry IDs and
//! live event sequences are independent cursors and must never advance each other.
use super::{
    ClientError, MESSAGE_PAGE_SIZE, MessagePageInfo, MessageWindowQuery, SessionAccess,
    SessionConnection, canonical_entry_id, merge_live_message, message_role, realtime_subscribe,
    reconcile_messages, reconnect_sleep,
};
use futures_util::{
    StreamExt,
    future::{Either, select},
};
use serde_json::json;
use std::{collections::HashSet, pin::Pin, sync::Arc, time::Duration};
use work_core::{ApplyResult, ConnectionState, RunPhase};

const MESSAGE_REFRESH_TIMEOUT: Duration = Duration::from_secs(5);
const RECONNECT_TIMEOUT: Duration = Duration::from_secs(30);

fn bounded<T>(
    duration: Duration,
    read: impl Future<Output = T>,
) -> impl Future<Output = Option<T>> {
    // Keep the nested HTTP/replay futures out of every streaming next() call.
    let read = Box::pin(read);
    async move {
        let timeout = reconnect_sleep(duration);
        futures_util::pin_mut!(timeout);
        match select(read, timeout).await {
            Either::Left((result, _)) => Some(result),
            Either::Right(_) => None,
        }
    }
}

// Bound memory and round trips even if a host advertises endless continuation pages.
const MAX_TAIL_PAGES: usize = 8;

fn matching_ready(ready: &crate::WireEvent, epoch: &str) -> bool {
    ready.event_type == "ready"
        && ready.seq.is_none()
        && ready.data[work_core::api::EVENT_EPOCH_FIELD].as_str() == Some(epoch)
}

pub(super) async fn verify_ready(
    stream: &mut futures_util::stream::Peekable<crate::EventStream>,
    epoch: &str,
) -> Result<(), ClientError> {
    match bounded(MESSAGE_REFRESH_TIMEOUT, Pin::new(stream).peek()).await {
        Some(Some(Ok(ready))) if matching_ready(ready, epoch) => Ok(()),
        Some(Some(Ok(_))) => Err(ClientError::ProtocolMismatch("session event epoch".into())),
        _ => Err(ClientError::WebSocket { status: None }),
    }
}

impl SessionConnection {
    // Native RPC can omit the persisted user message at start. At settlement,
    // canonical IDs replace any temporary identities used while streaming.
    pub(super) async fn refresh_messages(&mut self, starting: bool) -> Option<()> {
        bounded(MESSAGE_REFRESH_TIMEOUT, async {
            if self.can_read_tail() && self.refresh_tail(starting).await.is_some() {
                return Some(());
            }
            let snapshot = self
                .client
                .snapshot_with_limit(&self.session_id, MESSAGE_PAGE_SIZE)
                .await
                .ok()?;
            self.merge_snapshot(snapshot, starting)
        })
        .await?
    }

    fn can_read_tail(&self) -> bool {
        self.origin.is_some()
            && !self.client.is_local()
            && self.access.supports_command("get_message_window")
    }

    fn merge_snapshot(&mut self, snapshot: crate::Snapshot, starting: bool) -> Option<()> {
        if snapshot.session_id != self.session_id {
            return None;
        }
        let info = MessagePageInfo::from_snapshot(&snapshot);
        let remote = self.origin.is_some() && !self.client.is_local();
        if remote && self.event_epoch != snapshot.event_epoch {
            self.require_snapshot();
            return None;
        }
        if starting {
            // This is a user-only preview. Keep the last proven boundary so
            // settlement still reads any interleaved compaction or tool entries.
            for message in snapshot
                .messages
                .into_iter()
                .filter(|m| message_role(m) == Some("user"))
            {
                merge_live_message(&mut self.messages, &json!({"message":message}), None);
            }
            return Some(());
        }
        if remote
            && info.has_more
            && !self.persisted_tail.as_deref().is_some_and(|tail| {
                snapshot
                    .messages
                    .iter()
                    .any(|m| canonical_entry_id(m) == Some(tail))
            })
        {
            // The suffix alone cannot prove what lies between it and the old
            // prefix. Restore a fresh paginatable window through the normal loop.
            self.require_snapshot();
            return None;
        }
        let tail = info.first_id.as_ref().and(snapshot.last_id);
        reconcile_messages(
            Arc::make_mut(&mut self.messages),
            &mut self.projection,
            snapshot.messages,
            info.has_more,
        );
        self.message_page_info = info;
        self.persisted_tail = tail;
        Some(())
    }

    fn require_snapshot(&mut self) {
        self.event_epoch = None;
        self.projection.connection = ConnectionState::Resyncing;
        self.reconnecting = true;
    }

    async fn refresh_tail(&mut self, starting: bool) -> Option<()> {
        let after = self.persisted_tail.as_deref()?;
        let boundary = self
            .messages
            .iter()
            .rposition(|m| canonical_entry_id(m) == Some(after))?
            + 1;
        let mut query = MessageWindowQuery {
            after_id: Some(after.to_owned()),
            limit: if starting { 1 } else { MESSAGE_PAGE_SIZE },
            ..Default::default()
        };
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        for _ in 0..MAX_TAIL_PAGES {
            let page = self
                .client
                .message_window(&self.session_id, &query)
                .await
                .ok()?;
            // message_window validates the requested leaf and both continuation
            // IDs. Also reject overlap across pages and with the retained prefix.
            if !page.has_more_before || page.messages.is_empty() {
                return None;
            }
            for message in &page.messages {
                let id = canonical_entry_id(message)?;
                if !seen.insert(id.to_owned()) {
                    return None;
                }
            }
            entries.extend(page.messages);
            if !starting && page.has_more_after {
                query.after_id = page.next_after_id;
                query.leaf_id = page.leaf_id;
                continue;
            }
            if self.messages[..boundary]
                .iter()
                .filter_map(canonical_entry_id)
                .any(|id| seen.contains(id))
            {
                return None;
            }
            let added = entries.len() as u64;
            if starting {
                if message_role(&entries[0]) != Some("user") {
                    return None;
                }
                merge_live_message(&mut self.messages, &json!({"message":entries[0]}), None);
            } else {
                let messages = Arc::make_mut(&mut self.messages);
                let mut live = messages.split_off(boundary);
                reconcile_messages(&mut live, &mut self.projection, entries, false);
                messages.extend(live);
            }
            self.message_page_info.total = self.message_page_info.total.saturating_add(added);
            self.message_page_info.leaf_id = page.leaf_id;
            self.persisted_tail = page.last_id;
            return Some(());
        }
        None
    }

    pub(super) async fn restore_subscription(&mut self) -> Result<(), ClientError> {
        let restore = async {
            let access = self.client.session_access(&self.session_id).await?;
            if let Some(resumed) = bounded(MESSAGE_REFRESH_TIMEOUT, self.resume(&access))
                .await
                .flatten()
            {
                return Ok(resumed);
            }
            self.client
                .subscribe_open_session(self.session_id.clone(), &access)
                .await
        };
        let mut restored = bounded(RECONNECT_TIMEOUT, restore)
            .await
            .ok_or_else(|| ClientError::RequestTimeout("Session reconnection".into()))??;
        if restored.projection.connection != ConnectionState::Online {
            return Err(ClientError::Protocol(
                "Session went offline while restoring its subscription".into(),
            ));
        }
        restored.reconnect_attempt = self.reconnect_attempt;
        restored.connection_epoch = self.connection_epoch;
        *self = restored;
        Ok(())
    }

    async fn resume(&mut self, access: &SessionAccess) -> Option<Self> {
        let origin = self.origin.as_ref()?;
        self.event_epoch.as_ref()?;
        let cursor = self.projection.cursor?;
        if self.client.is_local()
            || self.projection.connection != ConnectionState::Reconnecting
            || !access.snapshot_limit
            || !self.access.snapshot_limit
        {
            return None;
        }
        let client = self.client.remote_client()?;
        let stream = realtime_subscribe(client, &self.session_id, cursor)
            .await
            .ok()?;
        if stream.origin.as_ref() != Some(origin) {
            return None;
        }
        // Subscribe first so events arriving during the summary read are queued.
        let summary = client.get_session(&self.session_id).await.ok()?;
        if summary.session_id != self.session_id || summary.last_seq < cursor {
            return None;
        }
        let mut candidate = Self {
            client: self.client.clone(),
            session_id: self.session_id.clone(),
            projection: self.projection.clone(),
            settlement: self.settlement.clone(),
            stream: stream.events.peekable(),
            origin: stream.origin,
            event_epoch: self.event_epoch.clone(),
            persisted_tail: self.persisted_tail.clone(),
            access: access.clone(),
            message_page_info: self.message_page_info.clone(),
            history_len: self.history_len,
            messages: self.messages.clone(),
            pending_dialogs: self.pending_dialogs.clone(),
            pending_resume: self.pending_resume,
            reconnect_attempt: self.reconnect_attempt,
            reconnecting: false,
            connection_epoch: self.connection_epoch,
            identity: self.identity.clone(),
        };
        candidate
            .catch_up(summary.last_seq, &summary.status)
            .await?;
        (client.realtime_epoch() == origin.0).then_some(candidate)
    }

    // Replay privately. No partially recovered projection can enable controls,
    // consume a draft, or leak into the next snapshot on failure.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) async fn replay_checkpoint(&mut self, target: u64, status: &str) -> Option<()> {
        bounded(MESSAGE_REFRESH_TIMEOUT, self.catch_up(target, status))
            .await
            .flatten()
    }

    async fn catch_up(&mut self, target: u64, status: &str) -> Option<()> {
        let ready = self.stream.next().await?.ok()?;
        if !matching_ready(&ready, self.event_epoch.as_deref()?) {
            return None;
        }
        self.projection.connection = ConnectionState::Online;
        let mut cursor = self.projection.cursor?;
        let mut boundary = false;
        while cursor < target {
            let wire = self.stream.next().await?.ok()?;
            if matches!(
                wire.event_type.as_str(),
                "resync_required"
                    | "host_closed"
                    | "connection_offline"
                    | "connection_reconnecting"
            ) {
                return None;
            }
            let seq = wire.seq?;
            if seq <= cursor {
                continue;
            }
            if seq != cursor.checked_add(1)? || self.apply_wire(&wire).ok()? != ApplyResult::Applied
            {
                return None;
            }
            boundary |= matches!(wire.event_type.as_str(), "agent_start" | "agent_settled");
            cursor = seq;
        }
        let active = !matches!(
            self.projection.phase,
            RunPhase::Ready | RunPhase::Settled(_)
        );
        let expected = match status {
            "ready" | "idle" => false,
            "running" | "awaiting_input" | "waiting_for_input" | "cancelling" => true,
            _ => return None,
        };
        if active != expected {
            return None;
        }
        if boundary && self.access.snapshot_limit {
            // Reconcile the entire replay once, including any persisted user
            // messages missing from the event log, in their original order.
            // If continuity cannot be proven, discard this candidate. The
            // caller rebuilds from a snapshot with its own subscription cursor.
            if !self.can_read_tail() {
                return None;
            }
            self.refresh_tail(false).await?;
        }
        Some(())
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::{WireEvent, tests::fixture_connection};
    use serde_json::Value;

    fn event(seq: Option<u64>, kind: &str) -> WireEvent {
        WireEvent {
            id: None,
            seq,
            event_type: kind.into(),
            data: json!({"type":kind, "eventEpoch":"host-a", "eventType":"text_delta", "delta":"b", "messageId":"reply", "contentIndex":0}),
        }
    }

    fn disconnected(events: Vec<WireEvent>) -> SessionConnection {
        let stream = futures_util::stream::iter(events.into_iter().map(Ok));
        let mut session = fixture_connection(Box::pin(stream));
        session.origin = Some((1, "owner".into()));
        session.event_epoch = Some("host-a".into());
        session.projection.cursor = Some(4);
        session.projection.connection = ConnectionState::Reconnecting;
        session
    }

    #[tokio::test]
    async fn replay_requires_the_same_host_even_when_sequence_and_status_match() {
        for epoch in [Value::Null, json!("host-b")] {
            let mut ready = event(None, "ready");
            ready.data[work_core::api::EVENT_EPOCH_FIELD] = epoch;
            let mut session = disconnected(vec![ready]);
            assert!(session.catch_up(4, "idle").await.is_none());
            assert_eq!(session.projection.connection, ConnectionState::Reconnecting);
        }
        let mut legacy = disconnected(vec![event(None, "ready")]);
        legacy.event_epoch = None;
        assert!(legacy.catch_up(4, "idle").await.is_none());
    }

    fn previous_session(events: Vec<WireEvent>) -> SessionConnection {
        let mut session = disconnected(events);
        session.access.snapshot_limit = true;
        session
            .access
            .supported_commands
            .push("get_message_window".into());
        session.persisted_tail = Some("previous".into());
        session.messages = Arc::new(vec![
            json!({"entryId":"previous", "role":"assistant", "content":"old"}),
        ]);
        session.message_page_info.first_id = Some("previous".into());
        session.message_page_info.total = 1;
        session
    }

    #[test]
    fn start_snapshot_cannot_skip_non_user_entries_or_join_a_disjoint_suffix() {
        let mut session = previous_session(vec![]);
        let snapshot: crate::Snapshot = serde_json::from_value(json!({
            "sessionId":"session", "eventEpoch":"host-a", "total":3, "firstId":"previous", "lastId":"user",
            "messages":[session.messages[0], {"entryId":"summary", "role":"compactionSummary"},
                {"entryId":"user", "role":"user", "content":"new"}]
        })).unwrap();
        session.merge_snapshot(snapshot.clone(), true).unwrap();
        assert_eq!(session.persisted_tail.as_deref(), Some("previous"));
        assert_eq!(session.message_page_info.total, 1);
        assert_eq!(session.messages.last().unwrap()["entryId"], "user");
        session.merge_snapshot(snapshot, false).unwrap();
        assert_eq!(session.messages.len(), 3);
        assert_eq!(session.messages[1]["entryId"], "summary");
        assert_eq!(session.persisted_tail.as_deref(), Some("user"));
        let suffix = serde_json::from_value(json!({
            "sessionId":"session", "eventEpoch":"host-a", "total":100, "hasMore":true,
            "firstId":"later", "lastId":"later", "messages":[{"entryId":"later", "role":"assistant"}]
        })).unwrap();
        assert!(session.merge_snapshot(suffix, false).is_none());
        assert!(session.reconnecting);
        assert_eq!(session.messages.len(), 3);
        assert_eq!(session.persisted_tail.as_deref(), Some("user"));
    }

    // A real HTTP window endpoint exercises the wire cursor, leaf pin and validation.
    async fn serve_windows(listener: tokio::net::TcpListener, pages: Vec<Value>) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let mut cursor = "previous".to_owned();
        for (index, page) in pages.into_iter().enumerate() {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut lines = BufReader::new(&mut socket).lines();
            let request = lines.next_line().await.unwrap().unwrap();
            let path = request.split_whitespace().nth(1).unwrap();
            let url = url::Url::parse(&format!("http://localhost{path}")).unwrap();
            assert_eq!(url.path(), "/api/v1/sessions/session/message-window");
            let query: std::collections::HashMap<_, _> = url.query_pairs().collect();
            assert_eq!(query["afterId"], cursor);
            assert_eq!(query["limit"], MESSAGE_PAGE_SIZE.to_string());
            if index == 0 {
                assert!(!query.contains_key("leafId"));
            } else {
                assert_eq!(query["leafId"], "leaf");
            }
            while let Some(line) = lines.next_line().await.unwrap() {
                if line.is_empty() {
                    break;
                }
            }
            cursor = page["lastId"].as_str().unwrap().into();
            let body = page.to_string();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    }

    fn window(messages: &[Value], more: bool) -> Value {
        let last = &messages.last().unwrap()["entryId"];
        json!({"messages":messages, "firstId":messages[0]["entryId"], "lastId":last,
            "hasMoreBefore":true, "nextBeforeId":messages[0]["entryId"], "leafId":"leaf",
            "hasMoreAfter":more, "nextAfterId":more.then_some(last)})
    }

    async fn replay_windows(session: &mut SessionConnection, pages: Vec<Value>) -> Option<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        session.client = crate::WorkspaceClient::Remote(crate::WorkClient::new(&url).unwrap());
        let server = tokio::spawn(serve_windows(listener, pages));
        let result = tokio::time::timeout(MESSAGE_REFRESH_TIMEOUT, session.catch_up(6, "idle"))
            .await
            .unwrap();
        tokio::time::timeout(MESSAGE_REFRESH_TIMEOUT, server)
            .await
            .unwrap()
            .unwrap();
        result
    }

    fn missed_turn() -> SessionConnection {
        previous_session(vec![
            event(None, "ready"),
            event(Some(5), "agent_start"),
            event(Some(6), "agent_settled"),
        ])
    }

    #[tokio::test]
    async fn replay_keeps_the_question_before_a_full_page_of_replies() {
        let mut rows = vec![json!({"entryId":"question", "role":"user", "content":"new"})];
        rows.extend(
            (0..MESSAGE_PAGE_SIZE)
                .map(|i| json!({"entryId":format!("a{i}"),"role":"assistant","content":"reply"})),
        );
        let (first, last) = rows.split_at(rows.len() - 1);
        let mut session = missed_turn();
        // The live stream already contains the replies, but omitted the user.
        Arc::make_mut(&mut session.messages).extend_from_slice(&rows[1..]);
        replay_windows(&mut session, vec![window(first, true), window(last, false)])
            .await
            .unwrap();
        assert_eq!(session.messages[0]["entryId"], "previous");
        assert_eq!(&session.messages[1..], rows);
        assert_eq!(session.message_page_info.total, MESSAGE_PAGE_SIZE + 2);
        assert_eq!(
            session.persisted_tail.as_deref(),
            last[0]["entryId"].as_str()
        );
        assert_eq!(session.projection.cursor, Some(6));
    }

    #[tokio::test]
    async fn incomplete_windows_discard_all_staged_entries() {
        let row = |i| json!({"entryId":format!("a{i}"),"role":"assistant"});
        let first = window(&[row(0), row(1)], true);
        let mut wrong_leaf = window(&[row(2)], false);
        wrong_leaf["leafId"] = json!("other");
        for pages in [
            vec![first.clone(), wrong_leaf],
            vec![first, window(&[row(0)], false)],
            (0..MAX_TAIL_PAGES)
                .map(|i| window(&[row(i)], true))
                .collect(),
        ] {
            let mut session = missed_turn();
            let previous = session.shared_messages();
            assert!(replay_windows(&mut session, pages).await.is_none());
            assert!(Arc::ptr_eq(&previous, &session.messages));
            assert_eq!(session.persisted_tail.as_deref(), Some("previous"));
            assert_eq!(session.message_page_info.total, 1);
        }
    }

    #[tokio::test]
    async fn replay_skips_duplicates_and_leaves_live_events_queued() {
        let mut session = disconnected(vec![
            event(None, "ready"),
            event(Some(4), "message_update"),
            event(Some(5), "message_update"),
            event(Some(6), "agent_settled"),
        ]);
        session.catch_up(5, "running").await.unwrap();
        assert_eq!(session.projection.cursor, Some(5));
        assert!(
            matches!(session.projection.blocks.as_slice(), [work_core::MessageBlock::Text {text, ..}] if text == "b")
        );
        assert_eq!(session.next().await.unwrap().unwrap().wire.seq, Some(6));
        assert_eq!(session.latest_settlement().unwrap().seq, Some(6));
    }

    #[tokio::test]
    async fn invalid_replay_or_divergent_status_requires_snapshot() {
        for failed in [
            event(Some(6), "message_update"),
            event(None, "resync_required"),
            event(Some(5), "host_closed"),
        ] {
            let mut session = disconnected(vec![event(None, "ready"), failed]);
            assert!(session.catch_up(5, "running").await.is_none());
            assert_eq!(session.projection.cursor, Some(4));
        }
        for status in ["running", "closed", "offline"] {
            let mut session = disconnected(vec![event(None, "ready")]);
            assert!(session.catch_up(4, status).await.is_none());
        }
    }

    #[tokio::test]
    async fn live_sequence_gap_does_not_apply_partial_text() {
        let mut session = disconnected(vec![event(Some(6), "message_update")]);
        session.projection.connection = ConnectionState::Online;
        assert_eq!(
            session.next().await.unwrap().unwrap().applied,
            ApplyResult::RebuiltForResync
        );
        assert!(session.reconnecting);
        assert_eq!(
            session.projection.blocks,
            [] as [work_core::MessageBlock; 0]
        );
    }
}
