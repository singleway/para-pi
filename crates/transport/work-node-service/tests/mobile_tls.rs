#[path = "../../../../tests/support/legacy_fixture.rs"]
mod legacy_fixture;

use ed25519_dalek::{Signer, SigningKey};
use futures_util::StreamExt;
use reqwest::{Client, Response, StatusCode};
use rustls::{RootCertStore, pki_types::CertificateDer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, sync::Arc, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::{
    client_async,
    tungstenite::{Message, client::IntoClientRequest},
};
use work_core::api::realtime::{SUBPROTOCOL, ServerFrame};
use work_node_runtime::workspace::LocalWorkspace;
use work_node_service::{DeviceRegistry, HttpServer, MobileTlsIdentity, ServerConfig};

const TEST_PASSWORD: &str = "mobile-tls-fixture-only";
const IDENTITY_FILE: &str = "mobile-tls-identity.json";
const AUTH: &str = "/api/v1/auth";
const REDEEM: &str = "/api/v1/auth/qr/redeem";
const PROJECTS: &str = "/api/v1/projects";

#[test]
fn concurrent_initialization_persists_a_single_private_identity() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path();
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        let loads: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    MobileTlsIdentity::load_or_create(data).unwrap()
                })
            })
            .collect();
        let saved = MobileTlsIdentity::load_or_create(data).unwrap();
        for load in loads {
            assert_eq!(
                load.join().unwrap().certificate_sha256(),
                saved.certificate_sha256()
            );
        }
    });
    assert_eq!(fs::read_dir(data).unwrap().count(), 1);
    let path = data.join(IDENTITY_FILE);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(MobileTlsIdentity::load_or_create(data).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    fs::write(&path, b"damaged identity").unwrap();
    assert!(MobileTlsIdentity::load_or_create(data).is_err());
    assert_eq!(fs::read(path).unwrap(), b"damaged identity");
}

async fn post(client: &Client, origin: &str, path: &str, body: Value) -> Response {
    client
        .post(format!("{origin}{path}"))
        .header("x-rpi-web", "1")
        .json(&body)
        .send()
        .await
        .unwrap()
}

async fn projects(client: &Client, origin: &str, cookie: &str) -> StatusCode {
    client
        .get(format!("{origin}{PROJECTS}"))
        .header("cookie", cookie)
        .send()
        .await
        .unwrap()
        .status()
}

fn auth_cookie(response: &Response, secure: bool) -> &str {
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = response.headers()["set-cookie"].to_str().unwrap();
    assert_eq!(
        cookie.split(';').any(|attr| attr.trim() == "Secure"),
        secure
    );
    cookie.split(';').next().unwrap()
}

fn trusted_client(der: &[u8]) -> reqwest::ClientBuilder {
    Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_der(der).unwrap())
}

fn test_node(
    root: &tempfile::TempDir,
    data: &std::path::Path,
) -> (Arc<LocalWorkspace>, ServerConfig) {
    let owner = Arc::new(
        LocalWorkspace::with_session_dir(
            env!("CARGO_BIN_EXE_work-server-rpc-fixture").into(),
            data.to_owned(),
            Some(root.path().join("transcripts")),
        )
        .unwrap(),
    );
    let config = ServerConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        password: TEST_PASSWORD.into(),
        allowed_hosts: vec![],
        node_id: "mobile-tls-test-node".into(),
        assets: None,
        web_proxy: false,
        allow_sharing: false,
    };
    (owner, config)
}

#[tokio::test]
async fn reply_context_is_forwarded_with_the_queued_message() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let (owner, config) = test_node(&root, &data);
    let session = owner.create_session(None).await.unwrap();
    let identity = MobileTlsIdentity::load_or_create(&data).unwrap();
    let stored: Value =
        serde_json::from_slice(&fs::read(data.join(IDENTITY_FILE)).unwrap()).unwrap();
    let der: Vec<u8> = serde_json::from_value(stored["certificate_der"].clone()).unwrap();
    let client = trusted_client(&der).build().unwrap();
    let mut mobile = HttpServer::start_mobile_tls(
        owner.clone(),
        config.clone(),
        Some(Sha256::digest(TEST_PASSWORD).into()),
        work_node_service::SharingControl::new(true),
        identity,
    )
    .unwrap();
    let mut plain = HttpServer::start(owner.clone(), config).unwrap();
    plain.sharing_control().set_enabled(true);
    for (server, scheme) in [(&mobile, "https"), (&plain, "http")] {
        let origin = format!("{scheme}://{}", server.address());
        let ticket = server.issue_qr_authorization().unwrap();
        let auth = post(&client, &origin, REDEEM, json!({"ticket":ticket.ticket})).await;
        let cookie = auth_cookie(&auth, scheme == "https");
        let path = format!("{origin}/api/v1/sessions/{session}/commands");
        let send = |payload| {
            client
                .post(&path)
                .header("cookie", cookie)
                .header("x-rpi-web", "1")
                .json(&payload)
                .send()
        };
        for kind in [
            "register_client_profile",
            "poll_client_tool",
            "complete_client_tool",
        ] {
            let response = send(json!({"type":kind,"clientProfile":"1".repeat(32),"clientProfileToken":"2".repeat(64)})).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.json::<Value>().await.unwrap()["data"]["registered"],
                true
            );
        }
        let reply = send(json!({"type":"queue_message","message":"check-reply-context","replyContext":"Mobile reply hint"}))
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        assert_eq!(
            reply.json::<Value>().await.unwrap()["data"]["replyContext"],
            "Mobile reply hint"
        );
        assert_eq!(send(json!({"type":"queue_message","message":"check-reply-context","replyContext":"a".repeat(1025)})).await.unwrap().status(), StatusCode::BAD_REQUEST);
    }
    mobile.drain().await.unwrap();
    plain.drain().await.unwrap();
    owner.shutdown().await;
}
async fn open_ws(
    mobile: &HttpServer,
    der: Vec<u8>,
    cookie: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_rustls::client::TlsStream<TcpStream>> {
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(der)).unwrap();
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let stream = TcpStream::connect(mobile.address()).await.unwrap();
    let stream = TlsConnector::from(Arc::new(tls))
        .connect(mobile.address().ip().into(), stream)
        .await
        .unwrap();
    assert_eq!(
        stream.get_ref().1.protocol_version(),
        Some(rustls::ProtocolVersion::TLSv1_3)
    );
    let mut request = format!("wss://{}/api/v1/realtime", mobile.address())
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("cookie", cookie.parse().unwrap());
    request
        .headers_mut()
        .insert("sec-websocket-protocol", SUBPROTOCOL.parse().unwrap());
    let (mut ws, response) = client_async(request, stream).await.unwrap();
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    let message = timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ServerFrame::Hello { hello, .. } =
        ServerFrame::decode_text(message.to_text().unwrap()).unwrap()
    else {
        panic!("expected realtime hello over TLS");
    };
    assert_eq!(hello.node_id, "mobile-tls-test-node");

    ws
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // The two listeners share one owner throughout the revocation scenario.
async fn tls_auth_is_isolated_and_both_entrances_revoke_together() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let (owner, config) = test_node(&root, &data);
    let mut main = HttpServer::start(owner.clone(), config.clone()).unwrap();
    let sharing = main.sharing_control();
    let identity = MobileTlsIdentity::load_or_create(&data).unwrap();
    let pin = identity.certificate_sha256().to_owned();
    let stored: Value =
        serde_json::from_slice(&fs::read(data.join(IDENTITY_FILE)).unwrap()).unwrap();
    let der: Vec<u8> = serde_json::from_value(stored["certificate_der"].clone()).unwrap();
    let mut mobile = HttpServer::start_mobile_tls(
        owner.clone(),
        ServerConfig {
            password: String::new(),
            allow_sharing: true,
            ..config
        },
        Some(Sha256::digest(TEST_PASSWORD).into()),
        sharing.clone(),
        identity,
    )
    .unwrap();
    let main_origin = format!("http://{}", main.address());
    let mobile_origin = format!("https://{}", mobile.address());
    let client = trusted_client(&der).tls_info(true).build().unwrap();
    let plaintext = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let login = json!({"username":"work", "password":TEST_PASSWORD});
    let first = post(&client, &mobile_origin, AUTH, login.clone()).await;
    assert_eq!(first.status(), StatusCode::FORBIDDEN);
    let peer_der = first
        .extensions()
        .get::<reqwest::tls::TlsInfo>()
        .unwrap()
        .peer_certificate()
        .unwrap();
    assert_eq!(pin, format!("{:x}", Sha256::digest(peer_der)));
    assert!(main.issue_qr_authorization().is_err());
    assert!(mobile.issue_qr_authorization().is_err());
    assert!(
        plaintext
            .get(format!("{mobile_origin}{AUTH}"))
            .send()
            .await
            .is_err()
    );
    assert!(
        plaintext
            .post(format!("http://{}{AUTH}", mobile.address()))
            .header("x-rpi-web", "1")
            .json(&login)
            .send()
            .await
            .is_err()
    );
    let tls12 = trusted_client(&der)
        .max_tls_version(reqwest::tls::Version::TLS_1_2)
        .build()
        .unwrap();
    assert!(
        tls12
            .get(format!("{mobile_origin}{AUTH}"))
            .send()
            .await
            .is_err()
    );

    sharing.set_enabled(true);
    // A TCP peer that never starts TLS must not block valid clients or drain.
    let stalled = TcpStream::connect(mobile.address()).await.unwrap();
    let main_login = post(&plaintext, &main_origin, AUTH, login.clone()).await;
    let main_cookie = auth_cookie(&main_login, false);
    let mobile_login = post(&client, &mobile_origin, AUTH, login.clone()).await;
    auth_cookie(&mobile_login, true);
    sharing.set_totp(Some(work_node_service::Totp::new([11; 20])));
    for (http, origin) in [(&plaintext, &main_origin), (&client, &mobile_origin)] {
        assert_eq!(
            post(http, origin, AUTH, login.clone()).await.status(),
            StatusCode::PRECONDITION_REQUIRED
        );
        let mut malformed = login.clone();
        malformed["verificationCode"] = json!("not-a-code");
        assert_eq!(
            post(http, origin, AUTH, malformed).await.status(),
            StatusCode::PRECONDITION_REQUIRED
        );
    }
    mobile.set_device_callbacks(
        Arc::new(|model| {
            Some(json!({"id":"test-credential","deviceName":model,"expiresAt":2_000_000_000}))
        }),
        Arc::new(|id| match id {
            "test-credential" => Some(work_node_service::DeviceStatus::Revoked),
            "active" => Some(work_node_service::DeviceStatus::Active {
                routes: json!([{"mode":"p2p","url":"wss://new.example"}]),
            }),
            _ => None,
        }),
    );
    let check = mobile.qr_receipts();
    let ticket = mobile.qr_authorization_issuer_with_relay(true)().unwrap();
    let redeem = json!({"ticket": ticket.ticket, "easyTier": true});
    assert_eq!(
        post(&plaintext, &main_origin, REDEEM, redeem.clone())
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let key = format!(
        "{:x}",
        Sha256::digest(Sha256::digest(ticket.ticket.as_bytes()))
    );
    assert_eq!(check(&key).unwrap()["state"], "pending");
    let mobile_login = client
        .post(format!("{mobile_origin}{REDEEM}"))
        .header("x-rpi-web", "1")
        .header("x-work-device-model", "Test phone")
        .json(&redeem)
        .send()
        .await
        .unwrap();
    assert_eq!(
        check(&key).unwrap(),
        json!({"state":"redeemed","bindingId":"test-credential"})
    );
    let mobile_cookie = auth_cookie(&mobile_login, true).to_owned();
    assert_eq!(mobile_login.headers()["cache-control"], "no-store");
    let issued = mobile_login.json::<Value>().await.unwrap();
    assert_eq!(issued["easyTier"]["deviceName"], "Test phone");
    assert_eq!(issued["easyTier"]["id"], "test-credential");
    let status = client
        .get(format!("{mobile_origin}{AUTH}"))
        .header("x-work-binding-id", "test-credential")
        .header("cookie", &mobile_cookie)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(status["bindingStatus"], "revoked");
    assert!(status.get("bindingRoutes").is_none());
    for (id, signed_in) in [("active", true), ("active", false), ("unknown", true)] {
        let mut request = client
            .get(format!("{mobile_origin}{AUTH}"))
            .header("x-work-binding-id", id);
        if signed_in {
            request = request.header("cookie", &mobile_cookie);
        }
        let data = request.send().await.unwrap().json::<Value>().await.unwrap();
        if signed_in && id == "active" {
            assert_eq!(
                data["bindingRoutes"],
                json!({"id":"active","routes":[{"mode":"p2p","url":"wss://new.example"}]})
            );
        } else {
            assert!(data.get("bindingRoutes").is_none());
        }
    }
    let anonymous = client
        .get(format!("{mobile_origin}{AUTH}"))
        .header("x-work-binding-id", "test-credential")
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(anonymous.get("bindingStatus").is_none());
    let mobile_cookie = mobile_cookie.as_str();
    assert_eq!(
        post(&client, &mobile_origin, REDEEM, redeem).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        projects(&client, &mobile_origin, mobile_cookie).await,
        StatusCode::OK
    );
    assert_eq!(
        projects(&plaintext, &main_origin, main_cookie).await,
        StatusCode::OK
    );
    assert_eq!(
        projects(&plaintext, &main_origin, mobile_cookie).await,
        StatusCode::UNAUTHORIZED
    );
    let (main_name, _) = main_cookie.split_once('=').unwrap();
    let (mobile_name, mobile_token) = mobile_cookie.split_once('=').unwrap();
    assert_ne!(main_name, mobile_name);
    assert_eq!(
        projects(
            &plaintext,
            &main_origin,
            &format!("{main_name}={mobile_token}")
        )
        .await,
        StatusCode::UNAUTHORIZED
    );
    let logout = client
        .delete(format!("{mobile_origin}{AUTH}"))
        .header("x-rpi-web", "1")
        .send()
        .await
        .unwrap();
    assert!(auth_cookie(&logout, true).ends_with('='));

    let stale = mobile.issue_qr_authorization().unwrap();
    sharing.set_enabled(false);
    assert_eq!(
        projects(&plaintext, &main_origin, main_cookie).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        projects(&client, &mobile_origin, mobile_cookie).await,
        StatusCode::FORBIDDEN
    );
    sharing.set_enabled(true);
    assert_eq!(
        projects(&plaintext, &main_origin, main_cookie).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        projects(&client, &mobile_origin, mobile_cookie).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(
            &client,
            &mobile_origin,
            REDEEM,
            json!({"ticket": stale.ticket})
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );

    let fresh = mobile.issue_qr_authorization().unwrap();
    let login = post(
        &client,
        &mobile_origin,
        REDEEM,
        json!({"ticket": fresh.ticket}),
    )
    .await;
    let mut ws = open_ws(&mobile, der, auth_cookie(&login, true)).await;

    let project = owner
        .create_project("desktop QR", None, false)
        .await
        .unwrap();
    let session = legacy_fixture::seed_legacy(&data, &project.id, "desktop-qr");
    owner.open_session(&session).await.unwrap();
    let grant = mobile.issue_qr_authorization().unwrap();
    let wrong_pin =
        work_client::WorkClient::new_with_certificate_pin(&mobile_origin, &"0".repeat(64)).unwrap();
    assert!(wrong_pin.qr_authorization_node().await.is_err());
    assert!(
        wrong_pin
            .redeem_qr_authorization(&grant.ticket)
            .await
            .is_err()
    );
    assert!(work_client::WorkClient::new_with_certificate_pin(&main_origin, &pin).is_err());

    let desktop = work_client::WorkClient::new_with_certificate_pin(&mobile_origin, &pin).unwrap();
    assert_eq!(
        desktop.qr_authorization_node().await.unwrap().as_deref(),
        Some(grant.node_id.as_str())
    );
    assert!(
        desktop
            .redeem_qr_authorization(&grant.ticket)
            .await
            .unwrap()
            .authenticated
    );
    // A new desktop process has a new cookie jar. Restore only on the same
    // pinned origin, with a fresh identity probe and authoritative auth read.
    let stored = serde_json::to_vec(&desktop.pinned_session(100).unwrap()).unwrap();
    let saved = || serde_json::from_slice(&stored).unwrap();
    let restarted =
        work_client::WorkClient::new_with_certificate_pin(&mobile_origin, &pin).unwrap();
    assert!(
        wrong_pin
            .resume_pinned_session(&saved(), &grant.node_id, 101)
            .await
            .is_err()
    );
    assert!(
        restarted
            .resume_pinned_session(&saved(), "another-node", 101)
            .await
            .is_err()
    );
    assert!(
        restarted
            .resume_pinned_session(&saved(), &grant.node_id, u64::MAX)
            .await
            .is_err()
    );
    assert!(!restarted.auth().await.unwrap().authenticated);
    assert!(
        restarted
            .resume_pinned_session(&saved(), &grant.node_id, 101)
            .await
            .unwrap()
            .authenticated
    );
    assert_eq!(restarted.projects().await.unwrap(), vec![project.clone()]);
    assert_eq!(desktop.projects().await.unwrap(), vec![project]);
    let mut events = timeout(Duration::from_secs(3), desktop.subscribe(&session, 0))
        .await
        .unwrap()
        .unwrap();
    let response = owner
        .command::<Value>(&session, json!({"type":"prompt","message":"desktop-qr"}))
        .await
        .unwrap();
    assert!(response.success);
    timeout(Duration::from_secs(5), async {
        while let Some(event) = events.next().await {
            if event.unwrap().event_type == "agent_settled" {
                return;
            }
        }
        panic!("expected a realtime settlement over the pinned desktop connection");
    })
    .await
    .unwrap();
    let other_device =
        work_client::WorkClient::new_with_certificate_pin(&mobile_origin, &pin).unwrap();
    assert!(
        other_device
            .redeem_qr_authorization(&grant.ticket)
            .await
            .is_err()
    );

    let digest = Sha256::digest(b"replacement-for-tls-test").into();
    main.password_verifier().unwrap().replace(digest);
    mobile.password_verifier().unwrap().replace(digest);
    sharing.revoke_access();
    assert!(sharing.enabled());
    assert!(desktop.projects().await.is_err());
    let after_revoke =
        work_client::WorkClient::new_with_certificate_pin(&mobile_origin, &pin).unwrap();
    assert!(
        after_revoke
            .resume_pinned_session(&saved(), &grant.node_id, 102)
            .await
            .is_err()
    );
    timeout(Duration::from_secs(3), async {
        while events.next().await.is_some() {}
    })
    .await
    .unwrap();
    timeout(Duration::from_secs(3), async {
        while let Some(Ok(message)) = ws.next().await {
            if matches!(message, Message::Close(_)) {
                break;
            }
        }
    })
    .await
    .unwrap();
    mobile.drain().await.unwrap();
    drop(stalled);
    main.drain().await.unwrap();
    owner.shutdown().await;
}

const CHALLENGE: &str = "/api/v1/auth/device/challenge";
const RENEW: &str = "/api/v1/auth/device/renew";

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut out, b| {
        write!(out, "{b:02x}").unwrap();
        out
    })
}

async fn signed_renewal(
    client: &Client,
    origin: &str,
    id: &str,
    key: &SigningKey,
    easy: bool,
) -> Value {
    let response = post(client, origin, CHALLENGE, json!({"deviceId":id})).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let body = response.json::<Value>().await.unwrap();
    let nonce = body["challenge"].as_str().unwrap();
    assert_eq!(nonce.len(), 64);
    assert!(
        nonce
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    let message = format!(
        "workrpi-device-v1\nmobile-tls-test-node\n{id}\n{nonce}\n{}",
        u8::from(easy)
    );
    let signature = hex(&key.sign(message.as_bytes()).to_bytes());
    json!({"deviceId":id,"challenge":nonce,"signature":signature,"easyTier":easy})
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn durable_device_requires_owner_ticket_and_revokes_all_related_tls_leases() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let (owner, config) = test_node(&root, &data);
    let sharing = work_node_service::SharingControl::new(true);
    let identity = MobileTlsIdentity::load_or_create(&data).unwrap();
    let stored: Value =
        serde_json::from_slice(&fs::read(data.join(IDENTITY_FILE)).unwrap()).unwrap();
    let der: Vec<u8> = serde_json::from_value(stored["certificate_der"].clone()).unwrap();
    let mut mobile = HttpServer::start_mobile_tls(
        owner.clone(),
        config,
        Some(Sha256::digest(TEST_PASSWORD).into()),
        sharing.clone(),
        identity,
    )
    .unwrap();
    let origin = format!("https://{}", mobile.address());
    let client = trusted_client(&der).build().unwrap();
    let key = SigningKey::from_bytes(&[42; 32]);
    let raw = key.verifying_key().to_bytes();
    let id = hex(&Sha256::digest(raw));
    let ticket = mobile.qr_authorization_issuer_with_relay(true)()
        .unwrap()
        .ticket;
    let enroll = json!({"ticket":ticket,"deviceKey":hex(&raw),"easyTier":true});
    assert_eq!(
        post(&client, &origin, REDEEM, enroll.clone())
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let registry = DeviceRegistry::open(&data).unwrap();
    mobile.set_device_registry(registry.clone());
    let counter = AtomicUsize::new(0);
    mobile.set_device_callbacks(
        Arc::new(move |model| {
            assert_eq!(model, "Test phone");
            let n = counter.fetch_add(1, Ordering::SeqCst);
            Some(json!({"id":format!("relay-{n}"),"credential":"ephemeral-only"}))
        }),
        Arc::new(|_| None),
    );
    let ordinary = mobile.issue_qr_authorization().unwrap();
    let denied = json!({"ticket":ordinary.ticket,"deviceKey":hex(&raw)});
    assert_eq!(
        post(&client, &origin, REDEEM, denied).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let legacy = post(&client, &origin, REDEEM, json!({"ticket":ordinary.ticket})).await;
    let legacy_cookie = auth_cookie(&legacy, true);
    for invalid in [
        Value::Null,
        json!(hex(&raw).to_uppercase()),
        json!("00".repeat(32)),
    ] {
        let body = json!({"ticket":ticket,"deviceKey":invalid});
        assert_eq!(
            post(&client, &origin, REDEEM, body).await.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert_eq!(registry.devices(None).unwrap(), json!([]));
    let response = client
        .post(format!("{origin}{REDEEM}"))
        .header("x-rpi-web", "1")
        .header("x-work-device-model", "Test phone")
        .json(&enroll)
        .send()
        .await
        .unwrap();
    let first = auth_cookie(&response, true).to_owned();
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(body["deviceId"], id);
    assert_eq!(body["easyTier"]["id"], "relay-0");
    let receipt = hex(&Sha256::digest(Sha256::digest(ticket.as_bytes())));
    assert_eq!(mobile.qr_receipts()(&receipt).unwrap()["bindingId"], id);
    let devices = registry.devices(None).unwrap();
    let issued = devices[0]["issuedAt"].as_u64().unwrap();
    assert_eq!(
        devices,
        json!([{"id":id,"deviceName":"Test phone","issuedAt":issued}])
    );
    let mut tampered = signed_renewal(&client, &origin, &id, &key, false).await;
    let valid = tampered.clone();
    tampered["easyTier"] = json!(true);
    let wrong_key = signed_renewal(
        &client,
        &origin,
        &id,
        &SigningKey::from_bytes(&[18; 32]),
        true,
    )
    .await;
    for invalid in [tampered, valid, wrong_key] {
        assert_eq!(
            post(&client, &origin, RENEW, invalid).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let signed = signed_renewal(&client, &origin, &id, &key, true).await;
    let (a, b) = tokio::join!(
        post(&client, &origin, RENEW, signed.clone()),
        post(&client, &origin, RENEW, signed)
    );
    let (ok, replay) = if a.status().is_success() {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(replay.status(), StatusCode::UNAUTHORIZED);
    let renewed = auth_cookie(&ok, true).to_owned();
    let body = ok.json::<Value>().await.unwrap();
    assert_eq!(body["deviceId"], id);
    assert_eq!(body["easyTier"]["id"], "relay-1");
    assert_eq!(
        projects(&client, &origin, &first).await,
        StatusCode::UNAUTHORIZED
    );
    let mut ws = open_ws(&mobile, der, &renewed).await;
    let pending = signed_renewal(&client, &origin, &id, &key, false).await;
    assert_eq!(registry.relay_ids(&id), ["relay-0", "relay-1"]);
    assert_eq!(registry.revoke_device(&id).unwrap(), ["relay-0", "relay-1"]);
    timeout(Duration::from_secs(3), async {
        while let Some(Ok(message)) = ws.next().await {
            if matches!(message, Message::Close(_)) {
                break;
            }
        }
    })
    .await
    .unwrap();
    for cookie in [&first, &renewed] {
        assert_eq!(
            projects(&client, &origin, cookie).await,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        projects(&client, &origin, legacy_cookie).await,
        StatusCode::OK
    );
    assert_eq!(
        post(&client, &origin, CHALLENGE, json!({"deviceId":id}))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let again = mobile.qr_authorization_issuer_with_relay(true)().unwrap();
    let enrolled = post(
        &client,
        &origin,
        REDEEM,
        json!({"ticket":again.ticket,"deviceKey":hex(&raw)}),
    )
    .await;
    assert_eq!(enrolled.status(), StatusCode::OK);
    assert_eq!(
        post(&client, &origin, RENEW, pending).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let stale = signed_renewal(&client, &origin, &id, &key, false).await;
    sharing.set_enabled(false);
    assert_eq!(
        post(&client, &origin, RENEW, stale.clone()).await.status(),
        StatusCode::FORBIDDEN
    );
    sharing.set_enabled(true);
    assert_eq!(
        post(&client, &origin, RENEW, stale).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let fresh = signed_renewal(&client, &origin, &id, &key, false).await;
    let response = post(&client, &origin, RENEW, fresh).await;
    let cookie = auth_cookie(&response, true).to_owned();
    assert!(
        response
            .json::<Value>()
            .await
            .unwrap()
            .get("easyTier")
            .is_none()
    );
    registry.revoke_all().unwrap();
    assert_eq!(
        projects(&client, &origin, &cookie).await,
        StatusCode::UNAUTHORIZED
    );
    mobile.drain().await.unwrap();
    owner.shutdown().await;
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "Exercise one invitation lifecycle end to end"
)]
async fn device_invitations_enforce_expiry_scope_and_revocation_over_tls() {
    use work_node_service::{InvitationBridge, InvitationEndpoint, InvitationRequest};

    const INVITES: &str = "/api/v1/auth/invitations";
    const INVITED_DEVICES: &str = "/api/v1/auth/invited-devices";
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let (owner, config) = test_node(&root, &data);
    let sharing = work_node_service::SharingControl::new(true);
    let identity = MobileTlsIdentity::load_or_create(&data).unwrap();
    let cert = identity.certificate_sha256().to_owned();
    let stored: Value =
        serde_json::from_slice(&fs::read(data.join(IDENTITY_FILE)).unwrap()).unwrap();
    let der: Vec<u8> = serde_json::from_value(stored["certificate_der"].clone()).unwrap();
    let mobile = HttpServer::start_mobile_tls(owner, config, None, sharing, identity).unwrap();
    let origin = format!("https://{}", mobile.address());
    let client = trusted_client(&der)
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    mobile.set_device_registry(DeviceRegistry::open(&data).unwrap());
    let bridge = InvitationBridge {
        url: "wss://example.test/pair".into(),
        channel: "b".repeat(64),
    };
    let manage = mobile.configure_invitations(InvitationEndpoint {
        address: origin.clone(),
        certificate_sha256: cert,
        bridge: bridge.clone(),
    });
    let list = |cookie: &str| {
        client
            .get(format!("{origin}{INVITES}"))
            .header("cookie", cookie)
    };
    let create = |cookie: &str| {
        client
            .post(format!("{origin}{INVITES}"))
            .header("cookie", cookie)
            .header("x-rpi-web", "1")
    };
    let delete = |cookie: &str, collection: &str, id: &str| {
        client
            .delete(format!("{origin}{collection}/{id}"))
            .header("cookie", cookie)
            .header("x-rpi-web", "1")
    };
    let redemption_body = |result: &Value, seed| {
        let raw = result["link"]
            .as_str()
            .unwrap()
            .strip_prefix("parapi://pair#")
            .unwrap();
        let body: Value = serde_json::from_slice(
            &data_encoding::BASE64URL_NOPAD
                .decode(raw.as_bytes())
                .unwrap(),
        )
        .unwrap();
        assert_ne!(body["bridge"]["channel"], bridge.channel);
        let key = SigningKey::from_bytes(&[seed; 32]);
        json!({"ticket":body["ticket"],"deviceKey":hex(key.verifying_key().as_bytes()),"easyTier":false})
    };
    let redeem = |body, stage: &'static str| {
        let request = client
            .post(format!("{origin}{INVITES}/redeem"))
            .header("x-rpi-web", "1")
            .json(&body);
        async move {
            request
                .send()
                .await
                .unwrap_or_else(|error| panic!("{stage}: {error}"))
        }
    };
    let durations = json!({"inviteSeconds":null,"accessSeconds":null});
    assert_eq!(
        create("").json(&durations).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );

    let first = manage(InvitationRequest::Create {
        invite_seconds: None,
        access_seconds: Some(3_600),
    })
    .unwrap();
    let response = redeem(redemption_body(&first, 81), "desktop invitation").await;
    let a = auth_cookie(&response, true).to_owned();
    let body = response.json::<Value>().await.unwrap();
    let a_id = body["deviceId"].as_str().unwrap();
    assert_eq!(body["bridge"]["channel"], bridge.channel);
    assert_eq!(
        redeem(redemption_body(&first, 82), "replayed invitation")
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let a_expiry = list(&a)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["accessExpiresAt"]
        .clone();
    assert!(a_expiry.is_u64());

    let response = create(&a)
        .json(&json!({"accessSeconds":3600}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let response = create(&a).json(&durations).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let second = response.json::<Value>().await.unwrap();
    assert_eq!(second["inviteExpiresAt"], a_expiry);
    let response = redeem(redemption_body(&second, 82), "App invitation").await;
    let b = auth_cookie(&response, true).to_owned();
    let body = response.json::<Value>().await.unwrap();
    let b_id = body["deviceId"].as_str().unwrap();
    let b_expiry = list(&b)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["accessExpiresAt"]
        .clone();
    assert_eq!(b_expiry, a_expiry);
    assert_eq!(projects(&client, &origin, &b).await, StatusCode::OK);
    assert_eq!(
        client
            .post(format!("{origin}/api/v1/auth/qr"))
            .header("cookie", &b)
            .header("x-rpi-web", "1")
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        delete(&b, INVITED_DEVICES, a_id)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );

    let pending = create(&b)
        .json(&durations)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        delete(&b, INVITES, pending["id"].as_str().unwrap())
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        redeem(redemption_body(&pending, 83), "revoked invitation")
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let pending = create(&b)
        .json(&durations)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let mut ws = open_ws(&mobile, der, &b).await;
    manage(InvitationRequest::RevokeDevice {
        id: a_id.to_owned(),
    })
    .unwrap();
    assert_eq!(
        projects(&client, &origin, &b).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        redeem(
            redemption_body(&pending, 83),
            "invitation from revoked device"
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(&client, &origin, CHALLENGE, json!({"deviceId":b_id}))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    timeout(Duration::from_secs(2), async {
        while let Some(Ok(message)) = ws.next().await {
            if matches!(message, Message::Close(_)) {
                break;
            }
        }
    })
    .await
    .unwrap();

    let expiring = manage(InvitationRequest::Create {
        invite_seconds: Some(60),
        access_seconds: Some(2),
    })
    .unwrap();
    let response = redeem(redemption_body(&expiring, 84), "temporary device").await;
    let expiring = auth_cookie(&response, true).to_owned();
    sleep_until_denied(&client, &origin, &expiring).await;
}

#[tokio::test]
async fn desktop_pairing_renews_after_both_processes_restart() {
    use work_client::WorkClient;
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let (owner, config) = test_node(&root, &data);
    let start = || {
        let identity = MobileTlsIdentity::load_or_create(&data).unwrap();
        let pin = identity.certificate_sha256().to_owned();
        let server = HttpServer::start_mobile_tls(
            owner.clone(),
            config.clone(),
            None,
            work_node_service::SharingControl::new(true),
            identity,
        )
        .unwrap();
        server.set_device_registry(DeviceRegistry::open(&data).unwrap());
        let client =
            WorkClient::new_with_certificate_pin(&format!("https://{}", server.address()), &pin)
                .unwrap();
        (server, client)
    };
    let (mut server, client) = start();
    let key = SigningKey::from_bytes(&[82; 32]);
    let public = key.verifying_key().to_bytes();
    let ticket = server.qr_authorization_issuer_with_relay(true)().unwrap();
    assert!(
        client
            .pair_desktop(&ticket.ticket, &public)
            .await
            .unwrap()
            .authenticated
    );
    drop(client);
    server.drain().await.unwrap();
    let (mut server, restarted) = start();
    assert!(
        restarted
            .renew_desktop(&ticket.node_id, &public, |message| key
                .sign(message)
                .to_bytes()
                .to_vec())
            .await
            .unwrap()
            .authenticated
    );
    assert!(restarted.projects().await.is_ok());
    server.drain().await.unwrap();
    owner.shutdown().await;
}

#[tokio::test]
async fn desktop_redeems_a_shared_invitation_through_the_bridge() {
    use work_client::WorkClient;
    use work_node_service::{InvitationBridge, InvitationEndpoint, InvitationRequest};
    use work_pair_bridge::{ClientTunnel, Connector, DEFAULT_PATH, serve};

    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let (owner, mut config) = test_node(&root, &data);
    // A reserved local port with no listener makes the direct route fail without DNS.
    let unused = tokio::net::TcpSocket::new_v4().unwrap();
    unused.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let authority = unused.local_addr().unwrap();
    let port = authority.port();
    let origin = format!("https://{authority}");
    config.allowed_hosts.push(authority.to_string());
    let identity = MobileTlsIdentity::load_or_create(&data).unwrap();
    let pin = identity.certificate_sha256().to_owned();
    let project = owner
        .create_project("invited desktop", None, false)
        .await
        .unwrap();
    let session = legacy_fixture::seed_legacy(&data, &project.id, "desktop-invitation");
    owner.open_session(&session).await.unwrap();
    let sharing = work_node_service::SharingControl::new(true);
    let mobile =
        HttpServer::start_mobile_tls(owner.clone(), config, None, sharing, identity).unwrap();
    mobile.set_device_registry(DeviceRegistry::open(&data).unwrap());

    let broker = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bridge_url = format!("ws://{}{DEFAULT_PATH}", broker.local_addr().unwrap());
    let _broker = tokio::spawn(serve(broker, DEFAULT_PATH));
    let stable_channel = "b".repeat(64);
    let _stable_route = Connector::start(&bridge_url, &stable_channel, mobile.address()).unwrap();
    let manage = mobile.configure_invitations(InvitationEndpoint {
        address: origin.clone(),
        certificate_sha256: pin.clone(),
        bridge: InvitationBridge {
            url: bridge_url.clone(),
            channel: stable_channel.clone(),
        },
    });
    let invite = manage(InvitationRequest::Create {
        invite_seconds: Some(3600),
        access_seconds: None,
    })
    .unwrap();
    let body = invitation_payload(&invite);
    let channel = body["bridge"]["channel"].as_str().unwrap();
    let temporary_route = Connector::start(&bridge_url, channel, mobile.address()).unwrap();
    let temporary = ClientTunnel::start("127.0.0.1", port, &bridge_url, channel)
        .await
        .unwrap();
    let (proxy, token) = temporary.proxy();
    let client =
        WorkClient::via_node_extension(&origin, Some(&pin), proxy, token.to_owned()).unwrap();
    wait_for_relay(&client, &body).await;
    let wrong_pin =
        WorkClient::via_node_extension(&origin, Some(&"f".repeat(64)), proxy, token.to_owned())
            .unwrap();
    assert!(wrong_pin.qr_authorization_node().await.is_err());

    let key = SigningKey::from_bytes(&[71; 32]);
    let ticket = body["ticket"].as_str().unwrap();
    let verifying_key = key.verifying_key();
    let public_key = verifying_key.as_bytes();
    let stable = client
        .redeem_device_invitation(ticket, public_key)
        .await
        .unwrap();
    assert_eq!(stable.channel, stable_channel);
    assert_eq!(stable.url, bridge_url);
    drop(temporary_route);
    drop(temporary);
    let stable = ClientTunnel::start("127.0.0.1", port, &stable.url, &stable.channel)
        .await
        .unwrap();
    let (proxy, token) = stable.proxy();
    let client = client.with_node_proxy(proxy, token.to_owned()).unwrap();
    assert!(client.auth().await.unwrap().authenticated);
    assert_eq!(client.projects().await.unwrap(), vec![project]);
    verify_invited_session(&client, &owner, &session).await;
    assert!(
        client
            .redeem_device_invitation(ticket, public_key)
            .await
            .is_err()
    );
    let restarted =
        WorkClient::via_node_extension(&origin, Some(&pin), proxy, token.to_owned()).unwrap();
    let renew = || {
        restarted.renew_desktop("mobile-tls-test-node", public_key, |message| {
            key.sign(message).to_bytes().to_vec()
        })
    };
    assert!(renew().await.unwrap().authenticated);
    assert!(restarted.projects().await.is_ok());
    manage(InvitationRequest::RevokeDevice {
        id: hex(&Sha256::digest(key.verifying_key().as_bytes())),
    })
    .unwrap();
    assert!(renew().await.is_err());
    assert!(restarted.projects().await.is_err());
    assert!(client.projects().await.is_err());
}

async fn sleep_until_denied(client: &Client, origin: &str, cookie: &str) {
    timeout(Duration::from_secs(4), async {
        loop {
            let status = projects(client, origin, cookie).await;
            if status == StatusCode::UNAUTHORIZED {
                break;
            }
            assert_eq!(status, StatusCode::OK);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
}

fn invitation_payload(invite: &Value) -> Value {
    let fragment = invite["link"]
        .as_str()
        .unwrap()
        .strip_prefix("parapi://pair#")
        .unwrap();
    let body: Value = serde_json::from_slice(
        &data_encoding::BASE64URL_NOPAD
            .decode(fragment.as_bytes())
            .unwrap(),
    )
    .unwrap();
    body
}
async fn wait_for_relay(client: &work_client::WorkClient, body: &Value) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        match timeout(Duration::from_secs(5), client.qr_authorization_node()).await {
            Ok(Ok(id)) => {
                assert_eq!(id.as_deref(), body["nodeId"].as_str());
                break;
            }
            error if tokio::time::Instant::now() >= deadline => {
                panic!("invitation health through the relay: {error:?}");
            }
            _ => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
}
async fn verify_invited_session(
    client: &work_client::WorkClient,
    owner: &LocalWorkspace,
    session: &str,
) {
    let mut events = timeout(Duration::from_secs(4), client.subscribe(session, 0))
        .await
        .unwrap()
        .unwrap();
    let response = owner
        .command::<Value>(
            session,
            json!({"type":"prompt","message":"desktop-invitation"}),
        )
        .await
        .unwrap();
    assert!(response.success);
    timeout(Duration::from_secs(5), async {
        while let Some(event) = events.next().await {
            if event.unwrap().event_type == "agent_settled" {
                return;
            }
        }
        panic!("expected realtime settlement over the stable invitation route");
    })
    .await
    .unwrap();
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "Keep all steps on the same TLS registry and real client leases"
)]
async fn invitation_scope_filters_catalog_http_realtime_and_retires_old_device_grants() {
    use work_client::WorkClient;
    use work_core::api::{InvitationScope, InvitationTarget};
    use work_node_service::{InvitationBridge, InvitationEndpoint, InvitationRequest};
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let (owner, config) = test_node(&root, &data);
    let a = owner.create_project("shared", None, false).await.unwrap();
    let b = owner.create_project("unshared", None, false).await.unwrap();
    let first = legacy_fixture::seed_legacy(&data, &a.id, "scoped-first");
    let sibling = legacy_fixture::seed_legacy(&data, &a.id, "scoped-second");
    let other = legacy_fixture::seed_legacy(&data, &b.id, "scoped-other");
    let identity = MobileTlsIdentity::load_or_create(&data).unwrap();
    let pin = identity.certificate_sha256().to_owned();
    let sharing = work_node_service::SharingControl::new(true);
    let mobile =
        HttpServer::start_mobile_tls(owner.clone(), config, None, sharing.clone(), identity)
            .unwrap();
    let origin = format!("https://{}", mobile.address());
    mobile.set_device_registry(DeviceRegistry::open(&data).unwrap());
    let manage = mobile.configure_invitations(InvitationEndpoint {
        address: origin.clone(),
        certificate_sha256: pin.clone(),
        bridge: InvitationBridge {
            url: "wss://example.test/pair".into(),
            channel: "b".repeat(64),
        },
    });
    let invite = |scope| {
        manage(InvitationRequest::CreateScoped {
            invite_seconds: Some(600),
            access_seconds: Some(3600),
            scope,
        })
    };
    assert!(
        invite(InvitationScope {
            target: InvitationTarget::Sessions(std::collections::BTreeSet::new()),
            read_only: false
        })
        .is_err()
    );
    let grant = InvitationScope {
        target: InvitationTarget::Sessions([first.clone()].into()),
        read_only: true,
    };
    let link = invitation_payload(&invite(grant.clone()).unwrap());
    let key = SigningKey::from_bytes(&[51; 32]);
    let public = key.verifying_key().to_bytes();
    let id = hex(&Sha256::digest(public));
    let reader = WorkClient::new_with_certificate_pin(&origin, &pin).unwrap();
    reader
        .redeem_device_invitation(link["ticket"].as_str().unwrap(), &public)
        .await
        .unwrap();
    assert_eq!(
        manage(InvitationRequest::List).unwrap()["devices"][0]["scope"],
        json!(grant)
    );
    let projects = reader.projects().await.unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].id, a.id);
    assert_eq!(projects[0].path, "");
    let sessions = reader.sessions().await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, first);
    assert!(reader.get_session(&sibling).await.is_err());
    assert!(reader.snapshot(&other).await.is_err());
    assert!(
        reader
            .session_access(&first)
            .await
            .is_ok_and(|a| !a.supports_command("prompt"))
    );
    let sync = reader
        .open_for_sync(&first, None)
        .await
        .unwrap()
        .sync
        .unwrap();
    assert!(!sync.access.supports_command("prompt"));
    let mut stream = reader.subscribe(&first, 0).await.unwrap();
    assert_eq!(stream.next().await.unwrap().unwrap().event_type, "ready");
    assert!(reader.subscribe(&sibling, 0).await.is_err());
    assert!(reader.prompt(&first, "denied").await.is_err());
    assert!(reader.rename_session(&first, "denied").await.is_err());
    assert!(reader.issue_qr_authorization().await.is_err());
    assert!(reader.files(&a.id, "").await.is_err());
    assert!(reader.get_session("missing-id").await.is_err());
    assert_eq!(
        reader.capabilities().await.unwrap().supported_actions,
        Vec::<String>::new()
    );
    // A different invitation can be writable without broadening the reader.
    let writer = WorkClient::new_with_certificate_pin(&origin, &pin).unwrap();
    let writable = InvitationScope {
        target: InvitationTarget::Projects([a.id.clone()].into()),
        read_only: false,
    };
    let second = invitation_payload(&invite(writable.clone()).unwrap());
    let second_key = SigningKey::from_bytes(&[52; 32]);
    writer
        .redeem_device_invitation(
            second["ticket"].as_str().unwrap(),
            second_key.verifying_key().as_bytes(),
        )
        .await
        .unwrap();
    assert_eq!(writer.sessions().await.unwrap().len(), 2);
    assert!(writer.subscribe(&other, 0).await.is_err());
    assert!(writer.prompt(&other, "denied").await.is_err());
    assert!(
        writer
            .command::<Value>(&first, json!({"type":"set_model","modelId":"forbidden"}))
            .await
            .is_err()
    );
    assert!(
        writer
            .session_access(&first)
            .await
            .unwrap()
            .prompt_content
            .is_none_or(|p| p.get("clientProfileVersion").is_none())
    );
    assert!(writer.prompt(&first, "shared reply").await.unwrap().success);
    timeout(Duration::from_secs(5), async {
        while stream.next().await.unwrap().unwrap().event_type != "agent_settled" {}
    })
    .await
    .unwrap();
    let update = || InvitationRequest::UpdateDevice {
        id: id.clone(),
        revision: 0,
        scope: writable.clone(),
    };
    manage(update()).unwrap();
    assert!(manage(update()).is_err());
    assert!(reader.projects().await.is_err());
    timeout(Duration::from_secs(5), async {
        while let Some(Ok(_)) = stream.next().await {}
    })
    .await
    .unwrap();
    let renew = || {
        reader.renew_desktop("mobile-tls-test-node", &public, |msg| {
            key.sign(msg).to_bytes().to_vec()
        })
    };
    assert!(renew().await.unwrap().authenticated);
    assert!(
        reader
            .session_access(&sibling)
            .await
            .unwrap()
            .supports_command("prompt")
    );
    assert!(reader.get_session(&other).await.is_err());
    manage(InvitationRequest::UpdateDevice {
        id: id.clone(),
        revision: 1,
        scope: grant,
    })
    .unwrap();
    assert!(reader.sessions().await.is_err());
    assert!(renew().await.unwrap().authenticated);
    assert!(reader.prompt(&first, "downgraded").await.is_err());
    assert!(reader.subscribe(&sibling, 0).await.is_err());
    manage(InvitationRequest::RevokeDevice { id }).unwrap();
    assert!(renew().await.is_err());
    assert!(reader.sessions().await.is_err());
    assert_eq!(writer.sessions().await.unwrap().len(), 2);
    sharing
        .set_scope(work_node_service::CollaborationScope {
            projects: Some(vec![b.id]),
            ..Default::default()
        })
        .unwrap();
    assert!(writer.sessions().await.is_err());
    assert_eq!(owner.sessions().await.unwrap().len(), 3);
}
