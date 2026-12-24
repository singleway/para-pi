//! Tool-free, bounded, private model streams. Only approved desktop clients may start them.
mod sse;
use super::{
    LocalWorkspace, Target, WorkspaceError, conflict, id_ok, invalid, project_definition, snapshot,
    target,
};
use crate::provider_probe::{MAX_MODEL_COST_PER_MILLION, credential_header, endpoint};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use work_node_api::api::{ModelStreamRequest as Request, ProviderApi};

#[derive(Default)]
pub(crate) struct Streams(Mutex<HashMap<String, Entry>>);
struct Entry {
    project: String,
    accessed: Instant,
    output: Arc<Mutex<Output>>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Entry {
    fn drop(&mut self) {
        self.task.abort();
    }
}
struct Output {
    text: String,
    done: bool,
    error: Option<&'static str>,
    usage: Value,
    alive: Instant,
}
#[derive(Clone, Copy)]
struct Budget {
    output: u64,
    total: u64,
    cost: Option<u64>,
    rates: Option<(u64, u64)>,
}

fn price(raw: &Value) -> Option<(u64, u64)> {
    let rate = |name: &str| {
        let value = raw[name].as_f64()?;
        if !(0.0..=MAX_MODEL_COST_PER_MILLION).contains(&value) {
            return None;
        }
        // Millionths of a dollar per million tokens, rounded up.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Some((value * 1_000_000.0).ceil() as u64)
    };
    Some((rate("input")?, rate("output")?))
}
impl Budget {
    fn charge(&self, input: u64, output: u64) -> Option<u64> {
        let (a, b) = self.rates?;
        input
            .checked_mul(a)?
            .checked_add(output.checked_mul(b)?)
            .map(|n| n.div_ceil(1_000_000))
    }
    fn check(&self, input: u64, output: u64) -> bool {
        output <= self.output
            && input.saturating_add(output) <= self.total
            && self
                .cost
                .is_none_or(|limit| self.charge(input, output).is_some_and(|n| n <= limit))
    }
}

impl LocalWorkspace {
    /// # Errors
    /// Reject unknown models, unsupported provider settings, exhausted budgets and stale stream IDs.
    pub async fn model_stream(
        &self,
        project: &str,
        request: Request,
    ) -> Result<Value, WorkspaceError> {
        self.project_root(project)?;
        let streams = &self.inner.model_streams;
        if let Request::Start {
            model,
            revision,
            prompt,
            max_output_tokens,
            max_total_tokens,
            max_cost_micros,
        } = request
        {
            if !id_ok(&model.provider)
                || model.id.len() > 192
                || prompt.len() > 8192
                || prompt.trim().is_empty()
                || !(1..=8192).contains(&max_output_tokens)
                || max_total_tokens > 128_000
            {
                return Err(invalid("Invalid generation request"));
            }
            let (target, budget, model) = self
                .provider_io(move |store| {
                    let current = snapshot(store)?;
                    if current.revision != revision {
                        return Err(conflict("Provider configuration changed"));
                    }
                    let raw = &current.models["providers"][&model.provider];
                    let definition =
                        project_definition(&model.provider, raw, &current.auth[&model.provider])
                            .ok_or_else(|| invalid("Unsupported provider"))?;
                    let item = definition
                        .models
                        .iter()
                        .find(|m| m.id == model.id)
                        .ok_or_else(|| invalid("Unknown saved model"))?;
                    let entry = raw["models"]
                        .as_array()
                        .and_then(|models| models.iter().find(|m| m["id"] == model.id))
                        .ok_or_else(|| invalid("Missing model"))?;
                    if item.max_tokens.is_some_and(|max| max_output_tokens > max)
                        || item
                            .context_window
                            .is_some_and(|window| max_total_tokens > window)
                        || !entry["headers"].is_null()
                    {
                        return Err(invalid("Unsupported model limits or headers"));
                    }
                    let budget = Budget {
                        output: max_output_tokens,
                        total: max_total_tokens,
                        cost: max_cost_micros,
                        rates: price(&entry["cost"]),
                    };
                    if !budget.check(
                        max_total_tokens.saturating_sub(max_output_tokens),
                        max_output_tokens,
                    ) || max_cost_micros.is_some_and(|limit| {
                        budget.charge(max_total_tokens, 0).is_none_or(|n| n > limit)
                    }) {
                        return Err(invalid("Cost budget exceeded or prices unavailable"));
                    }
                    let provider = target(&current, raw, definition).map_err(invalid)?;
                    Ok((provider, budget, model.id))
                })
                .await?;
            if !budget.check(prompt.len() as u64 + 256, budget.output) {
                return Err(invalid("Input or output exceeds budget"));
            }
            return streams.start(project, target, model, prompt, budget);
        }
        streams.control(project, request)
    }
}
impl Streams {
    fn control(&self, project: &str, request: Request) -> Result<Value, WorkspaceError> {
        let mut map = self.lock()?;
        let (id, offset) = match request {
            Request::Read { stream, offset } => (stream, Some(offset)),
            Request::Cancel { stream } => (stream, None),
            Request::Start { .. } => unreachable!(),
        };
        let entry = map
            .get_mut(&id)
            .filter(|entry| entry.project == project)
            .ok_or_else(|| invalid("Unknown model stream"))?;
        let Some(offset) = offset else {
            map.remove(&id);
            return Ok(json!({"cancelled":true}));
        };
        entry.accessed = Instant::now();
        let mut state = entry.output.lock().map_err(|_| invalid("Stream closed"))?;
        state.alive = entry.accessed;
        let rest = state
            .text
            .get(offset..)
            .ok_or_else(|| invalid("Invalid stream cursor"))?;
        let mut end = rest.len().min(8192);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let done = state.done && end == rest.len();
        Ok(
            json!({"delta":&rest[..end],"offset":offset+end,"done":done,"error":state.error,"usage":state.usage}),
        )
    }

    fn start(
        &self,
        project: &str,
        target: Target,
        model: String,
        prompt: String,
        budget: Budget,
    ) -> Result<Value, WorkspaceError> {
        let mut bytes = [0u8; 24];
        getrandom::fill(&mut bytes).map_err(|_| invalid("Stream identity unavailable"))?;
        let id = bytes.map(|b| format!("{b:02x}")).concat();
        let mut map = self.lock()?;
        if map.len() >= 16 {
            return Err(conflict("Model stream limit"));
        }
        let output = Arc::new(Mutex::new(Output {
            text: String::new(),
            done: false,
            error: None,
            usage: Value::Null,
            alive: Instant::now(),
        }));
        let state = output.clone();
        let task = tokio::spawn(async move {
            let send = generate(target, model, prompt, budget, &state);
            let idle = async {
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    if state
                        .lock()
                        .map_or(true, |s| s.alive.elapsed() >= Duration::from_secs(10))
                    {
                        break;
                    }
                }
            };
            let result = tokio::select! {result=send=>result,()=idle=>Err("Stream expired")};
            if let Ok(mut value) = state.lock() {
                value.done = true;
                value.error = result.err();
            }
        });
        map.insert(
            id.clone(),
            Entry {
                project: project.to_string(),
                accessed: Instant::now(),
                output,
                task,
            },
        );
        Ok(json!({"stream":id}))
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, HashMap<String, Entry>>, WorkspaceError> {
        let mut map = self
            .0
            .lock()
            .map_err(|_| invalid("Model streams unavailable"))?;
        map.retain(|_, entry| entry.accessed.elapsed() < Duration::from_secs(30));
        Ok(map)
    }
}

async fn generate(
    mut target: Target,
    model: String,
    prompt: String,
    budget: Budget,
    state: &Mutex<Output>,
) -> Result<(), &'static str> {
    let api = target.definition.api;
    let messages = json!([{"role":"user","content":prompt}]);
    let (suffix, body) = match api {
        ProviderApi::OpenaiCompletions => (
            "chat/completions",
            json!({"model":model,"messages":messages,"max_completion_tokens":budget.output,"stream":true,"stream_options":{"include_usage":true}}),
        ),
        ProviderApi::OpenaiResponses => (
            "responses",
            json!({"model":model,"input":prompt,"max_output_tokens":budget.output,"stream":true,"store":false}),
        ),
        ProviderApi::AnthropicMessages => (
            "messages",
            json!({"model":model,"messages":messages,"max_tokens":budget.output,"stream":true}),
        ),
    };
    let url = endpoint(api, &target.definition.base_url, suffix)?;
    if url.scheme() != "https"
        && !matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
    {
        return Err("Remote provider must use HTTPS");
    }
    if api == ProviderApi::AnthropicMessages {
        target
            .headers
            .entry("anthropic-version")
            .or_insert(reqwest::header::HeaderValue::from_static("2023-06-01"));
    }
    if !target.key.is_empty() {
        let (name, value) = credential_header(api, &target.key, target.bearer)?;
        target.headers.insert(name, value);
        target.stored_secrets.push(target.key);
    }
    for header in target.headers.values().filter(|v| v.is_sensitive()) {
        if let Ok(s) = header.to_str() {
            let mut pieces = vec![];
            crate::provider_probe::collect_header_secrets(s, &mut pieces);
            target
                .stored_secrets
                .extend(pieces.into_iter().map(str::to_owned));
        }
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|_| "Provider unavailable")?;
    let response = client
        .post(url)
        .headers(target.headers)
        .json(&body)
        .send()
        .await
        .map_err(|_| "Provider request failed")?;
    if !response.status().is_success() {
        return Err("Provider refused generation");
    }
    sse::consume(response, api, budget, state, &target.stored_secrets).await
}
