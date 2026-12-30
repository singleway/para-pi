//! One isolated RPC process owns the extension's login state across interaction steps.
use super::{
    super::{LIMIT, PROVIDER_RPC_ARGS, id_ok, registered_oauth},
    AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, EXCHANGE_TIMEOUT, Instant, JoinHandle,
    LocalWorkspace, Login, LoginOutput, START_TIMEOUT, SUBSCRIPTION_LOGIN_TIMEOUT,
    SUBSCRIPTION_URL_LIMIT, Stdio, WorkspaceError, conflict, flow_id, invalid, lock_provider_files,
    oneshot, rejected, snapshot, timeout_at, unavailable,
};
use serde_json::{Value, json};
use tokio::{
    process::{Child, ChildStdin},
    sync::mpsc,
};
use work_node_api::api::{OAuthDisplay, ProviderLogin, ProviderLoginStep};

// No RPC frames or extension errors are returned verbatim to the caller.
struct Rpc {
    _child: Child,
    input: ChildStdin,
    output: LoginOutput,
    serial: u64,
}

impl Rpc {
    fn launch(workspace: &LocalWorkspace) -> Result<Self, WorkspaceError> {
        let executable = &workspace.inner.executable;
        let executable = if executable.components().count() > 1 && executable.is_relative() {
            std::fs::canonicalize(executable).map_err(|_| unavailable())?
        } else {
            executable.clone()
        };
        let mut cmd = rpi_extcore::process::background_command(executable);
        #[cfg(unix)]
        super::detach_from_terminal(&mut cmd);
        let mut child = cmd
            .args(["--no-approve"])
            .args(PROVIDER_RPC_ARGS)
            .current_dir(&workspace.inner.control_root)
            .env("RPI_CODING_AGENT_DIR", workspace.inner.providers.root()?)
            .env_remove("RPI_SESSION_ID")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| unavailable())?;
        Ok(Self {
            input: child.stdin.take().ok_or_else(unavailable)?,
            output: BufReader::new(child.stdout.take().ok_or_else(unavailable)?.take(LIMIT)),
            _child: child,
            serial: 0,
        })
    }

    async fn call(&mut self, mut request: Value) -> Result<Value, WorkspaceError> {
        self.serial += 1;
        let id = format!("login-{}", self.serial);
        request["id"] = json!(id);
        let mut bytes = serde_json::to_vec(&request).map_err(|_| rejected())?;
        bytes.push(b'\n');
        self.input
            .write_all(&bytes)
            .await
            .map_err(|_| unavailable())?;
        let mut line = String::new();
        loop {
            line.clear();
            if self
                .output
                .read_line(&mut line)
                .await
                .map_err(|_| unavailable())?
                == 0
            {
                return Err(unavailable());
            }
            let Ok(mut response) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if response["type"] != "response" || response["id"] != id {
                continue;
            }
            if response["command"] != request["type"] || response["success"] != true {
                return Err(rejected());
            }
            return Ok(response["data"].take());
        }
    }

    async fn authorize(
        &mut self,
        provider: &str,
        value: Option<String>,
    ) -> Result<Option<OAuthDisplay>, WorkspaceError> {
        let (action, input) = if let Some(value) = value {
            ("exchange", json!({"value":value}))
        } else {
            // Never turn a caller-provided ID into a CLI credential prompt.
            let data = self.call(json!({"type":"get_auth_status"})).await?;
            if !registered_oauth(&data)
                .is_some_and(|entries| entries.iter().any(|p| p.id == provider))
            {
                return Err(unavailable());
            }
            ("begin", json!({}))
        };
        let data = self
            .call(json!({"type":"oauth","provider":provider,"action":action,"input":input}))
            .await?;
        if data["provider"] != provider {
            return Err(rejected());
        }
        match data["status"].as_str() {
            Some("authenticated") => Ok(None),
            Some("interaction") => display(&data["display"]).map(Some),
            _ => Err(rejected()),
        }
    }
}

fn display(data: &Value) -> Result<OAuthDisplay, WorkspaceError> {
    let url = data["url"]
        .as_str()
        .or_else(|| data["verification_uri"].as_str())
        .ok_or_else(rejected)?;
    if url.len() > SUBSCRIPTION_URL_LIMIT {
        return Err(rejected());
    }
    let parsed = url::Url::parse(url).map_err(|_| rejected())?;
    let display = OAuthDisplay {
        url: url.to_owned(),
        user_code: data["user_code"].as_str().map(str::to_owned),
        instructions: data["instructions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
    };
    if !display.valid()
        || parsed.domain().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(rejected());
    }
    Ok(display)
}

type Step = (
    Option<String>,
    oneshot::Sender<Result<Option<OAuthDisplay>, WorkspaceError>>,
);

pub(in crate::workspace::providers) struct Pending {
    pub(super) flow_id: String,
    provider: String,
    revision: String,
    deadline: Instant,
    input: mpsc::Sender<Step>,
    task: JoinHandle<()>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Pending {
    pub(super) fn active(&self) -> bool {
        self.deadline > Instant::now() && !self.task.is_finished()
    }
    fn new(
        workspace: &LocalWorkspace,
        provider: String,
        revision: String,
    ) -> Result<Self, WorkspaceError> {
        let flow_id = flow_id()?;
        let deadline = Instant::now() + SUBSCRIPTION_LOGIN_TIMEOUT;
        let (input, mut steps) = mpsc::channel::<Step>(1);
        let mut rpc = Rpc::launch(workspace)?;
        let id = provider.clone();
        let task = tokio::spawn(async move {
            while let Ok(Some((value, reply))) = timeout_at(deadline, steps.recv()).await {
                let result = rpc.authorize(&id, value).await;
                let done = !matches!(result, Ok(Some(_)));
                if reply.send(result).is_err() || done {
                    break;
                }
            }
        });
        Ok(Self {
            flow_id,
            provider,
            revision,
            deadline,
            input,
            task,
        })
    }
}

impl LocalWorkspace {
    pub async fn provider_login(
        &self,
        request: ProviderLogin,
    ) -> Result<ProviderLoginStep, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        drop(self.lock()?);
        let store = &self.inner.providers;
        let mut slot = store.login.lock().await;
        let _gate = store.gate.lock().await;
        // Even begin may persist a previously authenticated SDK account.
        let _files = lock_provider_files(store)?;
        let before = snapshot(store)?;
        let (login, value, limit) = match request {
            ProviderLogin::Begin {
                provider,
                expected_revision,
            } => {
                if !id_ok(&provider) {
                    return Err(invalid("invalid provider"));
                }
                if before.revision != expected_revision {
                    return Err(conflict("provider catalog changed"));
                }
                if slot.as_ref().is_some_and(Login::active) {
                    return Err(conflict("another subscription sign-in is in progress"));
                }
                *slot = None;
                (
                    Pending::new(self, provider, expected_revision)?,
                    None,
                    START_TIMEOUT,
                )
            }
            ProviderLogin::Exchange { flow_id, value } => {
                if value.is_empty()
                    || value.len() > SUBSCRIPTION_URL_LIMIT
                    || value.chars().any(|c| c.is_control() || c.is_whitespace())
                {
                    return Err(invalid("invalid subscription callback"));
                }
                let Some(Login::Runtime(login)) = slot.take_if(|item| {
                    matches!(item, Login::Runtime(_)) && item.id() == flow_id && item.active()
                }) else {
                    return Err(conflict("subscription login expired"));
                };
                if before.revision != login.revision {
                    return Err(conflict("provider catalog changed"));
                }
                (login, Some(value), EXCHANGE_TIMEOUT)
            }
        };
        let (tx, rx) = oneshot::channel();
        login.input.try_send((value, tx)).map_err(|_| rejected())?;
        let display = timeout_at(login.deadline.min(Instant::now() + limit), rx)
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| rejected())??;
        if let Some(display) = display {
            let flow_id = login.flow_id.clone();
            *slot = Some(Login::Runtime(login));
            return Ok(ProviderLoginStep::Interaction { flow_id, display });
        }
        // Rebinding the same SDK account may leave the credential byte-identical.
        let saved = snapshot(store)?;
        if !saved.auth.get(&login.provider).is_some_and(|entry| {
            entry["type"] == "oauth" && entry["access"].as_str().is_some_and(|s| !s.is_empty())
        }) {
            return Err(rejected());
        }
        Ok(ProviderLoginStep::Authenticated {
            revision: saved.revision,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{display, json};
    #[test]
    fn interaction_is_bounded_and_excludes_opaque_metadata() {
        let mut raw = json!({"verification_uri":"https://example.org/approval", "user_code":"check", "instructions":["Confirm"], "access_token":"excluded"});
        let safe = serde_json::to_value(display(&raw).unwrap()).unwrap();
        assert_eq!(safe["url"], raw["verification_uri"]);
        assert!(safe.get("access_token").is_none());
        for url in [
            "http://example.org",
            "https://user@example.org",
            "https://example.org/\n",
            "file:///tmp",
        ] {
            raw["url"] = json!(url);
            assert!(display(&raw).is_err());
        }
        raw["url"] = raw["verification_uri"].clone();
        raw["user_code"] = json!("control\ntext");
        assert!(display(&raw).is_err());
    }
}
