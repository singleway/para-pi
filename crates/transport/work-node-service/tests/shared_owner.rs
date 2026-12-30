#[path = "../../../../tests/support/legacy_fixture.rs"]
mod legacy_fixture;
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};
use work_client::{LocalWorkspace, WorkClient};
use work_node_service::{HttpServer, ServerConfig};

fn config() -> ServerConfig {
    ServerConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        password: "111111".into(),
        allowed_hosts: vec![],
        node_id: "isolated-owner".into(),
        assets: None,
        web_proxy: false,
        allow_sharing: true,
    }
}
fn owner(root: &tempfile::TempDir) -> Arc<LocalWorkspace> {
    Arc::new(
        LocalWorkspace::with_session_dir(
            PathBuf::from(env!("CARGO_BIN_EXE_work-server-rpc-fixture")),
            root.path().join("data"),
            Some(root.path().join("transcripts")),
        )
        .unwrap(),
    )
}
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "Verify the same native owner before, during, and after browser observation"
)]
async fn desktop_reads_observe_the_existing_host_and_never_open_a_saved_session() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let local = owner(&root);
            let project = local
                .create_project("desktop observer", None, false)
                .await
                .unwrap();
            let session = legacy_fixture::seed_legacy(
                &root.path().join("data"),
                &project.id,
                "desktop-observer-native-queries-fixture",
            );
            let token = "a".repeat(64);
            let mut server =
                HttpServer::start_control(local.node_owner(), config(), token.clone()).unwrap();
            let endpoint = format!("http://{}/api/v1/sessions/{session}", server.address());
            let browser = reqwest::Client::new();
            let request = |path: &str| {
                browser
                    .get(format!("{endpoint}/{path}"))
                    .header("x-rpi-node-control", token.as_str())
            };
            assert_eq!(
                browser
                    .get(format!("{endpoint}/events"))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                401
            );
            assert_eq!(request("events").send().await.unwrap().status(), 404);
            let read_paths = [
                "events",
                "observer/snapshot?limit=40",
                "observer/message-summaries?role=user",
                "observer/message-window?anchorId=fixture-user",
            ];
            for path in read_paths {
                assert_eq!(request(path).send().await.unwrap().status(), 404, "{path}");
            }
            let prompt = || {
                browser
                    .post(format!("{endpoint}/observer/prompt"))
                    .header("x-rpi-web", "1")
                    .header("x-rpi-node-control", token.as_str())
                    .json(&json!({"message":"isolated fixture only"}))
            };
            assert_eq!(prompt().send().await.unwrap().status(), 404);
            assert_eq!(request("events").send().await.unwrap().status(), 404);
            local.open_session(&session).await.unwrap();
            let native: Value = local
                .command_data(&session, "get_state", Value::Null)
                .await
                .unwrap();
            assert!(native["fixturePid"].is_u64());
            for path in &read_paths[2..] {
                let history = request(path)
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap();
                assert_eq!(history["fixturePid"], native["fixturePid"]);
            }
            let snapshot = request("observer/snapshot?limit=40")
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            assert_eq!(
                request("events?eventEpoch=invalid")
                    .send()
                    .await
                    .unwrap()
                    .status(),
                400
            );
            let mut replaced =
                request("events?after=1&eventEpoch=00000000-0000-0000-0000-000000000000")
                    .send()
                    .await
                    .unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                let mut received = String::new();
                while !received.contains("event: resync_required") {
                    received.push_str(&String::from_utf8_lossy(
                        &replaced.chunk().await.unwrap().unwrap(),
                    ));
                }
                assert!(received.contains(snapshot["eventEpoch"].as_str().unwrap()));
            })
            .await
            .unwrap();
            drop(replaced);
            let after = snapshot["lastSeq"].as_u64().unwrap();
            assert_eq!(snapshot["sessionId"], session);
            let mut events = request("events?after=0")
                .header("Last-Event-ID", after.to_string())
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            let submitted = prompt()
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            assert_eq!(submitted["success"], true);
            let received = tokio::time::timeout(Duration::from_secs(5), async {
                let mut data = String::new();
                while let Some(chunk) = events.chunk().await.unwrap() {
                    data.push_str(&String::from_utf8_lossy(&chunk));
                    if data.contains("event: agent_settled") {
                        return data;
                    }
                }
                panic!("desktop event stream closed before the fixture settled");
            })
            .await
            .unwrap();
            assert!(received.contains("event: ready"));
            assert!(
                received
                    .lines()
                    .filter_map(|line| line.strip_prefix("id: "))
                    .map(|id| id.parse::<u64>().unwrap())
                    .all(|id| id > after)
            );
            drop(events);
            let still_running: Value = local
                .command_data(&session, "get_state", Value::Null)
                .await
                .unwrap();
            assert_eq!(still_running["fixturePid"], native["fixturePid"]);
            local.node_owner().suspend().await;
            for path in read_paths {
                assert_eq!(request(path).send().await.unwrap().status(), 404, "{path}");
            }
            server.drain().await.unwrap();
            local.shutdown().await;
        })
        .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Keep the shared owner/PID and drain proof together.
async fn rpc_and_http_share_owner_and_event_replay() {
    // LocalSet is intentional: native AgentTransport futures are !Send.
    Box::pin(tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let local = owner(&root);
            let node = local.node_owner();
            assert!(Arc::ptr_eq(&node, &local.clone().node_owner()));
            let mut server = HttpServer::start(node.clone(), config()).unwrap();
            let url = format!("http://{}/", server.address());
            let http = WorkClient::new(&url).unwrap();
            assert!(!http.auth().await.unwrap().authenticated);
            assert!(http.projects().await.is_err());
            assert!(http.login("111111").await.unwrap().authenticated);
            let project = local.create_project("shared", None, false).await.unwrap();
            assert_eq!(http.projects().await.unwrap(), vec![project.clone()]);
            http.rename_project(&project.id, "renamed from HTTP")
                .await
                .unwrap();
            assert_eq!(local.projects().await.unwrap()[0].name, "renamed from HTTP");
            let session = legacy_fixture::seed_legacy(&root.path().join("data"),&project.id,"legacy-owner-fixture");
            legacy_fixture::seed_legacy(&root.path().join("data"),&project.id,"legacy-owner-second");
            assert!(
                http.sessions()
                    .await
                    .unwrap()
                    .iter()
                    .any(|s| s.session_id == session)
            );
            http.rename_session(&session, "same owner").await.unwrap();
            http.session_preferences(&session, Some(true), Some(true))
                .await
                .unwrap();
            let actual = local.get_session(&session).await.unwrap();
            assert_eq!(actual.title.as_deref(), Some("same owner"));
            assert!(actual.pinned && actual.archived);
            http.session_preferences(&session, Some(false), None)
                .await
                .unwrap();
            http.open_session(&session).await.unwrap();
            let native_state = local
                .command_data::<Value>(&session, "get_state", Value::Null)
                .await
                .unwrap();
            let remote_state = http
                .command_data::<Value>(&session, "get_state", Value::Null)
                .await
                .unwrap();
            assert!(native_state["fixturePid"].is_u64());
            assert_eq!(native_state["fixturePid"], remote_state["fixturePid"]);
            let node_state = node
                .command_data::<Value>(&session, "get_state", Value::Null)
                .await
                .unwrap();
            assert_eq!(node_state["fixturePid"], native_state["fixturePid"]);
            let mut events = http.subscribe(&session, 0).await.unwrap();
            assert_eq!(events.next().await.unwrap().unwrap().event_type, "ready");
            local
                .command::<Value>(
                    &session,
                    json!({"type":"prompt","message":"isolated fixture only"}),
                )
                .await
                .unwrap();
            let mut settled_seq = 0;
            tokio::time::timeout(Duration::from_secs(5), async {
                while let Some(event) = events.next().await {
                    let event = event.unwrap();
                    if event.event_type == "agent_settled" {
                        settled_seq = event.seq.unwrap();
                        break;
                    }
                }
            })
            .await
            .unwrap();
            assert!(settled_seq > 0);
            // Both views observe the exact same event boundary, not copied files.
            let native = local
                .snapshot(&session)
                .await
                .expect("native fixture snapshot");
            let remote = http.snapshot(&session).await.unwrap();
            assert_eq!(remote.last_seq, native.last_seq);
            assert!(native.last_seq >= settled_seq);
            drop(events);
            assert!(matches!(http.create_session(Some(&project.id)).await,Err(work_client::ClientError::Api { status, .. }) if status==501));
            let created = "legacy-owner-second".to_owned();
            assert_eq!(
                local.get_session(&created).await.unwrap().session_id,
                created
            );
            server.drain().await.unwrap();
            // Draining the listener must NOT close or replace the local owner.
            assert!(
                local
                    .command::<Value>(&session, json!({"type":"get_state"}))
                    .await
                    .unwrap()
                    .success
            );
            assert!(
                local
                    .command::<Value>(&created, json!({"type":"get_state"}))
                    .await
                    .unwrap()
                    .success
            );
            local.shutdown().await;
            drop(server);
        }))
        .await;
}

#[tokio::test]
async fn public_probe_reads_the_discovery_name_without_changing_identity() {
    let root = tempfile::tempdir().unwrap();
    let local = owner(&root);
    let mut server = HttpServer::start(local.node_owner(), config()).unwrap();
    let url = format!("http://{}/", server.address());
    let name = server.discovery_name();
    let initial = WorkClient::probe_node(&url).await.unwrap();
    assert!(initial.device_name.is_none());

    name.set(Some("工作室 Mac"));
    let named = WorkClient::probe_node(&url).await.unwrap();
    assert_eq!(named.device_name.as_deref(), Some("工作室 Mac"));
    assert_eq!(named.endpoint, initial.endpoint);
    assert_eq!(named.node_id(), initial.node_id());

    name.set(None);
    assert!(
        WorkClient::probe_node(&url)
            .await
            .unwrap()
            .device_name
            .is_none()
    );
    server.drain().await.unwrap();
    local.shutdown().await;
}

#[tokio::test]
async fn removing_a_project_preserves_its_files_and_sessions_across_restart() {
    let root = tempfile::tempdir().unwrap();
    let local = owner(&root);
    let project = local.create_project("shared", None, false).await.unwrap();
    let sibling = local.create_project("keep", None, false).await.unwrap();
    let file = PathBuf::from(&project.path).join("keep.txt");
    std::fs::write(&file, "keep this file").unwrap();
    let data = root.path().join("data");
    let legacy_catalogue = data.join("projects.json");
    std::fs::copy(data.join("rpc/projects.json"), legacy_catalogue).unwrap();
    let session = legacy_fixture::seed_legacy(&data, &project.id, "preserved-session");
    let mut server = HttpServer::start(local.node_owner(), config()).unwrap();
    let http = WorkClient::new(&format!("http://{}/", server.address())).unwrap();
    assert!(matches!(http.remove_project(&project.id).await,
        Err(work_client::ClientError::Api { status, .. }) if status.as_u16() == 401));
    assert!(http.login("111111").await.unwrap().authenticated);
    assert_eq!(
        http.get_session(&session).await.unwrap().session_id,
        session
    );
    http.remove_project(&project.id).await.unwrap();
    local.remove_project(&project.id).await.unwrap();
    assert_eq!(local.projects().await.unwrap(), vec![sibling.clone()]);
    assert!(
        http.sessions()
            .await
            .unwrap()
            .iter()
            .all(|item| item.session_id != session)
    );
    assert!(http.get_session(&session).await.is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep this file");
    server.drain().await.unwrap();
    local.shutdown().await;
    drop(server);
    drop(local);

    let reopened = owner(&root);
    assert_eq!(reopened.projects().await.unwrap(), vec![sibling]);
    let restored = reopened
        .create_project("shared again", Some(&project.path), false)
        .await
        .unwrap();
    assert_eq!(restored.id, project.id);
    assert_eq!(
        reopened.get_session(&session).await.unwrap().session_id,
        session
    );
    // The catalogue can still identify a project on a disconnected drive.
    let moved = root.path().join("temporarily-unmounted");
    std::fs::rename(&project.path, &moved).unwrap();
    assert_eq!(reopened.projects().await.unwrap().len(), 2);
    reopened.remove_project(&project.id).await.unwrap();
    assert_eq!(reopened.projects().await.unwrap().len(), 1);
    assert_eq!(
        std::fs::read_to_string(moved.join("keep.txt")).unwrap(),
        "keep this file"
    );
    reopened.shutdown().await;
}

#[tokio::test]
async fn removing_a_project_stops_its_native_host_before_reregistration() {
    let root = tempfile::tempdir().unwrap();
    let local = owner(&root);
    let project = local.create_project("shared", None, false).await.unwrap();
    let session =
        legacy_fixture::seed_legacy(&root.path().join("data"), &project.id, "retire-host");
    let initial = local
        .command_data::<Value>(&session, "get_state", Value::Null)
        .await
        .unwrap();
    assert!(initial["fixturePid"].is_u64());

    local.remove_project(&project.id).await.unwrap();
    local
        .create_project("shared again", Some(&project.path), false)
        .await
        .unwrap();
    let summary = local.get_session(&session).await.unwrap();
    assert_eq!(summary.status, "offline");
    let restored = local
        .command_data::<Value>(&session, "get_state", Value::Null)
        .await
        .unwrap();
    assert!(restored["fixturePid"].is_u64());
    assert_ne!(initial["fixturePid"], restored["fixturePid"]);
    local.shutdown().await;
}

#[tokio::test]
async fn removing_a_project_rejects_an_in_flight_native_command() {
    let root = tempfile::tempdir().unwrap();
    let local = owner(&root);
    let project = local.create_project("shared", None, false).await.unwrap();
    let session = legacy_fixture::seed_legacy(&root.path().join("data"), &project.id, "busy-host");
    let mut events = local.subscribe(&session, 0).await.unwrap();
    let release = root.path().join("release-prompt");
    let prompt = local.command_data::<Value>(
        &session,
        "prompt",
        json!({"message": format!("realtime-auth-gate:{}", release.display())}),
    );
    tokio::pin!(prompt);
    tokio::select! {
        result = &mut prompt => panic!("prompt completed before removal: {result:?}"),
        started = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(event) = events.next().await {
                if event.unwrap().event_type == "fixture_started" {
                    return;
                }
            }
            panic!("event stream ended before the fixture started");
        }) => started.unwrap(),
    }

    let removal = local.remove_project(&project.id).await;
    std::fs::write(release, "").unwrap();
    assert!(removal.is_err());
    prompt.await.unwrap();
    assert_eq!(local.projects().await.unwrap(), vec![project]);
    local.shutdown().await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One authenticated client exercises the complete boundary.
async fn security_and_port_conflict_do_not_claim_another_node() {
    let root = tempfile::tempdir().unwrap();
    let local = owner(&root);
    let mut server = HttpServer::start(local.node_owner(), config()).unwrap();
    let base = format!("http://{}", server.address());
    let client = reqwest::Client::builder()
        .cookie_store(true)
        .build()
        .unwrap();
    let health: Value = client
        .get(format!("{base}/api/v1/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["nodeId"], "isolated-owner");
    for path in ["projects", "sessions", "capabilities", "agent-backends"] {
        assert_eq!(
            client
                .get(format!("{base}/api/v1/{path}"))
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
    }
    assert_eq!(
        client
            .get(format!("{base}/api/v1/health"))
            .header("host", "evil.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .get(format!("{base}/api/v1/health"))
            .header("origin", "http://evil.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let login = format!("{base}/api/v1/auth");
    assert_eq!(
        client
            .post(&login)
            .json(&json!({"password":"111111"}))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .post(&login)
            .header("x-rpi-web", "1")
            .json(&json!({"password":"wrong"}))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let response = client
        .post(&login)
        .header("x-rpi-web", "1")
        .json(&json!({"password":"111111"}))
        .send()
        .await
        .unwrap();
    let cookie = response.headers()["set-cookie"].to_str().unwrap();
    assert!(
        cookie.contains("HttpOnly")
            && cookie.contains("SameSite=Strict")
            && cookie.contains("Max-Age=43200")
    );
    assert!(!cookie.contains("111111"));
    assert_eq!(
        client
            .get(format!("{base}/api/v1/projects"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .delete(&login)
            .header("x-rpi-web", "1")
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{base}/api/v1/projects"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let mut conflicting = config();
    conflicting.bind = server.address();
    assert!(HttpServer::start(local.node_owner(), conflicting).is_err());
    assert!(local.projects().await.is_ok());
    let mut empty = config();
    empty.password.clear();
    assert!(HttpServer::start(local.node_owner(), empty).is_err());
    for _ in 0..8 {
        let _ = client
            .post(&login)
            .header("x-rpi-web", "1")
            .json(&json!({"password":"wrong"}))
            .send()
            .await
            .unwrap();
    }
    assert_eq!(
        client
            .post(&login)
            .header("x-rpi-web", "1")
            .json(&json!({"password":"111111"}))
            .send()
            .await
            .unwrap()
            .status(),
        429
    );
    server.drain().await.unwrap();
    local.shutdown().await;
    drop(server);
}

#[tokio::test]
async fn public_node_discovery_matches_the_existing_owner_and_is_uncached() {
    let root = tempfile::tempdir().unwrap();
    let local = owner(&root);
    let mut server = HttpServer::start(local.node_owner(), config()).unwrap();
    let base = format!("http://{}", server.address());
    let response = reqwest::Client::new()
        .get(format!("{base}/.well-known/rpi-node"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let document: Value = response.json().await.unwrap();
    let probe = WorkClient::probe_node(&base).await.unwrap();
    assert_eq!(probe.node_id(), "isolated-owner");
    assert!(!probe.auth.authenticated);
    assert_eq!(
        probe.discovery.owner_epoch,
        document["ownerEpoch"].as_str().unwrap()
    );
    assert_eq!(document["protocol"], "rpi-node");
    assert_eq!(document["version"], 1);
    assert_eq!(document["nodeId"], "isolated-owner");
    assert!(
        document["ownerEpoch"]
            .as_str()
            .is_some_and(|epoch| !epoch.is_empty())
    );
    assert_eq!(document["bindings"].as_array().unwrap().len(), 2);
    assert!(
        document["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|binding| {
                binding["transport"]["path"] == "/api/v1/realtime"
                    && binding["transport"]["subprotocol"]
                        == work_node_api::api::realtime::SUBPROTOCOL
            })
    );
    assert!(document["extension"]["capabilities"].is_array());
    server.drain().await.unwrap();
    local.shutdown().await;
    drop(server);
}

#[test]
fn advertised_address_cannot_be_local_or_contain_secrets() {
    for (value, hint) in [
        ("", "尚未配置分享地址"),
        ("   ", "尚未配置分享地址"),
        ("192.168.3.27:4180", "分享地址"),
        ("http://", "分享地址无效"),
    ] {
        let error = work_node_service::public_address(value).unwrap_err();
        assert!(error.contains(hint), "{error}");
        assert!(error.contains("HTTP(S)"), "{error}");
    }
    for value in [
        "para-pi://local",
        "http://localhost:3031/",
        "http://127.0.0.1:3031/",
        "http://[::1]:3031/",
        "http://0.0.0.0:3031/",
        "http://host/?password=secret",
        "https://user:secret@host/",
        "https://host/path",
        "https://host/#secret",
    ] {
        assert!(
            work_node_service::public_address(value).is_err(),
            "accepted {value}"
        );
    }
    assert_eq!(
        work_node_service::public_address("http://192.168.3.27:4180/").unwrap(),
        (
            "http://192.168.3.27:4180/".into(),
            "192.168.3.27:4180".into()
        )
    );
}

#[tokio::test]
async fn static_assets_are_same_origin_and_bounded() {
    let root = tempfile::tempdir().unwrap();
    let local = owner(&root);
    let assets = root.path().join("web");
    std::fs::create_dir(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "isolated Web bundle").unwrap();
    std::fs::write(root.path().join("secret.txt"), "do not expose").unwrap();
    let mut settings = config();
    settings.assets = Some(assets);
    let mut server = HttpServer::start(local.node_owner(), settings).unwrap();
    let base = format!("http://{}", server.address());
    let client = reqwest::Client::new();
    assert_eq!(
        client
            .get(format!("{base}/"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "isolated Web bundle"
    );
    assert_eq!(
        client
            .get(format!("{base}/secret.txt"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        client
            .get(format!("{base}/%2e%2e%2fsecret.txt"))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    server.drain().await.unwrap();
    local.shutdown().await;
    drop(server);
}

#[tokio::test]
async fn host_consent_revokes_streams_and_logins_without_stopping_workspace() {
    Box::pin(tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let local = owner(&root);
        let mut settings = config(); settings.allow_sharing = false;
        let mut server = HttpServer::start(local.node_owner(), settings).unwrap();
        let consent = server.sharing_control();
        let url = format!("http://{}/",server.address());
        let http = WorkClient::new(&url).unwrap();
        assert!(!consent.enabled());
        assert!(http.health().await.unwrap().ok);
        assert!(matches!(http.auth().await,Err(work_client::ClientError::Api{status,..}) if status==403));
        assert!(http.login("111111").await.is_err());
        consent.set_enabled(true);
        http.login("111111").await.unwrap();
        let project = local.create_project("legacy consent",None,false).await.unwrap();
        let session = legacy_fixture::seed_legacy(&root.path().join("data"),&project.id,"legacy-consent-fixture");
        let native_pid = local.command_data::<Value>(&session,"get_state",Value::Null).await.unwrap()["fixturePid"].clone();
        let mut stream = http.subscribe(&session,0).await.unwrap();
        assert_eq!(stream.next().await.unwrap().unwrap().event_type,"ready");
        consent.set_enabled(true); // Idempotent consent is not a revocation.
        assert!(http.auth().await.unwrap().authenticated);
        consent.set_enabled(false);
        assert!(http.sessions().await.is_err());
        assert!(http.login("111111").await.is_err());
        local.rename_session(&session,"still local, not shared").await.unwrap();
        assert_eq!(local.command_data::<Value>(&session,"get_state",Value::Null).await.unwrap()["fixturePid"],native_pid);
        // Reopen before the stream is polled: generation, not merely bool,
        // must still end the old subscription and reject its old cookie.
        consent.set_enabled(true);
        // Frames already delivered before revocation may remain in the HTTP
        // client's buffer. They cannot be retracted; require the stream to end.
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(event) = stream.next().await {
                match event {
                    Ok(_) | Err(work_client::ClientError::WebSocket { status: None }) => {},
                    Err(error) => panic!("unexpected stream close: {error}"),
                }
            }
        }).await.unwrap();
        assert!(!http.auth().await.unwrap().authenticated);
        assert!(matches!(http.sessions().await,Err(work_client::ClientError::Api{status,..}) if status==401));
        http.login("111111").await.unwrap();
        assert_eq!(http.get_session(&session).await.unwrap().title.as_deref(),Some("still local, not shared"));
        let restored_pid = http.command_data::<Value>(&session,"get_state",Value::Null).await.unwrap()["fixturePid"].clone();
        assert_eq!(native_pid,restored_pid);
        server.drain().await.unwrap(); local.shutdown().await; drop(server);
    })).await;
}

#[tokio::test]
async fn browser_workspace_is_scoped_and_reuses_the_native_host() {
    use work_node_api::api::WebWorkspace::{Manage, Off, Preview};
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let local = owner(&root);
            let project = local.create_project("browser", None, false).await.unwrap();
            std::fs::write(
                std::path::Path::new(&project.path).join("note.txt"),
                "shared",
            )
            .unwrap();
            let id = legacy_fixture::seed_legacy(
                &root.path().join("data"),
                &project.id,
                "browser-shared-owner",
            );
            let token = "b".repeat(64);
            let browser = reqwest::Client::builder().no_proxy().build().unwrap();
            for grant in [Off, Preview, Manage, Off] {
                let mut server = HttpServer::start_browser_control(
                    local.node_owner(),
                    config(),
                    token.clone(),
                    grant,
                    false,
                )
                .unwrap();
                let base = format!("http://{}/api/v1", server.address());
                let request = |path: &str, write: bool| {
                    let url = format!("{base}/{path}");
                    let builder = if write {
                        browser.post(url).header("x-rpi-web", "1")
                    } else {
                        browser.get(url)
                    };
                    builder.header("x-rpi-node-control", &token)
                };
                let caps = request("capabilities", false)
                    .header("x-rpi-workspace-version", "1")
                    .send()
                    .await
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap();
                assert_eq!(caps["workspaceAccessV1"], json!(grant));
                assert!(
                    !caps["supportedCommands"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("set_api_key"))
                );
                let file = format!("projects/{}/file?path=note.txt", project.id);
                assert_eq!(
                    browser
                        .get(format!("{base}/{file}"))
                        .send()
                        .await
                        .unwrap()
                        .status(),
                    401
                );
                let read = request(&file, false).send().await.unwrap();
                if grant == Off {
                    assert_eq!(read.status(), 403);
                } else {
                    assert_eq!(read.json::<Value>().await.unwrap()["content"], "shared");
                }
                for forbidden in ["local/plugins", "auth/refresh", "providers/probe"] {
                    assert_eq!(request(forbidden, true).send().await.unwrap().status(), 403);
                }
                let commands = format!("sessions/{id}/commands");
                assert_eq!(
                    request(&commands, true)
                        .json(&json!({"type":"set_api_key"}))
                        .send()
                        .await
                        .unwrap()
                        .status(),
                    403
                );
                let open = request(&format!("sessions/{id}/open"), true)
                    .send()
                    .await
                    .unwrap();
                if grant == Manage {
                    open.error_for_status().unwrap();
                    verify_browser_host(&local, &id, &commands, &project.id, &request).await;
                } else {
                    assert_eq!(open.status(), 403);
                }
                server.drain().await.unwrap();
            }
            local.shutdown().await;
        })
        .await;
}

async fn verify_browser_host(
    local: &LocalWorkspace,
    id: &str,
    commands: &str,
    project_id: &str,
    request: &impl Fn(&str, bool) -> reqwest::RequestBuilder,
) {
    let desktop: Value = local
        .command_data(id, "get_state", Value::Null)
        .await
        .unwrap();
    let state = request(commands, true)
        .json(&json!({"type":"get_state"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(desktop["fixturePid"].is_u64());
    assert_eq!(state["data"]["fixturePid"], desktop["fixturePid"]);
    let snapshot = request(&format!("sessions/{id}/observer/snapshot?limit=1"), false)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(snapshot["sessionId"], id);
    assert!(
        snapshot["supportedCommands"]
            .as_array()
            .unwrap()
            .contains(&json!("get_state"))
    );
    let upload = request(
        &format!("projects/{project_id}/upload?name=hello.txt"),
        true,
    )
    .body("hello")
    .send()
    .await
    .unwrap();
    assert!(upload.status().is_success(), "{upload:?}");
}

#[tokio::test]
async fn managed_browser_push_and_metadata_preserve_the_legacy_contract() {
    use work_node_api::api::WebWorkspace;
    let root = tempfile::tempdir().unwrap();
    let local = owner(&root);
    let project = local
        .create_project("browser-events", None, false)
        .await
        .unwrap();
    let id = legacy_fixture::seed_legacy(
        &root.path().join("data"),
        &project.id,
        "12345678-1234-4321-a123-123456789abc",
    );
    let token = "b".repeat(64);
    let mut server = HttpServer::start_browser_control(
        local.node_owner(),
        config(),
        token.clone(),
        WebWorkspace::Manage,
        false,
    )
    .unwrap();
    let base = format!("http://{}/api/v1", server.address());
    let browser = reqwest::Client::builder().no_proxy().build().unwrap();
    let get = |path: &str| {
        browser
            .get(format!("{base}/{path}"))
            .header("x-rpi-node-control", &token)
    };
    let metadata = |patch: Value| {
        browser
            .post(format!("{base}/sessions/{id}/metadata"))
            .header("x-rpi-node-control", &token)
            .header("x-rpi-web", "1")
            .json(&patch)
    };
    verify_legacy_capabilities(&get).await;
    let caps = get("capabilities")
        .header("x-rpi-workspace-version", "1")
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(caps["workspaceFeaturesV1"]["sessionPush"], true);
    let path = format!("sessions/{id}");
    assert_eq!(
        get(&format!("{path}/preview"))
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    assert_eq!(
        get(&format!("{path}/events"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    local.open_session(&id).await.unwrap();
    let mut inventory = get("live/events?push=1")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    expect_event(&mut inventory, "sessions_changed").await;
    metadata(json!({"tags":["report"]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    expect_event(&mut inventory, "sessions_changed").await;
    local
        .session_preferences(&id, None, Some(true))
        .await
        .unwrap();
    let list = get("sessions")
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let session = &list["sessions"][0];
    assert_eq!(session["tags"], json!(["report"]));
    assert_eq!(session["pinned"], true);
    assert!(
        serde_json::to_value(local.sessions().await.unwrap()).unwrap()[0]
            .get("tags")
            .is_none()
    );
    check_browser_transports(&path, &get).await;
    drop(inventory);
    server.drain().await.unwrap();
    local.shutdown().await;
}

async fn expect_event(response: &mut reqwest::Response, kind: &str) {
    let name = format!("event: {kind}");
    let mut buffer = String::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !buffer.contains(&name) {
            buffer.push_str(&String::from_utf8_lossy(
                &response.chunk().await.unwrap().unwrap(),
            ));
        }
    })
    .await
    .unwrap();
}

async fn check_browser_transports(path: &str, get: &impl Fn(&str) -> reqwest::RequestBuilder) {
    let mut frames = get(&format!("{path}/events?push=1"))
        .header("accept", "application/x-ndjson")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let mut buffer = String::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !buffer.contains("sessions_changed") || !buffer.contains("queue_changed") {
            buffer.push_str(&String::from_utf8_lossy(
                &frames.chunk().await.unwrap().unwrap(),
            ));
        }
    })
    .await
    .unwrap();
    assert!(buffer.lines().next().unwrap().contains("ready"));
    let mut legacy = get(&format!("{path}/events"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(legacy.headers()["content-type"], "text/event-stream");
    expect_event(&mut legacy, "ready").await;
}

#[tokio::test]
async fn project_operations_require_a_separate_managed_grant() {
    use work_node_api::api::WebWorkspace::{Manage, Preview};
    use work_node_service::BrowserOptions;
    let root = tempfile::tempdir().unwrap();
    let local = owner(&root);
    let token = "c".repeat(64);
    let browser = reqwest::Client::builder().no_proxy().build().unwrap();
    for (grant, enabled) in [(Preview, true), (Manage, false), (Manage, true)] {
        let mut server = HttpServer::start_browser_control_with_options(
            local.node_owner(),
            config(),
            token.clone(),
            grant,
            false,
            BrowserOptions {
                project_management: enabled,
                resource_catalog: enabled,
            },
        )
        .unwrap();
        let base = format!("http://{}/api/v1", server.address());
        let get = |path: &str| {
            browser
                .get(format!("{base}/{path}"))
                .header("x-rpi-node-control", &token)
        };
        let post = |path: &str, patch: Value| {
            browser
                .post(format!("{base}/{path}"))
                .header("x-rpi-node-control", &token)
                .header("x-rpi-web", "1")
                .json(&patch)
        };
        let caps = get("capabilities")
            .header("x-rpi-workspace-version", "1")
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        let create = post("projects", json!({"name":"demo"}))
            .send()
            .await
            .unwrap();
        if grant == Manage && enabled {
            assert_eq!(caps["workspaceFeaturesV1"]["projectManagement"], true);
            let created = create
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            let id = created["project"]["id"].as_str().unwrap();
            let attach = post("projects", json!({"name":"outside","path":root.path()}))
                .send()
                .await
                .unwrap();
            assert_eq!(attach.status(), 400);
            post(&format!("projects/{id}/rename"), json!({"name":"renamed"}))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            let result = post(&format!("projects/{id}/metadata"), json!({"archived":true}))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            assert_eq!(result["project"]["archived"], true);
            assert_eq!(local.projects().await.unwrap()[0].name, "renamed");
            assert_eq!(
                get(&format!("projects/{id}/resources?scope=unrecognized"))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                400
            );
        } else {
            assert_eq!(create.status(), 403);
            assert_eq!(
                get("projects/demo/resources?scope=global")
                    .send()
                    .await
                    .unwrap()
                    .status(),
                403
            );
        }
        server.drain().await.unwrap();
    }
    local.shutdown().await;
}

async fn verify_legacy_capabilities(get: &impl Fn(&str) -> reqwest::RequestBuilder) {
    for req in [
        get("capabilities"),
        get("capabilities?workspaceAccessV1=manage"),
        get("capabilities").header("x-rpi-workspace-version", "2"),
    ] {
        let caps = req
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert!(caps.get("workspaceAccessV1").is_none());
        assert!(caps.get("workspaceFeaturesV1").is_none());
        assert_eq!(caps["desktopLivePrompt"], true);
    }
}
