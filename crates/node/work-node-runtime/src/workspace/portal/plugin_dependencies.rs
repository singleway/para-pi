//! Resolve missing plugin dependencies through the verified native download path.
use super::{
    EXTENSIONS_REPO, LocalError, LocalWorkspace, NativeKind, NativeScope, NetworkSettings, PathBuf,
    PortalInstall, PortalPackage, Value, WorkspaceError, conflict, fetch_portal, invalid,
    plain_directory, validate_request,
};
use semver::{Version, VersionReq};
use work_plugin_api::Dependency;

const PACKAGES_REPO: &str = "https://github.com/pi-rust/rpi-package";
const SKILLS_REPO: &str = "https://github.com/pi-rust/rpi-skills";

#[derive(serde::Deserialize)]
struct Release {
    #[serde(default)]
    official: bool,
    #[serde(flatten)]
    package: PortalPackage,
}

pub(in crate::workspace) struct PreparedDependency {
    pub kind: NativeKind,
    pub name: String,
    pub version: String,
    pub source: PathBuf,
    pub stage: tempfile::TempDir,
}

fn request_for(dependency: &Dependency, release: Release) -> Result<PortalInstall, WorkspaceError> {
    let (kind, repository) = match dependency.kind {
        NativeKind::Extension => ("extension", EXTENSIONS_REPO),
        NativeKind::Package => ("package", PACKAGES_REPO),
        NativeKind::Skill => ("skill", SKILLS_REPO),
    };
    let package = release.package;
    if !release.official
        || package.repository != repository
        || package.kind != kind
        || package.name
            != dependency
                .bundle
                .as_ref()
                .unwrap_or(&dependency.name)
                .as_str()
        || package.build_mode != "prebuilt"
    {
        return Err(conflict("no matching official prebuilt resource"));
    }
    let version =
        Version::parse(&package.version).map_err(|_| invalid("invalid portal version"))?;
    let requirement = VersionReq::parse(&dependency.version)
        .map_err(|_| invalid("invalid dependency version requirement"))?;
    if !requirement.matches(&version) {
        return Err(conflict(&format!(
            "official version {version} does not match"
        )));
    }
    let request = PortalInstall {
        name: package.name,
        version: package.version,
        repository: package.repository,
        scope: NativeScope::Global,
        kind: Some(dependency.kind),
        trusted: true,
        update: None,
        copy: None,
    };
    validate_request(&request)?;
    Ok(request)
}

impl LocalWorkspace {
    pub(in crate::workspace) async fn prepare_plugin_dependency(
        &self,
        dependency: &Dependency,
    ) -> Result<PreparedDependency, WorkspaceError> {
        let kind = match dependency.kind {
            NativeKind::Extension => "extension",
            NativeKind::Package => "package",
            NativeKind::Skill if dependency.bundle.is_some() => "skill",
            NativeKind::Skill => {
                return Err(conflict(
                    "missing global skill, declare its official bundle or include it in resources",
                ));
            }
        };
        let name = dependency.bundle.as_ref().unwrap_or(&dependency.name);
        let network = NetworkSettings::for_node();
        let _slot = self
            .inner
            .portal_downloads
            .slots
            .acquire()
            .await
            .map_err(|_| LocalError::Shutdown)?;
        let release = fetch_portal(kind, Some(name), &[], network.as_ref()).await?;
        let request = request_for(dependency, release)?;
        let (stage, mut source, provenance) = self
            .acquire_portal_release(&request, network.as_ref(), None)
            .await?
            .ok_or_else(|| conflict("dependency download cancelled"))?;
        if dependency.kind == NativeKind::Skill {
            // A portal skill release is a collection. Only install the named member.
            source = source.join("skills").join(&dependency.name);
            plain_directory(&source, false)?;
            let entry = source.join("SKILL.md");
            let meta = std::fs::symlink_metadata(&entry).map_err(LocalError::from)?;
            if !meta.is_file() || meta.len() > work_node_api::api::SKILL_ENTRY_MAX_BYTES as u64 {
                return Err(invalid("invalid skill entry"));
            }
            let files = std::collections::BTreeMap::from([(
                "SKILL.md".into(),
                std::fs::read(entry).map_err(LocalError::from)?,
            )]);
            if crate::workspace::resources::skill_import::validate_skill(&files)? != dependency.name
            {
                return Err(invalid("skill identity differs from dependency"));
            }
        }
        if let Some(pin) = &dependency.sha256
            && staged_digest(dependency, &source, &provenance)? != *pin
        {
            return Err(conflict("downloaded SHA-256 does not match"));
        }
        Ok(PreparedDependency {
            kind: dependency.kind,
            name: dependency.name.clone(),
            version: request.version,
            source,
            stage,
        })
    }
}

// Native observed.sha256 covers the serialized inventory, not bare library bytes.
// Project a single file or a skill subtree into the same relative inventory.
fn staged_digest(
    dependency: &Dependency,
    source: &std::path::Path,
    provenance: &Value,
) -> Result<String, WorkspaceError> {
    #[derive(serde::Serialize, serde::Deserialize)]
    struct File {
        path: PathBuf,
        bytes: u64,
        sha256: String,
    }
    let observed = &provenance["data"]["resource"]["observed"];
    if dependency.kind == NativeKind::Package {
        return observed["sha256"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| invalid("missing package digest"));
    }
    let (files, directories) = if dependency.kind == NativeKind::Extension {
        let sha256 = provenance["stagedLibrarySha256"]
            .as_str()
            .ok_or_else(|| invalid("missing library digest"))?;
        (
            vec![File {
                path: ".".into(),
                bytes: source.metadata().map_err(LocalError::from)?.len(),
                sha256: sha256.into(),
            }],
            Vec::new(),
        )
    } else {
        let root = std::path::Path::new("skills").join(&dependency.name);
        let mut files: Vec<File> =
            serde_json::from_value(observed["files"].clone()).map_err(LocalError::from)?;
        files.retain_mut(|file| match file.path.strip_prefix(&root) {
            Ok(path) => {
                file.path = path.to_owned();
                true
            }
            Err(_) => false,
        });
        let dirs: Vec<PathBuf> =
            serde_json::from_value(observed["directories"].clone()).map_err(LocalError::from)?;
        let directories = dirs
            .iter()
            .filter_map(|path| path.strip_prefix(&root).ok())
            .filter(|path| !path.as_os_str().is_empty())
            .map(std::path::Path::to_owned)
            .collect();
        (files, directories)
    };
    Ok(crate::workspace::resources::digest(
        &serde_json::to_vec(&(files, directories)).map_err(LocalError::from)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn automatic_download_requires_the_official_compatible_prebuilt_identity() {
        let dependency: Dependency = serde_json::from_value(json!({
            "name":"example", "version":"^1.2", "kind":"extension"
        }))
        .unwrap();
        let release = json!({"name":"example", "version":"1.2.3", "type":"extension",
            "official":true, "repository":EXTENSIONS_REPO, "buildMode":"prebuilt"});
        let resolve = |item| request_for(&dependency, serde_json::from_value(item).unwrap());
        let request = resolve(release.clone()).unwrap();
        assert_eq!(request.scope, NativeScope::Global);
        assert_eq!(request.version, "1.2.3");
        assert!(request.update.is_none() && request.copy.is_none());
        for (field, value) in [
            ("name", json!("other")),
            ("type", json!("package")),
            (
                "repository",
                json!("https://github.com/other/rpi-extension"),
            ),
            ("buildMode", json!("source")),
            ("official", json!(false)),
            ("version", json!("2.0.0")),
            ("version", json!("1.3.0-preview")),
            ("version", json!("latest")),
        ] {
            let mut bad = release.clone();
            bad[field] = value;
            assert!(resolve(bad).is_err(), "{field}");
        }
    }

    #[test]
    fn skill_pin_covers_only_the_named_member_relative_to_its_root() {
        let dependency: Dependency = serde_json::from_value(json!({
            "name":"sample", "version":"^1", "kind":"skill", "bundle":"collection"
        }))
        .unwrap();
        let release = serde_json::from_value(
            json!({"name":"collection", "version":"1.0.0", "type":"skill",
            "official":true, "repository":SKILLS_REPO, "buildMode":"prebuilt"}),
        )
        .unwrap();
        assert_eq!(
            request_for(&dependency, release).unwrap().name,
            "collection"
        );
        let provenance = json!({"data":{"resource":{"observed":{
            "files":[{"path":"skills/sample/SKILL.md","bytes":3,"sha256":"a"},
                     {"path":"skills/sample-other/SKILL.md","bytes":2,"sha256":"b"}],
            "directories":["skills","skills/sample","skills/sample/assets","skills/sample-other"]
        }}}});
        assert_eq!(
            staged_digest(&dependency, std::path::Path::new("."), &provenance).unwrap(),
            crate::workspace::resources::digest(
                br#"[[{"path":"SKILL.md","bytes":3,"sha256":"a"}],["assets"]]"#
            )
        );
    }
}
