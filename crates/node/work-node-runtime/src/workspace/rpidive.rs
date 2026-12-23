//! Generic node-owned computer-use sessions and provider adapters.
use super::rpidive_mcp::McpSession;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

const PROJECT_FIELD: &str = "__workProject";

pub(crate) trait Provider: Send + Sync {
    fn descriptor(&self) -> Value;
    fn open_session(&self) -> Result<Arc<dyn ProviderSession>, String>;
    fn tool(&self, kind: &str) -> Option<&str>;
}

pub(crate) trait ProviderSession: Send + Sync {
    fn call(&self, tool: &str, arguments: Value) -> Result<Value, String>;
    fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Value>;
}

impl ProviderSession for McpSession {
    fn call(&self, tool: &str, arguments: Value) -> Result<Value, String> {
        McpSession::call(
            self,
            "tools/call",
            &json!({"name":tool,"arguments":arguments}),
        )
    }

    fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Value> {
        self.subscribe()
    }
}

struct McpProvider {
    id: String,
    name: String,
    command: String,
    create_tool: String,
    status_tool: String,
    observe_tool: String,
    act_tool: String,
    stop_tool: String,
}

impl McpProvider {
    fn from_descriptor(provider: &work_component_api::RpiDiveProvider) -> Self {
        let tool = |kind: &str, fallback: &str| {
            provider
                .tools
                .get(kind)
                .cloned()
                .unwrap_or_else(|| fallback.into())
        };
        Self {
            id: provider.id.clone(),
            name: provider.name.clone(),
            command: provider.command.clone(),
            create_tool: tool("create", "session_resume"),
            status_tool: tool("status", "session_status"),
            observe_tool: tool("observe", "desktop_observe"),
            act_tool: tool("act", "desktop_act"),
            stop_tool: tool("stop", "session_stop"),
        }
    }

    fn configured() -> Self {
        let value = |name: &str, default: &str| env::var(name).unwrap_or_else(|_| default.into());
        Self {
            id: value("RPI_RPIDIVE_PROVIDER_ID", "external-mcp"),
            name: value("RPI_RPIDIVE_PROVIDER_NAME", "External MCP Provider"),
            command: value("RPI_RPIDIVE_PROVIDER_COMMAND", "rpidive-provider"),
            create_tool: value("RPI_RPIDIVE_CREATE_TOOL", "session_resume"),
            status_tool: value("RPI_RPIDIVE_STATUS_TOOL", "session_status"),
            observe_tool: value("RPI_RPIDIVE_OBSERVE_TOOL", "desktop_observe"),
            act_tool: value("RPI_RPIDIVE_ACT_TOOL", "desktop_act"),
            stop_tool: value("RPI_RPIDIVE_STOP_TOOL", "session_stop"),
        }
    }

    fn available(&self) -> bool {
        Command::new(&self.command)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}

impl Provider for McpProvider {
    fn descriptor(&self) -> Value {
        let available = self.available();
        json!({
            "id": self.id,
            "name": self.name,
            "version": "external",
            "platforms": ["macos", "windows", "linux"],
            "capabilities": ["screen", "mouse", "keyboard", "voice", "mcp"],
            "available": available,
            "reason": if available { Value::Null } else { json!(format!("未找到可运行的 rpidive Provider：{}", self.command)) }
        })
    }

    fn open_session(&self) -> Result<Arc<dyn ProviderSession>, String> {
        Ok(McpSession::open(&self.command)?)
    }

    fn tool(&self, kind: &str) -> Option<&str> {
        Some(match kind {
            "create" => &self.create_tool,
            "status" => &self.status_tool,
            "observe" => &self.observe_tool,
            "act" => &self.act_tool,
            "stop" => &self.stop_tool,
            _ => return None,
        })
    }
}

#[derive(Clone)]
struct Session {
    project: String,
    provider: String,
    mode: String,
    provider_handle: String,
    backend: Arc<dyn ProviderSession>,
}

pub(crate) struct RpiDiveService {
    providers: Mutex<Vec<Arc<dyn Provider>>>,
    sessions: Mutex<HashMap<String, Session>>,
    subscriptions: Mutex<HashMap<String, (String, tokio::sync::broadcast::Receiver<Value>)>>,
}

impl RpiDiveService {
    pub(crate) fn open(descriptors: &[work_component_api::RpiDiveProvider]) -> Arc<Self> {
        Arc::new(Self {
            providers: Mutex::new(build_providers(descriptors)),
            sessions: Mutex::new(HashMap::new()),
            subscriptions: Mutex::new(HashMap::new()),
        })
    }

    pub(crate) fn reload(
        &self,
        descriptors: &[work_component_api::RpiDiveProvider],
    ) -> Result<(), String> {
        *self
            .providers
            .lock()
            .map_err(|_| "rpidive Provider 服务已失效。")? = build_providers(descriptors);
        Ok(())
    }

    pub(crate) fn handler(
        self: &Arc<Self>,
        capability: &'static str,
    ) -> work_component_api::host::Handler {
        let service = Arc::clone(self);
        Arc::new(move |args, local| service.call(capability, args, local))
    }

    fn call(&self, capability: &str, mut args: Value, local: bool) -> Result<Value, String> {
        if !local {
            return Err("rpidive 只允许本机节点调用。".into());
        }
        let project = args
            .as_object_mut()
            .and_then(|map| map.remove(PROJECT_FIELD))
            .and_then(|value| value.as_str().map(str::to_owned))
            .ok_or("缺少已绑定的项目上下文。")?;
        match capability {
            "node.rpidive.providers.list" => Ok(self.providers_list()),
            "node.rpidive.status" | "node.rpidive.session.get" => self.status(&project, &args),
            "node.rpidive.session.create" => self.create(&project, &args),
            "node.rpidive.session.stop" => self.stop(&project, &args),
            "node.rpidive.observe" => self.observe(&project, &args),
            "node.rpidive.act" => self.act(&project, &args),
            "node.rpidive.events.subscribe" => self.subscribe(&project, &args),
            "node.rpidive.events.poll" => self.poll_events(&project, &args),
            _ => Err("未知的 rpidive 能力。".into()),
        }
    }

    fn subscribe(&self, project: &str, args: &Value) -> Result<Value, String> {
        let (_, session) = self.session(project, args)?;
        let id = format!("rpidive-{}", new_id());
        self.subscriptions
            .lock()
            .map_err(|_| "rpidive 订阅服务已失效。")?
            .insert(
                id.clone(),
                (project.to_owned(), session.backend.subscribe()),
            );
        Ok(json!({"subscription": id}))
    }

    fn poll_events(&self, project: &str, args: &Value) -> Result<Value, String> {
        let id = args
            .get("subscription")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or("缺少 rpidive subscription。")?;
        let mut subscriptions = self
            .subscriptions
            .lock()
            .map_err(|_| "rpidive 订阅服务已失效。")?;
        let (owner, receiver) = subscriptions
            .get_mut(id)
            .ok_or("rpidive subscription 不存在。")?;
        if owner != project {
            return Err("rpidive subscription 不属于当前项目。".into());
        }
        let mut events = Vec::new();
        for _ in 0..32 {
            match receiver.try_recv() {
                Ok(event) => events.push(event),
                Err(
                    tokio::sync::broadcast::error::TryRecvError::Empty
                    | tokio::sync::broadcast::error::TryRecvError::Closed,
                ) => break,
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {
                    events.push(json!({"kind":"reset","reason":"events_lagged"}));
                }
            }
        }
        Ok(json!({"events":events,"subscription":id}))
    }

    fn providers_list(&self) -> Value {
        let providers = self.providers.lock().ok();
        json!({"providers": providers.as_ref().map_or_else(Vec::new, |providers| providers.iter().map(|provider| provider.descriptor()).collect())})
    }

    fn provider(&self, id: &str) -> Result<Arc<dyn Provider>, String> {
        self.providers
            .lock()
            .map_err(|_| "rpidive Provider 服务已失效。")?
            .iter()
            .find(|provider| provider.descriptor()["id"] == id)
            .cloned()
            .ok_or_else(|| format!("Provider 不存在：{id}"))
    }

    fn create(&self, project: &str, args: &Value) -> Result<Value, String> {
        let provider_id = args
            .get("providerId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                self.providers.lock().ok()?.iter().find_map(|provider| {
                    let descriptor = provider.descriptor();
                    (descriptor["available"] == true)
                        .then(|| descriptor["id"].as_str().map(str::to_owned))
                        .flatten()
                })
            })
            .ok_or("当前节点没有可用的 rpidive Provider。")?;
        let provider = self.provider(&provider_id)?;
        if provider.descriptor()["available"] != true {
            return Err(provider.descriptor()["reason"]
                .as_str()
                .unwrap_or("Provider 不可用")
                .into());
        }
        let backend = provider.open_session()?;
        let create_tool = provider
            .tool("create")
            .ok_or("Provider 缺少 create 工具映射。")?;
        let provider_result = backend.call(create_tool, args.clone())?;
        let provider_handle = provider_result
            .get("sessionId")
            .or_else(|| provider_result.get("id"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let session_id = format!("rpidive-{}", new_id());
        let mode = args
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("dry-run")
            .to_owned();
        self.sessions
            .lock()
            .map_err(|_| "rpidive 会话服务已失效。")?
            .insert(
                session_id.clone(),
                Session {
                    project: project.into(),
                    provider: provider_id.clone(),
                    mode: mode.clone(),
                    provider_handle: provider_handle.clone(),
                    backend,
                },
            );
        Ok(
            json!({"sessionId":session_id,"providerId":provider_id,"providerSessionId":provider_handle,"mode":mode,"status":"ready","provider":provider_result}),
        )
    }

    fn session(&self, project: &str, args: &Value) -> Result<(String, Session), String> {
        let id = args
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or("缺少 rpidive sessionId。")?;
        let session = self
            .sessions
            .lock()
            .map_err(|_| "rpidive 会话服务已失效。")?
            .get(id)
            .cloned()
            .ok_or("rpidive 会话不存在。")?;
        if session.project != project {
            return Err("rpidive 会话不属于当前项目。".into());
        }
        Ok((id.to_owned(), session))
    }

    fn status(&self, project: &str, args: &Value) -> Result<Value, String> {
        let Some(session_id) = args.get("sessionId").and_then(Value::as_str) else {
            return Ok(json!({"project":project,"providers":self.providers_list()["providers"]}));
        };
        let (_, session) = self.session(project, args)?;
        Ok(
            json!({"sessionId":session_id,"providerId":session.provider,"mode":session.mode,"status":session.backend.call(self.provider(&session.provider)?.tool("status").ok_or("Provider 缺少 status 工具映射。")?, json!({"sessionId":session.provider_handle}))?}),
        )
    }

    fn stop(&self, project: &str, args: &Value) -> Result<Value, String> {
        let (id, session) = self.session(project, args)?;
        let result = session.backend.call(
            self.provider(&session.provider)?
                .tool("stop")
                .ok_or("Provider 缺少 stop 工具映射。")?,
            json!({"sessionId":session.provider_handle}),
        )?;
        self.sessions
            .lock()
            .map_err(|_| "rpidive 会话服务已失效。")?
            .remove(&id);
        Ok(json!({"sessionId":id,"stopped":true,"provider":result}))
    }

    fn observe(&self, project: &str, args: &Value) -> Result<Value, String> {
        let (_, session) = self.session(project, args)?;
        let mut arguments = args.clone();
        if let Some(object) = arguments.as_object_mut() {
            object.remove(PROJECT_FIELD);
        }
        if let Some(object) = arguments.as_object_mut() {
            object.insert("sessionId".into(), json!(session.provider_handle));
        }
        Ok(
            json!({"providerId":session.provider,"sessionId":args["sessionId"],"result":session.backend.call(self.provider(&session.provider)?.tool("observe").ok_or("Provider 缺少 observe 工具映射。")?, arguments)?}),
        )
    }

    fn act(&self, project: &str, args: &Value) -> Result<Value, String> {
        if args.get("dryRun") != Some(&Value::Bool(true)) {
            return Err("rpidive 操作必须显式使用 dryRun=true。".into());
        }
        let (_, session) = self.session(project, args)?;
        let mut arguments = args.clone();
        if let Some(object) = arguments.as_object_mut() {
            object.remove(PROJECT_FIELD);
        }
        if let Some(object) = arguments.as_object_mut() {
            object.insert("sessionId".into(), json!(session.provider_handle));
        }
        Ok(
            json!({"providerId":session.provider,"sessionId":args["sessionId"],"dryRun":true,"result":session.backend.call(self.provider(&session.provider)?.tool("act").ok_or("Provider 缺少 act 工具映射。")?, arguments)?}),
        )
    }
}

fn build_providers(descriptors: &[work_component_api::RpiDiveProvider]) -> Vec<Arc<dyn Provider>> {
    if descriptors.is_empty() && env::var_os("RPI_RPIDIVE_PROVIDER_COMMAND").is_some() {
        vec![Arc::new(McpProvider::configured())]
    } else {
        descriptors
            .iter()
            .map(|descriptor| {
                Arc::new(McpProvider::from_descriptor(descriptor)) as Arc<dyn Provider>
            })
            .collect()
    }
}

fn new_id() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeProvider;
    struct FakeSession;
    impl ProviderSession for FakeSession {
        fn call(&self, tool: &str, arguments: Value) -> Result<Value, String> {
            Ok(match tool {
                "create" => json!({"sessionId":"fake-session"}),
                "status" => json!({"ready":true}),
                "stop" => json!({"stopped":true}),
                _ => json!({"tool":tool,"arguments":arguments}),
            })
        }
        fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Value> {
            let (sender, _) = tokio::sync::broadcast::channel(1);
            sender.subscribe()
        }
    }
    impl Provider for FakeProvider {
        fn descriptor(&self) -> Value {
            json!({"id":"fake","available":true,"capabilities":["screen"]})
        }
        fn open_session(&self) -> Result<Arc<dyn ProviderSession>, String> {
            Ok(Arc::new(FakeSession))
        }
        fn tool(&self, kind: &str) -> Option<&str> {
            Some(match kind {
                "create" => "create",
                "status" => "status",
                "observe" => "observe",
                "act" => "act",
                "stop" => "stop",
                _ => return None,
            })
        }
    }

    fn service() -> RpiDiveService {
        RpiDiveService {
            providers: Mutex::new(vec![Arc::new(FakeProvider) as Arc<dyn Provider>]),
            sessions: Mutex::new(HashMap::new()),
            subscriptions: Mutex::new(HashMap::new()),
        }
    }

    #[test]
    fn sessions_are_project_bound_and_actions_require_dry_run() {
        let service = service();
        let created = service
            .call(
                "node.rpidive.session.create",
                json!({"__workProject":"a","providerId":"fake"}),
                true,
            )
            .unwrap();
        let session = created["sessionId"].as_str().unwrap();
        assert!(
            service
                .call(
                    "node.rpidive.observe",
                    json!({"__workProject":"b","sessionId":session}),
                    true
                )
                .is_err()
        );
        assert!(
            service
                .call(
                    "node.rpidive.act",
                    json!({"__workProject":"a","sessionId":session}),
                    true
                )
                .is_err()
        );
        let result = service
            .call(
                "node.rpidive.act",
                json!({"__workProject":"a","sessionId":session,"dryRun":true,"operation":"click"}),
                true,
            )
            .unwrap();
        assert_eq!(result["dryRun"], true);
        service
            .call(
                "node.rpidive.session.stop",
                json!({"__workProject":"a","sessionId":session}),
                true,
            )
            .unwrap();
        assert!(
            service
                .call(
                    "node.rpidive.status",
                    json!({"__workProject":"a","sessionId":session}),
                    true
                )
                .is_err()
        );
    }
}
