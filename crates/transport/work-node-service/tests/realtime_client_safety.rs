//! Adversarial protocol peers on random loopback ports, without any owner/Agent.
use axum::{
    Json, Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::oneshot;
use work_client::{ClientError, WorkClient};
use work_core::api::realtime::{
    ClientFrame, Discovery, Hello, MAX_EVENTS_PER_FRAME, OperationOutcome, OperationRef,
    OperationStatus, RealtimeError, RealtimeErrorCode, RealtimeOperationKind, SUBPROTOCOL,
    ServerFrame, VERSION,
};

#[derive(Clone, Copy)]
enum Mode {
    AuthDenied,
    UpgradeDenied,
    WrongNode,
    WrongOwner,
    WrongReceipt,
    NegativeAck,
    InvalidResult,
    CloseExecute,
    Echo,
    EventBatch,
    HistoryPages,
}
struct Peer {
    mode: Mode,
    http_writes: AtomicUsize,
    executes: AtomicUsize,
    reserved: Mutex<Vec<RealtimeOperationKind>>,
    payloads: Mutex<Vec<Value>>,
}
struct Fixture {
    peer: Arc<Peer>,
    client: WorkClient,
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}
impl Fixture {
    async fn new(mode: Mode) -> Self {
        let peer = Arc::new(Peer {
            mode,
            http_writes: AtomicUsize::new(0),
            executes: AtomicUsize::new(0),
            reserved: Mutex::new(vec![]),
            payloads: Mutex::new(vec![]),
        });
        let app = Router::new()
            .route("/api/v1/auth", get(auth).post(login))
            .route(
                "/api/v1/health",
                get(|| async { Json(json!({"ok":true,"nodeId":"expected-node"})) }),
            )
            .route("/api/v1/transports", get(discovery))
            .route("/api/v1/realtime", get(upgrade))
            .route("/api/v1/sessions/s/commands", post(http_command))
            .with_state(peer.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await
                .unwrap();
        });
        let client = WorkClient::new(&format!("http://{address}")).unwrap();
        if !matches!(mode, Mode::AuthDenied) {
            client.login("isolated-protocol-peer").await.unwrap();
        }
        Self {
            peer,
            client,
            stop,
            task,
        }
    }
    async fn finish(self) {
        drop(self.client);
        let _ = self.stop.send(());
        tokio::time::timeout(Duration::from_secs(2), self.task)
            .await
            .unwrap()
            .unwrap();
    }
}
async fn login() -> impl IntoResponse {
    (
        [(
            "set-cookie",
            "para-pi-peer=isolated; HttpOnly; Path=/; SameSite=Strict",
        )],
        Json(json!({"authenticated":true})),
    )
}
async fn auth(State(peer): State<Arc<Peer>>) -> Response {
    if matches!(peer.mode, Mode::AuthDenied) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    Json(json!({"required":true,"authenticated":true})).into_response()
}
async fn discovery(State(_peer): State<Arc<Peer>>) -> Response {
    Json(Discovery::new(
        "expected-node".into(),
        "expected-owner".into(),
    ))
    .into_response()
}
async fn http_command(State(peer): State<Arc<Peer>>) -> Json<Value> {
    peer.http_writes.fetch_add(1, Ordering::Relaxed);
    Json(host_response(true))
}
fn host_response(success: bool) -> Value {
    json!({"type":"response","id":"original-native-id","command":"prompt","success":success,"data":{"accepted":success}})
}
async fn upgrade(State(peer): State<Arc<Peer>>, ws: WebSocketUpgrade) -> Response {
    if matches!(peer.mode, Mode::UpgradeDenied) {
        return StatusCode::NOT_FOUND.into_response();
    }
    ws.protocols([SUBPROTOCOL])
        .on_upgrade(move |socket| serve(socket, peer))
}
async fn frame(socket: &mut WebSocket, frame: ServerFrame) -> bool {
    socket
        .send(Message::Text(frame.encode_text().unwrap().into()))
        .await
        .is_ok()
}
async fn publish_event_batches(
    socket: &mut WebSocket,
    request_id: String,
    session_id: String,
    subscription_id: String,
) {
    frame(
        socket,
        ServerFrame::Subscribed {
            version: VERSION,
            request_id,
            session_id: session_id.clone(),
            subscription_id: subscription_id.clone(),
        },
    )
    .await;
    let count = MAX_EVENTS_PER_FRAME;
    let batches = if session_id == "overflow" { 2 } else { 1 };
    for batch in 0..batches {
        let events = (1..=count)
            .map(|index| work_core::api::WireEvent {
                seq: Some((batch * count + index) as u64),
                id: None,
                event_type: "message_update".into(),
                data: json!({"type":"message_update","eventType":"text_delta","delta":"x"}),
            })
            .collect();
        frame(
            socket,
            ServerFrame::Events {
                version: VERSION,
                session_id: session_id.clone(),
                subscription_id: subscription_id.clone(),
                events,
            },
        )
        .await;
    }
}

async fn handshake(socket: &mut WebSocket, peer: &Peer) -> bool {
    let mut hello = Hello {
        version: VERSION,
        node_id: "expected-node".into(),
        owner_epoch: "expected-owner".into(),
        connection_id: "peer-connection".into(),
        capabilities: work_core::api::realtime::Capabilities::default(),
    };
    if matches!(peer.mode, Mode::WrongNode) {
        hello.node_id = "changed-node".into();
    }
    if matches!(peer.mode, Mode::WrongOwner) {
        hello.owner_epoch = "changed-owner".into();
    }
    frame(
        socket,
        ServerFrame::Hello {
            version: VERSION,
            hello,
        },
    )
    .await
}

async fn serve(mut socket: WebSocket, peer: Arc<Peer>) {
    if !handshake(&mut socket, &peer).await {
        return;
    }
    let mut number = 0;
    while let Ok(Some(Ok(message))) =
        tokio::time::timeout(Duration::from_secs(5), socket.next()).await
    {
        let Message::Text(text) = message else {
            break;
        };
        match ClientFrame::decode_text(&text).unwrap() {
            ClientFrame::Query {
                request_id,
                payload,
                ..
            } if matches!(peer.mode, Mode::HistoryPages) => {
                let reply = history_page_reply(request_id, &payload);
                peer.payloads.lock().unwrap().push(payload);
                frame(&mut socket, reply).await;
            }
            ClientFrame::Subscribe {
                request_id,
                session_id,
                subscription_id,
                ..
            } if matches!(peer.mode, Mode::EventBatch) => {
                publish_event_batches(&mut socket, request_id, session_id, subscription_id).await;
            }
            ClientFrame::Unsubscribe {
                request_id,
                subscription_id,
                ..
            } => {
                frame(
                    &mut socket,
                    ServerFrame::Unsubscribed {
                        version: VERSION,
                        request_id,
                        subscription_id,
                    },
                )
                .await;
            }
            ClientFrame::Reserve {
                request_id, kind, ..
            } => {
                number += 1;
                peer.reserved.lock().unwrap().push(kind);
                if !frame(&mut socket, reserved_reply(peer.mode, request_id, number)).await {
                    break;
                }
            }
            ClientFrame::Execute {
                request_id,
                operation,
                payload,
                ..
            } => {
                if !execute_reply(&mut socket, &peer, request_id, operation, payload).await {
                    break;
                }
            }
            _ => break,
        }
    }
}

fn reserved_reply(mode: Mode, request_id: String, number: usize) -> ServerFrame {
    let owner_epoch = if matches!(mode, Mode::WrongReceipt) {
        "changed-owner"
    } else {
        "expected-owner"
    };
    ServerFrame::Reserved {
        version: VERSION,
        request_id,
        operation: OperationRef {
            owner_epoch: owner_epoch.into(),
            operation_id: format!("operation-{number}"),
        },
    }
}

async fn execute_reply(
    socket: &mut WebSocket,
    peer: &Peer,
    request_id: String,
    operation: OperationRef,
    payload: Value,
) -> bool {
    peer.executes.fetch_add(1, Ordering::Relaxed);
    peer.payloads.lock().unwrap().push(payload.clone());
    let value = match peer.mode {
        Mode::CloseExecute => return false,
        Mode::NegativeAck => host_response(false),
        Mode::InvalidResult => json!({"unrelated":"not-an-ack"}),
        Mode::Echo => payload,
        _ => host_response(true),
    };
    frame(
        socket,
        ServerFrame::Status {
            version: VERSION,
            request_id,
            operation,
            status: OperationStatus::KnownResult {
                outcome: OperationOutcome::Succeeded { value },
            },
        },
    )
    .await
}

fn history_page_reply(request_id: String, payload: &Value) -> ServerFrame {
    if payload["beforeId"] == "fits-once" && payload["limit"] == 1 {
        return ServerFrame::Result {
            version: VERSION,
            request_id,
            value: json!({
                "type":"response","command":"get_messages","success":true,
                "data":{"messages":[{"entryId":"previous","role":"user","content":"earlier"}],
                    "total":3,"firstId":"previous","lastId":"previous",
                    "beforeId":"fits-once","hasMore":true}
            }),
        };
    }
    ServerFrame::Error {
        version: VERSION,
        request_id: Some(request_id),
        error: if payload["beforeId"] == "rate-limited" {
            RealtimeError {
                code: RealtimeErrorCode::LimitExceeded,
                message: "too many requests".into(),
            }
        } else {
            RealtimeError::query_result_too_large()
        },
    }
}

#[tokio::test]
async fn oversized_history_pages_shrink_at_the_same_cursor_only_on_size_errors() {
    let f = Fixture::new(Mode::HistoryPages).await;
    let client = work_client::WorkspaceClient::Remote(f.client.clone());
    let page = client.message_page("s", 4, "fits-once").await.unwrap();
    assert!(page.has_more);
    assert_eq!(page.first_id.as_deref(), Some("previous"));
    for (cursor, expected) in [("oversized-entry", 413), ("rate-limited", 429)] {
        let error = client.message_page("s", 4, cursor).await.unwrap_err();
        assert!(matches!(error, ClientError::Api { status, .. } if status.as_u16() == expected));
    }
    let requests = f.peer.payloads.lock().unwrap().clone();
    let expected = [
        ("fits-once", &[4, 2, 1][..]),
        ("oversized-entry", &[4, 2, 1]),
        ("rate-limited", &[4]),
    ];
    let expected: Vec<_> = expected
        .into_iter()
        .flat_map(|(cursor, limits)| {
            limits
                .iter()
                .map(move |limit| json!({"type":"get_messages","beforeId":cursor,"limit":limit}))
        })
        .collect();
    assert_eq!(requests, expected);
    drop(client);
    f.finish().await;
}

#[tokio::test]
async fn websocket_only_never_falls_back_to_http() {
    let f = Fixture::new(Mode::NegativeAck).await;
    let response = f.client.prompt("s", "isolated").await.unwrap();
    assert!(!response.success);
    assert_eq!(f.peer.http_writes.load(Ordering::Relaxed), 0);
    assert_eq!(f.peer.executes.load(Ordering::Relaxed), 1);
    f.finish().await;
}

#[tokio::test]
async fn auth_upgrade_identity_and_receipt_failures_never_downgrade() {
    for mode in [
        Mode::AuthDenied,
        Mode::UpgradeDenied,
        Mode::WrongNode,
        Mode::WrongOwner,
        Mode::WrongReceipt,
    ] {
        let f = Fixture::new(mode).await;
        assert!(f.client.prompt("s", "isolated").await.is_err());
        assert_eq!(f.peer.http_writes.load(Ordering::Relaxed), 0);
        assert_eq!(f.peer.executes.load(Ordering::Relaxed), 0);
        f.finish().await;
    }
}

#[tokio::test]
async fn negative_host_ack_is_not_changed_into_success_by_the_receipt_wrapper() {
    let f = Fixture::new(Mode::NegativeAck).await;
    let response = f.client.prompt("s", "isolated").await.unwrap();
    assert!(!response.success);
    assert_eq!(response.data.unwrap()["accepted"], false);
    assert_eq!(response.id.unwrap(), "original-native-id");
    assert_eq!(f.peer.executes.load(Ordering::Relaxed), 1);
    f.finish().await;
}

#[tokio::test]
async fn disconnect_or_malformed_result_preserves_receipt_without_auto_retry() {
    for mode in [Mode::CloseExecute, Mode::InvalidResult] {
        let f = Fixture::new(mode).await;
        let error = f.client.prompt("s", "isolated").await.unwrap_err();
        let ClientError::OperationOutcomeUnknown { operation } = error else {
            panic!("receipt must survive: {error:?}")
        };
        assert_eq!(operation.owner_epoch, "expected-owner");
        assert_eq!(operation.operation_id, "operation-1");
        assert_eq!(f.peer.executes.load(Ordering::Relaxed), 1);
        assert_eq!(f.peer.reserved.lock().unwrap().len(), 1);
        assert_eq!(f.peer.http_writes.load(Ordering::Relaxed), 0);
        f.finish().await;
    }
}

#[tokio::test]
async fn configuration_and_dialog_keep_exact_kind_and_payload_on_the_same_hub() {
    let f = Fixture::new(Mode::Echo).await;
    assert_eq!(
        f.client
            .set_session_config_option("s", "mode", json!("plan"))
            .await
            .unwrap(),
        json!({"configId":"mode","value":"plan"})
    );
    assert_eq!(
        f.client
            .dialog_response("s", "dialog-1", json!({"choice":"yes"}))
            .await
            .unwrap(),
        json!({"requestId":"dialog-1","answer":{"choice":"yes"}})
    );
    assert_eq!(
        f.client.cancel_dialog("s", "dialog-2").await.unwrap(),
        json!({"requestId":"dialog-2","cancelled":true})
    );
    assert_eq!(
        *f.peer.reserved.lock().unwrap(),
        [
            RealtimeOperationKind::SetConfiguration,
            RealtimeOperationKind::DialogResponse,
            RealtimeOperationKind::CancelDialog
        ]
    );
    assert_eq!(f.peer.executes.load(Ordering::Relaxed), 3);
    assert_eq!(f.peer.http_writes.load(Ordering::Relaxed), 0);
    f.finish().await;
}

#[tokio::test]
async fn oversized_execute_is_rejected_before_any_reservation() {
    let f = Fixture::new(Mode::Echo).await;
    let error = f
        .client
        .prompt("s", &"x".repeat(2 * 1024 * 1024))
        .await
        .unwrap_err();
    assert!(matches!(error, ClientError::Api { status, .. } if status.as_u16() == 429));
    assert_eq!(f.peer.reserved.lock().unwrap().len(), 0);
    assert_eq!(f.peer.executes.load(Ordering::Relaxed), 0);
    f.finish().await;
}

#[tokio::test]
async fn unpolled_subscription_accepts_a_full_batch_and_reports_actual_overflow() {
    let f = Fixture::new(Mode::EventBatch).await;
    for session in ["full", "overflow"] {
        let mut stream = f.client.subscribe(session, 0).await.unwrap();
        // The peer sends the batches before reading this request. Its reply is
        // a barrier confirming the actor processed them without a polling reader.
        f.client.prompt("s", "fixture barrier").await.unwrap();
        if session == "overflow" {
            assert!(stream.next().await.unwrap().is_err());
        } else {
            for seq in 1..=MAX_EVENTS_PER_FRAME {
                assert_eq!(stream.next().await.unwrap().unwrap().seq, Some(seq as u64));
            }
        }
    }
    f.finish().await;
}
