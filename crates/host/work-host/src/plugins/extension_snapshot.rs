//! Read an extension's explicit export, never its private state or an arbitrary path.
use super::{Archive, InspectorAdmission, Store};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    io::{ErrorKind, Read},
    path::Path,
};
use work_plugin_api::{Dependency, NativeKind};

const MAX_BYTES: u64 = 32 * 1024;
const INVALID: &str = "Extension snapshot unavailable";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    extension: String,
}

impl InspectorAdmission {
    /// The desktop supplies the session, never the caller. Hold the registration lease through I/O.
    pub fn extension_snapshot(self, session: &str, args: Value) -> Result<Value, String> {
        if self.capability != "desktop.readExtensionSnapshot" || session.is_empty() {
            return Err(INVALID.into());
        }
        let store = Store::load_at(&self.directory)?;
        let record = store
            .records
            .iter()
            .find(|r| r.manifest.id == self.plugin)
            .ok_or(INVALID)?;
        let root = match std::env::var_os("RPI_CODING_AGENT_DIR") {
            Some(path) => path.into(),
            None => std::env::home_dir().ok_or(INVALID)?.join(".rpi/agent"),
        };
        let value = read_at(&root, &record.manifest.dependencies, session, args)?;
        Ok(json!({"sessionId":session,"value":value}))
    }
}

fn read_at(root: &Path, deps: &[Dependency], session: &str, args: Value) -> Result<Value, String> {
    let Query { extension } = serde_json::from_value(args).map_err(|_| INVALID)?;
    if !root.is_absolute()
        || !deps
            .iter()
            .any(|d| d.kind == NativeKind::Extension && d.name == extension)
    {
        return Err(INVALID.into());
    }
    let mut path = root.join("extension-snapshots-v1");
    for part in [
        Archive::digest(extension.as_bytes()),
        format!("{}.json", Archive::digest(session.as_bytes())),
    ] {
        match fs::symlink_metadata(&path) {
            Ok(m) if m.is_dir() => path.push(part),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Value::Null),
            _ => return Err(INVALID.into()),
        }
    }
    match fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() && m.len() <= MAX_BYTES => (),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Value::Null),
        _ => return Err(INVALID.into()),
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|_| INVALID)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(INVALID.into());
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    if !value.is_object() {
        return Err(INVALID.into());
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_declared_current_session_exports() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir
            .path()
            .join("extension-snapshots-v1")
            .join(Archive::digest(b"sample"));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join(format!("{}.json", Archive::digest(b"current")));
        let deps = vec![Dependency {
            bundle: None,
            kind: NativeKind::Extension,
            name: "sample".into(),
            version: "^1".into(),
            sha256: None,
        }];
        let read = |session, args| read_at(dir.path(), &deps, session, args);
        let args = json!({"extension":"sample"});
        fs::write(&path, br#"{"count":3}"#).unwrap();
        assert_eq!(read("current", args.clone()).unwrap()["count"], 3);
        assert_eq!(read("other", args.clone()).unwrap(), Value::Null);
        assert!(read("current", json!({"extension":"other"})).is_err());
        assert!(read("current", json!({"extension":"sample","sessionId":"other"})).is_err());
        assert!(read_at(dir.path(), &[], "current", args.clone()).is_err());
        fs::write(&path, vec![b' '; usize::try_from(MAX_BYTES).unwrap() + 1]).unwrap();
        assert!(read("current", args.clone()).is_err());
        #[cfg(unix)]
        {
            fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink("elsewhere", path).unwrap();
            assert!(read("current", args).is_err());
        }
    }
}
