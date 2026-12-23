//! Persistent JSON-RPC MCP transport used by rpidive Providers.
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};
use tokio::sync::broadcast;

pub(crate) struct McpSession {
    input: Mutex<std::process::ChildStdin>,
    pending: Mutex<HashMap<u64, mpsc::Sender<Result<Value, String>>>>,
    events: broadcast::Sender<Value>,
    child: Mutex<Child>,
    sequence: std::sync::atomic::AtomicU64,
}

impl McpSession {
    pub(crate) fn open(command: &str) -> Result<Arc<Self>, String> {
        let mut child = Command::new(command)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("无法启动 rpidive MCP Provider：{error}"))?;
        let input = child.stdin.take().ok_or("MCP Provider 没有 stdin。")?;
        let stdout = child.stdout.take().ok_or("MCP Provider 没有 stdout。")?;
        let (events, _) = broadcast::channel(64);
        let session = Arc::new(Self {
            input: Mutex::new(input),
            pending: Mutex::new(HashMap::new()),
            events,
            child: Mutex::new(child),
            sequence: std::sync::atomic::AtomicU64::new(1),
        });
        let reader = Arc::clone(&session);
        thread::Builder::new()
            .name("rpidive-mcp-reader".into())
            .spawn(move || reader.read_loop(BufReader::new(stdout)))
            .map_err(|error| error.to_string())?;
        session.call(
            "initialize",
            &json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "ParaPi", "version": env!("CARGO_PKG_VERSION")}
            }),
        )?;
        session.notify("notifications/initialized", &json!({}))?;
        Ok(session)
    }

    pub(crate) fn call(&self, method: &str, params: &Value) -> Result<Value, String> {
        let id = self
            .sequence
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (sender, receiver) = mpsc::channel();
        self.pending
            .lock()
            .map_err(|_| "MCP 响应队列已失效。")?
            .insert(id, sender);
        self.write(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        receiver
            .recv_timeout(Duration::from_secs(30))
            .map_err(|_| "MCP Provider 响应超时。")?
    }

    pub(crate) fn notify(&self, method: &str, params: &Value) -> Result<(), String> {
        self.write(&json!({"jsonrpc":"2.0","method":method,"params":params}))
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    fn write(&self, value: &Value) -> Result<(), String> {
        let mut input = self.input.lock().map_err(|_| "MCP stdin 已失效。")?;
        serde_json::to_writer(&mut *input, &value).map_err(|error| error.to_string())?;
        input.write_all(b"\n").map_err(|error| error.to_string())?;
        input.flush().map_err(|error| error.to_string())
    }

    fn read_loop(&self, mut reader: impl BufRead) {
        let mut line = String::new();
        while reader.read_line(&mut line).is_ok_and(|size| size > 0) {
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                line.clear();
                continue;
            };
            if let Some(id) = value.get("id").and_then(Value::as_u64) {
                let result = if let Some(error) = value.get("error") {
                    Err(format!("MCP Provider 错误：{error}"))
                } else {
                    Ok(value.get("result").cloned().unwrap_or(Value::Null))
                };
                if let Ok(mut pending) = self.pending.lock()
                    && let Some(sender) = pending.remove(&id)
                {
                    let _ = sender.send(result);
                }
            } else {
                let _ = self.events.send(value);
            }
            line.clear();
        }
        if let Ok(mut pending) = self.pending.lock() {
            for (_, sender) in pending.drain() {
                let _ = sender.send(Err("MCP Provider 已断开。".into()));
            }
        }
    }
}

impl Drop for McpSession {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
