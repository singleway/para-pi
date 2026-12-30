//! Versioned archive contract shared by the desktop preview and node installer.
mod archive;
mod configuration;
pub use configuration::Setting;
mod background;
pub use background::{Activation, Background, host_permission};
mod limits;
mod panels;
pub use limits::Limits;
pub mod slots;
mod ui;

pub use archive::{
    Archive, ExtensionChange, ExtensionChanges, MAX_ARCHIVE_BYTES, extension_identity,
    matches_extension_source, snapshot_digest,
};
pub use panels::{InspectorAction, InspectorBundle};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
pub use ui::{
    ToolProgressStyle, UiAction, UiCondition, UiField, UiIcon, UiMetric, UiScope, UiSlot,
};
pub use work_component_api::{
    BROWSER_OPERATIONS, PROJECT_OPERATIONS, ProjectCapability, ProjectQuery, SESSION_OPERATIONS,
    TAKE_SLASH_COMMAND,
};
pub use work_node_api::api::NativeKind;

pub const PROJECT_WORKER_CONTROLS: &[&str] = &[
    "desktop.runtime.bindProject",
    "desktop.runtime.unbindProject",
    "desktop.runtime.projectStatus",
];
fn is_project_operation(name: &str) -> bool {
    PROJECT_OPERATIONS.contains(&name)
        || SESSION_OPERATIONS.contains(&name)
        || PROJECT_WORKER_CONTROLS.contains(&name)
}

pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginResourceResult {
    pub name: String,
    pub kind: NativeKind,
    pub reused: bool,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u32,
    pub id: String,
    pub version: String,
    pub name: String,
    pub engines: Engines,
    #[serde(default)]
    pub resources: Vec<Resource>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<Dependency>,
    #[serde(default)]
    pub contributions: Vec<Contribution>,
    #[serde(default, skip_serializing_if = "slots::SlotManifest::is_empty")]
    pub slots: slots::SlotManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onboarding: Option<Onboarding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Background>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<Limits>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub configuration: BTreeMap<String, Setting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub navigation_icons: Option<work_node_api::api::NavigationIcons>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Onboarding {
    pub text: String,
    pub settings: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Engines {
    pub work: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    pub kind: NativeKind,
    pub name: String,
    pub version: String,
    pub source: Source,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    pub kind: NativeKind,
    pub name: String,
    /// Official skill collection containing this standalone skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle: Option<String>,
    /// A Cargo SemVer version requirement.
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum Source {
    Bundled { path: String },
    Prebuilt { targets: BTreeMap<String, String> },
    Global { sha256: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Contribution {
    PromptTemplate {
        id: String,
        command: String,
        label: String,
        text: String,
    },
    SettingsPanel {
        id: String,
        title: String,
        fields: Vec<PanelField>,
    },
    Ui {
        id: String,
        slot: UiSlot,
        title: String,
        #[serde(default)]
        scope: UiScope,
        #[serde(default)]
        order: i32,
        text: Option<String>,
        metric: Option<UiMetric>,
        tool: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<UiIcon>,
        action: Option<UiAction>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        when: Option<UiCondition>,
        #[serde(default)]
        fields: Vec<UiField>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_progress_style: Option<ToolProgressStyle>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelField {
    pub label: String,
    pub text: String,
}

pub fn kind_name(kind: NativeKind) -> &'static str {
    match kind {
        NativeKind::Package => "Package",
        NativeKind::Skill => "Skill",
        NativeKind::Extension => "Extension",
    }
}

fn text(value: &str, max: usize, multiline: bool) -> bool {
    !value.trim().is_empty()
        && value.len() <= max
        && !value
            .chars()
            .any(|ch| ch.is_control() && !(multiline && matches!(ch, '\n' | '\r' | '\t')))
}

fn identifier(value: &str, max: usize, dots: bool) -> bool {
    value.len() <= max
        && value.split('.').all(|part| {
            part.starts_with(|ch: char| ch.is_ascii_lowercase())
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                && !part.ends_with('-')
        })
        && (dots || !value.contains('.'))
}

pub fn is_plugin_id(value: &str) -> bool {
    identifier(value, 64, true)
}

// Published ID migrations are part of the compatibility contract. A manifest
// must never be able to claim another plugin's identity by declaring an alias.
const PUBLISHED_ID_MIGRATIONS: &[(&str, &str)] =
    &[("pi-rust.review-workbench", "review-workbench")];

/// Shared identity for catalog and registration conflicts, not an authorization check.
pub fn canonical_plugin_id(value: &str) -> &str {
    PUBLISHED_ID_MIGRATIONS
        .iter()
        .find_map(|&(previous, current)| (previous == value).then_some(current))
        .unwrap_or(value)
}

pub fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl Manifest {
    pub fn needs_local_resources(&self) -> bool {
        !self.resources.is_empty() || !self.dependencies.is_empty()
    }

    pub fn external_dependencies(&self) -> impl Iterator<Item = &Dependency> {
        self.dependencies.iter().filter(|dependency| {
            !self.resources.iter().any(|resource| {
                dependency.kind == resource.kind && dependency.name == resource.name
            })
        })
    }

    pub fn validate(&self, host_version: &str) -> Result<(), String> {
        if !matches!(self.schema_version, 1 | 2) {
            return Err(format!("Unsupported plugin schema {}", self.schema_version));
        }
        let work = &self.engines.work;
        if !text(work, 128, false) {
            return Err("Invalid engines.work requirement".into());
        }
        let required =
            semver::VersionReq::parse(work).map_err(|_| "Invalid engines.work requirement")?;
        let host = semver::Version::parse(host_version).map_err(|_| "Invalid ParaPi version")?;
        if !required.matches(&host) {
            return Err(format!(
                "Plugin requires ParaPi {work}, current version is {host}"
            ));
        }
        if self
            .limits
            .as_ref()
            .is_some_and(|limits| self.schema_version != 2 || !limits.validate())
        {
            return Err("Invalid desktop action limits".into());
        }
        if !self.configuration.is_empty()
            && (self.schema_version != 2
                || !configuration::validate(&self.configuration, self.limits.as_ref()))
        {
            return Err("Invalid plugin configuration schema".into());
        }
        if let Some(background) = &self.background {
            if self.schema_version != 2 {
                return Err("Background workers require schema 2".into());
            }
            background.validate(&self.id, self.limits.as_ref())?;
        }
        let max_contributions = if self.schema_version == 1 { 8 } else { 32 };
        if !is_plugin_id(&self.id)
            || canonical_plugin_id(&self.id) == slots::HOST_SLOT_OWNER
            || semver::Version::parse(&self.version).is_err()
            || !text(&self.name, 120, false)
            || self.resources.len() > 16
            || self.contributions.len() > max_contributions
            || self.navigation_icons.is_some_and(|icons| {
                self.schema_version != 2 || (icons.project.is_none() && icons.session.is_none())
            })
            || (!self.needs_local_resources()
                && self.contributions.is_empty()
                && self.navigation_icons.is_none()
                && self.background.is_none())
        {
            return Err("Invalid plugin identity, name or contribution count".into());
        }
        let mut resources = BTreeSet::new();
        for resource in &self.resources {
            if !identifier(&resource.name, 64, false)
                || !archive::portable_part(&resource.name)
                || semver::Version::parse(&resource.version).is_err()
                || !resources.insert((kind_name(resource.kind), &resource.name))
                || match &resource.source {
                    Source::Bundled { .. } => resource.kind == NativeKind::Extension,
                    Source::Prebuilt { targets } => {
                        resource.kind != NativeKind::Extension
                            || targets.is_empty()
                            || targets.len() > 8
                    }
                    Source::Global { sha256 } => !is_digest(sha256),
                }
            {
                return Err(format!("Invalid or duplicate resource {}", resource.name));
            }
        }
        self.validate_dependencies()?;
        let mut ids = BTreeSet::new();
        let mut commands = BTreeSet::new();
        for contribution in &self.contributions {
            let (id, valid) = match contribution {
                Contribution::PromptTemplate {
                    id,
                    command,
                    label,
                    text: body,
                } => (
                    id,
                    identifier(command, 24, false)
                        && commands.insert(command)
                        && text(label, 120, false)
                        && text(body, 4096, true),
                ),
                Contribution::SettingsPanel { id, title, fields } => (
                    id,
                    text(title, 120, false)
                        && (1..=8).contains(&fields.len())
                        && fields.iter().all(|field| {
                            text(&field.label, 120, false) && text(&field.text, 2048, true)
                        }),
                ),
                Contribution::Ui { id, .. } => (
                    id,
                    self.schema_version == 2 && ui::valid_contribution(contribution),
                ),
            };
            if !valid || !identifier(id, 64, false) || !ids.insert(id) {
                return Err(format!("Invalid or duplicate contribution {id}"));
            }
        }
        self.slots.validate(&self.id)?;
        if self.schema_version == 1 && !self.slots.is_empty() {
            return Err("Plugin-owned slots require schema v2".into());
        }
        for item in &self.slots.declarations {
            if !self
                .contributions
                .iter()
                .any(|view| matches!(view, Contribution::Ui { id, .. } if *id == item.component))
            {
                return Err(format!("Unknown slot owner component {}", item.component));
            }
        }
        for item in &self.slots.contributions {
            let Some(Contribution::Ui {
                tool_progress_style,
                ..
            }) = self.contributions.iter().find(|view| {
                matches!(view, Contribution::Ui { id, slot: UiSlot::NestedComponents, .. }
                        if *id == item.component)
            })
            else {
                return Err(format!("Unknown nested component {}", item.component));
            };
            if canonical_plugin_id(&item.target.owner) == slots::HOST_SLOT_OWNER
                && slots::TOOL_MESSAGE_SLOTS.contains(&item.target.slot.as_str())
            {
                if !item.key.as_deref().is_some_and(ui::valid_tool_name) {
                    return Err(format!(
                        "Tool message slot {} requires a tool name as its key",
                        item.target.slot
                    ));
                }
            } else if tool_progress_style.is_some() {
                return Err(format!(
                    "Tool progress component {} requires a tool message slot",
                    item.component
                ));
            }
        }
        if self.onboarding.as_ref().is_some_and(|onboarding|
            self.schema_version != 2
                || !text(&onboarding.text, 2048, true)
                || !self.contributions.iter().any(|view| matches!(view,
                    Contribution::Ui { id, slot: UiSlot::SettingsSections, scope: UiScope::Device, .. }
                    if *id == onboarding.settings)))
        {
            return Err("Onboarding requires text and a device settings section".into());
        }
        ui::validate_targets(&self.contributions)
    }

    fn validate_dependencies(&self) -> Result<(), String> {
        if (self.schema_version == 1 && !self.dependencies.is_empty())
            || self.dependencies.len() > 16
        {
            return Err(
                "Plugin dependencies require schema v2 and are limited to 16 entries".into(),
            );
        }
        let mut keys = BTreeSet::new();
        for dependency in &self.dependencies {
            let label = format!("{} {}", kind_name(dependency.kind), dependency.name);
            if !text(&dependency.version, 128, false) {
                return Err(format!(
                    "Invalid version requirement for dependency {label}"
                ));
            }
            let requirement = semver::VersionReq::parse(&dependency.version)
                .map_err(|_| format!("Invalid version requirement for dependency {label}"))?;
            if !archive::portable_part(&dependency.name)
                || dependency.name.starts_with('-')
                || dependency.bundle.as_ref().is_some_and(|name| {
                    dependency.kind != NativeKind::Skill
                        || !archive::portable_part(name)
                        || name.starts_with('-')
                })
                || !keys.insert((
                    kind_name(dependency.kind),
                    dependency.name.to_ascii_lowercase(),
                ))
                || dependency
                    .sha256
                    .as_deref()
                    .is_some_and(|digest| !is_digest(digest))
            {
                return Err(format!("Invalid or duplicate dependency {label}"));
            }
            if let Some(resource) = self.resources.iter().find(|resource| {
                resource.kind == dependency.kind
                    && resource.name.eq_ignore_ascii_case(&dependency.name)
            }) {
                if resource.name != dependency.name || dependency.bundle.is_some() {
                    return Err(format!("Ambiguous resource for dependency {label}"));
                }
                let matches = semver::Version::parse(&resource.version)
                    .is_ok_and(|version| requirement.matches(&version));
                if !matches {
                    return Err(format!(
                        "Declared resource {label} {} does not satisfy dependency {}",
                        resource.version, dependency.version
                    ));
                }
                if let Some(digest) = &dependency.sha256
                    && !matches!(&resource.source, Source::Global { sha256 } if sha256 == digest)
                {
                    return Err(format!(
                        "Dependency {label} pins SHA-256 but its declared resource does not use the same global digest"
                    ));
                }
            }
        }
        Ok(())
    }
}

pub fn target() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

impl Resource {
    pub fn local_path(&self) -> Result<Option<&str>, String> {
        match &self.source {
            Source::Bundled { path } => Ok(Some(path)),
            Source::Prebuilt { targets } => targets
                .get(&target())
                .map(|path| Some(path.as_str()))
                .ok_or_else(|| format!("{} has no prebuilt extension for {}", self.name, target())),
            Source::Global { .. } => Ok(None),
        }
    }
}
