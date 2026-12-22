//! RPC-only local runtime configuration and workspace ownership.
//!
//! This module never launches a process or configures an HTTP service. The native
//! host must retain `LocalRuntime` until all native children owned by the core
//! client have shut down. Dropping it earlier releases the workspace lock while
//! those children may still be using the data directory.

use crate::desktop::{RuntimeLookup, resolve_runtime};
use fs2::FileExt;
use std::{
    fs::{File, OpenOptions},
    path::PathBuf,
};
use work_downloads::storage::{Directory, directory};

#[derive(Debug, thiserror::Error)]
pub enum PrepareError {
    #[error("{0}")]
    Runtime(#[from] RuntimeLookup),
    #[error(
        "本机节点已由另一个 ParaPi 宿主使用（桌面或无头进程）；请返回原窗口，或用 --connect <节点地址> 连接并独立登录。"
    )]
    Locked,
    #[error("{0}")]
    Message(String),
}

/// Resolved native runtime paths and an exclusive application-data lock.
///
/// This guard owns only the lock, not native children. Its owner must shut down
/// and await all client-owned children **before** dropping this value. The client
/// may append `rpc` to `data`; the shared lock remains at `data/node.lock`.
#[derive(Debug)]
pub struct LocalRuntime {
    pub rpi: PathBuf,
    pub data: PathBuf,
    lock: File,
}

impl Drop for LocalRuntime {
    fn drop(&mut self) {
        // A child between fork and exec can still hold our file description.
        // Release the lock when the owner drops the guard, even in that window.
        let _ = FileExt::unlock(&self.lock);
    }
}

impl LocalRuntime {
    /// Resolve the application sibling/PATH runtime and platform data directory.
    /// `PARA_PI_RPI_BIN`, when present, is authoritative even if missing.
    pub fn prepare() -> Result<Self, PrepareError> {
        Self::prepare_with(None, None)
    }

    /// Resolve explicit extension-launch paths without mutating process environment.
    #[allow(clippy::needless_pass_by_value)] // Own the launch configuration at the host boundary.
    pub fn prepare_with(
        rpi_override: Option<PathBuf>,
        data_override: Option<PathBuf>,
    ) -> Result<Self, PrepareError> {
        let application = std::env::current_exe()
            .map_err(|_| PrepareError::Message("无法定位应用目录。".into()))?
            .parent()
            .ok_or_else(|| PrepareError::Message("无法定位应用目录。".into()))?
            .to_owned();
        let lookup = resolve_runtime(
            "rpi",
            rpi_override.or_else(|| std::env::var_os("PARA_PI_RPI_BIN").map(PathBuf::from)),
            &application,
            std::env::var_os("PATH"),
        );
        let rpi = match lookup {
            RuntimeLookup::Found { path, .. } => path,
            failure => return Err(PrepareError::Runtime(failure)),
        };
        let data = data_override
            .or_else(|| directory(Directory::Node))
            .ok_or_else(|| PrepareError::Message("无法定位本机节点数据目录。".into()))?;
        Self::from_paths(rpi, data)
    }

    /// Validate an already-resolved runtime and lock the supplied data directory.
    /// No process is started. A missing runtime never falls back to PATH.
    pub fn from_paths(rpi: PathBuf, data: PathBuf) -> Result<Self, PrepareError> {
        if !rpi.is_file() {
            return Err(PrepareError::Runtime(RuntimeLookup::InvalidOverride {
                path: rpi,
            }));
        }
        std::fs::create_dir_all(&data)
            .map_err(|_| PrepareError::Message("无法创建本机节点数据目录。".into()))?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(data.join("node.lock"))
            .map_err(|_| PrepareError::Message("无法打开本机节点锁。".into()))?;
        lock.try_lock_exclusive()
            .map_err(|_| PrepareError::Locked)?;
        Ok(Self { rpi, data, lock })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::find_runtime_on_path;
    use std::path::Path;

    fn binary(directory: &Path) -> PathBuf {
        std::fs::create_dir_all(directory).unwrap();
        let path = directory.join(format!("rpi{}", std::env::consts::EXE_SUFFIX));
        // A non-executable fixture also proves preparation never launches it.
        std::fs::write(&path, "fixture").unwrap();
        path
    }

    #[test]
    fn runtime_precedence_override_then_sibling_then_path() {
        let temp = tempfile::tempdir().unwrap();
        let application = temp.path().join("app");
        let sibling = binary(&application);
        let explicit = binary(&temp.path().join("override"));
        let first = binary(&temp.path().join("path-first"));
        let second = binary(&temp.path().join("path-second"));
        let search =
            std::env::join_paths([first.parent().unwrap(), second.parent().unwrap()]).unwrap();
        let resolve = |override_path| {
            find_runtime_on_path("rpi", override_path, &application, Some(search.clone()))
        };
        assert_eq!(resolve(Some(explicit.clone())), Some(explicit));
        assert_eq!(resolve(None), Some(sibling.clone()));
        assert_eq!(resolve(Some(temp.path().join("missing"))), None);
        std::fs::remove_file(sibling).unwrap();
        assert_eq!(resolve(None), Some(first.clone()));
        std::fs::remove_file(first).unwrap();
        assert_eq!(resolve(None), Some(second.clone()));
        std::fs::remove_file(second).unwrap();
        assert_eq!(resolve(None), None);
    }

    #[test]
    fn missing_runtime_does_not_create_data() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let error =
            LocalRuntime::from_paths(temp.path().join("missing"), data.clone()).unwrap_err();
        assert!(error.to_string().contains("PARA_PI_RPI_BIN"));
        assert!(!data.exists());
        assert!(LocalRuntime::from_paths(temp.path().to_owned(), data).is_err());
    }

    #[test]
    fn lock_is_exclusive_and_released_on_drop() {
        let temp = tempfile::tempdir().unwrap();
        let rpi = binary(temp.path());
        let data = temp.path().join("data");
        let runtime = LocalRuntime::from_paths(rpi.clone(), data.clone()).unwrap();
        assert_eq!(runtime.rpi, rpi);
        assert_eq!(runtime.data, data);
        assert!(data.join("node.lock").is_file());
        assert!(!data.join("rpc").exists());
        let error = LocalRuntime::from_paths(rpi.clone(), data.clone()).unwrap_err();
        assert!(error.to_string().contains("另一个 ParaPi 宿主"));
        // Compatibility mode and RPC use the very same lock file.
        let competing = OpenOptions::new()
            .read(true)
            .write(true)
            .open(data.join("node.lock"))
            .unwrap();
        assert!(competing.try_lock_exclusive().is_err());
        drop(competing);
        // A concurrent process launch can briefly hold a duplicate until exec.
        let inherited = runtime.lock.try_clone().unwrap();
        drop(runtime);
        let restarted = LocalRuntime::from_paths(rpi, data).unwrap();
        drop(inherited);
        drop(restarted);
    }
}
