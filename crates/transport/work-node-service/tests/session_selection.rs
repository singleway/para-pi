//! A restarted native host must use its own session's confirmed selections.

#[path = "../../../../tests/support/legacy_fixture.rs"]
mod legacy_fixture;

use serde_json::{Value, json};
use std::path::PathBuf;
use work_client::LocalWorkspace;

#[tokio::test]
async fn native_model_and_thinking_survive_host_and_node_restarts() {
    // The optional native smoke run uses an isolated rpi agent directory with
    // provider-a and provider-b both supplying shared-model, and defaults a/low.
    let runtime = std::env::var_os("WORK_TEST_SESSION_SELECTION_RPI").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_work-server-rpc-fixture")),
        PathBuf::from,
    );
    let real_runtime = std::env::var_os("WORK_TEST_SESSION_SELECTION_RPI").is_some();
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("node");
    let make_owner = || {
        LocalWorkspace::with_session_dir(
            runtime.clone(),
            data.clone(),
            Some(root.path().join("sessions")),
        )
        .unwrap()
    };
    let owner = make_owner();
    let project = owner
        .create_project("model memory", None, false)
        .await
        .unwrap();
    let seed = |slot: &str| {
        let id = if real_runtime {
            format!("12345678-abcd-4abc-8def-12345678900{slot}")
        } else {
            format!("session-selection-fixture-{slot}")
        };
        legacy_fixture::seed_legacy(&data, &project.id, &id)
    };
    let first = seed("1");
    let second = seed("2");

    let initial: Value = owner
        .command_data(&first, "get_state", Value::Null)
        .await
        .unwrap();
    assert_eq!(initial["provider"], "provider-a");
    owner
        .set_model_with_provider(&first, "shared-model", "provider-b")
        .await
        .unwrap();
    owner.set_thinking_level(&first, "high").await.unwrap();
    owner.set_thinking_level(&second, "medium").await.unwrap();
    assert!(
        owner
            .set_model_with_provider(&first, "shared-model", "missing-provider")
            .await
            .is_err()
    );

    owner.suspend().await;
    // A command is also an entry point for a cold session, before the UI reads it.
    assert_selection(&owner, &first, "provider-b", "high").await;
    owner.shutdown().await;
    drop(owner);

    let reopened = make_owner();
    reopened.open_session(&first).await.unwrap();
    assert_selection(&reopened, &first, "provider-b", "high").await;
    assert_selection(&reopened, &second, "provider-a", "medium").await;
    if !real_runtime {
        // Older hosts can acknowledge set_model without returning the identifiers.
        reopened.set_model(&second, "shared-model").await.unwrap();
        reopened.suspend().await;
        assert_selection(&reopened, &second, "provider-b", "medium").await;

        let fallback = PathBuf::from(&project.path).join("provider-b-fallback");
        std::fs::write(&fallback, []).unwrap();
        assert!(
            reopened
                .command_data::<Value>(&first, "prompt", json!({"message":"fixture only"}))
                .await
                .is_err(),
            "a successful RPC for a different provider must not unlock the run"
        );
        std::fs::remove_file(fallback).unwrap();
        let disabled = PathBuf::from(project.path).join("provider-b-disabled");
        std::fs::write(disabled, []).unwrap();
        reopened.suspend().await;
        assert!(
            reopened
                .command_data::<Value>(&first, "prompt", json!({"message":"fixture only"}))
                .await
                .is_err()
        );
        reopened
            .set_model_with_provider(&first, "shared-model", "provider-a")
            .await
            .unwrap();
        assert_selection(&reopened, &first, "provider-a", "high").await;
    }
    reopened.shutdown().await;
}

#[test]
fn model_defaults_use_an_isolated_agent_directory() {
    let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let worker = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "global_model_selection_worker", "--nocapture"])
        .env("WORK_TEST_MODEL_DEFAULT_ROOT", root.path())
        .env("RPI_CODING_AGENT_DIR", root.path().join("agent"))
        .output()
        .unwrap();
    assert!(
        worker.status.success(),
        "worker failed: {}\n{}",
        String::from_utf8_lossy(&worker.stdout),
        String::from_utf8_lossy(&worker.stderr)
    );
}

#[tokio::test]
async fn global_model_selection_worker() {
    let Some(root) = std::env::var_os("WORK_TEST_MODEL_DEFAULT_ROOT").map(PathBuf::from) else {
        return;
    };
    let agent = root.join("agent");
    std::fs::create_dir(&agent).unwrap();
    let settings = agent.join("settings.json");
    std::fs::write(
        &settings,
        br#"{"defaultProvider":"provider-a","defaultModel":"shared-model","theme":"dark"}"#,
    )
    .unwrap();
    let data = root.join("node");
    let owner = LocalWorkspace::with_session_dir(
        env!("CARGO_BIN_EXE_work-server-rpc-fixture").into(),
        data.clone(),
        Some(root.join("sessions")),
    )
    .unwrap();
    let project = owner
        .create_project("Default model", None, false)
        .await
        .unwrap();
    let first = legacy_fixture::seed_legacy(
        &data,
        &project.id,
        "session-selection-fixture-default-first",
    );
    let second = legacy_fixture::seed_legacy(
        &data,
        &project.id,
        "session-selection-fixture-default-second",
    );
    let fresh = legacy_fixture::seed_legacy(
        &data,
        &project.id,
        "session-selection-fixture-default-fresh",
    );
    assert_selection(&owner, &second, "provider-a", "low").await;
    owner
        .command_data::<Value>(
            &first,
            "set_model",
            json!({"modelId":"shared-model","provider":"provider-b","rememberDefault":true}),
        )
        .await
        .unwrap();
    owner
        .command_data::<Value>(
            &first,
            "set_thinking_level",
            json!({"level":"high","rememberDefault":true}),
        )
        .await
        .unwrap();
    assert_selection(&owner, &first, "provider-b", "high").await;
    assert_selection(&owner, &second, "provider-a", "low").await;
    assert_selection(&owner, &fresh, "provider-b", "high").await;
    assert!(owner.command_data::<Value>(&first, "set_model", json!({"modelId":"shared-model","provider":"missing-provider","rememberDefault":true})).await.is_err());
    let saved: Value = serde_json::from_slice(&std::fs::read(settings).unwrap()).unwrap();
    assert_eq!(
        saved,
        json!({"defaultProvider":"provider-b","defaultModel":"shared-model","defaultThinkingLevel":"high","theme":"dark"})
    );
    check_added_model(&owner, &first, &second).await;
    owner.shutdown().await;
}

async fn assert_selection(owner: &LocalWorkspace, session: &str, provider: &str, thinking: &str) {
    let actual = owner.runtime_state(session).await.unwrap();
    assert_eq!(actual.model_id.as_deref(), Some("shared-model"));
    assert_eq!(actual.provider.as_deref(), Some(provider));
    assert_eq!(actual.thinking_level.as_deref(), Some(thinking));
}

async fn check_added_model(owner: &LocalWorkspace, idle: &str, busy: &str) {
    async fn pid(owner: &LocalWorkspace, id: &str) -> Value {
        owner
            .command_data::<Value>(id, "get_state", Value::Null)
            .await
            .unwrap()["fixturePid"]
            .clone()
    }
    let initial = pid(owner, idle).await;
    let other = pid(owner, busy).await;
    let node = owner.node_owner();
    let revision = node.provider_catalog().await.unwrap().revision;
    node.provider_mutate(
        serde_json::from_value(json!({
            "expectedRevision":revision, "action":{"type":"upsert", "definition":{
                "id":"added", "api":"openai-responses", "baseUrl":"https://example.invalid/v1",
                "models":[{"id":"shared-model", "name":"Added"}]
            }}
        }))
        .unwrap(),
    )
    .await
    .unwrap();
    let switch = json!({"modelId":"shared-model","provider":"added","rememberDefault":true});
    assert_eq!(owner.models(idle).await.unwrap().len(), 1);
    assert_eq!(pid(owner, idle).await, initial);
    owner
        .prompt(busy, "headless-owner-hold-fixture")
        .await
        .unwrap();
    assert!(
        owner
            .command_data::<Value>(busy, "set_model", switch.clone())
            .await
            .is_err()
    );
    assert_eq!(pid(owner, busy).await, other);
    owner
        .command_data::<Value>(idle, "set_model", switch.clone())
        .await
        .unwrap();
    assert_selection(owner, idle, "added", "high").await;
    let refreshed = pid(owner, idle).await;
    assert_ne!(refreshed, initial);
    assert_eq!(owner.models(idle).await.unwrap().len(), 2);
    owner
        .command_data::<Value>(idle, "set_model", switch)
        .await
        .unwrap();
    assert_eq!(pid(owner, idle).await, refreshed);
    assert_eq!(pid(owner, busy).await, other);
}

#[test]
#[ignore = "requires WORK_TEST_RPI pointing to a native RPC executable"]
fn real_model_added_to_open_session() {
    let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "real_picker_worker", "--nocapture"])
        .env("WORK_TEST_PICKER_ROOT", root.path())
        .env("HOME", root.path())
        .env("USERPROFILE", root.path())
        .env("RPI_CODING_AGENT_DIR", root.path().join("agent"))
        .status()
        .unwrap();
    assert!(result.success());
}

#[tokio::test]
async fn real_picker_worker() {
    let Some(root) = std::env::var_os("WORK_TEST_PICKER_ROOT").map(PathBuf::from) else {
        return;
    };
    let agent = root.join("agent");
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::write(
        agent.join("settings.json"),
        br#"{"defaultProvider":"fixture","defaultModel":"old"}"#,
    )
    .unwrap();
    let data = root.join("data");
    let bin = PathBuf::from(std::env::var_os("WORK_TEST_RPI").unwrap());
    let sessions = Some(root.join("sessions"));
    let owner = if let Some(socket) = std::env::var_os("WORK_TEST_PICKER_SOCKET") {
        let node = work_node_runtime::workspace::LocalWorkspace::with_runtime_launcher_and_host(
            bin.clone(),
            data.clone(),
            bin,
            socket.into(),
            sessions,
        )
        .unwrap();
        LocalWorkspace::from_node_owner(std::sync::Arc::new(node))
    } else {
        LocalWorkspace::with_session_dir(bin, data.clone(), sessions).unwrap()
    };
    let node = owner.node_owner();
    let project = owner
        .create_project("Model refresh", None, false)
        .await
        .unwrap();
    let session =
        legacy_fixture::seed_legacy(&data, &project.id, "b935cde0-eeaa-4252-87c5-1acff14dcba6");
    for with_new in [false, true] {
        let mut models = vec![json!({"id":"old","name":"Existing"})];
        if with_new {
            models.push(json!({"id":"new","name":"Added"}));
        }
        let revision = node.provider_catalog().await.unwrap().revision;
        node.provider_mutate(serde_json::from_value(json!({
            "expectedRevision":revision, "action":{"type":"upsertWithKey", "key":"fixture-only", "definition":{
                "id":"fixture", "api":"openai-completions", "baseUrl":"http://127.0.0.1:1/v1", "models":models
            }}
        })).unwrap()).await.unwrap();
        assert_eq!(
            owner
                .runtime_state(&session)
                .await
                .unwrap()
                .model_id
                .as_deref(),
            Some("old")
        );
    }
    owner
        .command_data::<Value>(
            &session,
            "set_model",
            json!({"modelId":"new","provider":"fixture","rememberDefault":true}),
        )
        .await
        .unwrap();
    let state = owner.runtime_state(&session).await.unwrap();
    assert_eq!(state.provider.as_deref(), Some("fixture"));
    assert_eq!(state.model_id.as_deref(), Some("new"));
    owner.shutdown().await;
}
