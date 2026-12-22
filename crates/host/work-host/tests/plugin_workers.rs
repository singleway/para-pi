//! Exercises the same executable re-entry and JSON pipes used by the desktop.
use serde_json::{Value, json};
use std::collections::BTreeSet;
use work_host::plugins::{
    Store,
    background::{Command, Supervisor, WORKER_FLAG, hooks::Hook, run_worker},
};
use work_plugin_api::Archive;
const VERSION: &str = "0.1.72";
const PROVIDER: &str = r"
let withdraw
work.on('activate', async () => {
    await Promise.resolve()
    withdraw=work.tools.register({name:'double',description:'Double x',version:'1.0.0',signature:{input:'object',fields:{x:'number'},output:'number'}},async ({x})=>Promise.resolve(2*x))
    work.services.register('sum','1.0.0',async (input,caller) => {
        await Promise.resolve()
        if (input.a === 42) { const until = Date.now()+500; while (Date.now() < until) {} }
        work.events.publish('answer',input.a + input.b)
        return {caller, sum:input.a + input.b}
    }, {input:'object', fields:{a:'number', b:'number'}, output:'object'})
    work.services.register('wrong','1.0.0',()=>false, {output:'number'})
})
work.on('message', () => withdraw())
work.on('deactivate', () => work.log('deactivate'))
work.on('dispose', () => work.log('dispose'))
";
const CONSUMER: &str = r"
let answer = null, tick = false
work.hooks.on('tool.beforeExecute', o=>({...o,value:o.value+1}),{mode:'transform',priority:2})
work.hooks.on('tool.beforeExecute', o=>({...o,value:o.value*2}),{mode:'transform',priority:1})
work.hooks.on('tool.beforeExecute', o=>{o.value=42})
work.hooks.on('tool.beforeExecute', o=>o.value<10,{mode:'intercept',priority:3})
work.hooks.on('session.created', o=>({value:9}),{mode:'transform'})
const off=work.hooks.on('agent.beforeStart',()=>false,{mode:'intercept'})
off()
work.on('activate', () => {
    work.after(100, () => tick = true)
    try { work.events.subscribe('provider','answer',v => answer = v) } catch(e) { work.log(e.message) }
})
work.on('message', async input => {
    await Promise.resolve()
    if (input === 'hang') { while(true) {} }
    if (input === 'state') return {answer, tick, globals:[typeof process,typeof fetch,typeof require]}
    try {
        if (input === 'ungranted') return work.events.publish('answer',1)
        if (input === 'forbidden') return work.services.discover('other')
        if (input === 'slow') return work.services.call('provider','sum','1.0.0',{a:42,b:1})
        if (input === 'invalid') return work.services.call('provider','sum','1.0.0',{a:1,b:'x'})
        if (input === 'output') return work.services.call('provider','wrong','1.0.0',{})
        if (input === 'discover') return work.services.discover('provider')
        return work.services.call('provider','sum',input,{a:2,b:5})
    } catch(e) {return e.message}
})
";

fn archive(id: &str, activation: &str, grants: &[&str], code: &str) -> Vec<u8> {
    let manifest = json!({"schemaVersion":2,"id":id,"version":"1.0.0","name":id,"engines":{"work":"*"},"background":{"activation":activation,"permissions":grants}}).to_string();
    let mut builder = tar::Builder::new(Vec::new());
    for (name, text) in [
        ("plugin.json", manifest.as_str()),
        (
            if activation == "project" {
                "background/project.js"
            } else {
                "background/main.js"
            },
            code,
        ),
    ] {
        let mut header = tar::Header::new_ustar();
        header.set_mode(0o644);
        header.set_size(text.len() as u64);
        builder
            .append_data(&mut header, name, text.as_bytes())
            .unwrap();
    }
    builder.into_inner().unwrap()
}
fn install(id: &str, activation: &str, grants: &[&str], code: &str) -> Store {
    let bytes = archive(id, activation, grants, code);
    let current = Archive::parse(&bytes, VERSION).unwrap();
    assert!(Store::install(&current, None, None).is_err());
    let approved: BTreeSet<_> = grants.iter().copied().map(str::to_owned).collect();
    Store::install_with_inspector_grants(&current, None, None, approved)
        .unwrap()
        .commit_with_archive(&bytes)
        .unwrap()
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some(WORKER_FLAG) => {
            assert!(run_worker());
        }
        Some("--test-worker-host") => {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(check());
        }
        _ => {
            let tmp = tempfile::tempdir().unwrap();
            assert!(
                std::process::Command::new(std::env::current_exe().unwrap())
                    .arg("--test-worker-host")
                    .env("PARA_PI_CONFIG_DIR", tmp.path())
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }
}
fn approved_workers() -> Store {
    assert!(Command::from_panel("desktop.runtime.stop", json!({"plugin":"provider"})).is_err());
    assert!(
        Command::from_panel(
            "desktop.runtime.message",
            json!({"input":1,"plugin":"provider"})
        )
        .is_err()
    );
    assert!(Command::from_panel("desktop.runtime.start", json!({})).is_ok());
    for grants in [
        &[][..],
        &["background.run", "unknown"],
        &["background.run", "background.run"],
        &["background.run", "background.connect.bad"],
    ] {
        assert!(Archive::parse(&archive("bad", "startup", grants, "1"), VERSION).is_err());
    }
    assert!(Archive::parse(&archive("bad", "startup", &["background.run"], ""), VERSION).is_err());
    install(
        "provider",
        "onDemand",
        &[
            "background.run",
            "background.connect.consumer",
            "background.services.provide",
            "background.tools.provide",
            "background.events.publish",
        ],
        PROVIDER,
    );
    install(
        "consumer",
        "startup",
        &[
            "background.run",
            "background.connect.provider",
            "background.hooks.observe",
            "background.hooks.transform",
            "background.hooks.intercept",
            "background.services.call",
            "background.events.subscribe",
        ],
        CONSUMER,
    )
}
struct Fixture {
    supervisor: Supervisor,
    store: Store,
}
impl Fixture {
    fn provider(&self) -> &work_host::plugins::Record {
        self.record("provider")
    }
    fn consumer(&self) -> &work_host::plugins::Record {
        self.record("consumer")
    }
    fn record(&self, id: &str) -> &work_host::plugins::Record {
        self.store
            .records()
            .iter()
            .find(|r| r.manifest.id == id)
            .unwrap()
    }
    async fn control(&self, command: Command) -> Result<Value, String> {
        self.supervisor
            .client
            .invoke(
                "provider",
                self.store.revision,
                &self.provider().sha256,
                command,
            )
            .await
    }
    async fn message(&self, input: &str) -> Result<Value, String> {
        self.supervisor
            .client
            .invoke(
                "consumer",
                self.store.revision,
                &self.consumer().sha256,
                Command::Message(json!(input)),
            )
            .await
    }
    async fn wait_for_start(&self) {
        tokio::time::timeout(std::time::Duration::from_secs(6), async {
            loop {
                let status = self
                    .supervisor
                    .client
                    .invoke(
                        "consumer",
                        self.store.revision,
                        &self.consumer().sha256,
                        Command::Status,
                    )
                    .await
                    .unwrap();
                if status["running"] == true && self.message("state").await.unwrap()["tick"] == true
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
    }
    async fn hooks_and_services(&self) {
        let hook = |event, x| Command::Hook {
            event,
            input: json!({"value":x}),
            context: json!({}),
        };
        let run = |event, x| {
            self.supervisor.client.invoke(
                "consumer",
                self.store.revision,
                &self.consumer().sha256,
                hook(event, x),
            )
        };
        assert_eq!(run(Hook::ToolBeforeExecute, 2).await.unwrap()["value"], 5);
        assert!(run(Hook::ToolBeforeExecute, 5).await.is_err());
        assert_eq!(run(Hook::SessionCreated, 2).await.unwrap()["value"], 2);
        assert_eq!(run(Hook::AgentBeforeStart, 1).await.unwrap()["value"], 1);
        assert!(self.control(hook(Hook::SessionCreated, 1)).await.is_err());
        assert_eq!(
            self.control(Command::Status).await.unwrap()["running"],
            false
        );
        assert_eq!(
            self.message("state").await.unwrap(),
            json!({"tick":true,"answer":null,"globals":["undefined","undefined","undefined"]})
        );
        assert_eq!(
            self.message("discover").await.unwrap(),
            json!({"sum":"1.0.0","wrong":"1.0.0"})
        );
        assert_eq!(
            self.message("invalid").await.unwrap(),
            "Service input rejected"
        );
        assert_eq!(
            self.message("output").await.unwrap(),
            "Service output rejected"
        );
        assert_eq!(self.message("state").await.unwrap()["answer"], Value::Null);
        assert_eq!(
            self.message("2.0.0").await.unwrap(),
            "Service or version unavailable"
        );
        assert_eq!(
            self.message("1.0.0").await.unwrap(),
            json!({"caller":"consumer","sum":7})
        );
        assert_eq!(self.message("state").await.unwrap()["answer"], 7);
        assert_eq!(
            self.message("forbidden").await.unwrap(),
            "Peer connection denied"
        );
        assert_eq!(
            self.message("ungranted").await.unwrap(),
            "Inspector capability grant changed"
        );
    }
    async fn live_tools(&self) {
        let listing = self.control(Command::ListTools).await.unwrap();
        let registration = listing["tools"][0]["registration"].as_str().unwrap();
        let invoke = |input| Command::CallTool {
            name: "double".into(),
            registration: registration.into(),
            input,
        };
        assert_eq!(self.control(invoke(json!({"x":3}))).await.unwrap(), 6);
        assert!(self.control(invoke(json!({"x":"3"}))).await.is_err());
        assert!(
            self.supervisor
                .client
                .invoke(
                    "consumer",
                    self.store.revision,
                    &self.consumer().sha256,
                    Command::ListTools
                )
                .await
                .is_err()
        );
        // This message would unregister the tool. A cancelled caller must
        // never reach the worker, even after its request joined the queue.
        let cancelled = self
            .supervisor
            .client
            .invoke_if(
                "provider",
                self.store.revision,
                &self.provider().sha256,
                Command::Message(Value::Null),
                || Err("cancelled".into()),
            )
            .await;
        assert_eq!(cancelled.unwrap_err(), "cancelled");
        assert_eq!(self.control(invoke(json!({"x":4}))).await.unwrap(), 8);
        self.control(Command::Message(Value::Null)).await.unwrap();
        assert!(self.control(invoke(json!({"x":3}))).await.is_err());
        assert_eq!(
            self.control(Command::ListTools).await.unwrap()["tools"],
            json!([])
        );
        self.control(Command::Stop).await.unwrap();
        assert_eq!(
            self.control(Command::Logs).await.unwrap(),
            json!(["deactivate", "dispose"])
        );
        assert_eq!(
            self.message("discover").await.unwrap(),
            "Peer connection denied"
        );
        self.control(Command::Start).await.unwrap();
        self.control(Command::Reload).await.unwrap();
        assert_ne!(
            self.control(Command::ListTools).await.unwrap()["tools"][0]["registration"],
            registration
        );
        assert!(self.control(invoke(json!({"x":3}))).await.is_err());
        assert_eq!(self.message("1.0.0").await.unwrap()["sum"], 7);
        let metrics = self.control(Command::Metrics).await.unwrap();
        assert!(metrics["calls"].as_u64().unwrap() > 1);
        assert!(metrics["totalUs"].as_u64().unwrap() >= metrics["peakUs"].as_u64().unwrap());
        assert!(
            metrics["recent"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["operation"] == "tool")
        );
        assert!(!metrics.to_string().contains("consumer"));
    }
    async fn independent_refresh(&mut self) {
        let before = self.control(Command::ListTools).await.unwrap();
        self.store = install(
            "unrelated",
            "onDemand",
            &["background.run"],
            "work.on('message',async () => 1)",
        );
        assert_eq!(self.control(Command::ListTools).await.unwrap(), before);
        assert_eq!(self.message("state").await.unwrap()["answer"], 7);
        Store::change("provider", Some(false), VERSION).unwrap();
        self.store = Store::change("provider", Some(true), VERSION).unwrap();
        assert_ne!(self.control(Command::ListTools).await.unwrap(), before);
        assert_eq!(self.message("state").await.unwrap()["answer"], 7);
    }
    async fn recovery_and_revocation(&self) {
        assert!(self.message("hang").await.is_err());
        assert_eq!(
            self.control(Command::Status).await.unwrap()["running"],
            true
        );
        self.wait_for_start().await;
        assert_eq!(self.message("1.0.0").await.unwrap()["sum"], 7);
        let (stale, updated) = tokio::join!(self.message("slow"), async {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            Store::revoke_inspector_grants(self.provider()).unwrap()
        });
        assert!(stale.is_err(), "stale response escaped revoked grant");
        assert!(self.message("state").await.is_err());
        assert!(
            self.supervisor
                .client
                .invoke(
                    "provider",
                    updated.revision,
                    &self.provider().sha256,
                    Command::Start
                )
                .await
                .is_err()
        );
        assert_eq!(
            self.supervisor
                .client
                .invoke(
                    "consumer",
                    updated.revision,
                    &self.consumer().sha256,
                    Command::Message(json!("discover"))
                )
                .await
                .unwrap(),
            Value::from("Peer connection denied")
        );
        println!(
            "Worker IPC, lifecycle, authorization, timers, services, events, runaway termination and revocation passed"
        );
    }
}

async fn check() {
    let mut fixture = Fixture {
        store: approved_workers(),
        supervisor: Supervisor::start(VERSION).unwrap(),
    };
    fixture.wait_for_start().await;
    fixture.hooks_and_services().await;
    fixture.live_tools().await;
    fixture.independent_refresh().await;
    fixture.recovery_and_revocation().await;
    drop(fixture);
    offline_mailbox().await;
    tokio::time::timeout(std::time::Duration::from_secs(12), project_scope())
        .await
        .unwrap();
}

async fn project_scope() {
    use work_host::plugins::background::project::ProjectWorker;
    for invalid in [
        "background.host.browser.read",
        "background.host.runtime.bindProject",
        "background.host.tools.call",
        "background.host.secrets.use",
        "background.host.sessions.open",
        "background.host.custom",
    ] {
        assert!(
            Archive::parse(
                &archive("not-allowed", "project", &["background.run", invalid], "1"),
                VERSION
            )
            .is_err()
        );
    }
    let permissions = [
        "background.run",
        "background.host.state.get",
        "background.host.state.set",
    ];
    assert!(Archive::parse(&archive("no-entry", "onDemand", &permissions, "1"), VERSION).is_err());
    let registry = install(
        "scoped",
        "project",
        &permissions,
        r"
        work.on('activate', async ctx => {
          if (ctx.files.read || ctx.tools.call || ctx.signal.aborted) throw Error('context leaked')
          const [first,second] = await Promise.all(['one','two'].map(key=>ctx.state.get({key})))
          if (first !== 1 || second !== 2) throw Error('out-of-order correlation failed')
          await ctx.sleep(75)
          ctx.onEvent(async event=>{
            if (event.field !== 'projectEvent') throw Error('unexpected event')
            await ctx.state.set({key:'saved',revision:0,value:event.value})
            ctx.log('late')
          })
          ctx.log('ready')
        })
    ",
    );
    let record = registry
        .records()
        .iter()
        .find(|r| r.manifest.id == "scoped")
        .unwrap()
        .clone();
    let mut worker = ProjectWorker::start(record.clone(), VERSION.into())
        .await
        .unwrap();
    let one = worker.requests.recv().await.unwrap();
    let two = worker.requests.recv().await.unwrap();
    assert_eq!(one.arguments["key"], "one");
    assert_eq!(two.arguments["key"], "two");
    install(
        "independent",
        "onDemand",
        &["background.run"],
        "work.on('message',()=>null)",
    );
    two.reply.send(Ok(json!(2))).unwrap();
    one.reply.send(Ok(json!(1))).unwrap();
    assert_eq!(worker.logs.recv().await.as_deref(), Some("ready"));
    worker
        .events
        .send(json!({"field":"projectEvent","value":"changed"}))
        .await
        .unwrap();
    let pending = worker.requests.recv().await.unwrap();
    assert_eq!(pending.action, "desktop.state.set");
    assert_eq!(pending.arguments["value"], "changed");
    Store::change("scoped", Some(false), VERSION).unwrap();
    Store::change("scoped", Some(true), VERSION).unwrap();
    assert!(Store::admit_project_call(&record, "desktop.state.set").is_err());
    let _ = pending.reply.send(Ok(json!({"revision":1})));
    assert!(worker.outcome().await.is_err());
    assert_eq!(worker.logs.recv().await, None);
    assert!(ProjectWorker::start(record, VERSION.into()).await.is_err());
    println!(
        "Project worker Promise correlation, event, timer, generation and late response checks passed"
    );
}

async fn offline_mailbox() {
    install(
        "source",
        "onDemand",
        &[
            "background.run",
            "background.events.enqueue",
            "background.connect.sink",
        ],
        r"
        work.on('message',input=>work.events.enqueue('sink','ready',input))",
    );
    let registry = install(
        "sink",
        "onDemand",
        &[
            "background.run",
            "background.events.receive",
            "background.connect.source",
        ],
        r"
        work.on('message',id=>id ? work.events.ack('source','ready',id) : work.events.receive('source','ready'))",
    );
    let record = |id: &str| {
        registry
            .records()
            .iter()
            .find(|r| r.manifest.id == id)
            .unwrap()
    };
    let send = |client: work_host::plugins::background::Client, id: &'static str, input: Value| {
        let digest = record(id).sha256.clone();
        let revision = registry.revision;
        async move {
            client
                .invoke(id, revision, &digest, Command::Message(input))
                .await
                .unwrap()
        }
    };
    let first = Supervisor::start(VERSION).unwrap();
    let saved = send(first.client.clone(), "source", json!({"sequence":1})).await;
    send(first.client.clone(), "source", json!({"sequence":2})).await;
    assert_eq!(
        first
            .client
            .invoke(
                "sink",
                registry.revision,
                &record("sink").sha256,
                Command::Status
            )
            .await
            .unwrap()["running"],
        false
    );
    drop(first);
    let next = Supervisor::start(VERSION).unwrap();
    let event = send(next.client.clone(), "sink", Value::Null).await;
    assert_eq!(event["input"]["sequence"], 1);
    assert_eq!(event["id"], saved["id"]);
    drop(next);
    let restarted = Supervisor::start(VERSION).unwrap();
    assert_eq!(
        send(restarted.client.clone(), "sink", Value::Null).await,
        event
    );
    assert_eq!(
        send(restarted.client.clone(), "sink", event["id"].clone()).await,
        true
    );
    assert_eq!(
        send(restarted.client.clone(), "sink", event["id"].clone()).await,
        false
    );
    assert_eq!(
        send(restarted.client.clone(), "sink", Value::Null).await["input"]["sequence"],
        2
    );
    Store::change("sink", Some(false), VERSION).unwrap();
    let updated = Store::change("sink", Some(true), VERSION).unwrap();
    assert_eq!(
        restarted
            .client
            .invoke(
                "sink",
                updated.revision,
                &record("sink").sha256,
                Command::Message(Value::Null)
            )
            .await
            .unwrap(),
        Value::Null
    );
    println!(
        "Offline mailbox persisted, replayed until acknowledgement and rejected stale generations"
    );
}
