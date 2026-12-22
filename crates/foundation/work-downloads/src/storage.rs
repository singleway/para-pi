//! Storage shared by the ParaPi desktop, local node and update installer.

use std::{ffi::OsString, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Platform {
    Windows,
    Mac,
    Unix,
}

const PLATFORM: Platform = if cfg!(windows) {
    Platform::Windows
} else if cfg!(target_os = "macos") {
    Platform::Mac
} else {
    Platform::Unix
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Directory {
    Config,
    Node,
    Runtime,
    Updates,
}

/// Resolves the unified desktop data directory for the current profile.
/// An absolute `PARA_PI_HOME` selects a separate root. Explicit config and node paths take priority.
#[must_use]
pub fn directory(kind: Directory) -> Option<PathBuf> {
    resolve(kind, PLATFORM, |name| std::env::var_os(name))
}

fn resolve(
    kind: Directory,
    platform: Platform,
    mut environment: impl FnMut(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    let mut path = |name| environment(name).map(PathBuf::from);
    let explicit = match kind {
        Directory::Config => path("PARA_PI_CONFIG_DIR"),
        Directory::Node => path("PARA_PI_DATA_DIR"),
        _ => None,
    };
    if let Some(explicit) = explicit {
        return (kind != Directory::Config || explicit.is_absolute()).then_some(explicit);
    }
    let suffix = match kind {
        Directory::Config => "config",
        Directory::Node => "data/node",
        Directory::Runtime => "runtime",
        Directory::Updates => "cache/updates",
    };
    if let Some(root) = path("PARA_PI_HOME") {
        return root.is_absolute().then(|| root.join(suffix));
    }
    let home = path(if platform == Platform::Windows {
        "USERPROFILE"
    } else {
        "HOME"
    });
    home.map(|home| home.join(".rpi/parapi").join(suffix))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn platform_layouts_use_the_unified_profile() {
        let home = std::env::temp_dir().join("workrpi-layout-home");
        for platform in [Platform::Mac, Platform::Windows, Platform::Unix] {
            let env = |name: &str| match name {
                "HOME" | "USERPROFILE" => Some(home.clone().into_os_string()),
                _ => None,
            };
            for (kind, suffix) in [
                (Directory::Config, "config"),
                (Directory::Node, "data/node"),
                (Directory::Runtime, "runtime"),
                (Directory::Updates, "cache/updates"),
            ] {
                assert_eq!(
                    resolve(kind, platform, env),
                    Some(home.join(".rpi/parapi").join(suffix))
                );
            }
        }
    }

    #[test]
    fn explicit_paths_precede_the_root() {
        let root = std::env::temp_dir().join("custom-workrpi");
        let env = |name: &str| match name {
            "PARA_PI_HOME" => Some(root.clone().into_os_string()),
            "PARA_PI_DATA_DIR" => Some(root.join("node-override").into_os_string()),
            "PARA_PI_CONFIG_DIR" => Some(root.join("config-override").into_os_string()),
            _ => None,
        };
        for (kind, suffix) in [
            (Directory::Config, "config-override"),
            (Directory::Node, "node-override"),
            (Directory::Runtime, "runtime"),
            (Directory::Updates, "cache/updates"),
        ] {
            assert_eq!(resolve(kind, PLATFORM, env), Some(root.join(suffix)));
        }
        assert_eq!(
            resolve(Directory::Node, PLATFORM, |name| (name == "PARA_PI_HOME")
                .then(|| Path::new("relative").into())),
            None
        );
    }
}
