//! Connect extcore's local Host transport to the current desktop Host generation.
use super::{local, read_preferences, supported};
use crate::agent;
use serde::Deserialize;
use serde_json::json;
use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    task::{JoinHandle, JoinSet},
    time::timeout,
};

pub(crate) struct Listener {
    path: PathBuf,
    task: JoinHandle<()>,
}

impl Listener {
    pub(crate) fn start(extension: PathBuf) -> io::Result<Self> {
        // The desktop node supervisor owns this private per-node directory.
        let path = extension
            .parent()
            .filter(|path| path.is_absolute())
            .ok_or_else(|| io::Error::other("missing desktop launcher directory"))?
            .join("rpi.sock");
        let listener = UnixListener::bind(&path)?;
        let launcher = Arc::new(Launcher {
            extension,
            capability: Mutex::default(),
        });
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    result = listener.accept() => {
                        let Ok((client, _)) = result else { break };
                        if let Ok(client) = checked_peer(client) {
                            connections.spawn(Arc::clone(&launcher).serve(client));
                        }
                    }
                    _ = connections.join_next(), if !connections.is_empty() => {}
                }
            }
        });
        Ok(Self { path, task })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_file(&self.path);
    }
}

fn checked_peer(stream: UnixStream) -> io::Result<UnixStream> {
    // SAFETY: This reads the effective UID and takes no pointers.
    if stream.peer_cred()?.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "local Host peer belongs to another user",
        ));
    }
    Ok(stream)
}

struct Launcher {
    extension: PathBuf,
    capability: Mutex<Option<(PathBuf, SystemTime, bool)>>,
}

impl Launcher {
    fn supports_host(&self, runtime: &Path) -> io::Result<bool> {
        let modified = runtime.metadata()?.modified()?;
        let mut entry = self
            .capability
            .lock()
            .map_err(|_| io::Error::other("native Host capability cache unavailable"))?;
        if let Some((path, stamp, supported)) = &*entry
            && path == runtime
            && *stamp == modified
        {
            return Ok(*supported);
        }
        let supported = supported(runtime);
        *entry = Some((runtime.to_owned(), modified, supported));
        Ok(supported)
    }

    async fn serve(self: Arc<Self>, client: UnixStream) {
        let mut client = BufReader::new(client);
        let result = self.open(&mut client).await;
        if let Err(error) = result {
            let reply = json!({"type":"error", "message":error.to_string()});
            let _ = timeout(Duration::from_secs(5), async {
                client.write_all(format!("{reply}\n").as_bytes()).await?;
                client.flush().await
            })
            .await;
        }
    }

    async fn open(self: Arc<Self>, client: &mut BufReader<UnixStream>) -> io::Result<()> {
        let frame = timeout(Duration::from_secs(5), read_frame(client, 64 * 1024)).await??;
        if frame.is_empty() {
            return Ok(()); // extcore's service readiness probe
        }
        let request: Open = serde_json::from_slice(&frame)?;
        if request.version != 1 || !request.workspace.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid local Host opening request",
            ));
        }
        let exact = request.rpc.exact();
        let launcher = self.clone();
        let (runtime, host) = tokio::task::spawn_blocking(move || {
            let runtime = agent::runtime_path(&launcher.extension).map_err(io::Error::other)?;
            let prefs = read_preferences().map_err(io::Error::other)?;
            let host = (prefs.enabled && launcher.supports_host(&runtime)?)
                .then(|| local::connect(&prefs, &runtime, &launcher.extension, exact))
                .transpose()?;
            Ok::<_, io::Error>((runtime, host))
        })
        .await??;
        if let Some((stream, _lease)) = host {
            let mut host = checked_peer(UnixStream::from_std(stream)?)?;
            timeout(Duration::from_secs(5), host.write_all(&frame)).await??;
            // The lease follows the stream until native finishes retiring the session.
            let _ = tokio::io::copy_bidirectional(client, &mut host).await;
            Ok(())
        } else {
            request.stdio(client, &runtime, &self.extension).await
        }
    }
}

async fn read_frame(
    input: &mut (impl tokio::io::AsyncBufRead + Unpin),
    limit: u64,
) -> io::Result<Vec<u8>> {
    let mut frame = Vec::new();
    input.take(limit + 1).read_until(b'\n', &mut frame).await?;
    if !frame.is_empty() && (frame.len() as u64 > limit || frame.last() != Some(&b'\n')) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid local Host RPC frame",
        ));
    }
    Ok(frame)
}

// The local Host v1 fields used by extcore. The Host path forwards the original
// bytes. Convert to argv only for the existing host-disabled/older-runtime mode.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    version: u32,
    workspace: PathBuf,
    rpc: Rpc,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rpc {
    provider: Option<String>,
    model: Option<String>,
    session: Option<PathBuf>,
    session_id: Option<String>,
    session_dir: PathBuf,
    fork: Option<String>,
    fork_entry: Option<String>,
    fork_at: Option<bool>,
    resource_config: Option<PathBuf>,
    resource_transition: Option<PathBuf>,
    trust_override: Option<bool>,
    no_session: bool,
    native_durable: bool,
    snapshots: bool,
    permission_gate: bool,
    bypass: bool,
}

impl Rpc {
    fn exact(&self) -> bool {
        self.resource_config.is_some() || self.resource_transition.is_some()
    }

    fn append_to(&self, command: &mut std::process::Command) {
        use std::ffi::{OsStr, OsString};
        for (flag, value) in [
            ("--provider", self.provider.as_deref().map(OsStr::new)),
            ("--model", self.model.as_deref().map(OsStr::new)),
            ("--session", self.session.as_deref().map(Path::as_os_str)),
            ("--session-id", self.session_id.as_deref().map(OsStr::new)),
            ("--session-dir", Some(self.session_dir.as_os_str())),
            ("--fork", self.fork.as_deref().map(OsStr::new)),
            ("--fork-entry", self.fork_entry.as_deref().map(OsStr::new)),
            (
                "--resource-config",
                self.resource_config.as_deref().map(Path::as_os_str),
            ),
            (
                "--resource-transition",
                self.resource_transition.as_deref().map(Path::as_os_str),
            ),
        ] {
            if let Some(value) = value {
                if value.as_encoded_bytes().starts_with(b"-") {
                    let mut argument = OsString::from(format!("{flag}="));
                    argument.push(value);
                    command.arg(argument);
                } else {
                    command.arg(flag).arg(value);
                }
            }
        }
        if let Some(at) = self.fork_at {
            command.arg(if at {
                "--fork-position=at"
            } else {
                "--fork-position=before"
            });
        }
        if let Some(trusted) = self.trust_override {
            command.arg(if trusted { "--approve" } else { "--no-approve" });
        }
        if self.no_session {
            command.arg("--no-session");
        }
        if !self.native_durable {
            command.arg("--no-native-durable");
        }
        if self.snapshots {
            command.arg("--rpc-message-updates=snapshot");
        }
        if self.bypass {
            command.arg("--bypass").env("RPI_PERMISSION_GATE", "0");
        } else if self.permission_gate {
            command.arg("--permission-gate");
        }
    }
}

impl Open {
    async fn stdio(
        &self,
        client: &mut BufReader<UnixStream>,
        runtime: &Path,
        extension: &Path,
    ) -> io::Result<()> {
        let mut command = agent::native_command(runtime);
        command
            .args(["--mode", "rpc"])
            .current_dir(&self.workspace)
            .env("RPI_RPC_EXECUTION_LIFECYCLE", "correlated-v1")
            .env("RPI_RPC_CANCEL_ON_EOF", "1")
            .env_remove("RPI_RPC_LOCAL_USER_SHELL")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        self.rpc.append_to(&mut command);
        if !self.rpc.exact() {
            agent::attach_desktop_extension(&mut command, extension);
        }
        let mut tree = rpi_mcp_core::ProcessTree::spawn(&mut command)?;
        let child = tree.child_mut();
        let pid = child.id();
        let mut input = tokio::process::ChildStdin::from_std(
            child
                .stdin
                .take()
                .ok_or_else(|| io::Error::other("missing native stdin"))?,
        )?;
        let mut output = BufReader::new(tokio::process::ChildStdout::from_std(
            child
                .stdout
                .take()
                .ok_or_else(|| io::Error::other("missing native stdout"))?,
        )?);
        let stderr = tokio::process::ChildStderr::from_std(
            child
                .stderr
                .take()
                .ok_or_else(|| io::Error::other("missing native stderr"))?,
        )?;
        let mut diagnostics = tokio::spawn(stderr_tail(stderr));
        let startup = timeout(Duration::from_secs(60), async {
            let ready = read_frame(&mut output, 1024 * 1024).await?;
            let value: serde_json::Value = serde_json::from_slice(&ready)?;
            if value["type"] != "ready" || value["protocol"] != "rpi" {
                return Err(io::Error::other(
                    "native runtime did not advertise protocol rpi",
                ));
            }
            let id = match &self.rpc.session_id {
                Some(id) => id.clone(),
                None => {
                    // Reopen and fork let native select the identifier from history.
                    input
                        .write_all(b"{\"id\":\"parapi-open\",\"type\":\"get_state\"}\n")
                        .await?;
                    loop {
                        let reply: serde_json::Value =
                            serde_json::from_slice(&read_frame(&mut output, 1024 * 1024).await?)?;
                        if reply["id"] == "parapi-open" {
                            break reply["data"]["sessionId"]
                                .as_str()
                                .ok_or_else(|| {
                                    io::Error::other("native runtime did not return a session id")
                                })?
                                .to_owned();
                        }
                    }
                }
            };
            Ok::<_, io::Error>((ready, id))
        })
        .await
        .map_err(io::Error::from)
        .and_then(|result| result);
        let (ready, session_id) = match startup {
            Ok(ready) => ready,
            Err(error) => {
                tree.stop();
                let tail = timeout(Duration::from_millis(250), &mut diagnostics).await;
                diagnostics.abort();
                if let Ok(Ok(tail)) = tail
                    && !tail.trim().is_empty()
                {
                    return Err(io::Error::other(format!("{error}: {}", tail.trim())));
                }
                return Err(error);
            }
        };
        let opened = json!({"type":"opened", "host_pid":pid, "agent_id":uuid::Uuid::new_v4(), "session_id":session_id});
        client.write_all(format!("{opened}\n").as_bytes()).await?;
        client.write_all(&ready).await?;
        client.flush().await?;
        let (mut read, mut write) = tokio::io::split(client);
        let upstream = async {
            tokio::io::copy(&mut read, &mut input).await?;
            input.shutdown().await
        };
        let downstream = tokio::io::copy(&mut output, &mut write);
        tokio::pin!(downstream);
        let _ = tokio::select! {
            result = &mut downstream => result,
            result = upstream => {
                match result {
                    Ok(()) => timeout(Duration::from_secs(5), downstream).await.map_err(io::Error::from).and_then(|result| result),
                    Err(error) => Err(error),
                }
            }
        };
        Ok(())
    }
}

// Drain stderr for the lifetime of a dedicated child and bound startup diagnostics.
async fn stderr_tail(mut stderr: tokio::process::ChildStderr) -> String {
    const LIMIT: usize = 4096;
    let mut tail = Vec::new();
    let mut buffer = [0; LIMIT];
    while let Ok(count) = stderr.read(&mut buffer).await {
        if count == 0 {
            break;
        }
        let excess = (tail.len() + count).saturating_sub(LIMIT);
        tail.drain(..excess);
        tail.extend_from_slice(&buffer[..count]);
    }
    String::from_utf8_lossy(&tail).into_owned()
}
