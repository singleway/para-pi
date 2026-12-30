//! Component UI packages are separate from native executable extensions.
//! Clients mount custom documents; node-owned capabilities implement actions.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
};
pub const MAX_BUNDLE: usize = 2 * 1024 * 1024;
pub const UI_PROTOCOL: u32 = 1;

pub const BROWSER_OPERATIONS: &[&str] = &[
    "desktop.browser.observe",
    "desktop.browser.read",
    "desktop.browser.interact",
    "desktop.browser.navigate",
    "desktop.browser.capture",
    "desktop.browser.upload",
    "desktop.browser.download",
];

/// Bound local session operations. Each name is a separate archive grant.
pub const SESSION_OPERATIONS: &[&str] = &[
    "desktop.capabilities.get",
    "desktop.tools.list",
    "desktop.tools.call",
    "desktop.tools.cancel",
    "desktop.tools.status",
    "desktop.models.list",
    "desktop.models.stream",
    "desktop.models.read",
    "desktop.models.cancel",
    "desktop.secrets.request",
    "desktop.secrets.use",
    "desktop.secrets.revoke",
    "desktop.config.schema",
    "desktop.config.get",
    "desktop.config.set",
    "desktop.config.reset",
    "desktop.state.get",
    "desktop.state.set",
    "desktop.state.transaction",
    "desktop.checkpoints.save",
    "desktop.checkpoints.restore",
    "desktop.jobs.retry",
    "desktop.jobs.pause",
    "desktop.jobs.progress",
    "desktop.jobs.archive",
    "desktop.jobs.delete",
    "desktop.jobs.prune",
    "desktop.jobs.subscribe",
    "desktop.jobs.create",
    "desktop.jobs.list",
    "desktop.jobs.get",
    "desktop.jobs.cancel",
    "desktop.jobs.resume",
    "desktop.workspaces.create",
    "desktop.workspaces.list",
    "desktop.workspaces.inspect",
    "desktop.workspaces.diff",
    "desktop.workspaces.apply",
    "desktop.workspaces.merge",
    "desktop.workspaces.session",
    "desktop.workspaces.remove",
    "desktop.sessions.list",
    "desktop.sessions.get",
    "desktop.sessions.attach",
    "desktop.sessions.resume",
    "desktop.sessions.fork",
    "desktop.sessions.history",
    "desktop.sessions.configure",
    "desktop.sessions.archive",
    "desktop.sessions.acquire",
    "desktop.sessions.releaseControl",
    "desktop.sessions.create",
    "desktop.sessions.open",
    "desktop.sessions.release",
    "desktop.sessions.observe",
    "desktop.sessions.resources",
    "desktop.resources.list",
    "desktop.resources.resolve",
    "desktop.resources.apply",
    "desktop.sessions.send",
    "desktop.sessions.steer",
    "desktop.sessions.followUp",
    "desktop.sessions.stop",
    "desktop.events.subscribe",
    "desktop.events.files",
    "desktop.events.git",
    "desktop.events.turns",
    "desktop.events.compaction",
    "desktop.events.tools",
    "desktop.events.assistant",
    "desktop.events.unsubscribe",
];

/// One explicit desktop command delivered to its own inspector, never the raw draft.
pub const TAKE_SLASH_COMMAND: &str = "desktop.takeSlashCommand";

/// Stable inspector actions that do not require a dedicated operation dispatcher.
pub const INSPECTOR_OPERATIONS: &[&str] = &[
    "desktop.insertDraft",
    "desktop.notify",
    "desktop.observeTools",
    "desktop.setComposerCompletions",
    TAKE_SLASH_COMMAND,
    "desktop.usageNodes",
    "desktop.queryUsage",
    "desktop.queryUsageEntries",
    "desktop.runtime.bindProject",
    "desktop.runtime.unbindProject",
    "desktop.runtime.projectStatus",
    "desktop.runtime.start",
    "desktop.runtime.stop",
    "desktop.runtime.reload",
    "desktop.runtime.metrics",
    "desktop.runtime.status",
    "desktop.runtime.logs",
    "desktop.runtime.message",
    "desktop.readToolDefinitionUsage",
    "desktop.readExtensionSnapshot",
    "desktop.readExtensionHistory",
    "desktop.setExtensionCollection",
    "desktop.storage.get",
    "desktop.storage.set",
    "desktop.storage.delete",
    "desktop.readSessionTrace",
    "desktop.readLangfuseTrace",
    "desktop.setProjectEntries",
    "desktop.openProjectSession",
    "desktop.listProjectModels",
    "desktop.observeContext",
    "desktop.observeSession",
    "desktop.observeWorkspace",
    "desktop.observeChat",
    "desktop.observeInput",
    "desktop.observeTheme",
];

fn supports_desktop_action(name: &str) -> bool {
    #[cfg(feature = "agent-flow-preview")]
    if matches!(
        name,
        "desktop.controlAgentFlow"
            | "desktop.startAgentFlow"
            | "desktop.observeAgentFlow"
            | "desktop.openAgentFlowWorker"
    ) {
        return true;
    }
    INSPECTOR_OPERATIONS.contains(&name)
        || BROWSER_OPERATIONS.contains(&name)
        || PROJECT_OPERATIONS.contains(&name)
        || SESSION_OPERATIONS.contains(&name)
}

pub mod jobs;
mod project;
pub use project::{ProjectCapability, ProjectQuery, PROJECT_OPERATIONS};

pub const UI_BRIDGE: &str = include_str!("../ui-host/bridge.js");
pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u32,
    pub id: String,
    pub version: String,
    pub title: String,
    pub description: String,
    pub panels: Vec<Panel>,
    pub actions: BTreeMap<String, Action>,
    #[serde(
        default,
        rename = "rpidiveProviders",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub rpidive_providers: Vec<RpiDiveProvider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<NativeRuntime>,
}
/// A native node provider travels with its custom UI. Installing UI alone never
/// executes this code; native clients require a separate, explicit trust action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpiDiveProvider {
    pub id: String,
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub tools: BTreeMap<String, String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeRuntime {
    pub entry_flag: String,
    pub artifacts: BTreeMap<String, NativeArtifact>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeArtifact {
    pub url: String,
    pub sha256: String,
    pub bytes: u64,
}
impl NativeRuntime {
    pub fn validate(&self) -> Result<(), String> {
        if !valid_id(&self.entry_flag)
            || !self
                .entry_flag
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic())
            || self.artifacts.is_empty()
            || self.artifacts.len() > 16
        {
            return Err("Invalid native runtime descriptor".into());
        }
        for (target, a) in &self.artifacts {
            let url = url::Url::parse(&a.url).map_err(|_| "Invalid native artifact URL")?;
            if !valid_id(target)
                || a.bytes == 0
                || a.bytes > 256 * 1024 * 1024
                || a.sha256.len() != 64
                || !a
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || url.scheme() != "https"
                || url.host_str().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.fragment().is_some()
            {
                return Err("Invalid native artifact URL/digest/size".into());
            }
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Panel {
    pub id: String,
    pub title: String,
    pub slot: String,
    pub entry: String,
    pub protocol: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Action {
    pub capability: String,
    #[serde(default)]
    pub local_only: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Bundle {
    pub manifest: Manifest,
    pub files: BTreeMap<String, String>,
    pub sha256: String,
}
impl Bundle {
    pub fn new(manifest: Manifest, files: BTreeMap<String, String>) -> Result<Self, String> {
        let bundle = Self::with_digest(manifest, files)?;
        bundle.validate()?;
        Ok(bundle)
    }

    pub fn new_desktop_inspector(
        manifest: Manifest,
        files: BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let bundle = Self::with_digest(manifest, files)?;
        bundle.validate_desktop_inspector()?;
        Ok(bundle)
    }

    fn with_digest(manifest: Manifest, files: BTreeMap<String, String>) -> Result<Self, String> {
        Ok(Self {
            sha256: digest(&manifest, &files)?,
            manifest,
            files,
        })
    }

    pub fn validate(&self) -> Result<(), String> {
        self.validate_for_slot("settings")
    }

    pub fn validate_desktop_inspector(&self) -> Result<(), String> {
        if self.manifest.runtime.is_some() {
            return Err("Desktop inspector bundles cannot declare a runtime".into());
        }
        if let Some(action) = self.manifest.actions.values().find(|action| {
            action.capability.starts_with("desktop.")
                && !supports_desktop_action(&action.capability)
        }) {
            return Err(format!(
                "Unsupported desktop capability: {}",
                action.capability
            ));
        }
        if self.manifest.actions.values().any(|a| {
            !a.local_only
                && (PROJECT_OPERATIONS.contains(&a.capability.as_str())
                    || SESSION_OPERATIONS.contains(&a.capability.as_str())
                    || a.capability == "desktop.readToolDefinitionUsage"
                    || a.capability.starts_with("desktop.runtime.")
                    || matches!(
                        a.capability.as_str(),
                        "desktop.openProjectSession" | "desktop.listProjectModels"
                    ))
        }) {
            return Err("Project capabilities require localOnly".into());
        }
        if self
            .manifest
            .actions
            .values()
            .any(|a| BROWSER_OPERATIONS.contains(&a.capability.as_str()) && !a.local_only)
        {
            return Err("Browser capabilities require localOnly".into());
        }
        self.validate_for_slots(&[
            "inspector.tabs",
            "sidebar.tabs",
            "workspace.center.tabs",
            "workspace.editor.tabs",
            "workspace.bottom.panels",
        ])
    }

    fn validate_for_slot(&self, slot: &str) -> Result<(), String> {
        self.validate_for_slots(&[slot])
    }

    fn validate_for_slots(&self, slots: &[&str]) -> Result<(), String> {
        let m = &self.manifest;
        if let Some(runtime) = &m.runtime {
            runtime.validate()?;
        }
        let version: Vec<_> = m.version.split('.').collect();
        if m.schema_version != 1
            || !valid_id(&m.id)
            || version.len() != 3
            || version.iter().any(|v| {
                v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) || v.parse::<u32>().is_err()
            })
            || m.title.is_empty()
            || m.title.len() > 160
            || m.description.len() > 2048
            || m.panels.is_empty()
            || m.panels.len() > 16
            || m.actions.len() > 32
            || self.files.is_empty()
            || self.files.len() > 32
            || serde_json::to_writer(BundleBudget(MAX_BUNDLE), self).is_err()
        {
            return Err("Invalid component identity/schema/size".into());
        }
        if self.files.keys().any(|p| {
            p.len() > 160 || !p.ends_with(".html") || p.split('/').any(|part| !valid_id(part))
        }) {
            return Err("UI entries must be portable relative HTML paths".into());
        }
        let mut ids = BTreeSet::new();
        for p in &m.panels {
            if !valid_id(&p.id)
                || !ids.insert(&p.id)
                || p.title.is_empty()
                || p.title.len() > 160
                || !slots.contains(&p.slot.as_str())
                || p.protocol != UI_PROTOCOL
                || !self.files.contains_key(&p.entry)
            {
                return Err("Unsupported component panel".into());
            }
        }
        if m.actions
            .iter()
            .any(|(id, a)| !valid_id(id) || !valid_id(&a.capability))
        {
            return Err("Invalid component action".into());
        }
        if m.rpidive_providers.len() > 16
            || m.rpidive_providers.iter().any(|provider| {
                !valid_id(&provider.id)
                    || provider.name.trim().is_empty()
                    || provider.name.len() > 160
                    || provider.command.trim().is_empty()
                    || provider.command.chars().any(char::is_control)
                    || provider.tools.len() > 16
                    || provider
                        .tools
                        .iter()
                        .any(|(kind, tool)| kind.trim().is_empty() || tool.trim().is_empty())
                    || provider.capabilities.len() > 32
                    || provider
                        .capabilities
                        .iter()
                        .any(|capability| capability.trim().is_empty())
            })
        {
            return Err("Invalid rpidive Provider descriptor".into());
        }
        if self.sha256 != digest(m, &self.files)? {
            return Err("Component digest mismatch".into());
        }
        Ok(())
    }
}

struct BundleBudget(usize);

impl Write for BundleBudget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("Component bundle exceeds the size limit"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn digest(m: &Manifest, files: &BTreeMap<String, String>) -> Result<String, String> {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &(m, files)).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", hash.finalize()))
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Installed {
    pub manifest: Manifest,
    pub sha256: String,
    pub source: String,
    pub enabled: bool,
    pub grants: BTreeSet<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstallRequest {
    pub bundle: Bundle,
    pub grants: BTreeSet<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Call {
    pub action: String,
    pub arguments: serde_json::Value,
    #[serde(
        rename = "expectedSha256",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_sha256: Option<String>,
}
#[cfg(not(target_arch = "wasm32"))]
pub mod host;
