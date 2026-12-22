//! Session-scoped reads against the node's Langfuse project.
use super::{LocalWorkspace, api::node_error};
use reqwest::{Client, StatusCode, Url, redirect::Policy};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::File,
    io::{ErrorKind, Read},
    path::Path,
    time::Duration,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use url::Host;
use work_node_api::api::{
    LangfuseCursor, LangfusePage, LangfusePreview, LangfuseQuery, LangfuseRow, NodeError,
    NodeErrorKind as Kind,
};

const SUMMARY_FIELDS: &str = "core,basic,trace_context,time,model,usage";
const DETAIL_FIELDS: &str = "core,basic,trace_context,time,model,usage,io,metadata";
const PAGE_SIZE: usize = 24;
const MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_CONFIG_BYTES: usize = 64 * 1024;
const MAX_LOOKUP_PAGES: usize = 4;
const MAX_ID_BYTES: usize = 128;
const MAX_CURSOR_BYTES: usize = 2048;
const MAX_PREVIEW_JSON_BYTES: usize = 8192;
const QUERY_TIMEOUT: Duration = Duration::from_secs(12);

impl LocalWorkspace {
    /// Validate the hosted session without starting its execution host.
    pub async fn langfuse_trace(
        &self,
        session: &str,
        query: LangfuseQuery,
    ) -> Result<LangfusePage, NodeError> {
        let _lease = self.inner.lifecycle.read().await;
        let summary = self.get_session(session).await.map_err(node_error)?;
        let config_path = self.inner.data.join("langfuse-read.json");
        let config = tokio::task::spawn_blocking(move || Config::read(&config_path))
            .await
            .map_err(|_| invalid_config())??;
        let (langfuse_session, created_ms) = config
            .session_ids
            .get(session)
            .map_or((summary.session_id.as_str(), summary.created_at), |alias| {
                (alias.as_str(), 0)
            });
        if !langfuse_session.is_ascii() || !valid_token(langfuse_session, 200) {
            return Err(NodeError::new(
                Kind::InvalidInput,
                "invalid Langfuse session ID",
            ));
        }
        let window = Window::new(created_ms, &query)?;
        let upstream = Langfuse::new(
            config
                .base_url
                .as_deref()
                .unwrap_or("https://cloud.langfuse.com"),
            config.public_key,
            config.secret_key,
        )?;
        tokio::time::timeout(
            QUERY_TIMEOUT,
            upstream.query(langfuse_session, query, &window),
        )
        .await
        .map_err(|_| timed_out())?
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Config {
    base_url: Option<String>,
    public_key: String,
    secret_key: String,
    #[serde(default)]
    session_ids: HashMap<String, String>,
}

impl Config {
    fn read(path: &Path) -> Result<Self, NodeError> {
        let metadata = path.metadata().map_err(|error| {
            if error.kind() == ErrorKind::NotFound {
                NodeError::new(Kind::Unsupported, "Langfuse is not configured on this node")
            } else {
                invalid_config()
            }
        })?;
        if !metadata.is_file() || metadata.len() > MAX_CONFIG_BYTES as u64 {
            return Err(invalid_config());
        }
        let mut bytes = Vec::new();
        File::open(path)
            .map_err(|_| invalid_config())?
            .take(MAX_CONFIG_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| invalid_config())?;
        if bytes.len() > MAX_CONFIG_BYTES {
            return Err(invalid_config());
        }
        serde_json::from_slice(&bytes).map_err(|_| invalid_config())
    }
}

struct Window {
    from: String,
    to: String,
    before_ms: u64,
}

impl Window {
    fn new(created_ms: u64, query: &LangfuseQuery) -> Result<Self, NodeError> {
        let now = u64::try_from(OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000)
            .map_err(|_| NodeError::new(Kind::Internal, "invalid node clock"))?;
        // Langfuse treats toStartTime as exclusive.
        let latest = now + 1;
        let cursor = match query {
            LangfuseQuery::Traces { cursor } | LangfuseQuery::Observations { cursor, .. } => {
                cursor.as_ref()
            }
            LangfuseQuery::Detail { .. } => None,
        };
        let before_ms = if let Some(cursor) = cursor {
            if !valid_token(&cursor.token, MAX_CURSOR_BYTES)
                || cursor.before_ms > latest
                || cursor.before_ms <= created_ms
            {
                return Err(NodeError::new(
                    Kind::InvalidInput,
                    "invalid Langfuse cursor",
                ));
            }
            cursor.before_ms
        } else {
            latest
        };
        Ok(Self {
            from: timestamp(created_ms)?,
            to: timestamp(before_ms)?,
            before_ms,
        })
    }
}

fn timestamp(ms: u64) -> Result<String, NodeError> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .ok()
        .and_then(|value| value.format(&Rfc3339).ok())
        .ok_or_else(|| NodeError::new(Kind::Internal, "invalid ParaPi session time"))
}

struct Langfuse {
    http: Client,
    endpoint: Url,
    public_key: String,
    secret_key: String,
}

impl Langfuse {
    fn new(base: &str, public_key: String, secret_key: String) -> Result<Self, NodeError> {
        let mut endpoint = Url::parse(base).map_err(|_| invalid_config())?;
        if !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || !(endpoint.scheme() == "https"
                || (endpoint.scheme() == "http" && is_loopback(&endpoint)))
            || !valid_token(&public_key, 512)
            || !valid_token(&secret_key, 512)
            || public_key.contains(':')
        {
            return Err(invalid_config());
        }
        endpoint
            .path_segments_mut()
            .map_err(|()| invalid_config())?
            .pop_if_empty()
            .extend(["api", "public", "v2", "observations"]);
        let http = Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|_| unavailable("Langfuse connection could not be initialized"))?;
        Ok(Self {
            http,
            endpoint,
            public_key,
            secret_key,
        })
    }

    async fn query(
        &self,
        session: &str,
        query: LangfuseQuery,
        window: &Window,
    ) -> Result<LangfusePage, NodeError> {
        match query {
            LangfuseQuery::Traces { cursor } => {
                self.page(
                    Scope::Roots {
                        session,
                        trace: None,
                    },
                    window,
                    cursor,
                )
                .await
            }
            LangfuseQuery::Observations { trace_id, cursor } => {
                let project = self.prove_ownership(session, &trace_id, window).await?;
                self.page(
                    Scope::Trace {
                        trace: &trace_id,
                        project: &project,
                    },
                    window,
                    cursor,
                )
                .await
            }
            LangfuseQuery::Detail {
                trace_id,
                observation_id,
            } => {
                check_id(&observation_id)?;
                let project = self.prove_ownership(session, &trace_id, window).await?;
                let scope = Scope::Detail {
                    trace: &trace_id,
                    project: &project,
                    id: &observation_id,
                };
                let observation = self.lookup(scope, window).await?.ok_or_else(|| {
                    NodeError::new(Kind::NotFound, "Langfuse observation not found")
                })?;
                Ok(LangfusePage {
                    rows: vec![observation.into_row(true)?],
                    next_cursor: None,
                })
            }
        }
    }

    async fn prove_ownership(
        &self,
        session: &str,
        trace: &str,
        window: &Window,
    ) -> Result<String, NodeError> {
        check_id(trace)?;
        self.lookup(
            Scope::Roots {
                session,
                trace: Some(trace),
            },
            window,
        )
        .await?
        .map(|row| row.project_id)
        .ok_or_else(|| NodeError::new(Kind::NotFound, "Langfuse trace not found for this session"))
    }

    async fn lookup(
        &self,
        scope: Scope<'_>,
        window: &Window,
    ) -> Result<Option<Observation>, NodeError> {
        let mut cursor = None;
        for _ in 0..MAX_LOOKUP_PAGES {
            let page = self.fetch(scope, window, 1, cursor.as_deref()).await?;
            if let Some(row) = page.data.into_iter().next() {
                return Ok(Some(row));
            }
            cursor = page.meta.cursor;
            if cursor.is_none() {
                return Ok(None);
            }
        }
        Err(unavailable("Langfuse lookup did not complete"))
    }

    async fn page(
        &self,
        scope: Scope<'_>,
        window: &Window,
        cursor: Option<LangfuseCursor>,
    ) -> Result<LangfusePage, NodeError> {
        let page = self
            .fetch(
                scope,
                window,
                PAGE_SIZE,
                cursor.as_ref().map(|cursor| cursor.token.as_str()),
            )
            .await?;
        let rows = page
            .data
            .into_iter()
            .map(|row| row.into_row(false))
            .collect::<Result<_, _>>()?;
        let next_cursor = page.meta.cursor.map(|token| LangfuseCursor {
            token,
            before_ms: window.before_ms,
        });
        Ok(LangfusePage { rows, next_cursor })
    }

    async fn fetch(
        &self,
        scope: Scope<'_>,
        window: &Window,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<UpstreamPage, NodeError> {
        let mut url = self.endpoint.clone();
        {
            let mut params = url.query_pairs_mut();
            let fields = if matches!(scope, Scope::Detail { .. }) {
                DETAIL_FIELDS
            } else {
                SUMMARY_FIELDS
            };
            params
                .append_pair("fields", fields)
                .append_pair("limit", &limit.to_string())
                .append_pair("fromStartTime", &window.from)
                .append_pair("toStartTime", &window.to);
            if let Some(cursor) = cursor {
                params.append_pair("cursor", cursor);
            }
            match scope {
                Scope::Roots { session, trace } => {
                    params
                        .append_pair("sessionId", session)
                        .append_pair("isRootObservation", "true");
                    if let Some(trace) = trace {
                        params.append_pair("traceId", trace);
                    }
                }
                Scope::Trace { trace, .. } => {
                    params.append_pair("traceId", trace);
                }
                Scope::Detail { trace, id, .. } => {
                    let filter =
                        json!([{"type":"string", "column":"id", "operator":"=", "value":id}]);
                    params
                        .append_pair("traceId", trace)
                        .append_pair("filter", &filter.to_string());
                }
            }
        }
        let mut response = self
            .http
            .get(url)
            .basic_auth(&self.public_key, Some(&self.secret_key))
            .send()
            .await
            .map_err(|error| connection_error(&error))?;
        match response.status() {
            StatusCode::OK => (),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err(unavailable("Langfuse rejected the node credentials"));
            }
            StatusCode::TOO_MANY_REQUESTS => {
                return Err(NodeError::new(
                    Kind::LimitExceeded,
                    "Langfuse rate limit reached",
                ));
            }
            StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT => return Err(timed_out()),
            _ => return Err(unavailable("Langfuse request failed")),
        }
        if response
            .content_length()
            .is_some_and(|len| len > MAX_BODY_BYTES as u64)
        {
            return Err(oversized());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| connection_error(&error))?
        {
            if chunk.len() > MAX_BODY_BYTES - bytes.len() {
                return Err(oversized());
            }
            bytes.extend_from_slice(&chunk);
        }
        let page: UpstreamPage = serde_json::from_slice(&bytes).map_err(|_| malformed())?;
        if page.data.len() > limit
            || page
                .meta
                .cursor
                .as_deref()
                .is_some_and(|token| !valid_token(token, MAX_CURSOR_BYTES) || Some(token) == cursor)
        {
            return Err(malformed());
        }
        for row in &page.data {
            scope.verify(row)?;
            if row.project_id != page.data[0].project_id {
                return Err(malformed());
            }
        }
        Ok(page)
    }
}

#[derive(Clone, Copy)]
enum Scope<'a> {
    Roots {
        session: &'a str,
        trace: Option<&'a str>,
    },
    Trace {
        trace: &'a str,
        project: &'a str,
    },
    Detail {
        trace: &'a str,
        project: &'a str,
        id: &'a str,
    },
}

impl Scope<'_> {
    fn verify(self, row: &Observation) -> Result<(), NodeError> {
        if ![&row.id, &row.trace_id, &row.project_id]
            .into_iter()
            .all(|id| valid_token(id, MAX_ID_BYTES))
        {
            return Err(malformed());
        }
        let verified = match self {
            Self::Roots { session, trace } => {
                row.session_id.as_deref() == Some(session)
                    && row.is_root == Some(true)
                    && trace.is_none_or(|trace| row.trace_id == trace)
            }
            Self::Trace { trace, project } => row.trace_id == trace && row.project_id == project,
            Self::Detail { trace, project, id } => {
                row.trace_id == trace && row.project_id == project && row.id == id
            }
        };
        if !verified {
            return Err(malformed());
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct UpstreamPage {
    data: Vec<Observation>,
    meta: UpstreamMeta,
}

#[derive(Deserialize)]
struct UpstreamMeta {
    cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Observation {
    id: String,
    trace_id: String,
    project_id: String,
    session_id: Option<String>,
    #[serde(rename = "isRootObservation")]
    is_root: Option<bool>,
    parent_observation_id: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    name: Option<String>,
    trace_name: Option<String>,
    start_time: String,
    end_time: Option<String>,
    completion_start_time: Option<String>,
    level: Option<String>,
    status_message: Option<String>,
    model: Option<String>,
    input_usage: Option<u64>,
    output_usage: Option<u64>,
    total_usage: Option<u64>,
    usage_details: Option<UsageDetails>,
    total_cost: Option<f64>,
    input: Option<Value>,
    output: Option<Value>,
    metadata: Option<Value>,
}

#[derive(Default, Deserialize)]
struct UsageDetails {
    input: Option<u64>,
    output: Option<u64>,
    total: Option<u64>,
}

impl Observation {
    fn into_row(self, detail: bool) -> Result<LangfuseRow, NodeError> {
        let usage = self.usage_details.unwrap_or_default();
        let parent = self.parent_observation_id.filter(|id| !id.is_empty());
        if parent
            .as_deref()
            .is_some_and(|id| !valid_token(id, MAX_ID_BYTES))
        {
            return Err(malformed());
        }
        Ok(LangfuseRow {
            id: self.id,
            trace_id: self.trace_id,
            parent_observation_id: parent,
            observation_type: clip(self.kind, 48).text,
            name: summary_text(self.name, 144),
            trace_name: summary_text(self.trace_name, 144),
            start_time: checked_time(self.start_time)?,
            end_time: self.end_time.map(checked_time).transpose()?,
            completion_start_time: self.completion_start_time.map(checked_time).transpose()?,
            level: summary_text(self.level, 24),
            status_message: summary_text(self.status_message, 256),
            model: summary_text(self.model, 128),
            input_usage: self.input_usage.or(usage.input),
            output_usage: self.output_usage.or(usage.output),
            total_usage: self.total_usage.or(usage.total),
            total_cost: self.total_cost,
            input: if detail {
                self.input.map(preview)
            } else {
                None
            },
            output: if detail {
                self.output.map(preview)
            } else {
                None
            },
            metadata: if detail {
                self.metadata.map(preview)
            } else {
                None
            },
        })
    }
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain("localhost")) => true,
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        _ => false,
    }
}

fn valid_token(value: &str, max_bytes: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max_bytes && !value.chars().any(char::is_control)
}

fn check_id(id: &str) -> Result<(), NodeError> {
    if valid_token(id, MAX_ID_BYTES) {
        Ok(())
    } else {
        Err(NodeError::new(
            Kind::InvalidInput,
            "invalid Langfuse identifier",
        ))
    }
}

fn checked_time(value: String) -> Result<String, NodeError> {
    if value.len() <= 40 && OffsetDateTime::parse(&value, &Rfc3339).is_ok() {
        Ok(value)
    } else {
        Err(malformed())
    }
}

fn preview(value: Value) -> LangfusePreview {
    let text = match value {
        Value::String(text) => text,
        value => value.to_string(),
    };
    clip(text, MAX_PREVIEW_JSON_BYTES)
}

fn summary_text(value: Option<String>, budget: usize) -> Option<String> {
    value.map(|value| clip(value, budget).text)
}

// Count JSON escape bytes so the page remains bounded on the bridge wire.
fn clip(mut text: String, budget: usize) -> LangfusePreview {
    let mut bytes = 0;
    for (index, ch) in text.char_indices() {
        bytes += match ch {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            '\u{0}'..='\u{1f}' => 6,
            _ => ch.len_utf8(),
        };
        if bytes > budget {
            text.truncate(index);
            return LangfusePreview {
                text,
                truncated: true,
            };
        }
    }
    LangfusePreview {
        text,
        truncated: false,
    }
}

fn unavailable(message: &'static str) -> NodeError {
    NodeError::new(Kind::Unavailable, message)
}

fn malformed() -> NodeError {
    unavailable("Langfuse returned an invalid response")
}

fn oversized() -> NodeError {
    unavailable("Langfuse response exceeded the node size limit")
}

fn invalid_config() -> NodeError {
    unavailable("Langfuse node configuration is invalid")
}

fn timed_out() -> NodeError {
    NodeError::new(Kind::Timeout, "Langfuse request timed out")
}

fn connection_error(error: &reqwest::Error) -> NodeError {
    if error.is_timeout() {
        timed_out()
    } else {
        unavailable("Langfuse connection failed")
    }
}
