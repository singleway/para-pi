//! Exercise the settings check and node catalog in an isolated desktop environment.
#[cfg(unix)]
#[test]
fn pnpm_adapter_outside_desktop_path() {
    use std::{env, fs, os::unix::fs::PermissionsExt, process::Command};
    use work_node_runtime::{
        managed_acp::{Check, check_connection, pi_providers},
        workspace::LocalWorkspace,
    };
    const CHILD: &str = "WORK_TEST_PNPM_ACP_CHILD";
    if let Some(base) = env::var_os(CHILD) {
        let base = std::path::PathBuf::from(base);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let workspace =
                    LocalWorkspace::new(env::current_exe().unwrap(), base.join("data")).unwrap();
                let agents = workspace.agent_backends().await.unwrap();
                let claude = agents.iter().find(|a| a.id == "claude").unwrap();
                if env::var_os("PARA_PI_CLAUDE_ACP_BIN").is_some() {
                    assert!(
                        !claude.available,
                        "Broken override must not fall back to pnpm"
                    );
                    workspace.shutdown().await;
                    return;
                }
                assert!(claude.available, "{:?}", claude.reason);
                assert!(pi_providers(&base.join("settings.json")).unwrap().is_none());
                assert_eq!(
                    check_connection(&base.join("settings.json"), "claude").await,
                    Check::Ready
                );
                workspace.shutdown().await;
            });
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let custom = root.join("pnpm home");
    let default = root.join(if cfg!(target_os = "macos") {
        "Library/pnpm"
    } else {
        ".local/share/pnpm"
    });
    for bin in [custom.join("bin"), custom.clone(), default.join("bin")] {
        fs::create_dir_all(&bin).unwrap();
        let adapter = bin.join("claude-agent-acp");
        fs::write(&adapter, "#!/bin/sh\nexec pnpm-fixture-node\n").unwrap();
        let node = bin.join("pnpm-fixture-node");
        fs::write(&node, r#"#!/bin/sh
while read -r line; do
  case "$line" in
    *initialize*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}' ;;
    *session/new*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"pnpm-fixture"}}' ;;
  esac
done
"#).unwrap();
        for path in [&adapter, &node] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::copy(&adapter, bin.join("pi-acp")).unwrap();
        let mut child = Command::new(env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "pnpm_adapter_outside_desktop_path",
                "--nocapture",
            ])
            .env_clear()
            .env(CHILD, &root)
            .env("HOME", &root)
            .env("TMPDIR", &root)
            .env("PATH", "/usr/bin:/bin");
        if bin.starts_with(&custom) {
            child.env("PNPM_HOME", &custom);
        }
        let result = child.output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            child
                .env("PARA_PI_CLAUDE_ACP_BIN", root.join("missing"))
                .status()
                .unwrap()
                .success()
        );
        fs::remove_file(bin.join("pi-acp")).unwrap();
        fs::remove_file(adapter).unwrap();
        fs::remove_file(node).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn custom_agent_probes_preserve_argument_boundaries_and_legacy_paths() {
    use std::{fs, os::unix::fs::PermissionsExt};
    use work_node_runtime::managed_acp::{AgentProfile, Check, check_connection, check_custom};
    const CHILD: &str = "WORK_TEST_CUSTOM_ACP_CHILD";
    if let Some(root) = std::env::var_os(CHILD) {
        let workspace = work_node_runtime::workspace::LocalWorkspace::new(
            std::env::current_exe().unwrap(),
            std::path::PathBuf::from(root).join("data"),
        )
        .unwrap();
        let catalog = workspace.agent_backends().await.unwrap();
        let demo = catalog.iter().find(|a| a.id == "demo").unwrap();
        assert_eq!(demo.name, "测试 Agent");
        assert!(demo.available);
        let id = workspace
            .create_session_with_backend(None, "demo")
            .await
            .unwrap();
        let binding = workspace.session_agent_binding(&id).await.unwrap();
        assert_eq!(binding.backend, "demo");
        assert_eq!(binding.external_session_id.as_deref(), Some("fixture"));
        workspace.shutdown().await;
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("agent with spaces");
    let settings = dir.path().join("settings.json");
    fs::write(&program, r#"#!/bin/sh
if [ "${0##*/}" != legacy ]; then
    [ "$#" -eq 3 ] && [ "$1" = '--acp' ] && [ "$2" = '中文 a b' ] && [ "$3" = '--acp' ] || exit 2
fi
while read -r line; do
  case "$line" in
    *initialize*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}' ;;
    *session/new*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"fixture"}}' ;;
    *session/prompt*) exit 3 ;;
  esac
done
"#).unwrap();
    let profile = AgentProfile {
        name: "测试 Agent".into(),
        args: vec!["--acp".into(), "中文 a b".into(), "--acp".into()],
    };
    assert_eq!(check_custom(&program, &profile).await, Check::Failed);
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(check_custom(&program, &profile).await, Check::Ready);
    assert!(!settings.exists());
    let legacy = dir.path().join("legacy");
    fs::copy(&program, &legacy).unwrap();
    let config = serde_json::json!({
        "agentCliPaths":{"demo":program,"legacy":legacy},
        "agentProfiles":{"demo":profile}
    });
    fs::write(&settings, config.to_string()).unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "custom_agent_probes_preserve_argument_boundaries_and_legacy_paths",
            "--nocapture",
        ])
        .env(CHILD, dir.path())
        .env(work_downloads::DESKTOP_SETTINGS_ENV, &settings)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    for id in ["demo", "legacy"] {
        assert_eq!(check_connection(&settings, id).await, Check::Ready);
    }
    assert_eq!(check_connection(&settings, "unknown").await, Check::Failed);
}
