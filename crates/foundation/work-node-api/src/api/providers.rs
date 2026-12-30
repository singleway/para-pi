//! Node-owned native provider configuration and probing. Secrets are write-only;
//! the catalog describes saved files, never remote authentication or a live runtime reload.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderApi {
    #[serde(rename = "anthropic-messages")]
    AnthropicMessages,
    #[serde(rename = "openai-completions")]
    OpenaiCompletions,
    #[serde(rename = "openai-responses")]
    OpenaiResponses,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderModel {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supported_thinking_levels: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Vec<String>>,
    pub context_window: Option<u64>,
    pub max_tokens: Option<u64>,
    /// Optional model cost metadata in the rpi `settings.json` model `cost`
    /// shape: USD per million tokens (`input`/`output` required,
    /// `cacheRead`/`cacheWrite` optional default 0; extra fields such as
    /// `tiers` are preserved). `None` = no pricing metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderDefinition {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub api: ProviderApi,
    pub base_url: String,
    pub models: Vec<ProviderModel>,
}

// Shared limits for the native provider file format and its editing clients.
// These are validation bounds, not defaults for a particular model.
impl ProviderDefinition {
    pub const MAX_MODELS: usize = 128;
    pub const MAX_ENDPOINT_BYTES: usize = 2048;
    pub const MAX_KEY_BYTES: usize = 8192;
}

impl ProviderModel {
    pub const MAX_TEXT_BYTES: usize = 200;
    pub const MAX_TOKEN_LIMIT: u64 = 100_000_000;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StoredCredential {
    None,
    ApiKey,
    OAuth,
    Other,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderEntry {
    pub id: String,
    /// None for an auth-only record or an unsupported advanced definition.
    pub definition: Option<ProviderDefinition>,
    pub configured: bool,
    pub config_key_present: bool,
    pub stored_credential: StoredCredential,
    pub diagnostic: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCatalog {
    /// The node can save per-model input modalities and provider-defined thinking levels.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub model_capabilities: bool,
    /// Opaque owner-scoped revision for provider configuration and native defaults.
    pub revision: String,
    pub providers: Vec<ProviderEntry>,
    /// Absent on older nodes or when native settings cannot be read safely.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults: Option<ProviderDefaults>,
    /// Runtime models available in addition to saved provider definitions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_models: Vec<ProviderModelRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProviderModelRef {
    pub provider: String,
    pub id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderDefaults {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_set_thinking: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CredentialLocation {
    Stored,
    Config,
}

// Deliberately no Debug: secret-bearing requests must not enter diagnostic logs.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderMutation {
    pub expected_revision: String,
    pub action: ProviderAction,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum ProviderAction {
    SetDefaultModel {
        /// Omitted for model-only changes and for older nodes.
        #[serde(
            default,
            rename = "thinkingLevel",
            skip_serializing_if = "Option::is_none"
        )]
        thinking_level: Option<String>,
        id: String,
        model: String,
    },
    Upsert {
        definition: ProviderDefinition,
    },
    /// Saves the definition and an explicit API key in the same config write.
    /// The catalog confirms the key through `config_key_present`.
    UpsertWithKey {
        definition: ProviderDefinition,
        key: String,
    },
    /// Removes the custom definition only. Stored credentials remain visible and
    /// must be cleared explicitly; deleting an override does not uninstall builtins.
    RemoveConfig {
        id: String,
    },
    SetKey {
        id: String,
        key: String,
    },
    /// Removes only the selected saved source, not environment/CLI credentials or
    /// a remote OAuth grant. No multi-file atomicity is falsely promised.
    ClearCredential {
        id: String,
        location: CredentialLocation,
    },
}

/// Capability declarations returned by the provider's model list. An absent
/// field means the probe found no usable declaration for that capability.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredProviderModel {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supported_thinking_levels: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
}

/// Probes the provider configuration saved at the specified catalog revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderProbeRequest {
    pub id: String,
    pub expected_revision: String,
    pub action: ProviderProbeAction,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum ProviderProbeAction {
    Models,
    ModelsWithCapabilities,
    Test(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
pub enum ProviderProbeOutput {
    Models(Vec<String>),
    ModelsWithCapabilities(Vec<DiscoveredProviderModel>),
    Tested,
    /// Safe diagnostic produced by the node.
    Failed(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderReceipt {
    pub catalog: ProviderCatalog,
    pub requires_restart: bool,
}

/// Request authentication capabilities without changing older clients' ID-only response.
pub const PROVIDER_AUTH_QUERY: (&str, &str) = ("authCapabilities", "1");

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderDirectory {
    pub providers: Vec<String>,
    /// None means this runtime did not report authentication capabilities.
    pub oauth: Option<Vec<OAuthProvider>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthProvider {
    pub id: String,
    pub display_name: Option<String>,
    pub is_subscription: Option<bool>,
}

// These messages are never logged. The extension owns OAuth and stores credentials
// on the node. Only the narrow, user-facing RPC interaction crosses this boundary.
#[derive(Serialize, Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ProviderLogin {
    Begin {
        provider: String,
        expected_revision: String,
    },
    Exchange {
        flow_id: String,
        value: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ProviderLoginStep {
    Authenticated {
        revision: String,
    },
    Interaction {
        flow_id: String,
        display: OAuthDisplay,
    },
}

#[derive(Serialize, Deserialize)]
pub struct OAuthDisplay {
    pub url: String,
    pub user_code: Option<String>,
    pub instructions: Vec<String>,
}

impl OAuthDisplay {
    pub fn valid(&self) -> bool {
        // Keep browser launch data and visible prompts bounded on both sides.
        let text =
            |value: &str, limit| value.len() <= limit && !value.chars().any(char::is_control);
        self.url.starts_with("https://")
            && self.url.len() <= SUBSCRIPTION_URL_LIMIT
            && self
                .url
                .bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'#'))
            && self.user_code.as_deref().is_none_or(|code| {
                !code.is_empty() && text(code, 128) && !code.contains(char::is_whitespace)
            })
            && self.instructions.len() <= 8
            && self.instructions.iter().all(|line| text(line, 1024))
    }
}

/// The node and browser client must expire the same one-shot login attempt.
pub const SUBSCRIPTION_LOGIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(9 * 60);
/// Upper bound on a subscription URL accepted by the node and desktop.
pub const SUBSCRIPTION_URL_LIMIT: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SubscriptionProvider {
    OpenaiCodex,
    Antigravity,
}

impl SubscriptionProvider {
    pub const fn id(self) -> &'static str {
        match self {
            Self::OpenaiCodex => "openai-codex",
            Self::Antigravity => "antigravity",
        }
    }

    pub fn accepts_authorization_url(self, url: &str) -> bool {
        let prefix = match self {
            Self::OpenaiCodex => "https://auth.openai.com/oauth/authorize?",
            Self::Antigravity => "https://accounts.google.com/o/oauth2/v2/auth?",
        };
        url.len() <= SUBSCRIPTION_URL_LIMIT
            && url
                .bytes()
                .all(|byte| byte.is_ascii_graphic() && byte != b'#')
            && url
                .strip_prefix(prefix)
                .is_some_and(|query| !query.is_empty())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscriptionStart {
    pub provider: SubscriptionProvider,
    pub expected_revision: String,
}

// The flow identifier and callback are write-only and should not appear in logs.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscriptionChallenge {
    pub flow_id: String,
    pub url: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscriptionExchange {
    pub flow_id: String,
    pub callback: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscriptionCancel {
    pub flow_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderExtensionInstall {
    pub trusted: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProviderExtensionStatus {
    Installed { version: String },
    AlreadyInstalled,
}

/// Private desktop control requests for a saved provider. No arbitrary headers, URLs or tools.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "op",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ModelStreamRequest {
    Start {
        model: ProviderModelRef,
        revision: String,
        prompt: String,
        max_output_tokens: u64,
        max_total_tokens: u64,
        max_cost_micros: Option<u64>,
    },
    Read {
        stream: String,
        offset: usize,
    },
    Cancel {
        stream: String,
    },
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests {
    use super::ProviderAction;
    use serde_json::json;

    #[test]
    fn upsert_actions_have_distinct_wire_formats() {
        let definition = json!({
            "id": "example",
            "name": "Example",
            "api": "openai-completions",
            "baseUrl": "https://example.invalid/v1",
            "models": []
        });
        let plain = json!({"type": "upsert", "definition": definition});
        let keyed = json!({
            "type": "upsertWithKey",
            "definition": definition,
            "key": "wire-fixture-key"
        });
        for source in [plain, keyed.clone()] {
            let action: ProviderAction = serde_json::from_value(source.clone()).unwrap();
            assert_eq!(serde_json::to_value(action).unwrap(), source);
        }
        let mut invalid = keyed;
        invalid["type"] = json!("upsert");
        assert!(serde_json::from_value::<ProviderAction>(invalid).is_err());
    }
}
