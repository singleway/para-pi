//! llm-gateway account login, encrypted local key storage, and model listing.
//!
//! The login endpoint and the OpenAI-compatible API base come from settings:
//! the `gateway` section of settings.json overrides the bundled
//! `PARA_PI_GATEWAY_*` defaults in `config/downloads.json`. The API key
//! returned by a successful login lives in the operating system credential
//! store, with a permission-restricted file fallback for platforms or
//! sessions where the keyring is unavailable.
//!
//! A successful login also registers the gateway as the node's default
//! provider so all model traffic flows through it. The provider id remains the
//! storage/wire token `llm-gateway`; the displayed provider name is the
//! fork's product label `WSCIF LLM`.

use gpui::{Context, Div, Entity, FontWeight, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputEvent, InputState};

use super::Shell;
use super::settings::Preferences;
use crate::data::Node;
use sha2::{Digest, Sha256};
use tokio::task::JoinHandle;
use work_core::api::{
    CredentialLocation, ProviderAction, ProviderApi, ProviderDefinition, ProviderModel,
    ProviderMutation,
};
use zeroize::Zeroizing;

/// The provider id stored in the node's model catalog. This is a wire token
/// for the user's llm-gateway service, not a ParaPi brand surface.
pub(super) const PROVIDER_ID: &str = "llm-gateway";

/// Display name for the gateway provider in settings and model pickers.
pub(super) const PROVIDER_NAME: &str = "WSCIF LLM";

/// Fork design decision: users do not configure model providers themselves.
/// After the gateway login gate every model comes from the llm-gateway
/// provider, so the provider-management surface (add provider, definition
/// editor, subscription sign-in, credentials, remove, model edit) is hidden
/// and the model page is read-only. What stays interactive: the gateway
/// card's Log Out and the global default-model selection (choosing among the
/// provided models is "using", not "configuring"). Set to `true` to restore
/// the upstream provider-management UI.
pub(super) const PROVIDER_MANAGEMENT_VISIBLE: bool = false;

/// Compile-time allowlist and default model for the gateway.
///
/// The backend may return any set of model names; only those whose id matches
/// (case-insensitively) an entry in `allowed_models` are shown and usable.
/// The `default_model` must also appear in the backend's response (after
/// filtering); if it does not, login fails. Edit
/// `apps/work-desktop/gateway-models.json` and recompile to change the list.
#[derive(serde::Deserialize)]
struct GatewayModelConfig {
    allowed_models: Vec<String>,
    default_model: String,
}

/// Parsed once at first use from the compile-time embedded JSON.
static MODEL_CONFIG: std::sync::LazyLock<GatewayModelConfig> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("../gateway-models.json"))
        .expect("gateway-models.json must be valid JSON with allowed_models and default_model")
});

/// One model reported by the gateway `GET /v1/models` endpoint.
///
/// `id` is the external name users may address; capability metadata is
/// optional (older gateways omit it). `default_thinking_mode` is the
/// gateway-declared default strength for when the client has no explicit
/// selection (rpi would otherwise clamp a declared list to its first item).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GatewayModel {
    pub(super) id: String,
    pub(super) context_length: Option<u64>,
    pub(super) thinking_modes: Vec<String>,
    pub(super) default_thinking_mode: Option<String>,
    pub(super) input_modalities: Vec<String>,
    pub(super) max_output_tokens: Option<u64>,
    /// Normalized rpi `model.cost` wire object (`input`/`output` required,
    /// `cacheRead`/`cacheWrite` default 0); `None` when absent/invalid.
    pub(super) cost: Option<serde_json::Value>,
}

/// Normalize a gateway `input_modalities` array to the canonical rpi/node
/// values (`text`/`image`), dropping unknown/blank/duplicate entries.
fn normalize_input_modalities(raw: &serde_json::Value) -> Vec<String> {
    let mut modes: Vec<String> = Vec::new();
    let Some(items) = raw.as_array() else {
        return modes;
    };
    for item in items.iter() {
        let Some(mode) = item.as_str() else {
            continue;
        };
        let trimmed = mode.trim();
        let canonical = if trimmed.eq_ignore_ascii_case("text") {
            Some("text")
        } else if trimmed.eq_ignore_ascii_case("image") {
            Some("image")
        } else {
            None
        };
        let Some(kind) = canonical else {
            continue;
        };
        if !modes.iter().any(|existing| existing == kind) {
            modes.push(kind.to_owned());
        }
    }
    modes
}

/// Upper bound for a per-million-token model cost rate (USD), mirroring the
/// node's `provider_probe::MAX_MODEL_COST_PER_MILLION` / llm-gateway's
/// `cost_*_per_million` validation.
const MAX_MODEL_COST_PER_MILLION: f64 = 1_000_000.0;

/// Parse a gateway `cost` object into the rpi wire shape (USD per million
/// tokens). `input`/`output` must be numeric in [0, MAX_MODEL_COST_PER_MILLION];
/// cache rates default to 0; invalid shapes are ignored (`None`) so a malformed
/// optional field never blocks login.
fn gateway_cost_rate(value: &serde_json::Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|rate| rate.is_finite() && (0.0..=MAX_MODEL_COST_PER_MILLION).contains(rate))
}

fn parse_gateway_cost(raw: &serde_json::Value) -> Option<serde_json::Value> {
    let _ = raw.as_object()?;
    let input = gateway_cost_rate(&raw["input"])?;
    let output = gateway_cost_rate(&raw["output"])?;
    let cache_read = if raw.get("cacheRead").is_none() {
        Some(0.0)
    } else {
        gateway_cost_rate(&raw["cacheRead"])
    };
    let cache_read_rate = cache_read?;
    let cache_write = if raw.get("cacheWrite").is_none() {
        Some(0.0)
    } else {
        gateway_cost_rate(&raw["cacheWrite"])
    };
    let cache_write_rate = cache_write?;
    Some(serde_json::json!({
        "input": input,
        "output": output,
        "cacheRead": cache_read_rate,
        "cacheWrite": cache_write_rate,
    }))
}

/// Canonical rpi ThinkingLevel order (ascending effort).
fn thinking_order() -> Vec<String> {
    vec![
        "off".to_owned(),
        "minimal".to_owned(),
        "low".to_owned(),
        "medium".to_owned(),
        "high".to_owned(),
        "xhigh".to_owned(),
        "max".to_owned(),
    ]
}

/// Sort the advertised thinking levels ascending in rpi's canonical
/// ThinkingLevel order; unknown provider labels follow in their original
/// order.
fn sort_thinking_modes(modes: &[String]) -> Vec<String> {
    let order = thinking_order();
    let mut ordered: Vec<String> = Vec::new();
    for known in &order {
        for mode in modes {
            if mode == known && !ordered.iter().any(|existing| existing == mode) {
                ordered.push(mode.clone());
            }
        }
    }
    for mode in modes {
        if !order.iter().any(|known| known == mode)
            && !ordered.iter().any(|existing| existing == mode)
        {
            ordered.push(mode.clone());
        }
    }
    ordered
}

/// Filter `models` to only those whose id case-insensitively matches an entry
/// in the compile-time allowlist, preserving the original order and casing of
/// the backend response. Returns `None` when the filtered list would be empty
/// (login should fail) or when the configured default is absent.
fn filter_models(models: &[GatewayModel]) -> Result<Vec<GatewayModel>, LoginError> {
    let config = &MODEL_CONFIG;
    let allowed: Vec<&str> = config.allowed_models.iter().map(|s| s.as_str()).collect();
    let filtered: Vec<GatewayModel> = models
        .iter()
        .filter(|model| allowed.iter().any(|a| a.eq_ignore_ascii_case(&model.id)))
        .cloned()
        .collect();
    if filtered.is_empty() {
        return Err(LoginError::NoAllowedModels);
    }
    let default_present = filtered
        .iter()
        .any(|model| model.id.eq_ignore_ascii_case(&config.default_model));
    if !default_present {
        return Err(LoginError::DefaultModelMissing);
    }
    Ok(filtered)
}

/// The configured default model id (from the compile-time config).
fn configured_default_model() -> String {
    MODEL_CONFIG.default_model.clone()
}

/// The default thinking mode advertised for the configured default model,
/// or `None` when the gateway did not advertise one.
fn default_thinking_level(models: &[GatewayModel]) -> Option<String> {
    models
        .iter()
        .find(|model| model.id.eq_ignore_ascii_case(&configured_default_model()))
        .and_then(|model| model.default_thinking_mode.clone())
}

/// A logged-in gateway account: the user id and its stable API key.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct GatewayAccount {
    pub(super) id: String,
    pub(super) api_key: Zeroizing<String>,
}

// Deliberately manual: the key must not leak into assertion output or logs.
impl std::fmt::Debug for GatewayAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayAccount")
            .field("id", &self.id)
            .field("api_key", &"[redacted]")
            .finish()
    }
}

/// Why a login attempt failed. The UI localizes each variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LoginError {
    /// The form was submitted without both fields.
    EmptyForm,
    /// The gateway could not be reached.
    Network,
    /// The login path itself demanded a key (401): an older gateway build or
    /// a front proxy that has not whitelisted `POST /v1/login`.
    Unauthorized,
    /// The id/password pair was rejected (403).
    Forbidden,
    /// The one-time proof-of-work challenge was missing/invalid/expired, or
    /// solving it could not complete in time.
    ProofOfWork,
    /// The gateway backend is down (503), e.g. the user or key store.
    Unavailable,
    /// The issued key could not be persisted.
    Storage,
    /// The key was saved but the provider registration failed.
    Registration,
    /// The gateway returned models but none matched the compile-time allowlist.
    NoAllowedModels,
    /// The configured default model is not among the gateway's returned models.
    DefaultModelMissing,
    /// An unexpected response shape or status.
    Invalid,
}

/// Why a model listing failed. The UI localizes each variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModelsError {
    /// The gateway could not be reached.
    Network,
    /// The stored key was rejected (401); the user must log in again.
    Unauthorized,
    /// An unexpected response shape or status.
    Invalid,
}

/// Localized (chinese, english) text for a login failure.
pub(super) fn login_error_text(error: LoginError) -> (&'static str, &'static str) {
    match error {
        LoginError::EmptyForm => ("请输入账号和密码。", "Enter your account and password."),
        LoginError::Network => (
            "无法连接登录服务器，请检查网络后重试。",
            "Cannot reach the login server. Check your network and retry.",
        ),
        LoginError::Unauthorized => (
            "登录端点拒绝了请求（401）：联邦网关可能是旧版本，或前置 WAF 未放行 POST /v1/login。",
            "The login endpoint demanded a key (401): the gateway may be an older build, or its WAF has not whitelisted POST /v1/login.",
        ),
        LoginError::Forbidden => ("账号或密码错误。", "Incorrect account or password."),
        LoginError::ProofOfWork => (
            "联邦网关工作量验证失败，请重新登录。",
            "The gateway proof-of-work check failed. Try signing in again.",
        ),
        LoginError::Unavailable => (
            "联邦网关服务暂时不可用（503），请稍后重试。",
            "The gateway service is temporarily unavailable (503). Try again later.",
        ),
        LoginError::Storage => (
            "登录成功，但凭据未能保存。请检查系统钥匙串后重试。",
            "Signed in, but the credential could not be saved. Check the system keychain and retry.",
        ),
        LoginError::Registration => (
            "登录成功，但服务商注册失败，请重试。",
            "Signed in, but the provider could not be registered. Retry.",
        ),
        LoginError::NoAllowedModels => (
            "联邦网关未提供可用模型（均不在允许列表中），请联系管理员。",
            "The gateway returned no usable models (none are in the allowed list). Contact your administrator.",
        ),
        LoginError::DefaultModelMissing => (
            "联邦网关未提供配置的默认模型，请联系管理员。",
            "The gateway does not provide the configured default model. Contact your administrator.",
        ),
        LoginError::Invalid => (
            "联邦网关返回了异常响应，请重试。",
            "The gateway returned an unexpected response. Retry.",
        ),
    }
}

const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
/// `GET /v1/login/challenge` algorithm identifier from llm-gateway.
const LOGIN_POW_ALGORITHM: &str = "sha256-leading-zero-hex";
/// llm-gateway validates `login_pow.difficulty` in [1, 16]; reject values
/// outside that protocol range instead of trying to solve them.
const MAX_LOGIN_POW_DIFFICULTY: u32 = 16;
/// Local safety cap for a pathological challenge; production difficulty 4 is
/// ~65k hashes and normally completes in well under a second.
const LOGIN_POW_SOLVE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

fn http_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder().timeout(REQUEST_TIMEOUT).build()
}

#[derive(serde::Deserialize)]
struct LoginChallengePayload {
    challenge: String,
    difficulty: u32,
    algorithm: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LoginChallenge {
    challenge: String,
    difficulty: u32,
}

fn login_challenge_url(login_url: &str) -> String {
    format!("{}/challenge", login_url.trim_end_matches('/'))
}

/// SHA-256 hex digest of `challenge + nonce` (UTF-8 bytes, no separator),
/// matching llm-gateway's `pow_digest_hex` byte-for-byte.
fn pow_digest_hex(challenge: &str, nonce: &str) -> String {
    let input = format!("{}{}", challenge, nonce);
    format!("{:x}", Sha256::digest(input.as_bytes()))
}

/// Whether `sha256(challenge + nonce)` starts with `difficulty` hex `'0'`s.
fn pow_valid(challenge: &str, nonce: &str, difficulty: u32) -> bool {
    let digest = pow_digest_hex(challenge, nonce);
    let bytes = digest.as_bytes();
    let count: usize = difficulty as usize;
    for byte in bytes.iter().take(count) {
        if *byte != b'0' {
            return false;
        }
    }
    true
}

/// Find the first decimal nonce satisfying the leading-zero hex target, with a
/// local time cap so a misconfigured/impossible difficulty cannot hang login.
fn solve_login_pow(
    challenge: &str,
    difficulty: u32,
    timeout: std::time::Duration,
) -> Result<String, LoginError> {
    let started = std::time::Instant::now();
    let mut nonce: u64 = 0;
    loop {
        if started.elapsed() >= timeout {
            return Err(LoginError::ProofOfWork);
        }
        let candidate = format!("{}", nonce);
        if pow_valid(challenge, &candidate, difficulty) {
            return Ok(candidate);
        }
        nonce += 1;
    }
}

async fn fetch_login_challenge(login_url: &str) -> Result<LoginChallenge, LoginError> {
    let url = login_challenge_url(login_url);
    let response = http_client()
        .map_err(|_| LoginError::Invalid)?
        .get(url)
        .send()
        .await
        .map_err(|_| LoginError::Network)?;
    let status = response.status().as_u16();
    let body = response.bytes().await.map_err(|_| LoginError::Network)?;
    parse_login_challenge(status, body.as_ref())
}

fn parse_login_challenge(status: u16, body: &[u8]) -> Result<LoginChallenge, LoginError> {
    match status {
        200 => {}
        401 => return Err(LoginError::Unauthorized),
        503 => return Err(LoginError::Unavailable),
        _ => return Err(LoginError::Invalid),
    }
    let payload: LoginChallengePayload =
        serde_json::from_slice::<LoginChallengePayload>(body).map_err(|_| LoginError::Invalid)?;
    if payload.algorithm != LOGIN_POW_ALGORITHM
        || payload.challenge.trim().is_empty()
        || payload.difficulty < 1
        || payload.difficulty > MAX_LOGIN_POW_DIFFICULTY
    {
        return Err(LoginError::Invalid);
    }
    Ok(LoginChallenge {
        challenge: payload.challenge.to_owned(),
        difficulty: payload.difficulty,
    })
}

/// Fetch a fresh one-time proof-of-work challenge, solve it, then POST the
/// credentials plus `challenge`/`nonce` to the login endpoint and return the
/// issued key. llm-gateway consumes each challenge on first verification, so
/// every attempt fetches a new challenge.
pub(super) async fn login(
    login_url: &str,
    id: &str,
    password: &str,
) -> Result<GatewayAccount, LoginError> {
    let challenge = match fetch_login_challenge(login_url).await {
        Ok(challenge) => challenge,
        Err(error) => return Err(error),
    };
    let nonce = match solve_login_pow(
        &challenge.challenge,
        challenge.difficulty,
        LOGIN_POW_SOLVE_TIMEOUT,
    ) {
        Ok(nonce) => nonce,
        Err(error) => return Err(error),
    };
    let response = http_client()
        .map_err(|_| LoginError::Invalid)?
        .post(login_url)
        .json(&serde_json::json!({
            "id": id,
            "password": password,
            "challenge": challenge.challenge.clone(),
            "nonce": nonce.clone(),
        }))
        .send()
        .await
        .map_err(|_| LoginError::Network)?;
    let status = response.status().as_u16();
    let body = response.bytes().await.map_err(|_| LoginError::Network)?;
    parse_login_response(status, body.as_ref())
}

fn parse_login_response(status: u16, body: &[u8]) -> Result<GatewayAccount, LoginError> {
    match status {
        200 => {}
        400 => return Err(LoginError::ProofOfWork),
        401 => return Err(LoginError::Unauthorized),
        403 => return Err(LoginError::Forbidden),
        503 => return Err(LoginError::Unavailable),
        _ => return Err(LoginError::Invalid),
    }
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| LoginError::Invalid)?;
    let id = value["id"]
        .as_str()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or(LoginError::Invalid)?;
    let api_key = value["api_key"]
        .as_str()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .ok_or(LoginError::Invalid)?;
    Ok(GatewayAccount {
        id: id.to_owned(),
        api_key: Zeroizing::new(api_key.to_owned()),
    })
}

/// GET the OpenAI-compatible model list with the bearer key.
pub(super) async fn fetch_models(
    base_url: &str,
    api_key: &str,
) -> Result<Vec<GatewayModel>, ModelsError> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let response = http_client()
        .map_err(|_| ModelsError::Invalid)?
        .get(url)
        .bearer_auth(api_key)
        .send()
        .await
        .map_err(|_| ModelsError::Network)?;
    let status = response.status().as_u16();
    let body = response.bytes().await.map_err(|_| ModelsError::Network)?;
    parse_models_response(status, body.as_ref())
}

fn parse_models_response(status: u16, body: &[u8]) -> Result<Vec<GatewayModel>, ModelsError> {
    match status {
        200 => {}
        401 => return Err(ModelsError::Unauthorized),
        _ => return Err(ModelsError::Invalid),
    }
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| ModelsError::Invalid)?;
    let data = value["data"].as_array().ok_or(ModelsError::Invalid)?;
    let mut models: Vec<GatewayModel> = Vec::new();
    for item in data {
        let id = item["id"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or(ModelsError::Invalid)?;
        if models.iter().any(|existing| existing.id == id) {
            continue;
        }
        let context_length = item["top_provider"]["context_length"]
            .as_u64()
            .filter(|length| *length >= 1);
        let mut thinking_modes: Vec<String> = Vec::new();
        if let Some(advertised) = item["thinking_modes"].as_array() {
            for raw_mode in advertised {
                if let Some(mode) = raw_mode.as_str() {
                    let trimmed = mode.trim();
                    if !trimmed.is_empty()
                        && !thinking_modes.iter().any(|existing| existing == trimmed)
                    {
                        thinking_modes.push(trimmed.to_owned());
                    }
                }
            }
        }
        let default_thinking_mode = item["default_thinking_mode"]
            .as_str()
            .map(str::trim)
            .filter(|mode| !mode.is_empty())
            .map(str::to_owned);
        let input_modalities = normalize_input_modalities(&item["input_modalities"]);
        let max_output_tokens = item["max_output_tokens"]
            .as_u64()
            .filter(|value| *value >= 1)
            .filter(|value| context_length.is_none_or(|window| *value <= window));
        let cost = parse_gateway_cost(&item["cost"]);
        models.push(GatewayModel {
            id: id.to_owned(),
            context_length,
            thinking_modes,
            default_thinking_mode,
            input_modalities,
            max_output_tokens,
            cost,
        });
    }
    Ok(models)
}

/// Capability mapping for one advertised model's thinking modes: `None` when
/// the gateway advertises none, otherwise the sorted ascending list.
fn thinking_level_capability(modes: &[String]) -> Option<Vec<String>> {
    if modes.is_empty() {
        return None;
    }
    Some(sort_thinking_modes(modes))
}

fn provider_model_input(modalities: &[String]) -> Option<Vec<String>> {
    if modalities.is_empty() {
        None
    } else {
        Some(modalities.to_vec())
    }
}

/// The gateway provider definition for the node catalog: OpenAI **Responses**
/// (`/v1/responses`), pointed at the configured base URL, carrying the models
/// the gateway just reported together with their advertised capabilities
/// (context window, reasoning support and sorted thinking levels).
///
/// The Responses path is what lets rpi send the session-affinity
/// `prompt_cache_key` (= session id) on every request without an rpi change;
/// the gateway translates the Responses body to its Chat Completions backends.
fn provider_definition(base_url: &str, models: &[GatewayModel]) -> ProviderDefinition {
    ProviderDefinition {
        id: PROVIDER_ID.to_owned(),
        name: PROVIDER_NAME.to_owned(),
        api: ProviderApi::OpenaiResponses,
        base_url: base_url.to_owned(),
        models: models
            .iter()
            .map(|model| ProviderModel {
                id: model.id.clone(),
                name: String::new(),
                reasoning: Some(
                    model
                        .thinking_modes
                        .iter()
                        .any(|mode| !mode.eq_ignore_ascii_case("off")),
                ),
                supported_thinking_levels: thinking_level_capability(&model.thinking_modes),
                input: provider_model_input(&model.input_modalities),
                context_window: model.context_length,
                max_tokens: model.max_output_tokens,
                cost: model.cost.clone(),
            })
            .collect(),
    }
}

/// Schedule the whole login flow inside the node's Tokio runtime. Request
/// timeouts in `reqwest` schedule `tokio::time::sleep`, which panics with
/// "there is no reactor running" when called from a GPUI callback thread;
/// running the task on `node.provider_request_runtime()` keeps the HTTP and
/// provider RPC work inside a Tokio reactor and returns the result to the UI.
fn gateway_login_task(
    node: &Node,
    login_target: &str,
    id: &str,
    password: &str,
    base_target: &str,
) -> JoinHandle<Result<GatewayAccount, LoginError>> {
    let node_ref = node.clone();
    let runtime_owner = node.clone();
    let runtime = runtime_owner.provider_request_runtime();
    let login_url = login_target.to_owned();
    let user_id = id.to_owned();
    let secret = password.to_owned();
    let api_base = base_target.to_owned();
    runtime.spawn(async move {
        let account = login(&login_url, &user_id, &secret).await?;
        save_account(&account).map_err(|_| LoginError::Storage)?;
        register_provider(&node_ref, &account, &api_base).await?;
        Ok::<GatewayAccount, LoginError>(account)
    })
}

/// Register (or refresh) the gateway provider on the node and make the
/// configured default model the session default, with the gateway-declared
/// default thinking strength when one was advertised. The model list is
/// filtered against the compile-time allowlist in `gateway-models.json`; if
/// no models survive filtering or the configured default is absent, login
/// fails. Model listing failures downgrade to an empty definition — the
/// provider still routes traffic — while catalog or write failures fail the
/// whole step so the login can be retried.
pub(super) async fn register_provider(
    node: &Node,
    account: &GatewayAccount,
    base_url: &str,
) -> Result<(), LoginError> {
    let models = fetch_models(base_url, &account.api_key)
        .await
        .unwrap_or_default();
    // Apply the compile-time allowlist. If the backend returned models but
    // none match, or the configured default is missing, fail the login.
    let allowed = if models.is_empty() {
        // No models at all — provider still registers (routes traffic) but
        // no default is set. This is the "model listing failure" downgrade.
        Vec::new()
    } else {
        filter_models(&models)?
    };
    let Ok(Ok(catalog)) = node.read_provider_catalog().await else {
        return Err(LoginError::Registration);
    };
    let Ok(write) = node
        .mutate_provider(ProviderMutation {
            expected_revision: catalog.revision,
            action: ProviderAction::UpsertWithKey {
                definition: provider_definition(base_url, &allowed),
                key: account.api_key.to_string(),
            },
        })
        .await
    else {
        return Err(LoginError::Registration);
    };
    let receipt = write.receipt.ok_or(LoginError::Registration)?;
    if !allowed.is_empty() {
        let default_model = configured_default_model();
        let thinking_level = default_thinking_level(&allowed);
        let default = node
            .mutate_provider(ProviderMutation {
                expected_revision: receipt.catalog.revision,
                action: ProviderAction::SetDefaultModel {
                    id: PROVIDER_ID.to_owned(),
                    model: default_model,
                    thinking_level: thinking_level.clone(),
                },
            })
            .await;
        let Ok(default) = default else {
            return Err(LoginError::Registration);
        };
        if default.receipt.is_none() {
            return Err(LoginError::Registration);
        }
    }
    Ok(())
}

/// Best-effort removal of the gateway provider and its stored key after a
/// logout. Revision conflicts or a missing entry are ignored: the local
/// account is already forgotten, and a later login re-registers everything.
async fn cleanup_provider(node: &Node) {
    let Ok(Ok(catalog)) = node.read_provider_catalog().await else {
        return;
    };
    if !catalog.providers.iter().any(|p| p.id == PROVIDER_ID) {
        return;
    }
    let _ = node
        .mutate_provider(ProviderMutation {
            expected_revision: catalog.revision,
            action: ProviderAction::ClearCredential {
                id: PROVIDER_ID.to_owned(),
                location: CredentialLocation::Stored,
            },
        })
        .await;
    let Ok(Ok(catalog)) = node.read_provider_catalog().await else {
        return;
    };
    let _ = node
        .mutate_provider(ProviderMutation {
            expected_revision: catalog.revision,
            action: ProviderAction::RemoveConfig {
                id: PROVIDER_ID.to_owned(),
            },
        })
        .await;
}

/// Persisted account payload: `{"id": "...", "apiKey": "..."}`.
fn account_payload(id: &str, api_key: &str) -> String {
    serde_json::json!({ "id": id, "apiKey": api_key }).to_string()
}

fn account_from_payload(payload: &str) -> Option<GatewayAccount> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Entry {
        id: String,
        api_key: String,
    }
    let Entry { id, api_key } = serde_json::from_str(payload).ok()?;
    let id = id.trim();
    let api_key = api_key.trim();
    (!id.is_empty() && !api_key.is_empty()).then_some(GatewayAccount {
        id: id.to_owned(),
        api_key: Zeroizing::new(api_key.to_owned()),
    })
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
const SERVICE: &str = "org.wscif.ai.agent.parapi.gateway";

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
const ACCOUNT: &str = "account";

// The test build of `Panel::check` bypasses the credential store, so this
// read chain is unreachable under `cfg(test)`; the allow keeps the shared
// lint gate clean without touching production behavior.
#[cfg_attr(test, allow(dead_code))]
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn keyring_read() -> Option<GatewayAccount> {
    keyring::Entry::new(SERVICE, ACCOUNT)
        .ok()?
        .get_password()
        .ok()
        .and_then(|payload| account_from_payload(&payload))
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn keyring_write(account: &GatewayAccount) -> Result<(), ()> {
    keyring::Entry::new(SERVICE, ACCOUNT)
        .and_then(|entry| entry.set_password(&account_payload(&account.id, &account.api_key)))
        .map_err(|_| ())
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn keyring_forget() -> Result<(), ()> {
    match keyring::Entry::new(SERVICE, ACCOUNT).and_then(|entry| entry.delete_credential()) {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err(()),
    }
}

/// The permission-restricted fallback file next to the other desktop settings.
fn fallback_path() -> Option<std::path::PathBuf> {
    work_host::desktop_settings_path().map(|dir| dir.with_file_name("gateway-account.json"))
}

#[cfg_attr(test, allow(dead_code))]
fn file_read() -> Option<GatewayAccount> {
    let payload = std::fs::read_to_string(fallback_path()?).ok()?;
    account_from_payload(&payload)
}

fn file_write(account: &GatewayAccount) -> Result<(), ()> {
    let path = fallback_path().ok_or(())?;
    let payload = account_payload(&account.id, &account.api_key);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|_| ())?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write;
    let mut file = options.open(&path).map_err(|_| ())?;
    file.write_all(payload.as_bytes()).map_err(|_| ())?;
    file.flush().map_err(|_| ())
}

fn file_forget() -> Result<(), ()> {
    let Some(path) = fallback_path() else {
        return Ok(());
    };
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(()),
    }
}

/// The saved account when one exists: keyring first, restricted file second.
#[cfg_attr(test, allow(dead_code))]
pub(super) fn saved_account() -> Option<GatewayAccount> {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    if let Some(account) = keyring_read() {
        return Some(account);
    }
    file_read()
}

/// Persist the account in the keyring, falling back to the restricted file.
pub(super) fn save_account(account: &GatewayAccount) -> Result<(), ()> {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    if keyring_write(account).is_ok() {
        return Ok(());
    }
    file_write(account)
}

/// Remove every saved copy; a missing entry counts as success.
pub(super) fn forget_account() -> Result<(), ()> {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    let keyring = keyring_forget();
    let file = file_forget();
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    if keyring.is_err() {
        return Err(());
    }
    file
}

/// The configured login endpoint: settings override, then the bundled default.
pub(super) fn login_url(preferences: &Preferences) -> Result<String, String> {
    resolve_url(
        "PARA_PI_GATEWAY_LOGIN_URL",
        preferences.gateway.login_url.as_deref(),
    )
}

/// The configured OpenAI-compatible API base: settings override, then bundled.
pub(super) fn base_url(preferences: &Preferences) -> Result<String, String> {
    resolve_url(
        "PARA_PI_GATEWAY_BASE_URL",
        preferences.gateway.base_url.as_deref(),
    )
}

fn resolve_url(key: &str, user: Option<&str>) -> Result<String, String> {
    if let Some(user) = user.map(str::trim).filter(|value| !value.is_empty()) {
        return work_downloads::parse_url(key, user).map(|url| url.to_string());
    }
    work_downloads::bundled_url(key).map(|url| url.to_string())
}

/// Login-gate state owned by the Shell. The account is checked once at
/// construction (keyring existence only, no network validation per product
/// spec); the input entities are created lazily on the first gate render
/// because `InputState` needs a `Window`.
#[derive(Default)]
pub(super) struct Panel {
    account: Option<GatewayAccount>,
    submitting: bool,
    error: Option<LoginError>,
    id_input: Option<Entity<InputState>>,
    password_input: Option<Entity<InputState>>,
}

impl Panel {
    /// Startup check: a saved account passes the gate without contacting the
    /// gateway. Unit tests bypass the gate deterministically so UI tests do
    /// not depend on the machine's credential store.
    pub(super) fn check() -> Self {
        #[cfg(test)]
        let account = Some(GatewayAccount {
            id: "test".into(),
            api_key: Zeroizing::new("test-key".into()),
        });
        #[cfg(not(test))]
        let account = saved_account();
        Self {
            account,
            ..Default::default()
        }
    }

    pub(super) fn passed(&self) -> bool {
        self.account.is_some()
    }
}

/// True when the session's observed runtime provider is the gateway. The
/// 401 re-authentication hook uses this to route credential errors through
/// the login gate instead of the generic credential editor.
pub(super) fn observed_provider_is_gateway(runtime: Option<&work_client::RuntimeState>) -> bool {
    runtime.and_then(|runtime| runtime.provider.as_deref()) == Some(PROVIDER_ID)
}

fn gateway_gate_visible(passed: bool, node_connected: bool, startup_available: bool) -> bool {
    !passed && (node_connected || startup_available)
}

/// Localized login-gate subtitle. Kept in source so the exact wording is
/// covered by the unit test below.
fn gateway_gate_subtitle() -> (&'static str, &'static str) {
    (
        "使用世界脊髓损伤者基金会系统账号或联邦域账号登录",
        "Sign in with a World Spinal Cord Injury Foundation system account or a federated domain account.",
    )
}

impl Shell {
    /// True while the login gate must cover the workbench: no account yet and
    /// either a node is connected or startup is still automatically bringing
    /// up the local runtime. Showing the gate from the first frame avoids a
    /// workbench flash before login.
    pub(super) fn gateway_gate_active(&self) -> bool {
        gateway_gate_visible(
            self.gateway.passed(),
            self.node.is_some(),
            self.startup
                .as_ref()
                .is_some_and(|setup| setup.automatic_gate_available()),
        )
    }

    /// True when the current session runs against the gateway provider.
    pub(super) fn session_uses_gateway_provider(&self) -> bool {
        observed_provider_is_gateway(self.composer.config.observed.as_ref().map(|o| &o.runtime))
    }

    /// The fullscreen gate overlay. Rendered as the last workbench child so
    /// it covers every panel; `occlude` blocks pointer events underneath.
    pub(super) fn gateway_gate(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        let (subtitle_chinese, subtitle_english) = gateway_gate_subtitle();
        if self.gateway.id_input.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder(self.tr("账号", "Account")));
            input.update(cx, |input, cx| input.focus(window, cx));
            cx.subscribe_in(&input, window, |shell, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { secondary: false }) {
                    shell.gateway_login(cx);
                }
            })
            .detach();
            self.gateway.id_input = Some(input);
        }
        if self.gateway.password_input.is_none() {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(self.tr("密码", "Password"))
            });
            cx.subscribe_in(&input, window, |shell, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { secondary: false }) {
                    shell.gateway_login(cx);
                }
            })
            .detach();
            self.gateway.password_input = Some(input);
        }
        let submitting = self.gateway.submitting;
        // The gate can appear from the first startup frame before the local
        // node has finished connecting. Keep the form disabled until the
        // replacement shell has a node so early input is never discarded.
        let ready = self.node.is_some();
        let field = |label: &str, input: &Option<Entity<InputState>>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(self.text(label.to_owned(), 12.0, palette.muted))
                .child(input.as_ref().map_or_else(
                    || self.text("—", 13.0, palette.muted).into_any_element(),
                    |input| {
                        Input::new(input)
                            .disabled(submitting || !ready)
                            .into_any_element()
                    },
                ))
        };
        div()
            .id("gateway-gate")
            .debug_selector(|| "gateway-gate".to_owned())
            .absolute()
            .inset_0()
            .bg(palette.bg)
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .w(px(320.0))
                    .child(
                        self.text(crate::PRODUCT_NAME.to_owned(), 22.0, palette.text)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(self.text(
                        self.tr(subtitle_chinese, subtitle_english).to_owned(),
                        13.0,
                        palette.muted,
                    ))
                    .child(field(self.tr("账号", "Account"), &self.gateway.id_input))
                    .child(field(
                        self.tr("密码", "Password"),
                        &self.gateway.password_input,
                    ))
                    .when_some(self.gateway.error, |card, error| {
                        let (chinese, english) = login_error_text(error);
                        card.child(self.text(
                            self.tr(chinese, english).to_owned(),
                            12.0,
                            palette.danger,
                        ))
                    })
                    .child(
                        self.button("gateway-login", self.tr("登录", "Sign in"))
                            .when(submitting || !ready, |button| {
                                button.opacity(0.55).cursor_default()
                            })
                            .when(!submitting && ready, |button| {
                                button.on_click(cx.listener(|shell, _, _, cx| {
                                    shell.gateway_login(cx);
                                }))
                            }),
                    )
                    .child(self.button("gateway-quit", self.tr("退出", "Quit")).when(
                        !submitting,
                        |button| {
                            button.on_click(cx.listener(|_shell, _, _, cx| {
                                super::exit_guard::quit(cx);
                            }))
                        },
                    )),
            )
    }

    /// Submit the gate form: login, persist the key, register the provider,
    /// then lift the gate. Every failure keeps the gate up so the user can
    /// retry; all steps are idempotent (the gateway re-issues the same key).
    pub(super) fn gateway_login(&mut self, cx: &mut Context<Self>) {
        if self.gateway.submitting {
            return;
        }
        let read = |input: &Option<Entity<InputState>>| {
            input
                .as_ref()
                .map(|input| input.read(cx).value().to_string())
                .unwrap_or_default()
        };
        let id = read(&self.gateway.id_input).trim().to_owned();
        let password = read(&self.gateway.password_input);
        if id.is_empty() || password.is_empty() {
            self.gateway.error = Some(LoginError::EmptyForm);
            cx.notify();
            return;
        }
        let (Ok(login_target), Ok(base_target)) =
            (login_url(&self.preferences), base_url(&self.preferences))
        else {
            self.gateway.error = Some(LoginError::Invalid);
            cx.notify();
            return;
        };
        let Some(node) = self.node.clone() else {
            self.gateway.error = Some(LoginError::Unavailable);
            cx.notify();
            return;
        };
        self.gateway.submitting = true;
        self.gateway.error = None;
        cx.notify();
        let task = gateway_login_task(&node, &login_target, &id, &password, &base_target);
        cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(Ok(account)) => Ok(account),
                Ok(Err(error)) => Err(error),
                Err(_) => Err(LoginError::Network),
            };
            let _ = this.update(cx, |shell, cx| {
                shell.gateway.submitting = false;
                match result {
                    Ok(account) => {
                        shell.gateway.error = None;
                        shell.gateway.account = Some(account);
                    }
                    Err(error) => shell.gateway.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Forget the local account, clear the registered provider, and bring the
    /// gate back. Keyring removal failure keeps the session logged in.
    pub(super) fn gateway_logout(&mut self, cx: &mut Context<Self>) {
        // Test builds have no disposable remote node or credential store; keep
        // logout in memory so tests never touch real keyring/fallback files or
        // mutate a node's provider registry.
        if cfg!(test) {
            self.gateway.account = None;
            self.gateway.error = None;
            self.gateway.submitting = false;
            cx.notify();
            return;
        }
        if let Err(()) = forget_account() {
            self.show_workbench_notice(
                self.tr(
                    "无法清除已保存的登录凭据。",
                    "Could not clear the saved credential.",
                )
                .to_owned(),
                std::time::Duration::from_secs(6),
                cx,
            );
            return;
        }
        if let Some(node) = self.node.clone() {
            cx.spawn(async move |_this, _cx| {
                cleanup_provider(&node).await;
            })
            .detach();
        }
        self.gateway.account = None;
        self.gateway.error = None;
        self.gateway.submitting = false;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gateway_model(id: &str) -> GatewayModel {
        GatewayModel {
            id: id.to_owned(),
            context_length: None,
            thinking_modes: Vec::new(),
            default_thinking_mode: None,
            input_modalities: Vec::new(),
            max_output_tokens: None,
            cost: None,
        }
    }

    #[test]
    fn provider_management_is_hidden_by_fork_design() {
        // Fork design: users do not configure model providers themselves.
        // After the gateway login gate every model comes from the llm-gateway
        // provider, so the provider-management UI (add provider, definition
        // editor, subscription sign-in, credentials, remove, model edit) is
        // hidden and the model page stays read-only. What remains interactive:
        // the gateway card's Log Out and the global default-model / session
        // model selection (choosing among provided models is "using", not
        // "configuring"). Flipping this constant restores the upstream
        // provider-management UI.
        const {
            assert!(
                !PROVIDER_MANAGEMENT_VISIBLE,
                "fork design keeps the model page gateway read-only; set \
                 PROVIDER_MANAGEMENT_VISIBLE = true to restore provider management"
            );
        };
    }

    #[test]
    fn login_status_codes_map_to_variants() {
        let ok = br#"{"id":"alice","api_key":"sk-abc"}"#;
        assert_eq!(parse_login_response(200, ok).unwrap().id, "alice");
        assert_eq!(parse_login_response(400, ok), Err(LoginError::ProofOfWork));
        assert_eq!(parse_login_response(401, ok), Err(LoginError::Unauthorized));
        assert_eq!(parse_login_response(403, ok), Err(LoginError::Forbidden));
        assert_eq!(parse_login_response(503, ok), Err(LoginError::Unavailable));
        assert_eq!(parse_login_response(404, ok), Err(LoginError::Invalid));
        assert_eq!(parse_login_response(500, ok), Err(LoginError::Invalid));
    }

    #[test]
    fn login_challenge_url_points_at_the_issued_endpoint() {
        assert_eq!(
            login_challenge_url("https://gw.test/v1/login"),
            "https://gw.test/v1/login/challenge".to_owned()
        );
        assert_eq!(
            login_challenge_url("https://gw.test/v1/login/"),
            "https://gw.test/v1/login/challenge".to_owned()
        );
    }

    #[test]
    fn login_challenge_payload_must_match_the_gateway_protocol() {
        let valid =
            br#"{"challenge":"wscif-login-test","difficulty":4,"ttl_secs":300,"expires_at_ms":1,"algorithm":"sha256-leading-zero-hex"}"#;
        let challenge = parse_login_challenge(200, valid).unwrap();
        assert_eq!(challenge.challenge, "wscif-login-test");
        assert_eq!(challenge.difficulty, 4);
        assert_eq!(
            parse_login_challenge(200, br#"{"challenge":"abc","difficulty":4}"#),
            Err(LoginError::Invalid)
        );
        assert_eq!(
            parse_login_challenge(
                200,
                br#"{"challenge":"abc","difficulty":4,"algorithm":"sha256"}"#
            ),
            Err(LoginError::Invalid)
        );
        assert_eq!(
            parse_login_challenge(
                200,
                br#"{"challenge":" ","difficulty":4,"algorithm":"sha256-leading-zero-hex"}"#
            ),
            Err(LoginError::Invalid)
        );
        assert_eq!(
            parse_login_challenge(
                200,
                br#"{"challenge":"abc","difficulty":0,"algorithm":"sha256-leading-zero-hex"}"#
            ),
            Err(LoginError::Invalid)
        );
        assert_eq!(
            parse_login_challenge(
                200,
                br#"{"challenge":"abc","difficulty":17,"algorithm":"sha256-leading-zero-hex"}"#
            ),
            Err(LoginError::Invalid)
        );
        assert_eq!(
            parse_login_challenge(401, valid),
            Err(LoginError::Unauthorized)
        );
        assert_eq!(
            parse_login_challenge(503, valid),
            Err(LoginError::Unavailable)
        );
        assert_eq!(parse_login_challenge(404, valid), Err(LoginError::Invalid));
    }

    #[test]
    fn login_pow_hashes_and_solves_like_the_gateway() {
        assert_eq!(
            pow_digest_hex("abc", ""),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_owned()
        );
        assert_eq!(
            pow_digest_hex("abc", "0"),
            "56abfbd7d2ea606e667945422de5a368b8b0272b8f29081cb058b594dd7e3249".to_owned()
        );
        assert!(pow_valid("wscif-login-test", "11133", 3));
        assert!(!pow_valid("wscif-login-test", "0", 3));
        assert_eq!(
            solve_login_pow("wscif-login-test", 3, LOGIN_POW_SOLVE_TIMEOUT).unwrap(),
            "11133".to_owned()
        );
        assert_eq!(
            solve_login_pow("abc", 2, LOGIN_POW_SOLVE_TIMEOUT).unwrap(),
            "252".to_owned()
        );
        assert_eq!(
            solve_login_pow("wscif-login-test", 16, std::time::Duration::from_secs(0)),
            Err(LoginError::ProofOfWork)
        );
    }

    #[test]
    fn login_bodies_must_carry_both_fields() {
        assert!(matches!(
            parse_login_response(200, br#"{"id":"a"}"#),
            Err(LoginError::Invalid)
        ));
        assert!(matches!(
            parse_login_response(200, br#"{"id":"a","api_key":" "}"#),
            Err(LoginError::Invalid)
        ));
        assert!(matches!(
            parse_login_response(200, b"not json"),
            Err(LoginError::Invalid)
        ));
        let account = parse_login_response(200, br#"{"id":" a ","api_key":" sk-1 "}"#).unwrap();
        assert_eq!(account.id, "a");
        assert_eq!(&*account.api_key, "sk-1");
    }

    #[test]
    fn model_lists_keep_order_and_drop_duplicates() {
        let body = br#"{"object":"list","data":[{"id":"fast"},{"id":"gpt-x"},{"id":"fast"}]}"#;
        let models = parse_models_response(200, body).unwrap();
        assert_eq!(
            models
                .iter()
                .map(|model| model.id.clone())
                .collect::<Vec<String>>(),
            vec!["fast".to_owned(), "gpt-x".to_owned()]
        );
        assert!(models[0].context_length.is_none());
        assert!(models[0].thinking_modes.is_empty());
        assert!(models[0].default_thinking_mode.is_none());
        assert!(models[0].input_modalities.is_empty());
        assert!(models[0].max_output_tokens.is_none());
        assert!(models[0].cost.is_none());
        assert_eq!(parse_models_response(200, b"{}"), Err(ModelsError::Invalid));
        assert_eq!(
            parse_models_response(200, br#"{"data":[{"nope":1}]}"#),
            Err(ModelsError::Invalid)
        );
        assert_eq!(
            parse_models_response(401, body),
            Err(ModelsError::Unauthorized)
        );
        assert_eq!(parse_models_response(429, body), Err(ModelsError::Invalid));
    }

    #[test]
    fn model_lists_parse_capability_metadata() {
        let body = br#"{"object":"list","data":[
            {"id":"Fast","reference_name":"qwen3.8-27b","top_provider":{"context_length":524288},
             "thinking_modes":["xhigh","high","low"],"default_thinking_mode":"high",
             "input_modalities":["text","image"],"max_output_tokens":32768,
             "cost":{"input":0.3,"output":1.2,"cacheRead":0.03,"cacheWrite":0.6}},
            {"id":"Smart","top_provider":{"context_length":1048576},
             "thinking_modes":["max","high","low"]},
            {"id":"Broken","top_provider":{"context_length":0},
             "thinking_modes":["", " high ", "high"]}
        ]}"#;
        let models = parse_models_response(200, body).unwrap();
        assert_eq!(
            models
                .iter()
                .map(|model| model.id.clone())
                .collect::<Vec<String>>(),
            vec!["Fast".to_owned(), "Smart".to_owned(), "Broken".to_owned()]
        );
        assert_eq!(models[0].context_length, Some(524288));
        assert_eq!(
            models[0].thinking_modes,
            vec!["xhigh".to_owned(), "high".to_owned(), "low".to_owned()]
        );
        assert_eq!(models[0].default_thinking_mode.as_deref(), Some("high"));
        assert_eq!(
            models[0].input_modalities,
            vec!["text".to_owned(), "image".to_owned()]
        );
        assert_eq!(models[0].max_output_tokens, Some(32768));
        let cost = models[0].cost.clone().unwrap();
        assert_eq!(cost["input"].as_f64(), Some(0.3));
        assert_eq!(cost["output"].as_f64(), Some(1.2));
        assert_eq!(cost["cacheRead"].as_f64(), Some(0.03));
        assert_eq!(cost["cacheWrite"].as_f64(), Some(0.6));
        assert!(models[1].input_modalities.is_empty());
        assert!(models[1].max_output_tokens.is_none());
        assert!(models[1].cost.is_none());
        assert_eq!(models[1].context_length, Some(1048576));
        assert_eq!(
            models[1].thinking_modes,
            vec!["max".to_owned(), "high".to_owned(), "low".to_owned()]
        );
        assert!(models[1].default_thinking_mode.is_none());
        assert!(models[2].context_length.is_none());
        assert_eq!(models[2].thinking_modes, vec!["high".to_owned()]);
    }

    #[test]
    fn model_lists_parse_extra_capabilities_defensively() {
        let body = br#"{"data":[
            {"id":"Mixed","top_provider":{"context_length":1024},
             "input_modalities":["TEXT","image","image","audio"],
             "max_output_tokens":2048,
             "cost":{"input":2,"output":8,"cacheRead":0.2}},
            {"id":"BadCost","cost":{"input":"free","output":8}},
            {"id":"BadCache","cost":{"input":1,"output":2,"cacheWrite":-1}},
            {"id":"GoodCost","input_modalities":[],"max_output_tokens":1000,
             "cost":{"input":2,"output":8}}
        ]}"#;
        let models = parse_models_response(200, body).unwrap();
        // Mixed: unknown/duplicate modalities dropped; max > context dropped;
        // missing cacheWrite defaults to 0.
        assert_eq!(
            models[0].input_modalities,
            vec!["text".to_owned(), "image".to_owned()]
        );
        assert!(models[0].max_output_tokens.is_none());
        let mixed_cost = models[0].cost.clone().unwrap();
        assert_eq!(mixed_cost["input"].as_f64(), Some(2.0));
        assert_eq!(mixed_cost["output"].as_f64(), Some(8.0));
        assert_eq!(mixed_cost["cacheRead"].as_f64(), Some(0.2));
        assert_eq!(mixed_cost["cacheWrite"].as_f64(), Some(0.0));
        // Invalid required rate / invalid optional cache rate drops the whole cost.
        assert!(models[1].cost.is_none());
        assert!(models[2].cost.is_none());
        // GoodCost: empty modalities stays empty; no context means 1000 is kept;
        // both cache rates default to 0.
        assert!(models[3].input_modalities.is_empty());
        assert_eq!(models[3].max_output_tokens, Some(1000));
        let good_cost = models[3].cost.clone().unwrap();
        assert_eq!(good_cost["input"].as_f64(), Some(2.0));
        assert_eq!(good_cost["output"].as_f64(), Some(8.0));
        assert_eq!(good_cost["cacheRead"].as_f64(), Some(0.0));
        assert_eq!(good_cost["cacheWrite"].as_f64(), Some(0.0));
    }

    #[test]
    fn thinking_modes_sort_ascending_in_rpi_order() {
        assert_eq!(
            sort_thinking_modes(&["xhigh".to_owned(), "low".to_owned(), "high".to_owned()]),
            vec!["low".to_owned(), "high".to_owned(), "xhigh".to_owned()]
        );
        assert_eq!(
            sort_thinking_modes(&["max".to_owned(), "high".to_owned(), "low".to_owned()]),
            vec!["low".to_owned(), "high".to_owned(), "max".to_owned()]
        );
        // Unknown provider labels follow the known levels in original order.
        assert_eq!(
            sort_thinking_modes(&[
                "ultra".to_owned(),
                "high".to_owned(),
                "persistent".to_owned(),
                "low".to_owned(),
            ]),
            vec![
                "low".to_owned(),
                "high".to_owned(),
                "ultra".to_owned(),
                "persistent".to_owned(),
            ]
        );
    }

    #[test]
    fn payloads_round_trip_and_reject_incomplete_accounts() {
        let account = GatewayAccount {
            id: "alice".into(),
            api_key: Zeroizing::new("sk-1".into()),
        };
        let payload = account_payload(&account.id, &account.api_key);
        assert_eq!(account_from_payload(&payload), Some(account));
        assert_eq!(account_from_payload(r#"{"id":"","apiKey":"k"}"#), None);
        assert_eq!(account_from_payload(r#"{"id":"a"}"#), None);
        assert_eq!(account_from_payload("garbage"), None);
    }

    #[test]
    fn overrides_take_precedence_over_bundled_urls() {
        let overridden = resolve_url(
            "PARA_PI_GATEWAY_LOGIN_URL",
            Some("https://gw.test/v1/login"),
        )
        .unwrap();
        assert_eq!(overridden, "https://gw.test/v1/login");
        assert!(resolve_url("PARA_PI_GATEWAY_LOGIN_URL", Some("not a url")).is_err());
        let bundled = resolve_url("PARA_PI_GATEWAY_LOGIN_URL", None).unwrap();
        assert!(bundled.starts_with("https://"), "{bundled}");
        assert!(resolve_url("PARA_PI_GATEWAY_BASE_URL", Some("  ")).is_ok());
    }

    #[test]
    fn provider_definition_carries_models_and_capabilities() {
        let fast = GatewayModel {
            id: "fast".to_owned(),
            context_length: Some(524288),
            thinking_modes: vec!["xhigh".to_owned(), "high".to_owned(), "low".to_owned()],
            default_thinking_mode: Some("high".to_owned()),
            input_modalities: vec!["text".to_owned(), "image".to_owned()],
            max_output_tokens: Some(32768),
            cost: Some(serde_json::json!({
                "input": 0.3,
                "output": 1.2,
                "cacheRead": 0.03,
                "cacheWrite": 0.6,
            })),
        };
        let smart = GatewayModel {
            id: "smart".to_owned(),
            context_length: Some(1048576),
            thinking_modes: vec!["max".to_owned(), "high".to_owned(), "low".to_owned()],
            default_thinking_mode: Some("high".to_owned()),
            input_modalities: vec!["text".to_owned()],
            max_output_tokens: None,
            cost: None,
        };
        let bare = GatewayModel {
            id: "bare".to_owned(),
            context_length: None,
            thinking_modes: vec![],
            default_thinking_mode: None,
            input_modalities: vec![],
            max_output_tokens: None,
            cost: None,
        };
        let definition = provider_definition("https://gw.test/v1", &[fast, smart, bare]);
        assert_eq!(PROVIDER_ID.to_owned(), "llm-gateway".to_owned());
        assert_eq!(PROVIDER_NAME.to_owned(), "WSCIF LLM".to_owned());
        assert_eq!(definition.id, PROVIDER_ID);
        assert_eq!(definition.name, PROVIDER_NAME);
        // Responses API: rpi sends prompt_cache_key (= session id) on this
        // path, enabling the gateway's session-affinity routing.
        assert_eq!(definition.api, ProviderApi::OpenaiResponses);
        assert_eq!(definition.base_url, "https://gw.test/v1");
        assert_eq!(definition.models.len(), 3);
        // Fast: capabilities mapped, thinking levels sorted ascending (A).
        assert_eq!(definition.models[0].id, "fast");
        assert_eq!(definition.models[0].reasoning, Some(true));
        assert_eq!(
            definition.models[0]
                .supported_thinking_levels
                .clone()
                .unwrap(),
            vec!["low".to_owned(), "high".to_owned(), "xhigh".to_owned()]
        );
        assert_eq!(definition.models[0].context_window, Some(524288));
        assert_eq!(definition.models[0].max_tokens, Some(32768));
        assert_eq!(
            definition.models[0].input.clone().unwrap(),
            vec!["text".to_owned(), "image".to_owned()]
        );
        let fast_cost = definition.models[0].cost.clone().unwrap();
        assert_eq!(fast_cost["input"].as_f64(), Some(0.3));
        assert_eq!(fast_cost["output"].as_f64(), Some(1.2));
        assert_eq!(fast_cost["cacheRead"].as_f64(), Some(0.03));
        assert_eq!(fast_cost["cacheWrite"].as_f64(), Some(0.6));
        // Smart: max stays last in ascending order.
        assert_eq!(
            definition.models[1]
                .supported_thinking_levels
                .clone()
                .unwrap(),
            vec!["low".to_owned(), "high".to_owned(), "max".to_owned()]
        );
        assert_eq!(definition.models[1].context_window, Some(1048576));
        // No advertised thinking modes → not a reasoning model.
        assert_eq!(definition.models[2].reasoning, Some(false));
        assert!(definition.models[2].supported_thinking_levels.is_none());
        assert!(definition.models[2].context_window.is_none());
        assert!(definition.models[2].input.is_none());
        assert!(definition.models[2].max_tokens.is_none());
        assert!(definition.models[2].cost.is_none());
    }

    #[test]
    fn default_thinking_level_comes_from_the_default_model() {
        let fast = GatewayModel {
            id: "fast".to_owned(),
            context_length: None,
            thinking_modes: vec!["low".to_owned(), "high".to_owned()],
            default_thinking_mode: Some("high".to_owned()),
            input_modalities: Vec::new(),
            max_output_tokens: None,
            cost: None,
        };
        let smart = GatewayModel {
            id: "smart".to_owned(),
            context_length: None,
            thinking_modes: vec!["low".to_owned(), "max".to_owned()],
            default_thinking_mode: Some("max".to_owned()),
            input_modalities: Vec::new(),
            max_output_tokens: None,
            cost: None,
        };
        assert_eq!(
            default_thinking_level(&[fast, smart]),
            Some("high".to_owned())
        );
        let without_default = GatewayModel {
            id: "Fast".to_owned(),
            context_length: None,
            thinking_modes: vec!["low".to_owned(), "high".to_owned()],
            default_thinking_mode: None,
            input_modalities: Vec::new(),
            max_output_tokens: None,
            cost: None,
        };
        assert!(default_thinking_level(&[without_default]).is_none());
    }

    #[test]
    fn gateway_provider_detection_follows_the_observed_runtime() {
        use work_client::RuntimeState;
        let gateway = RuntimeState {
            provider: Some(PROVIDER_ID.to_owned()),
            ..Default::default()
        };
        assert!(observed_provider_is_gateway(Some(&gateway)));
        let other = RuntimeState {
            provider: Some("openai".to_owned()),
            ..Default::default()
        };
        assert!(!observed_provider_is_gateway(Some(&other)));
        assert!(!observed_provider_is_gateway(None));
    }

    #[test]
    fn login_error_text_uses_federated_gateway_wording() {
        for error in [
            LoginError::Unauthorized,
            LoginError::ProofOfWork,
            LoginError::Unavailable,
            LoginError::NoAllowedModels,
            LoginError::DefaultModelMissing,
            LoginError::Invalid,
        ] {
            let (chinese, english) = login_error_text(error);
            assert!(chinese.contains("联邦网关"), "{chinese}");
            assert!(
                !chinese.contains("登录网关") && !chinese.contains("的网关 "),
                "{chinese}"
            );
            assert!(!english.is_empty());
        }
    }

    #[test]
    fn gate_subtitle_names_foundation_or_federated_domain_accounts() {
        let (chinese, english) = gateway_gate_subtitle();
        assert_eq!(
            chinese.to_owned(),
            "使用世界脊髓损伤者基金会系统账号或联邦域账号登录".to_owned()
        );
        assert!(
            english
                .to_owned()
                .contains("World Spinal Cord Injury Foundation")
        );
        assert!(english.to_owned().contains("federated domain account"));
    }

    #[test]
    fn every_login_error_has_translation_text() {
        for error in [
            LoginError::EmptyForm,
            LoginError::Network,
            LoginError::Unauthorized,
            LoginError::Forbidden,
            LoginError::ProofOfWork,
            LoginError::Unavailable,
            LoginError::Storage,
            LoginError::Registration,
            LoginError::NoAllowedModels,
            LoginError::DefaultModelMissing,
            LoginError::Invalid,
        ] {
            let (chinese, english) = login_error_text(error);
            assert!(!chinese.is_empty() && !english.is_empty());
        }
    }

    #[test]
    fn filter_models_keeps_only_allowed_and_checks_default() {
        // The compile-time config allows "Fast" and "Smart", default is "Fast".
        // Test case-insensitive matching and default model validation.
        let models = vec![
            gateway_model("fast"),
            gateway_model("unknown-model"),
            gateway_model("SMART"),
        ];
        let filtered = filter_models(&models).unwrap();
        assert_eq!(
            filtered
                .iter()
                .map(|model| model.id.clone())
                .collect::<Vec<String>>(),
            vec!["fast".to_owned(), "SMART".to_owned()]
        );

        // Default model "Fast" is present (case-insensitive match with "fast").
        assert!(
            filtered
                .iter()
                .any(|model| model.id.eq_ignore_ascii_case(&configured_default_model()))
        );
    }

    #[test]
    fn filter_models_fails_when_no_models_are_allowed() {
        let models = vec![gateway_model("gpt-4"), gateway_model("claude-3")];
        let result = filter_models(&models);
        assert_eq!(result, Err(LoginError::NoAllowedModels));
    }

    #[test]
    fn filter_models_fails_when_default_is_missing() {
        // Only "Smart" is allowed, but the configured default is "Fast".
        let models = vec![gateway_model("smart")];
        let result = filter_models(&models);
        assert_eq!(result, Err(LoginError::DefaultModelMissing));
    }

    #[test]
    fn configured_default_model_matches_compile_time_config() {
        // The default model should be "Fast" as set in gateway-models.json.
        assert_eq!(configured_default_model(), "Fast");
    }

    #[tokio::test]
    async fn fetch_models_sends_the_bearer_key_and_parses_ids() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap();
        let endpoint = tokio::spawn(async move {
            let (mut stream, _) = server.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut byte = [0u8; 1];
            loop {
                let read = stream.read(&mut byte).await.unwrap();
                assert_eq!(read, 1);
                buffer.push(byte[0]);
                if buffer.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let headers = String::from_utf8_lossy(&buffer).to_string();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n{\"data\":[{\"id\":\"m1\"},{\"id\":\"m2\"}]}",
                )
                .await
                .unwrap();
            let _ = stream.shutdown().await;
            headers
        });
        let models = fetch_models(&format!("http://{}/v1", address), "sk-test")
            .await
            .unwrap();
        assert_eq!(
            models
                .iter()
                .map(|model| model.id.clone())
                .collect::<Vec<String>>(),
            vec!["m1".to_owned(), "m2".to_owned()]
        );
        let headers = endpoint.await.unwrap();
        assert!(headers.starts_with("GET /v1/models"), "{headers}");
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("authorization: bearer sk-test")
        );
    }

    #[cfg(all(test, feature = "ui-tests"))]
    #[gpui::test]
    fn gate_covers_the_workbench_until_login(cx: &mut gpui::TestAppContext) {
        use crate::{Workbench, data::Snapshot};
        use gpui::{AppContext as _, px, size};

        cx.update(|cx| {
            gpui_component::init(cx);
            crate::updates::Updates::initialize(vec![], cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Shell::new(Snapshot::fixture(), None, window.appearance(), cx));
            crate::prepare_node_view(&view, window, cx, false);
            Workbench::root(view, window, cx)
        });
        // Force the gate scenario: a node is connected and no account saved.
        let shell = cx.update(|window, cx| {
            Workbench::from_window(window, cx)
                .unwrap()
                .read(cx)
                .active()
        });
        shell.update(cx, |shell, cx| {
            shell.node = Some(Node::column_test_node());
            shell.gateway.account = None;
            cx.notify();
        });
        cx.simulate_resize(size(px(1200.), px(800.)));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| shell.read(cx).gateway_gate_active()));
        // The gate covers the window and renders its login form.
        assert!(cx.debug_bounds("gateway-gate").is_some());
        // A completed login lifts the gate.
        shell.update(cx, |shell, cx| {
            shell.gateway.account = Some(GatewayAccount {
                id: "alice".into(),
                api_key: Zeroizing::new("sk-1".into()),
            });
            cx.notify();
        });
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| shell.read(cx).gateway_gate_active()));
    }

    #[test]
    fn gate_shows_from_the_first_startup_frame_until_login() {
        assert!(gateway_gate_visible(false, true, false));
        assert!(gateway_gate_visible(false, false, true));
        assert!(!gateway_gate_visible(true, false, true));
        assert!(!gateway_gate_visible(false, false, false));
    }

    #[tokio::test]
    async fn login_fetches_a_challenge_solves_pow_and_submits_the_nonce() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap();
        let endpoint = tokio::spawn(async move {
            let (mut stream, _) = server.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut byte = [0u8; 1];
            loop {
                let read = stream.read(&mut byte).await.unwrap();
                assert_eq!(read, 1);
                buffer.push(byte[0]);
                if buffer.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let challenge_headers = String::from_utf8_lossy(&buffer).to_string();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n{\"challenge\":\"wscif-login-test\",\"difficulty\":3,\"ttl_secs\":300,\"expires_at_ms\":1,\"algorithm\":\"sha256-leading-zero-hex\"}",
                )
                .await
                .unwrap();
            let _ = stream.shutdown().await;

            let (mut stream, _) = server.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut byte = [0u8; 1];
            loop {
                let read = stream.read(&mut byte).await.unwrap();
                assert_eq!(read, 1);
                buffer.push(byte[0]);
                if buffer.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let headers = String::from_utf8_lossy(&buffer).to_string();
            let length: usize = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .starts_with("content-length:")
                        .then(|| line.split(':').nth(1).unwrap().trim().parse().unwrap())
                })
                .unwrap_or(0);
            let mut body = vec![0u8; length];
            stream.read_exact(&mut body).await.unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n{\"id\":\"alice\",\"api_key\":\"sk-issued\"}",
                )
                .await
                .unwrap();
            let _ = stream.shutdown().await;
            (
                challenge_headers,
                headers,
                String::from_utf8_lossy(&body).to_string(),
            )
        });
        let account = login(&format!("http://{}/v1/login", address), "alice", "secret")
            .await
            .unwrap();
        assert_eq!(account.id, "alice");
        assert_eq!(&*account.api_key, "sk-issued");
        let (challenge_headers, headers, body) = endpoint.await.unwrap();
        assert!(
            challenge_headers.starts_with("GET /v1/login/challenge"),
            "{challenge_headers}"
        );
        assert!(headers.starts_with("POST /v1/login"), "{headers}");
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("content-type: application/json")
        );
        let sent = serde_json::from_str::<serde_json::Value>(&body).unwrap();
        assert_eq!(sent["id"].as_str().unwrap(), "alice");
        assert_eq!(sent["password"].as_str().unwrap(), "secret");
        assert_eq!(sent["challenge"].as_str().unwrap(), "wscif-login-test");
        assert_eq!(sent["nonce"].as_str().unwrap(), "11133");
    }
}
