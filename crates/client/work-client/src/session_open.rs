//! A cached page is presentation data until this login, owner and host have
//! independently confirmed the cursor. It contains no access or dialog grants.
use super::{
    ClientError, MessagePageInfo, SessionAccess, SessionConnection, SessionSummary, Snapshot,
    WorkClient, WorkspaceClient, canonical_entry_id, realtime_subscribe,
};
use serde::{Deserialize, Serialize};
use work_core::{
    ConnectionState, RunPhase,
    api::{MESSAGE_PAGE_LEN, ResumeCursor, SESSION_SYNC_QUERY, SessionOpening},
};

#[derive(Serialize, Deserialize)]
pub struct SessionCheckpoint {
    owner: String,
    page: Snapshot,
}

impl SessionCheckpoint {
    pub fn page(&self) -> &Snapshot {
        &self.page
    }

    fn cursor(&self, id: &str) -> Option<ResumeCursor> {
        let page = &self.page;
        if page.session_id != id
            || self.owner.is_empty()
            || page.pending_resume
            || page.pending_dialog.is_some()
            || !page.pending_dialogs.is_empty()
            || page.latest_settlement.is_some()
            || !page.events.is_empty()
            || page.status.as_deref() != Some("idle")
            || page.messages.len() > MESSAGE_PAGE_LEN
            || MessagePageInfo::from_snapshot(page).first_id.is_none()
        {
            return None;
        }
        Some(ResumeCursor {
            owner_epoch: self.owner.clone(),
            event_epoch: page.event_epoch.clone().filter(|epoch| !epoch.is_empty())?,
            after_seq: page.last_seq,
        })
    }
}

impl SessionConnection {
    /// Keep only a small canonical suffix. Running turns and ACP are preview-only.
    pub fn checkpoint(&self) -> Option<SessionCheckpoint> {
        let (epoch, owner) = self.origin.as_ref()?;
        if self.client.is_local()
            || self.client.remote_client()?.realtime_epoch() != *epoch
            || self.projection.connection != ConnectionState::Online
            || self.messages.is_empty()
        {
            return None;
        }
        let start = self.messages.len().saturating_sub(MESSAGE_PAGE_LEN);
        let messages = &self.messages[start..];
        let last = canonical_entry_id(messages.last()?);
        let can_resume = self.access.snapshot_limit
            && self.persisted_tail.is_some()
            && self.persisted_tail.as_deref() == last
            && self.projection.cursor.is_some()
            && !self.pending_resume
            && self.pending_dialogs.is_empty()
            && self.projection.compaction_active != Some(true)
            && matches!(
                self.projection.phase,
                RunPhase::Ready | RunPhase::Settled(_)
            );
        let more = self.message_page_info.has_more || start != 0;
        let page = Snapshot {
            session_id: self.session_id.clone(),
            event_epoch: self.event_epoch.clone().filter(|_| can_resume),
            leaf_id: self.message_page_info.leaf_id.clone(),
            first_id: canonical_entry_id(messages.first()?).map(str::to_owned),
            last_id: last.map(str::to_owned),
            status: can_resume.then(|| "idle".into()),
            messages: messages.to_vec(),
            total: self.message_page_info.total,
            truncated: more,
            has_more: more,
            last_seq: self.projection.cursor.unwrap_or_default(),
            latest_settlement: None,
            pending_dialog: None,
            pending_dialogs: Vec::new(),
            pending_resume: false,
            events: Vec::new(),
        };
        Some(SessionCheckpoint {
            owner: owner.clone(),
            page,
        })
    }
}

impl WorkClient {
    /// Non-secret local fence for previews and in-flight reads.
    pub fn session_generation(&self) -> u64 {
        self.realtime_epoch()
    }

    /// A single explicit open, including on servers predating sync negotiation.
    pub async fn open_for_sync(
        &self,
        id: &str,
        cache: Option<&SessionCheckpoint>,
    ) -> Result<SessionOpening, ClientError> {
        let mut url = self.session_url(id, &["open"])?;
        url.query_pairs_mut()
            .append_pair(SESSION_SYNC_QUERY.0, SESSION_SYNC_QUERY.1);
        let cursor = cache.and_then(|saved| saved.cursor(id));
        let opening: SessionOpening = self.post_url(url, serde_json::to_value(cursor)?).await?;
        if opening.summary.session_id != id
            || opening
                .sync
                .as_ref()
                .and_then(|s| s.snapshot.as_ref())
                .is_some_and(|s| s.session_id != id)
        {
            return Err(ClientError::ProtocolMismatch(
                "open session identity".into(),
            ));
        }
        Ok(opening)
    }

    /// Subscribe to the exact page already shown as a read-only preview.
    pub async fn subscribe_snapshot(
        &self,
        access: &SessionAccess,
        snapshot: Snapshot,
    ) -> Result<SessionConnection, ClientError> {
        let id = snapshot.session_id.clone();
        let stream = realtime_subscribe(self, &id, snapshot.last_seq).await?;
        WorkspaceClient::Remote(self.clone())
            .bind_session_stream(id, access, snapshot, stream)
            .await
    }

    /// No open or prompt commands here. A rejected replay requires a new snapshot.
    pub async fn resume_checkpoint(
        &self,
        access: &SessionAccess,
        summary: &SessionSummary,
        saved: &SessionCheckpoint,
    ) -> Option<SessionConnection> {
        let cursor = saved.cursor(&summary.session_id)?;
        if !access.snapshot_limit || summary.pending_resume || summary.last_seq < cursor.after_seq {
            return None;
        }
        let generation = self.realtime_epoch();
        let mut page = saved.page.clone();
        // Settlement and pending state can affect command and draft handling.
        // Only trust the fresh summary or replayed events for those fields.
        if summary.last_seq == cursor.after_seq {
            page.latest_settlement = summary.latest_settlement.clone();
        }
        let mut candidate = self.subscribe_snapshot(access, page).await.ok()?;
        if candidate.origin.as_ref() != Some(&(generation, cursor.owner_epoch)) {
            return None;
        }
        candidate
            .replay_checkpoint(summary.last_seq, &summary.status)
            .await?;
        (self.realtime_epoch() == generation).then_some(candidate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MESSAGE_PAGE_SIZE, tests::fixture_connection};
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn only_a_confirmed_idle_suffix_can_request_replay() {
        let mut session = fixture_connection(Box::pin(futures_util::stream::empty()));
        let client = session.client.remote_client().unwrap().clone();
        session.origin = Some((client.session_generation(), "owner".into()));
        session.event_epoch = Some("host".into());
        session.projection.cursor = Some(4);
        session.projection.connection = ConnectionState::Online;
        session.projection.phase = RunPhase::Ready;
        session.access.snapshot_limit = true;
        session.messages = Arc::new(
            (0..=MESSAGE_PAGE_SIZE)
                .map(|i| json!({"role":"assistant","entryId":i.to_string()}))
                .collect(),
        );
        session.message_page_info.total = MESSAGE_PAGE_SIZE + 1;
        session.persisted_tail = Some(MESSAGE_PAGE_SIZE.to_string());
        let checkpoint = session.checkpoint().unwrap();
        assert_eq!(checkpoint.page().messages.len(), MESSAGE_PAGE_LEN);
        assert_eq!(checkpoint.page().first_id.as_deref(), Some("1"));
        assert!(checkpoint.page().has_more);
        assert_eq!(checkpoint.cursor("session").unwrap().after_seq, 4);
        assert!(checkpoint.cursor("other").is_none());
        session.projection.phase = RunPhase::Text;
        assert!(session.checkpoint().unwrap().cursor("session").is_none());
        session.projection.phase = RunPhase::Ready;
        session.pending_resume = true;
        assert!(session.checkpoint().unwrap().cursor("session").is_none());
        session.pending_resume = false;
        session.persisted_tail = None;
        assert!(session.checkpoint().unwrap().cursor("session").is_none());
        client.fence_realtime();
        assert!(session.checkpoint().is_none());
    }

    #[tokio::test]
    async fn a_revoked_stream_cannot_keep_a_cached_page_online() {
        let denied = ClientError::WebSocket { status: Some(403) };
        let mut session = fixture_connection(Box::pin(futures_util::stream::iter([Err(denied)])));
        session.origin = Some((0, "owner".into()));
        assert!(matches!(session.next().await, Err(error) if error.session_access_denied()));
    }
}
