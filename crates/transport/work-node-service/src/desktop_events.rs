//! SSE for existing observers and optional framed events for managed Web sockets.
use crate::{ServerState, executor, security};
use axum::{
    body::Body,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
};
use futures_util::StreamExt;
use serde::Deserialize;
use std::{convert::Infallible, sync::Arc};
use work_node_api::api::WebWorkspace;
use work_node_api::api::realtime::RealtimeErrorCode;
use work_node_runtime::workspace::WorkspaceEventStream;

// Private, versioned loopback frame transport. Existing SSE clients never opt in.
const FRAME_TYPE: &str = "application/x-ndjson";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct EventQuery {
    event_epoch: Option<String>,
    after: Option<u64>,
    push: Option<String>,
}

pub(super) async fn get(
    State(state): State<Arc<ServerState>>,
    Extension(auth): Extension<security::AuthLease>,
    Path(session_id): Path<String>,
    Query(query): Query<EventQuery>,
    headers: HeaderMap,
) -> Response {
    // A reconnect cursor takes precedence over the original URL. An unusable
    // header falls back to the URL cursor, as in the native SSE adapter.
    let after = headers
        .get("last-event-id")
        .and_then(|header| header.to_str().ok())
        .and_then(|id| id.parse::<u64>().ok())
        .or(query.after);
    let action = executor::RealtimeAction::Observe {
        session_id,
        after,
        push: query.push.as_deref() == Some("1")
            && matches!(
                state.project_file_access,
                crate::ProjectFileAccess::Browser(WebWorkspace::Manage, ..)
            ),
        epoch: query.event_epoch,
    };
    subscribe(state, auth, action, &headers).await
}

pub(super) async fn inventory(
    State(state): State<Arc<ServerState>>,
    Extension(auth): Extension<security::AuthLease>,
    Query(query): Query<EventQuery>,
    headers: HeaderMap,
) -> Response {
    if query.push.as_deref() != Some("1") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let events = state.workspace.inventory_events();
    response(state, auth, events, &headers)
}

pub(super) async fn children(
    State(state): State<Arc<ServerState>>,
    Extension(auth): Extension<security::AuthLease>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    subscribe(
        state,
        auth,
        executor::RealtimeAction::ObserveChildren { session_id },
        &headers,
    )
    .await
}

async fn subscribe(
    state: Arc<ServerState>,
    auth: security::AuthLease,
    action: executor::RealtimeAction,
    headers: &HeaderMap,
) -> Response {
    let events = match executor::request(state.clone(), auth.clone(), action).await {
        Ok(executor::RealtimeReply::Subscribed(events)) => events,
        Ok(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        Err(error) => {
            return match error.code {
                RealtimeErrorCode::AccessDenied => security::lease_failure(&state, &auth),
                RealtimeErrorCode::InvalidInput => StatusCode::BAD_REQUEST.into_response(),
                RealtimeErrorCode::NotFound => StatusCode::NOT_FOUND.into_response(),
                RealtimeErrorCode::LimitExceeded => StatusCode::TOO_MANY_REQUESTS.into_response(),
                _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
            };
        }
    };
    response(state, auth, events, headers)
}

#[derive(serde::Serialize)]
struct EventFrame<'a> {
    event: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<u64>,
    data: &'a serde_json::Value,
}

fn response(
    state: Arc<ServerState>,
    auth: security::AuthLease,
    events: WorkspaceEventStream,
    headers: &HeaderMap,
) -> Response {
    let framed = matches!(
        state.project_file_access,
        crate::ProjectFileAccess::Browser(WebWorkspace::Manage, ..)
    ) && headers
        .get(axum::http::header::ACCEPT)
        .is_some_and(|value| value == FRAME_TYPE);
    let events =
        events.take_until(async move { auth.invalidated(&state.sharing, &state.shutdown).await });
    if framed {
        let body = Body::from_stream(events.map(|item| {
            let event = item.map_err(std::io::Error::other)?;
            let mut bytes = serde_json::to_vec(&EventFrame {
                event: &event.event_type,
                id: event.seq,
                data: &event.data,
            })?;
            bytes.push(b'\n');
            Ok::<_, std::io::Error>(bytes)
        }));
        return ([(axum::http::header::CONTENT_TYPE, FRAME_TYPE)], body).into_response();
    }
    let events = events.scan((), |(), item| {
        futures_util::future::ready(item.ok().map(|event| {
            // Arbitrary native payloads stay intact, including when their type
            // cannot be used as a single SSE field.
            let event_type = if event.event_type.contains(['\r', '\n', '\0']) {
                "unknown"
            } else {
                &event.event_type
            };
            let mut frame = Event::default()
                .event(event_type)
                .data(event.data.to_string());
            if let Some(seq) = event.seq {
                frame = frame.id(seq.to_string());
            }
            Ok::<_, Infallible>(frame)
        }))
    });
    Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response()
}
