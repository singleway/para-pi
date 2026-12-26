//! Integration coverage for the native `WorkClient` WebSocket hub.
//!
//! These tests deliberately use the isolated RPC fixture.  They never start an
//! real Agent, model, or existing node. Session processes are dedicated stubs.
#[path = "../../../../tests/support/legacy_fixture.rs"]
mod legacy_fixture;

use futures_util::{SinkExt, StreamExt, future::join_all};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};
use work_client::WorkClient;
use work_core::api::realtime::{SUBPROTOCOL, ServerFrame};
use work_node_runtime::workspace::LocalWorkspace;
use work_node_service::{HttpServer, ServerConfig};

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

struct Fixture {
    server: HttpServer,
    owner: Arc<LocalWorkspace>,
    root: tempfile::TempDir,
    cookie: String,
    sessions: [String; 2],
}

impl Fixture {
    async fn new() -> Self {
        Self::with_first_session("client-hub-first").await
    }

    async fn with_first_session(first_id: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let owner = Arc::new(
            LocalWorkspace::with_session_dir(
                PathBuf::from(env!("CARGO_BIN_EXE_work-server-rpc-fixture")),
                root.path().join("data"),
                Some(root.path().join("sessions")),
            )
            .unwrap(),
        );
        let server = HttpServer::start(
            owner.clone(),
            ServerConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                password: "isolated-client-hub".into(),
                allowed_hosts: vec![],
                node_id: "isolated-client-hub-node".into(),
                assets: None,
                web_proxy: false,
                allow_sharing: true,
            },
        )
        .unwrap();
        let project = owner
            .create_project("client hub fixture", None, false)
            .await
            .unwrap();
        let first = legacy_fixture::seed_legacy(&root.path().join("data"), &project.id, first_id);
        let second = legacy_fixture::seed_legacy(
            &root.path().join("data"),
            &project.id,
            "client-hub-second",
        );
        let login = reqwest::Client::new()
            .post(format!("http://{}/api/v1/auth", server.address()))
            .header("x-rpi-web", "1")
            .json(&json!({"password":"isolated-client-hub"}))
            .send()
            .await
            .unwrap();
        assert_eq!(login.status(), 200);
        let cookie = login
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        Self {
            server,
            owner,
            root,
            cookie,
            sessions: [first, second],
        }
    }

    fn request(&self) -> tokio_tungstenite::tungstenite::http::Request<()> {
        let mut request = format!("ws://{}/api/v1/realtime", self.server.address())
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("cookie", self.cookie.parse().unwrap());
        request
            .headers_mut()
            .insert("sec-websocket-protocol", SUBPROTOCOL.parse().unwrap());
        request
    }

    async fn connect(&self) -> Ws {
        let (mut ws, response) = connect_async(self.request()).await.unwrap();
        assert_eq!(response.status(), 101);
        assert_eq!(response.headers()["sec-websocket-protocol"], SUBPROTOCOL);
        loop {
            match ws.next().await.unwrap().unwrap() {
                Message::Text(text) => {
                    if matches!(
                        ServerFrame::decode_text(text.as_str()).unwrap(),
                        ServerFrame::Hello { .. }
                    ) {
                        return ws;
                    }
                }
                Message::Ping(bytes) => ws.send(Message::Pong(bytes)).await.unwrap(),
                Message::Pong(_) => {}
                other => panic!("unexpected handshake frame: {other:?}"),
            }
        }
    }

    async fn finish(mut self) {
        self.server.drain().await.unwrap();
        self.owner.shutdown().await;
        // Keep the temporary directory alive until the isolated owner has
        // stopped; the native fixture process uses it for its session files.
        drop(self.root);
    }
}

async fn close_socket(mut ws: Ws) {
    let _ = ws.close(None).await;
}

async fn client(fixture: &Fixture) -> WorkClient {
    let client = WorkClient::new(&format!("http://{}", fixture.server.address())).unwrap();
    client.login("isolated-client-hub").await.unwrap();
    client
}

#[tokio::test]
async fn opening_reuses_a_verified_page_and_never_reopens_for_replay() {
    let f = Fixture::with_first_session("incremental-native-queries-fixture").await;
    let remote = client(&f).await;
    let id = &f.sessions[0];
    let project = &remote.projects().await.unwrap()[0];
    std::fs::write(
        PathBuf::from(&project.path).join("test-session-deletion"),
        [],
    )
    .unwrap();
    let first = remote.open_for_sync(id, None).await.unwrap();
    let sync = first.sync.unwrap();
    assert!(sync.access.snapshot_limit);
    let page = sync.snapshot.unwrap();
    assert_eq!(page.messages[0]["entryId"], "previous");
    let connection = remote.subscribe_snapshot(&sync.access, page).await.unwrap();
    let saved = connection.checkpoint().unwrap();
    drop(connection);
    let saved = serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
    let reopened = remote.open_for_sync(id, Some(&saved)).await.unwrap();
    let sync = reopened.sync.unwrap();
    assert!(sync.snapshot.is_none());
    let restored = remote
        .resume_checkpoint(&sync.access, &reopened.summary, &saved)
        .await
        .unwrap();
    assert_eq!(restored.messages(), saved.page().messages);
    let reads = f
        .owner
        .command_data::<Value>(id, "get_state", Value::Null)
        .await
        .unwrap();
    assert_eq!(
        reads["messageReads"],
        json!([["get_messages", null, work_client::MESSAGE_PAGE_SIZE]])
    );
    drop(restored);
    // Another client finishes a turn while this conversation is closed.
    let mut observer = remote.subscribe(id, saved.page().last_seq).await.unwrap();
    assert!(remote.prompt(id, "new question").await.unwrap().success);
    tokio::time::timeout(Duration::from_secs(5), async {
        while observer.next().await.unwrap().unwrap().event_type != "agent_settled" {}
    })
    .await
    .unwrap();
    drop(observer);
    let after = remote.open_for_sync(id, Some(&saved)).await.unwrap();
    let sync = after.sync.unwrap();
    assert!(sync.snapshot.is_none());
    let restored = remote
        .resume_checkpoint(&sync.access, &after.summary, &saved)
        .await
        .unwrap();
    assert_eq!(
        restored
            .messages()
            .iter()
            .map(|m| m["entryId"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["previous", "question", "message-1"]
    );
    assert_eq!(restored.projection().cursor, Some(after.summary.last_seq));
    assert!(restored.latest_settlement().is_some());
    let reads = f
        .owner
        .command_data::<Value>(id, "get_state", Value::Null)
        .await
        .unwrap();
    assert_eq!(
        reads["messageReads"],
        json!([
            ["get_messages", null, work_client::MESSAGE_PAGE_SIZE],
            [
                "get_message_window",
                "previous",
                work_client::MESSAGE_PAGE_SIZE
            ]
        ])
    );
    drop(restored);
    f.owner.close_idle_session(id).await.unwrap();
    let replacement = remote.open_for_sync(id, Some(&saved)).await.unwrap();
    let page = replacement.sync.unwrap().snapshot.unwrap();
    assert_ne!(saved.page().event_epoch, page.event_epoch);
    remote.logout().await.unwrap();
    assert!(remote.open_for_sync(id, Some(&saved)).await.is_err());
    f.finish().await;
}

#[tokio::test]
async fn remote_turn_reads_only_entries_after_the_persisted_tail() {
    let f = Fixture::with_first_session("incremental-native-queries-fixture").await;
    let remote = work_client::WorkspaceClient::Remote(client(&f).await);
    let id = &f.sessions[0];
    let mut connection = remote.connect_session(id).await.unwrap();
    assert!(remote.prompt(id, "new question").await.unwrap().success);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let event = connection.next().await.unwrap().unwrap();
            if event.wire.event_type == "agent_start" {
                assert_eq!(connection.messages().last().unwrap()["entryId"], "question");
            }
            if event.wire.event_type == "agent_settled" {
                break;
            }
        }
    })
    .await
    .unwrap();
    let reads = f
        .owner
        .command_data::<Value>(id, "get_state", Value::Null)
        .await
        .unwrap();
    assert_eq!(
        reads["messageReads"],
        json!([
            ["get_messages", null, work_client::MESSAGE_PAGE_SIZE],
            ["get_message_window", "previous", 1],
            [
                "get_message_window",
                "question",
                work_client::MESSAGE_PAGE_SIZE
            ]
        ])
    );
    assert_eq!(
        connection
            .messages()
            .iter()
            .map(|m| m["entryId"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["previous", "question", "message-1"]
    );
    let page = connection.message_page_info();
    assert_eq!(page.first_id.as_deref(), Some("previous"));
    assert_eq!(page.leaf_id.as_deref(), Some("message-1"));
    assert!(page.has_more);
    assert_eq!(page.total, 102);
    drop(connection);
    f.finish().await;
}

#[tokio::test]
async fn native_session_restart_changes_the_snapshot_and_ready_epoch_on_the_same_socket() {
    let f = Fixture::new().await;
    let remote = client(&f).await;
    let id = &f.sessions[0];
    // Enable idle proof in the isolated host, as in the retirement tests.
    let projects = remote.projects().await.unwrap();
    std::fs::write(
        PathBuf::from(&projects[0].path).join("test-session-deletion"),
        [],
    )
    .unwrap();
    let mut previous = None;
    for _ in 0..2 {
        remote.open_session(id).await.unwrap();
        let snapshot = remote
            .snapshot_with_limit(id, work_client::MESSAGE_PAGE_SIZE)
            .await
            .unwrap();
        let epoch = snapshot.event_epoch.unwrap();
        assert_ne!(epoch, "");
        assert_ne!(previous.as_ref(), Some(&epoch));
        let mut stream = remote.subscribe(id, snapshot.last_seq).await.unwrap();
        let ready = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(ready.event_type, "ready");
        assert_eq!(ready.data[work_core::api::EVENT_EPOCH_FIELD], epoch);
        previous = Some(epoch);
        drop(stream);
        f.owner.close_idle_session(id).await.unwrap();
    }
    f.finish().await;
}

#[tokio::test]
async fn preconnected_session_subscribes_from_the_snapshot_and_receives_the_next_turn() {
    let f = Fixture::new().await;
    let remote = client(&f).await;
    let client = work_client::WorkspaceClient::Remote(remote.clone());
    let id = &f.sessions[0];
    let (opened, ()) =
        tokio::try_join!(client.open_session(id), remote.prepare_realtime()).unwrap();
    assert_eq!(opened.session_id, *id);
    let access = client.session_access(id).await.unwrap();
    let mut stream = client
        .subscribe_open_session(id.clone(), &access)
        .await
        .unwrap();
    assert!(stream.subscription_access().supports_command("prompt"));
    let cursor = stream.projection().cursor.unwrap_or_default();
    assert!(client.prompt(id, "after preconnect").await.unwrap().success);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = stream.next().await.unwrap().unwrap();
            if let Some(seq) = event.wire.seq {
                assert!(seq > cursor);
            }
            if event.wire.event_type == "agent_settled" {
                break;
            }
        }
    })
    .await
    .unwrap();
    drop(stream);
    f.finish().await;
}

#[tokio::test]
async fn session_catalog_tracks_user_sends_independently_of_replies() {
    let f = Fixture::new().await;
    let remote = client(&f).await;
    let [first, second] = &f.sessions;
    let mut events = f.owner.subscribe(first, 0).await.unwrap();
    assert!(
        remote
            .prompt(first, "first question")
            .await
            .unwrap()
            .success
    );
    let sent = remote
        .get_session(first)
        .await
        .unwrap()
        .last_user_message_at
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while events.next().await.unwrap().unwrap().event_type != "agent_settled" {}
    })
    .await
    .unwrap();
    drop(events);
    assert_eq!(
        f.owner
            .get_session(first)
            .await
            .unwrap()
            .last_user_message_at,
        Some(sent)
    );
    assert_eq!(
        remote
            .get_session(second)
            .await
            .unwrap()
            .last_user_message_at,
        None
    );
    tokio::time::sleep(Duration::from_millis(2)).await;
    assert!(
        f.owner
            .prompt(second, "next question")
            .await
            .unwrap()
            .success
    );
    f.owner.rename_session(first, "renamed").await.unwrap();
    let catalog = remote.sessions().await.unwrap();
    let timestamp = |id: &String| {
        catalog
            .iter()
            .find(|s| &s.session_id == id)
            .unwrap()
            .last_user_message_at
            .unwrap()
    };
    assert_eq!(timestamp(first), sent);
    assert!(timestamp(second) > timestamp(first));
    f.finish().await;
}

#[tokio::test]
async fn supervised_local_client_uses_the_same_owner_over_private_http_and_ws() {
    let f = Fixture::new().await;
    let capability = "private-client-integration-0123456789";
    let mut private = HttpServer::start_control(
        f.owner.clone(),
        ServerConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            password: capability.into(),
            allowed_hosts: vec![],
            node_id: "isolated-client-hub-node".into(),
            assets: None,
            web_proxy: false,
            allow_sharing: true,
        },
        capability.into(),
    )
    .unwrap();
    let local =
        WorkClient::local_control(&format!("http://{}/", private.address()), capability).unwrap();
    assert!(local.is_local_control());
    assert!(local.auth().await.unwrap().authenticated);
    assert!(local.remembered_session(0).is_none());
    let request = |address| {
        reqwest::Client::new()
            .post(format!(
                "http://{address}/api/v1/local/plugins?workVersion=0.1.34"
            ))
            .header("x-rpi-web", "1")
            .body("invalid tar")
    };
    assert_eq!(
        request(private.address()).send().await.unwrap().status(),
        401
    );
    assert_eq!(
        request(f.server.address())
            .header("cookie", &f.cookie)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        request(private.address())
            .header("x-rpi-node-control", capability)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert!(
        local
            .projects()
            .await
            .unwrap()
            .iter()
            .any(|p| p.name == "client hub fixture")
    );
    let response = local
        .command::<Value>(&f.sessions[0], json!({"type":"get_state"}))
        .await
        .unwrap();
    assert!(response.success);
    f.server.sharing_control().set_enabled(false);
    assert!(local.auth().await.unwrap().authenticated);
    assert!(
        local
            .command::<Value>(&f.sessions[0], json!({"type":"get_state"}))
            .await
            .unwrap()
            .success
    );
    let facade = work_client::WorkspaceClient::Remote(local.clone());
    assert!(facade.is_local());
    assert!(WorkClient::local_control("http://example.com/", capability).is_err());
    assert!(WorkClient::local_control("http://127.0.0.1/escape", capability).is_err());
    verify_private_session_with_history(&f, &local).await;
    private.drain().await.unwrap();
    drop((local, facade));
    f.finish().await;
}

#[tokio::test]
async fn supervised_local_client_uses_ipc_for_requests_and_realtime() {
    let f = Fixture::new().await;
    let capability = "private-ipc-integration-0123456789abcdef";
    #[cfg(unix)]
    let endpoint = f.root.path().join("work.sock");
    #[cfg(windows)]
    let endpoint = PathBuf::from(format!(
        r"\\.\pipe\workrpi-{}",
        work_node_service::random_secret().unwrap()
    ));
    let mut private = HttpServer::start_control_ipc(
        f.owner.clone(),
        ServerConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            password: capability.into(),
            allowed_hosts: vec![],
            node_id: "isolated-client-hub-node".into(),
            assets: None,
            web_proxy: false,
            allow_sharing: false,
        },
        capability.into(),
        endpoint.clone(),
    )
    .unwrap();
    assert!(private.tcp_address().is_none());
    let unauthorized =
        WorkClient::local_control_ipc(&endpoint, "incorrect-capability-0123456789abcdef").unwrap();
    assert!(
        matches!(unauthorized.projects().await, Err(work_client::ClientError::Api { status, .. }) if status.as_u16() == 401)
    );
    let local = WorkClient::local_control_ipc(&endpoint, capability).unwrap();
    let facade = work_client::WorkspaceClient::Remote(local.clone());
    let projects = local.projects().await.unwrap();
    let project = &projects[0].id;
    // Exercise the same idle proof as the session retirement fixture.
    std::fs::write(
        PathBuf::from(&projects[0].path).join("test-session-deletion"),
        [],
    )
    .unwrap();
    check_desktop_history_access(&f, &facade, project).await;
    assert!(
        facade
            .create_restricted_session(project, &["bash"])
            .await
            .is_err()
    );
    let remote =
        work_client::WorkspaceClient::new(&format!("http://{}/", f.server.address())).unwrap();
    assert!(
        remote
            .create_restricted_session(project, &["read"])
            .await
            .is_err()
    );
    assert_eq!(
        reqwest::Client::new()
            .post(format!(
                "http://{}/api/v1/local/restricted-session",
                f.server.address()
            ))
            .header("cookie", &f.cookie)
            .header("x-rpi-web", "1")
            .json(&json!({"project":project,"tools":["read"]}))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert!(local.is_local_control());
    assert!(local.auth().await.unwrap().authenticated);
    f.server.sharing_control().set_enabled(false);
    for projects in join_all((0..8).map(|_| local.projects())).await {
        assert!(
            projects
                .unwrap()
                .iter()
                .any(|p| p.name == "client hub fixture")
        );
    }
    assert!(
        local
            .command::<Value>(&f.sessions[0], json!({"type": "get_state"}))
            .await
            .unwrap()
            .success
    );
    verify_private_session_with_history(&f, &local).await;
    facade.close_idle_session(&f.sessions[0]).await.unwrap();
    assert_eq!(
        f.owner.get_session(&f.sessions[0]).await.unwrap().status,
        "offline"
    );
    private.drain().await.unwrap();
    f.finish().await;
}

async fn check_desktop_history_access(
    f: &Fixture,
    facade: &work_client::WorkspaceClient,
    project: &str,
) {
    assert_eq!(facade.saved_conversations(project).await.unwrap(), vec![]);
    for path in [
        "saved-conversations",
        "saved-conversations/open",
        "saved-conversations/preview",
        "close-agent",
        "session-tool",
        "live-tool-access",
        "session-control",
        "model-stream",
    ] {
        let status = reqwest::Client::new()
            .post(format!("http://{}/api/v1/local/{path}", f.server.address()))
            .header("cookie", &f.cookie)
            .header("x-rpi-web", "1")
            .json(&json!({"project":project,"id":f.sessions[0]}))
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(status, 404, "{path}");
    }
}

async fn verify_private_session_with_history(f: &Fixture, local: &WorkClient) {
    let id = &f.sessions[0];
    let mut history = f
        .owner
        .subscribe(id, f.owner.snapshot(id).await.unwrap().last_seq)
        .await
        .unwrap();
    for _ in 0..=work_core::api::realtime::MAX_EVENTS_PER_FRAME / 4 {
        assert!(
            f.owner
                .prompt(id, "build replay history")
                .await
                .unwrap()
                .success
        );
        // The prompt response acknowledges admission. Wait for the run to settle
        // before sending the next prompt so the fixture exercises replay alone.
        tokio::time::timeout(Duration::from_secs(5), async {
            while history.next().await.unwrap().unwrap().event_type != "agent_settled" {}
        })
        .await
        .expect("fixture prompt did not settle");
    }
    drop(history);
    let snapshot = f.owner.snapshot(id).await.unwrap();
    assert!(snapshot.last_seq > work_core::api::realtime::MAX_EVENTS_PER_FRAME as u64);
    let mut connection = local.connect_session(id.clone()).await.unwrap();
    // Leave the subscription unpolled as a busy desktop would. A subscription
    // starting at zero can overflow the event buffer on covered history.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(local.prompt(id, "after snapshot").await.unwrap().success);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = connection.next().await.unwrap().unwrap();
            assert_eq!(
                connection.projection().connection,
                work_core::ConnectionState::Online
            );
            if event.wire.event_type == "agent_settled" {
                assert!(event.wire.seq.unwrap() > snapshot.last_seq);
                break;
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn reconnect_notice_on_open_socket_restores_access_and_next_turn() {
    let f = Fixture::new().await;
    let client = work_client::WorkspaceClient::Remote(client(&f).await);
    let id = &f.sessions[0];
    let mut initial_access = client.session_access(id).await.unwrap();
    initial_access
        .supported_commands
        .retain(|kind| kind != "prompt");
    let mut connection = client
        .connect_session_with_access(id.clone(), &initial_access)
        .await
        .unwrap();
    // A reconnect must retire its previous subscription even if that stream
    // stays open. All other slots on the shared socket remain in use.
    let mut other_streams = Vec::new();
    for _ in 0..15 {
        other_streams.push(client.subscribe(&f.sessions[1], 0).await.unwrap());
    }
    assert!(!connection.subscription_access().supports_command("prompt"));
    assert!(
        f.owner
            .prompt(id, "realtime-reconnect-fixture")
            .await
            .unwrap()
            .success
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while connection.next().await.unwrap().unwrap().wire.event_type != "connection_reconnecting"
        {
        }
        assert_eq!(
            connection.projection().connection,
            work_core::ConnectionState::Reconnecting
        );
        let before = connection.shared_messages();
        assert_eq!(
            connection.next().await.unwrap().unwrap().wire.event_type,
            "connection_online"
        );
        assert_eq!(
            connection.projection().connection,
            work_core::ConnectionState::Online
        );
        assert!(connection.subscription_access().supports_command("prompt"));
        assert!(
            Arc::ptr_eq(&before, &connection.shared_messages()),
            "no missed events should require no new snapshot"
        );

        assert!(client.prompt(id, "after reconnect").await.unwrap().success);
        while connection.next().await.unwrap().unwrap().wire.event_type != "agent_settled" {}
    })
    .await
    .expect("session did not recover and settle the next turn");
    drop((other_streams, connection, client));
    f.finish().await;
}

/// Fifteen independently authenticated sockets leave exactly the 16th node
/// slot.  Both subscriptions and both kinds of command must then share the
/// `WorkClient` hub; dropping one stream must not tear down the other.
#[tokio::test]
async fn cloned_clients_share_the_sixteenth_socket_and_subscription_lifetime() {
    let f = Fixture::new().await;
    let mut occupied = Vec::new();
    for _ in 0..15 {
        occupied.push(f.connect().await);
    }

    let client = client(&f).await;
    let clone = client.clone();
    let first = client.subscribe(&f.sessions[0], 0).await.unwrap();
    let mut second = clone.subscribe(&f.sessions[1], 0).await.unwrap();

    let query_client = client.clone();
    let mutation_client = client.clone();
    let (query, mutation) = tokio::join!(
        query_client.command::<Value>(&f.sessions[0], json!({"type":"get_state"})),
        mutation_client.command::<Value>(
            &f.sessions[1],
            json!({"type":"set_thinking_level","level":"medium"}),
        ),
    );
    assert!(query.unwrap().success);
    let mutation = mutation.unwrap();
    assert!(mutation.success);
    assert_eq!(mutation.data.unwrap()["request"]["level"], "medium");

    // Put a post-subscription event in the second stream after the first one
    // is dropped.  A shared hub must keep the second consumer alive.
    drop(first);
    f.owner
        .command::<Value>(
            &f.sessions[1],
            json!({"type":"prompt","message":"hub-drop-isolation"}),
        )
        .await
        .unwrap();
    let saw_settled = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(event) = second.next().await {
            if event.unwrap().event_type == "agent_settled" {
                return true;
            }
        }
        false
    })
    .await
    .unwrap();
    assert!(
        saw_settled,
        "the surviving subscription must receive events"
    );

    drop(second);
    drop(clone);
    drop(client);
    for ws in occupied {
        close_socket(ws).await;
    }
    f.finish().await;
}

/// Logout increments the client's realtime epoch before the HTTP lease is
/// revoked.  A queued event from the old stream must therefore never escape
/// the fence, while a subsequent login can establish a fresh subscription.
#[tokio::test]
async fn logout_fences_cached_stream_and_relogin_can_subscribe() {
    let f = Fixture::new().await;
    let client = client(&f).await;
    assert!(client.realtime_latency().is_none());
    let mut old = client.subscribe(&f.sessions[0], 0).await.unwrap();
    assert_eq!(old.next().await.unwrap().unwrap().event_type, "ready");
    let mut latency = client.realtime_latency().unwrap();
    tokio::time::timeout(Duration::from_secs(5), latency.wait_for(Option::is_some))
        .await
        .unwrap()
        .unwrap();

    f.owner
        .command::<Value>(
            &f.sessions[0],
            json!({"type":"prompt","message":"hub-logout-fence"}),
        )
        .await
        .unwrap();
    // Allow the native fixture's deterministic event batch to reach the
    // client's bounded queue before logout; the queued values are intentional.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let state = client.logout().await.unwrap();
    assert!(!state.authenticated);

    assert!(client.realtime_latency().is_none());
    assert!(
        tokio::time::timeout(Duration::from_secs(3), latency.changed())
            .await
            .unwrap()
            .is_err()
    );
    let old_result = tokio::time::timeout(Duration::from_secs(3), old.next())
        .await
        .unwrap();
    assert!(
        matches!(old_result, None | Some(Err(_))),
        "logout must fence cached events, got {old_result:?}"
    );

    client.login("isolated-client-hub").await.unwrap();
    let mut fresh = client.subscribe(&f.sessions[0], 0).await.unwrap();
    assert_eq!(fresh.next().await.unwrap().unwrap().event_type, "ready");

    drop(fresh);
    drop(old);
    drop(client);
    f.finish().await;
}

/// Read-only queries use the hub's query path rather than the 32-operation
/// reservation pool.  A large concurrent read burst must not prevent a
/// mutation from reserving and executing on the same socket.
#[tokio::test]
async fn concurrent_get_state_queries_do_not_consume_mutation_reservations() {
    let f = Fixture::new().await;
    let client = client(&f).await;
    let reads = async {
        // Stay within the intentional 16-pending/32-queued admission bounds.
        // A client hub must reject excess work, not grow an unbounded queue.
        for _ in 0..8 {
            let batch = (0..8)
                .map(|_| client.command::<Value>(&f.sessions[0], json!({"type":"get_state"})));
            for result in join_all(batch).await {
                assert!(result.unwrap().success);
            }
        }
    };
    let mutation_client = client.clone();
    let mutation = tokio::spawn(async move {
        mutation_client
            .command::<Value>(
                "client-hub-first",
                json!({"type":"set_thinking_level","level":"high"}),
            )
            .await
    });
    let ((), mutation) = tokio::join!(reads, mutation);
    let mutation = mutation.unwrap().unwrap();
    assert!(mutation.success);
    assert_eq!(mutation.data.unwrap()["request"]["level"], "high");

    drop(client);
    f.finish().await;
}

/// The desktop talks to a supervised node through IPC, even on the same Mac.
#[cfg(unix)]
#[tokio::test]
#[ignore = "use an isolated PROJECT_FIXTURE_RPI and local-only model catalog"]
async fn restricted_session_with_native_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let owner = Arc::new(
        LocalWorkspace::with_session_dir(
            std::env::var_os("PROJECT_FIXTURE_RPI").unwrap().into(),
            root.join("data"),
            Some(root.join("sessions")),
        )
        .unwrap(),
    );
    let endpoint = dir.path().join("ws.sock");
    let capability = work_node_service::random_secret().unwrap();
    let config = ServerConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        password: capability.clone(),
        allowed_hosts: vec![],
        node_id: "isolated-client-hub-node".into(),
        assets: None,
        web_proxy: false,
        allow_sharing: false,
    };
    let mut private =
        HttpServer::start_control_ipc(owner.clone(), config, capability.clone(), endpoint.clone())
            .unwrap();
    let client = work_client::WorkspaceClient::Remote(
        WorkClient::local_control_ipc(&endpoint, &capability).unwrap(),
    );
    let p = client
        .create_project_directory("local", root.join("project"), false)
        .await
        .unwrap();
    if let Some(source) = std::env::var_os("LIVE_ACCESS_FIXTURE") {
        verify_live_access_ipc(&client, &p.id, &root, source).await;
    }
    for tools in [&["read"][..], &[], &["read", "edit", "write"]] {
        let id = client
            .create_restricted_session(&p.id, tools)
            .await
            .unwrap();
        assert_eq!(
            client.get_session(&id).await.unwrap().project_id.as_ref(),
            Some(&p.id)
        );
        let conn = client.connect_session(id.clone()).await.unwrap();
        assert_eq!(conn.messages().len(), 0);
        client
            .command_data::<Value>(
                &id,
                "set_model",
                json!({"provider":"fixture","modelId":"analyst","rememberDefault":false}),
            )
            .await
            .unwrap();
        let model = client.runtime_state(&id).await.unwrap();
        assert_eq!(model.model_id.as_deref(), Some("analyst"));
        let resources = client.native_session_resources(&id).await.unwrap();
        assert_eq!(resources.executable, Some(true));
        let actual = resources.actual.unwrap();
        assert!(
            client
                .live_tool_access(work_core::api::LiveAccessRequest {
                    project: p.id.clone(),
                    session: id.clone(),
                    host_id: resources.generation.unwrap(),
                    change: None,
                })
                .await
                .is_err()
        );
        let names = actual["modelEffectiveTools"].as_array().unwrap();
        assert_eq!(names.len(), tools.len());
        assert!(tools.iter().all(|t| names.iter().any(|v| v == *t)));
        verify_ipc_stop_control(&client, &id).await;
        verify_ipc_read_receipts(&client, &p.id, &id, &root, tools).await;
        client.rename_session(&id, "Review").await.unwrap();
    }
    verify_ipc_cancellation(&client, &p.id, &root).await;
    private.drain().await.unwrap();
    owner.shutdown().await;
}

#[cfg(unix)]
async fn verify_ipc_stop_control(client: &work_client::WorkspaceClient, id: &str) {
    if let Ok(expected) = std::env::var("SESSION_RUN_ID_EXPECTED") {
        let cmd = "stop_run_if_current";
        assert_eq!(
            client
                .session_access(id)
                .await
                .unwrap()
                .supports_command(cmd),
            expected == "1"
        );
        let stale = client
            .command_data::<Value>(id, cmd, json!({"runId":"stale"}))
            .await;
        if expected == "1" {
            assert_eq!(stale.unwrap(), json!({"stopped":false,"runId":"stale"}));
            assert!(
                client
                    .command_data::<Value>(id, cmd, json!({}))
                    .await
                    .is_err()
            );
        } else {
            assert!(stale.is_err());
        }
    }
}

#[cfg(unix)]
async fn verify_ipc_read_receipts(
    client: &work_client::WorkspaceClient,
    project: &str,
    id: &str,
    root: &std::path::Path,
    tools: &[&str],
) {
    if let Ok(expected) = std::env::var("SESSION_TOOLS_EXPECTED") {
        use work_core::api::SessionToolRequest as Op;
        let list = || Op::List {
            names: vec!["read".into(), "bash".into()],
        };
        let catalog = client.session_tool(project, id, list()).await.unwrap();
        assert_eq!(catalog["supported"], expected == "1");
        if expected == "1" && tools.contains(&"read") {
            assert_eq!(catalog["tools"].as_array().unwrap().len(), 1);
            let tool = &catalog["tools"][0];
            assert_eq!(tool["name"], "read");
            assert!(tool["parameters"].is_object());
            std::fs::write(root.join("project/note.txt"), b"tool receipt").unwrap();
            let invoke = |name: &str, generation: &str| Op::Call {
                generation: generation.into(),
                call_id: "541fb234-b8cc-4585-a957-041443bcab78".into(),
                name: name.into(),
                schema_id: tool["schemaId"].as_str().unwrap().into(),
                arguments: json!({"path":"note.txt"}),
            };
            let generation = catalog["generation"].as_str().unwrap();
            assert!(
                client
                    .session_tool(project, id, invoke("read", "stale"))
                    .await
                    .is_err()
            );
            assert!(
                client
                    .session_tool(project, id, invoke("bash", generation))
                    .await
                    .is_err()
            );
            let mut changed = invoke("read", generation);
            if let Op::Call { schema_id, .. } = &mut changed {
                *schema_id = "0".repeat(64);
            }
            assert!(client.session_tool(project, id, changed).await.is_err());
            let result = client
                .session_tool(project, id, invoke("read", generation))
                .await
                .unwrap();
            assert_eq!(result["isError"], false, "{result}");
            if std::env::var("SESSION_RECEIPT_EXPECTED").as_deref() == Ok("1") {
                let status = |epoch: &str| Op::Status {
                    generation: epoch.into(),
                    call_id: result["callId"].as_str().unwrap().into(),
                };
                assert!(
                    client
                        .session_tool(project, id, status("stale"))
                        .await
                        .is_err()
                );
                std::fs::write(root.join("project/note.txt"), b"must not be read again").unwrap();
                assert!(
                    client
                        .session_tool(project, id, invoke("read", generation))
                        .await
                        .is_err()
                );
                let recovered = client
                    .session_tool(project, id, status(generation))
                    .await
                    .unwrap();
                assert_eq!(recovered["state"], "settled");
                assert_eq!(recovered["result"], result);
            }
            assert!(result["text"].as_str().unwrap().contains("tool receipt"));
            assert_eq!(
                client
                    .connect_session(id.to_owned())
                    .await
                    .unwrap()
                    .messages()
                    .len(),
                0
            );
        } else {
            assert_eq!(catalog["tools"], json!([]));
        }
    }
}
#[cfg(unix)]
async fn verify_ipc_cancellation(
    client: &work_client::WorkspaceClient,
    project: &str,
    root: &std::path::Path,
) {
    if std::env::var("SESSION_TOOLS_EXPECTED").as_deref() == Ok("1") {
        use work_core::api::SessionToolRequest as Op;
        let id = client.create_session(Some(project)).await.unwrap();
        let _conn = client.connect_session(id.clone()).await.unwrap();
        let catalog = client
            .session_tool(
                project,
                &id,
                Op::List {
                    names: vec!["bash".into()],
                },
            )
            .await
            .unwrap();
        let tool = &catalog["tools"][0];
        assert_eq!(tool["name"], "bash", "{catalog}");
        let generation = catalog["generation"].as_str().unwrap();
        let call_id = "ff3f132c-48a4-4a54-9f36-9544a086681a";
        let run = client.session_tool(
            project,
            &id,
            Op::Call {
                generation: generation.into(),
                call_id: call_id.into(),
                name: "bash".into(),
                schema_id: tool["schemaId"].as_str().unwrap().into(),
                arguments: json!({"command":"echo started > started.txt && sleep 20"}),
            },
        );
        let cancel = async {
            while !root.join("project/started.txt").exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            if std::env::var("SESSION_RUN_ID_EXPECTED").as_deref() == Ok("1") {
                let active = client
                    .runtime_state(&id)
                    .await
                    .unwrap()
                    .active_operation
                    .unwrap();
                let result: Value = client
                    .command_data(&id, "stop_run_if_current", json!({"runId":active["runId"]}))
                    .await
                    .unwrap();
                assert_eq!(result["stopped"], false);
            }
            for (key, expected) in [
                ("541fb234-b8cc-4585-a957-041443bcab78", false),
                (call_id, true),
            ] {
                let result = client
                    .session_tool(
                        project,
                        &id,
                        Op::Cancel {
                            generation: generation.into(),
                            call_id: key.into(),
                        },
                    )
                    .await
                    .unwrap();
                assert_eq!(result["requested"], expected);
            }
        };
        Box::pin(tokio::time::timeout(Duration::from_secs(10), async {
            let (response, ()) = tokio::join!(run, cancel);
            let result = response.unwrap();
            assert_eq!(result["cancelled"], true, "{result}");
            assert_eq!(result["callId"], call_id);
        }))
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn remote_user_preempts_local_plugin_and_stale_write_cannot_execute() {
    use work_client::WorkspaceClient;
    use work_core::api::{SessionControlRequest as Op, SessionWrite};
    let f = Fixture::new().await;
    let (mut private, desktop) = plugin_controller(&f);
    let user = client(&f).await;
    let id = &f.sessions[0];
    let project = f.owner.get_session(id).await.unwrap().project_id.unwrap();
    let op = |request| desktop.plugin_control(&project, id, request);
    let start = || Op::Prepare { lease: None };
    let key = |value: Value, field: &str| value[field].as_str().unwrap().to_string();
    assert!(
        WorkspaceClient::Remote(user.clone())
            .plugin_control(&project, id, start())
            .await
            .is_err()
    );
    assert!(desktop.plugin_control("wrong", id, start()).await.is_err());
    let ticket = key(op(start()).await.unwrap(), "ticket");
    let lease = key(
        op(Op::Acquire {
            ticket,
            seconds: 30,
        })
        .await
        .unwrap(),
        "lease",
    );
    assert!(f.owner.plugin_control(&project, id, start()).await.is_err());
    assert!(
        f.owner
            .plugin_control(
                &project,
                &f.sessions[1],
                Op::Prepare {
                    lease: Some(lease.clone())
                }
            )
            .await
            .is_err()
    );
    let ticket = key(
        op(Op::Prepare {
            lease: Some(lease.clone()),
        })
        .await
        .unwrap(),
        "ticket",
    );
    user.command::<Value>(id, json!({"type":"get_state"}))
        .await
        .unwrap();
    assert_eq!(
        op(Op::Check {
            lease: lease.clone()
        })
        .await
        .unwrap()["active"],
        true
    );
    assert!(user.prompt(id, "user takes over").await.unwrap().success);
    assert_eq!(
        op(Op::Check {
            lease: lease.clone()
        })
        .await
        .unwrap()["active"],
        false
    );
    let write = SessionWrite::Archive { archived: true };
    assert!(
        op(Op::Execute {
            ticket,
            write: Box::new(write)
        })
        .await
        .is_err()
    );
    assert!(!f.owner.get_session(id).await.unwrap().archived);
    assert!(op(Op::Prepare { lease: Some(lease) }).await.is_err());
    let next = key(op(start()).await.unwrap(), "ticket");
    assert_eq!(
        op(Op::Abandon { ticket: next }).await.unwrap()["abandoned"],
        true
    );
    private.drain().await.unwrap();
    f.finish().await;
}

fn plugin_controller(f: &Fixture) -> (HttpServer, work_client::WorkspaceClient) {
    use work_client::WorkspaceClient;
    let capability = work_node_service::random_secret().unwrap();
    let private = HttpServer::start_control(
        f.owner.clone(),
        ServerConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            password: capability.clone(),
            allowed_hosts: vec![],
            node_id: "test-lease".into(),
            assets: None,
            web_proxy: false,
            allow_sharing: false,
        },
        capability.clone(),
    )
    .unwrap();
    let desktop = WorkspaceClient::Remote(
        WorkClient::local_control(&format!("http://{}/", private.address()), &capability).unwrap(),
    );
    (private, desktop)
}

#[cfg(unix)]
async fn verify_live_access_ipc(
    client: &work_client::WorkspaceClient,
    project: &str,
    root: &std::path::Path,
    source: std::ffi::OsString,
) {
    use work_core::api::{
        LiveAccessChange, LiveAccessRequest, NativeCreate, NativeKind, NativeManagement,
        NativeReadiness, NativeScope, NativeSelection,
    };
    let plugin = root
        .join("project")
        .join("counter")
        .with_extension(std::env::consts::DLL_EXTENSION);
    std::fs::copy(source, &plugin).unwrap();
    // Provision the shipped project package before selecting a separate extension.
    let base = client
        .native_create(
            project,
            NativeCreate {
                developer: false,
                selection: None,
            },
        )
        .await
        .unwrap();
    client.close_idle_session(&base).await.unwrap();
    client
        .native_manage(
            project,
            NativeManagement::Install {
                scope: NativeScope::Project,
                kind: NativeKind::Extension,
                name: "counter".into(),
                source: plugin.display().to_string(),
                version: None,
                trusted: true,
            },
        )
        .await
        .unwrap();
    let catalog = client.native_catalog(project).await.unwrap();
    let reference = |name: &str| {
        catalog
            .resources
            .iter()
            .find(|r| r.scope == NativeScope::Project && r.name == name)
            .unwrap()
            .reference
            .clone()
    };
    let target = NativeSelection {
        main_package: reference("rpi-work-base"),
        extensions: vec![reference("counter")],
        ..NativeSelection::empty()
    };
    let session = client
        .native_create(
            project,
            NativeCreate {
                developer: false,
                selection: Some(target),
            },
        )
        .await
        .unwrap();
    let observed = client.native_session_resources(&session).await.unwrap();
    assert_eq!(observed.readiness, NativeReadiness::Verified);
    let request = LiveAccessRequest {
        project: project.into(),
        session: session.clone(),
        host_id: observed.generation.unwrap(),
        change: None,
    };
    let access = client.live_tool_access(request.clone()).await.unwrap();
    assert_eq!(access.requests.len(), 1);
    let entry = &access.requests[0];
    assert_eq!(entry.name, "work_text_count");
    assert!(!entry.allowed && !entry.registered);
    let mut grant = request.clone();
    grant.change = Some(LiveAccessChange {
        owner_id: entry.owner_id,
        expected_revision: access.revision,
        names: vec![entry.name.clone()],
        allow: true,
    });
    let mut stale = grant.clone();
    stale.host_id = "wrong-generation".into();
    assert!(client.live_tool_access(stale).await.is_err());
    let granted = client.live_tool_access(grant.clone()).await.unwrap();
    assert!(granted.requests[0].allowed);
    assert!(client.live_tool_access(grant.clone()).await.is_err());
    let change = grant.change.as_mut().unwrap();
    change.expected_revision = granted.revision;
    change.allow = false;
    assert!(!client.live_tool_access(grant).await.unwrap().requests[0].allowed);
    client.close_idle_session(&session).await.unwrap();
    assert!(client.live_tool_access(request).await.is_err());
    assert_eq!(
        client.get_session(&session).await.unwrap().status,
        "offline"
    );
}
