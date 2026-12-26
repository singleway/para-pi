//! Remote session startup. Preview updates and the authenticated stream have
//! separate channels. Only the latter can publish a SessionFrame.
use super::{ClientError, SessionConnection, WorkspaceClient, remote_pages::Slot};
use serde_json::Value;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use work_client::{MESSAGE_PAGE_SIZE, SessionCheckpoint};
use work_viewmodel::{config_requests::bounded, connection::sync_read};

// Bound how long a busy filesystem may delay sending the optional cursor.
const DISK_BUDGET: Duration = Duration::from_millis(25);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SessionSync {
    #[default]
    Opening,
    Access,
    Messages,
    Retrying,
}

// Process-local identifiers let concurrent columns be timed without logging
// addresses, session IDs, authentication data or message content.
#[derive(Clone, Copy)]
pub(crate) struct LoadTrace(Option<(u64, Instant)>);
impl LoadTrace {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(
            std::env::var_os("RPI_GPUI_TRACE")
                .map(|_| (NEXT.fetch_add(1, Ordering::Relaxed), Instant::now())),
        )
    }
    pub(crate) fn mark(self, stage: &str) {
        if let Some((id, started)) = self.0 {
            eprintln!(
                "remote session load={id} stage={stage} elapsed_ms={}",
                started.elapsed().as_millis()
            );
        }
    }
}

type Progress = (SessionSync, Option<Vec<Value>>);
pub(crate) struct SessionLoad {
    slot: Option<Slot>,
    memory: Option<Arc<SessionCheckpoint>>,
    progress: Option<mpsc::UnboundedSender<Progress>>,
    pub(crate) timing: LoadTrace,
}

impl SessionLoad {
    pub(crate) fn new(slot: Option<Slot>) -> (Self, mpsc::UnboundedReceiver<Progress>) {
        // At most one cache hit, one open and the bounded read retry sequence.
        let (tx, rx) = mpsc::unbounded_channel();
        let memory = slot.as_ref().and_then(Slot::memory);
        (
            Self {
                slot,
                memory,
                progress: Some(tx),
                timing: LoadTrace::new(),
            },
            rx,
        )
    }

    pub(crate) fn memory_preview(&self, id: &str) -> Option<Vec<Value>> {
        let page = self.memory.as_ref()?.page();
        if page.session_id != id {
            return None;
        }
        self.timing.mark("memory");
        Some(page.messages.clone())
    }

    fn report(&self, step: SessionSync, messages: Option<&[Value]>) {
        if let Some(tx) = &self.progress {
            let _ = tx.send((
                step,
                messages.map(|rows| {
                    rows[rows.len().saturating_sub(work_core::api::MESSAGE_PAGE_LEN)..].to_vec()
                }),
            ));
        }
    }

    pub(super) fn ready(&mut self) {
        self.timing.mark("ready");
        self.memory = None;
        self.progress.take();
    }

    pub(super) fn failed(&self, error: &ClientError) {
        if self.progress.is_some() {
            self.timing.mark("failed");
        }
        let Some(slot) = &self.slot else { return };
        match error {
            ClientError::Api { status, .. } if status.as_u16() == 404 => slot.forget(),
            error if error.session_access_denied() => slot.revoke(),
            _ => {}
        }
    }

    pub(super) fn save(&self, connection: &SessionConnection) {
        if let Some(slot) = &self.slot {
            if let Some(checkpoint) = connection.checkpoint() {
                slot.save(checkpoint);
            } else if connection.messages().is_empty() {
                slot.forget();
            }
        }
    }

    async fn cached(
        &self,
        remote: &work_client::WorkClient,
        id: &str,
    ) -> Option<Arc<SessionCheckpoint>> {
        let slot = self.slot.as_ref()?;
        if let Some(page) = &self.memory {
            return (slot.valid(remote) && page.page().session_id == id).then(|| page.clone());
        }
        let (page, source) = slot.load().await?;
        if !slot.valid(remote) || page.page().session_id != id {
            return None;
        }
        self.timing.mark(source);
        self.report(SessionSync::Opening, Some(&page.page().messages));
        Some(page)
    }
}

pub(super) async fn connect(
    client: &WorkspaceClient,
    id: &str,
    load: Option<&SessionLoad>,
) -> Result<SessionConnection, ClientError> {
    let WorkspaceClient::Remote(remote) = client else {
        unreachable!()
    };
    let generation = remote.session_generation();
    let validate = || {
        if remote.session_generation() == generation {
            Ok(())
        } else {
            Err(ClientError::InvalidRememberedSession)
        }
    };
    let trace = |stage| {
        if let Some(load) = load {
            load.timing.mark(stage)
        }
    };
    let report = |step, page: Option<&work_core::api::Snapshot>| {
        if let Some(load) = load {
            load.report(step, page.map(|p| p.messages.as_slice()))
        }
    };
    let snapshot = |limited| async move {
        let page = if limited {
            client.snapshot_with_limit(id, MESSAGE_PAGE_SIZE).await?
        } else {
            client.snapshot(id).await?
        };
        validate()?;
        if page.session_id != id {
            return Err(ClientError::ProtocolMismatch("snapshot session".into()));
        }
        trace("snapshot");
        report(SessionSync::Messages, Some(&page));
        Ok(page)
    };
    let open = async {
        let cached = async {
            match load {
                Some(load) => load.cached(remote, id).await,
                None => None,
            }
        };
        tokio::pin!(cached);
        let lookup = tokio::time::timeout(DISK_BUDGET, &mut cached).await;
        let late = lookup.is_err();
        let saved = lookup.ok().flatten();
        validate()?;
        // Never retry explicit open. A late disk read can still provide a preview
        // until the response arrives, but cannot change the requested cursor.
        let opening = {
            trace("request");
            let request = remote.open_for_sync(id, saved.as_deref());
            tokio::pin!(request);
            tokio::select! {
                biased;
                response = &mut request => response?,
                _ = &mut cached, if late => request.await?,
            }
        };
        validate()?;
        trace("open");
        let (access, page) = if let Some(sync) = opening.sync {
            trace("access");
            if let Some(page) = &sync.snapshot {
                trace("snapshot");
                report(SessionSync::Messages, Some(page));
            }
            (sync.access, sync.snapshot)
        } else {
            report(SessionSync::Access, None);
            let access = bounded("读取会话能力", sync_read(|| client.session_access(id))).await?;
            trace("access");
            let page = bounded(
                "同步远程会话",
                sync_read(|| snapshot(access.snapshot_limit)),
            )
            .await?;
            (access, Some(page))
        };
        Ok((opening.summary, access, page, saved))
    };
    let prepare = async {
        sync_read(|| remote.prepare_realtime()).await?;
        trace("websocket");
        Ok::<(), ClientError>(())
    };
    let ((summary, access, mut page, saved), ()) = tokio::try_join!(open, prepare)?;
    validate()?;
    if page.is_none()
        && let Some(saved) = saved
        && let Some(connection) = remote.resume_checkpoint(&access, &summary, &saved).await
    {
        trace("replay");
        return Ok(connection);
    }
    let mut first = true;
    let access = &access;
    let result = bounded(
        "同步远程会话",
        sync_read(|| {
            let initial = page.take();
            if !first {
                report(SessionSync::Retrying, None);
            }
            first = false;
            async move {
                validate()?;
                let page = match initial {
                    Some(page) => page,
                    None => snapshot(access.snapshot_limit).await?,
                };
                trace("subscribe");
                match remote.subscribe_snapshot(access, page).await {
                    Err(ClientError::ProtocolMismatch(_)) => {
                        // The host may have retired between open and ready. Refresh
                        // both observations once without repeating explicit open.
                        report(SessionSync::Retrying, None);
                        let fresh = client.session_access(id).await?;
                        let page = snapshot(fresh.snapshot_limit).await?;
                        remote.subscribe_snapshot(&fresh, page).await
                    }
                    result => result,
                }
            }
        }),
    )
    .await?;
    validate()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    // Hold the WebSocket authentication request open until the preview arrives.
    // A failed handshake must produce no frame, even with a valid access profile.
    #[tokio::test]
    async fn snapshot_precedes_handshake_and_legacy_open_is_not_repeated() {
        for legacy in [false, true] {
            let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let client =
                WorkspaceClient::new(&format!("http://{}", server.local_addr().unwrap())).unwrap();
            let access = work_client::SessionAccess {
                descriptor: client.descriptor(),
                supported_commands: vec!["prompt".into()],
                snapshot_limit: true,
                dialog_reply: false,
                prompt_content: None,
            };
            let page =
                json!({"sessionId":"s","messages":[{"role":"user","content":"early preview"}]});
            let mut summary =
                json!({"sessionId":"s","createdAt":0,"updatedAt":0,"status":"idle","lastSeq":0});
            if !legacy {
                summary["sync"] = json!({"access":access,"snapshot":page});
            }
            let (load, mut events) = SessionLoad::new(None);
            let (output, mut frames) = mpsc::channel(1);
            let task = tokio::spawn(async move {
                super::super::watch_session(&client, "s", &output, &mut Some(load)).await
            });
            let mut handshake = None;
            let mut requests = Vec::new();
            let expected_requests = if legacy { 4 } else { 2 };
            let serve = async {
                for _ in 0..expected_requests {
                    let (mut socket, _) = server.accept().await.unwrap();
                    let mut bytes = [0; 4096];
                    let n = socket.read(&mut bytes).await.unwrap();
                    let line = std::str::from_utf8(&bytes[..n])
                        .unwrap()
                        .lines()
                        .next()
                        .unwrap();
                    if line.starts_with("GET /api/v1/auth ") {
                        handshake = Some(socket);
                        continue;
                    }
                    let body = match line.split_whitespace().nth(1).unwrap() {
                        "/api/v1/sessions/s/open?sync=1" => {
                            requests.push("open");
                            summary.clone()
                        }
                        "/api/v1/sessions/s/access" => {
                            requests.push("access");
                            json!(access)
                        }
                        "/api/v1/sessions/s/snapshot?limit=48" => {
                            requests.push("snapshot");
                            page.clone()
                        }
                        _ => panic!("unexpected request {line}"),
                    }
                    .to_string();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                }
                if legacy {
                    assert_eq!(requests, ["open", "access", "snapshot"]);
                } else {
                    assert_eq!(requests, ["open"]);
                }
                loop {
                    if let (_, Some(messages)) = events.recv().await.unwrap() {
                        assert_eq!(messages[0]["content"], "early preview");
                        break;
                    }
                }
                assert!(frames.try_recv().is_err());
                assert!(!task.is_finished());
                let denied =
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                handshake.unwrap().write_all(denied).await.unwrap();
                assert!(task.await.unwrap().is_err());
                assert!(frames.recv().await.is_none());
            };
            tokio::time::timeout(Duration::from_secs(30), serve)
                .await
                .unwrap();
        }
    }
}
