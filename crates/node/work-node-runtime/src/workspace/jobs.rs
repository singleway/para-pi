//! Node-owned project jobs. The component surface is intentionally small and
//! receives the project binding from the trusted desktop panel host.
use super::{Inner, LocalError, LocalWorkspace};
use chrono::{DateTime, FixedOffset, TimeDelta, Utc};
use croner::Cron;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use work_component_api::jobs::{Operation, PROJECT_FIELD};

const MAX_JOBS: usize = 128;
// Job execution must not hold a session forever if a provider never settles.
const RUN_TIMEOUT: Duration = Duration::from_secs(180);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
// The desktop bridge limits each encoded node reply, including JSON escaping, to 64 KiB.
const MAX_REPLY_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Schedule {
    Manual,
    At { time: DateTime<Utc> },
    Every { seconds: u32 },
    Cron { expression: String, offset: String },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Action {
    Prompt { text: String },
    Command { argv: Vec<String> },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    id: String,
    project: String,
    title: String,
    enabled: bool,
    schedule: Schedule,
    action: Action,
    #[serde(default)]
    cwd: Option<String>,
    revision: u64,
    #[serde(default)]
    next_at: Option<DateTime<Utc>>,
    #[serde(default)]
    last_run: Option<Run>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Run {
    id: String,
    status: Status,
    #[serde(default)]
    started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    finished_at: Option<DateTime<Utc>>,
    #[serde(default)]
    exit_code: Option<i32>,
    #[serde(default)]
    stdout: Option<String>,
    #[serde(default)]
    stderr: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    output_truncated: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Status {
    Queued,
    Running,
    Succeeded,
    Failed,
    TimedOut,
    Cancelled,
    Interrupted,
}

#[derive(Debug)]
enum RunFailure {
    Cancelled,
    TimedOut,
    Error(String),
}

#[derive(Default, Deserialize, Serialize)]
struct State {
    revision: u64,
    jobs: Vec<Job>,
    #[serde(default)]
    receipts: std::collections::HashMap<String, Value>,
}

pub(crate) struct JobService {
    path: PathBuf,
    state: Mutex<State>,
    owner: Mutex<Option<Weak<Inner>>>,
    self_ref: OnceLock<Weak<Self>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    cancellations: Mutex<HashMap<String, Arc<std::sync::atomic::AtomicBool>>>,
}

impl JobService {
    pub(crate) fn open(data: &Path) -> Result<Arc<Self>, LocalError> {
        let path = data.join("rpc/jobs.json");
        let mut state: State = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(LocalError::from)?,
            Err(error) if error.kind() == ErrorKind::NotFound => State::default(),
            Err(error) => return Err(error.into()),
        };
        // No worker survives a node restart. A stale running marker blocks future triggers.
        let mut recovered = false;
        for run in state
            .jobs
            .iter_mut()
            .filter_map(|job| job.last_run.as_mut())
        {
            if matches!(run.status, Status::Queued | Status::Running) {
                run.status = Status::Interrupted;
                run.finished_at = Some(Utc::now());
                recovered = true;
            }
        }
        let service = Arc::new(Self {
            path,
            state: Mutex::new(state),
            owner: Mutex::new(None),
            self_ref: OnceLock::new(),
            stop: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            cancellations: Mutex::new(HashMap::new()),
        });
        if recovered {
            let state = service.state.lock().map_err(|_| LocalError::Poisoned)?;
            service.persist_locked(&state)?;
        }
        let _ = service.self_ref.set(Arc::downgrade(&service));
        Ok(service)
    }

    pub(crate) fn bind(self: &Arc<Self>, owner: Weak<Inner>) -> Result<(), String> {
        *self.owner.lock().map_err(|_| "任务服务已失效。")? = Some(owner);
        let service = Arc::downgrade(self);
        let stop = Arc::clone(&self.stop);
        thread::Builder::new()
            .name("work-node-jobs".into())
            .spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let Some(service) = service.upgrade() else {
                        break;
                    };
                    service.dispatch_due();
                    thread::sleep(Duration::from_millis(500));
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub(crate) fn handler(
        self: &Arc<Self>,
        operation: Operation,
    ) -> work_component_api::host::Handler {
        let service = Arc::clone(self);
        Arc::new(move |args, local| service.call(operation, args, local))
    }

    fn call(&self, operation: Operation, mut args: Value, local: bool) -> Result<Value, String> {
        if !local {
            return Err("任务服务只允许本机节点调用。".into());
        }
        let project = args
            .as_object_mut()
            .and_then(|map| map.remove(PROJECT_FIELD))
            .and_then(|value| value.as_str().map(str::to_owned))
            .ok_or("缺少已绑定的项目上下文。")?;
        if let Some(inner) = self.owner().and_then(|owner| owner.upgrade()) {
            LocalWorkspace { inner }
                .project_root(&project)
                .map_err(|error| error.to_string())?;
        }
        match operation {
            Operation::List => self.list(&project),
            Operation::Get => self.get(&project, &args),
            Operation::Save => self.save(&project, &args),
            Operation::Enable => self.enable(&project, &args),
            Operation::Run => self.run(&project, &args),
            Operation::Cancel => self.cancel(&project, &args),
            Operation::Delete => self.delete(&project, &args),
            Operation::Subscribe => Ok(json!({"subscription": "node-jobs"})),
        }
    }

    fn list(&self, project: &str) -> Result<Value, String> {
        let state = self.state.lock().map_err(|_| "任务服务已失效。")?;
        let jobs: Vec<_> = state
            .jobs
            .iter()
            .filter(|job| job.project == project)
            .map(summary)
            .collect();
        Ok(json!({"revision": state.revision, "jobs": jobs, "nextCursor": null}))
    }

    fn get(&self, project: &str, args: &Value) -> Result<Value, String> {
        let id = required_id(args)?;
        let state = self.state.lock().map_err(|_| "任务服务已失效。")?;
        let job = state
            .jobs
            .iter()
            .find(|job| job.project == project && job.id == id)
            .ok_or("任务不存在。")?;
        let revision = state.revision;
        let mut job = job.clone();
        drop(state);
        // Trim only the returned copy. Older clients read the run from either location.
        loop {
            let detail = json!({"revision":revision, "job":job, "nextAt":job.next_at, "lastRun":job.last_run});
            if serde_json::to_vec(&detail)
                .map_err(|error| error.to_string())?
                .len()
                <= MAX_REPLY_BYTES
            {
                return Ok(detail);
            }
            let run = job.last_run.as_mut().ok_or("job_detail_too_large")?;
            let output = [&mut run.stdout, &mut run.stderr, &mut run.error]
                .into_iter()
                .flatten()
                .filter(|value| !value.is_empty())
                .max_by_key(|value| value.len())
                .ok_or("job_detail_too_large")?;
            truncate_text(output, output.len() / 2);
            run.output_truncated = true;
        }
    }

    fn save(&self, project: &str, args: &Value) -> Result<Value, String> {
        let object = args.as_object().ok_or("任务参数无效。")?;
        let title = object
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty() && text.len() <= 120)
            .ok_or("任务名称无效。")?;
        let schedule: Schedule =
            serde_json::from_value(object.get("schedule").cloned().ok_or("缺少任务计划。")?)
                .map_err(|_| "任务计划无效。")?;
        validate_schedule(&schedule)?;
        let action: Action =
            serde_json::from_value(object.get("action").cloned().ok_or("缺少任务动作。")?)
                .map_err(|_| "任务动作无效。")?;
        validate_action(&action)?;
        let cwd = normalize_cwd(object.get("cwd").and_then(Value::as_str))?;
        let expected = object.get("revision").and_then(Value::as_u64).unwrap_or(0);
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        let now = Utc::now();
        let mut state = self.state.lock().map_err(|_| "任务服务已失效。")?;
        let receipt_key = receipt_key(project, object.get("requestId"));
        if let Some(receipt) = state.receipts.get(&receipt_key) {
            return Ok(receipt.clone());
        }
        if expected != state.revision {
            return Err("任务列表已变化，请刷新后重试。".into());
        }
        if id.is_none()
            && state
                .jobs
                .iter()
                .filter(|job| job.project == project)
                .count()
                >= MAX_JOBS
        {
            return Err("任务数量已达上限。".into());
        }
        let next_at = next_at(&schedule, now, None)?;
        let job_id = id.map_or_else(new_id, str::to_owned);
        let next_revision = state.revision.saturating_add(1);
        if let Some(job) = state
            .jobs
            .iter_mut()
            .find(|job| job.project == project && job.id == job_id)
        {
            title.clone_into(&mut job.title);
            job.schedule = schedule;
            job.action = action;
            job.cwd = cwd;
            job.next_at = next_at;
            job.revision = next_revision;
        } else {
            state.jobs.push(Job {
                id: job_id.clone(),
                project: project.to_owned(),
                title: title.to_owned(),
                enabled: true,
                schedule,
                action,
                cwd,
                revision: next_revision,
                next_at,
                last_run: None,
            });
        }
        state.revision = state.revision.saturating_add(1);
        let result = json!({"id": job_id, "revision": state.revision});
        state.receipts.insert(receipt_key, result.clone());
        trim_receipts(&mut state.receipts);
        self.persist_locked(&state)
            .map_err(|error| error.to_string())?;
        Ok(result)
    }

    fn enable(&self, project: &str, args: &Value) -> Result<Value, String> {
        let id = required_id(args)?;
        let enabled = args
            .get("enabled")
            .and_then(Value::as_bool)
            .ok_or("缺少启用状态。")?;
        let mut state = self.state.lock().map_err(|_| "任务服务已失效。")?;
        let receipt_key = receipt_key(project, args.get("requestId"));
        if let Some(receipt) = state.receipts.get(&receipt_key) {
            return Ok(receipt.clone());
        }
        check_revision(args, state.revision)?;
        let revision = state.revision;
        let job = state
            .jobs
            .iter_mut()
            .find(|job| job.project == project && job.id == id)
            .ok_or("任务不存在。")?;
        job.enabled = enabled;
        job.next_at = if enabled {
            next_at(
                &job.schedule,
                Utc::now(),
                job.last_run.as_ref().and_then(|run| run.finished_at),
            )?
        } else {
            None
        };
        job.revision = revision.saturating_add(1);
        state.revision = revision.saturating_add(1);
        let result = json!({"revision": state.revision});
        state.receipts.insert(receipt_key, result.clone());
        trim_receipts(&mut state.receipts);
        self.persist_locked(&state)
            .map_err(|error| error.to_string())?;
        Ok(result)
    }

    fn run(&self, project: &str, args: &Value) -> Result<Value, String> {
        let id = required_id(args)?;
        let mut state = self.state.lock().map_err(|_| "任务服务已失效。")?;
        let receipt_key = receipt_key(project, args.get("requestId"));
        if let Some(receipt) = state.receipts.get(&receipt_key) {
            return Ok(receipt.clone());
        }
        check_revision(args, state.revision)?;
        let run_id = new_id();
        self.cancellations
            .lock()
            .map_err(|_| "任务服务已失效。")?
            .insert(
                run_id.clone(),
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
            );
        let job = state
            .jobs
            .iter_mut()
            .find(|job| job.project == project && job.id == id)
            .ok_or("任务不存在。")?;
        if job
            .last_run
            .as_ref()
            .is_some_and(|run| matches!(run.status, Status::Queued | Status::Running))
        {
            return Err("任务已经在运行。".into());
        }
        job.last_run = Some(Run {
            id: run_id.clone(),
            status: Status::Queued,
            started_at: None,
            finished_at: None,
            exit_code: None,
            stdout: None,
            stderr: None,
            error: None,
            output_truncated: false,
        });
        let result = json!({"runId": run_id});
        state.receipts.insert(receipt_key, result.clone());
        trim_receipts(&mut state.receipts);
        self.persist_locked(&state)
            .map_err(|error| error.to_string())?;
        drop(state);
        self.spawn_run(
            project.to_owned(),
            id,
            result["runId"].as_str().unwrap_or_default().to_owned(),
        );
        Ok(result)
    }

    fn cancel(&self, project: &str, args: &Value) -> Result<Value, String> {
        let id = required_id(args)?;
        let mut state = self.state.lock().map_err(|_| "任务服务已失效。")?;
        let receipt_key = receipt_key(project, args.get("requestId"));
        if let Some(receipt) = state.receipts.get(&receipt_key) {
            return Ok(receipt.clone());
        }
        check_revision(args, state.revision)?;
        let job = state
            .jobs
            .iter_mut()
            .find(|job| job.project == project && job.id == id)
            .ok_or("任务不存在。")?;
        if let Some(run) = &mut job.last_run {
            if matches!(run.status, Status::Queued | Status::Running) {
                if let Ok(cancellations) = self.cancellations.lock()
                    && let Some(token) = cancellations.get(&run.id)
                {
                    token.store(true, std::sync::atomic::Ordering::Release);
                }
                run.status = Status::Cancelled;
                run.finished_at = Some(Utc::now());
            }
        }
        let result = json!({"requested": true});
        state.receipts.insert(receipt_key, result.clone());
        trim_receipts(&mut state.receipts);
        self.persist_locked(&state)
            .map_err(|error| error.to_string())?;
        Ok(result)
    }

    fn delete(&self, project: &str, args: &Value) -> Result<Value, String> {
        let id = required_id(args)?;
        let mut state = self.state.lock().map_err(|_| "任务服务已失效。")?;
        let receipt_key = receipt_key(project, args.get("requestId"));
        if let Some(receipt) = state.receipts.get(&receipt_key) {
            return Ok(receipt.clone());
        }
        check_revision(args, state.revision)?;
        if state.jobs.iter().any(|job| {
            job.project == project
                && job.id == id
                && job
                    .last_run
                    .as_ref()
                    .is_some_and(|run| matches!(run.status, Status::Queued | Status::Running))
        }) {
            return Err("运行中的任务不能删除。".into());
        }
        let before = state.jobs.len();
        state
            .jobs
            .retain(|job| !(job.project == project && job.id == id));
        if before == state.jobs.len() {
            return Err("任务不存在。".into());
        }
        state.revision = state.revision.saturating_add(1);
        let result = json!({"revision": state.revision});
        state.receipts.insert(receipt_key, result.clone());
        trim_receipts(&mut state.receipts);
        self.persist_locked(&state)
            .map_err(|error| error.to_string())?;
        Ok(result)
    }

    fn dispatch_due(&self) {
        let now = Utc::now();
        let due = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            let mut due = Vec::new();
            for job in &mut state.jobs {
                if job.enabled
                    && job.next_at.is_some_and(|at| at <= now)
                    && job
                        .last_run
                        .as_ref()
                        .is_none_or(|run| !matches!(run.status, Status::Queued | Status::Running))
                {
                    let run_id = new_id();
                    if let Ok(mut cancellations) = self.cancellations.lock() {
                        cancellations.insert(
                            run_id.clone(),
                            Arc::new(std::sync::atomic::AtomicBool::new(false)),
                        );
                    }
                    job.last_run = Some(Run {
                        id: run_id.clone(),
                        status: Status::Queued,
                        started_at: None,
                        finished_at: None,
                        exit_code: None,
                        stdout: None,
                        stderr: None,
                        error: None,
                        output_truncated: false,
                    });
                    job.next_at = next_at(&job.schedule, now, Some(now)).ok().flatten();
                    due.push((job.project.clone(), job.id.clone(), run_id));
                }
            }
            if !due.is_empty() {
                let _ = self.persist_locked(&state);
            }
            due
        };
        for (project, id, run_id) in due {
            self.spawn_run(project, id, run_id);
        }
    }

    async fn prompt_project(
        &self,
        owner: &LocalWorkspace,
        _project: &str,
        job_id: &str,
        cwd: Option<&str>,
    ) -> Result<(String, Option<(String, Option<PathBuf>)>), RunFailure> {
        if let Some(cwd) = cwd {
            let requested =
                fs::canonicalize(cwd).map_err(|error| RunFailure::Error(error.to_string()))?;
            if let Some(existing) = owner
                .projects()
                .await
                .map_err(|error| RunFailure::Error(error.to_string()))?
                .into_iter()
                .find(|project| fs::canonicalize(&project.path).is_ok_and(|root| root == requested))
            {
                return Ok((existing.id, None));
            }
            let project = owner
                .create_project("job-work", Some(cwd), false)
                .await
                .map_err(|error| RunFailure::Error(error.to_string()))?;
            return Ok((project.id.clone(), Some((project.id, None))));
        }
        let path = self
            .path
            .parent()
            .unwrap_or(Path::new("."))
            .join("job-work")
            .join(job_id);
        fs::create_dir_all(&path).map_err(|error| RunFailure::Error(error.to_string()))?;
        let project = owner
            .create_project("job-work", path.to_str(), false)
            .await
            .map_err(|error| RunFailure::Error(error.to_string()))?;
        Ok((project.id.clone(), Some((project.id, Some(path)))))
    }

    fn spawn_run(&self, project: String, id: String, run_id: String) {
        let Some(owner) = self
            .owner()
            .and_then(|owner| owner.upgrade())
            .map(|inner| LocalWorkspace { inner })
        else {
            return;
        };
        let service = self.clone_arc();
        thread::Builder::new()
            .name("work-node-job-run".into())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                let run_project = project.clone();
                let run_id_value = id.clone();
                let result = runtime.block_on(async {
                    service
                        .execute(owner, &run_project, &run_id_value, &run_id)
                        .await
                });
                service.finish(&project, &id, &run_id, result);
            })
            .ok();
    }

    fn cancellation_token(&self, run_id: &str) -> Arc<std::sync::atomic::AtomicBool> {
        self.cancellations
            .lock()
            .ok()
            .and_then(|cancellations| cancellations.get(run_id).cloned())
            .unwrap_or_else(|| Arc::new(std::sync::atomic::AtomicBool::new(false)))
    }

    fn is_cancelled(&self, run_id: &str) -> bool {
        self.cancellation_token(run_id)
            .load(std::sync::atomic::Ordering::Acquire)
    }

    async fn execute(
        &self,
        owner: LocalWorkspace,
        project: &str,
        id: &str,
        run_id: &str,
    ) -> Result<(i32, String, String, bool), RunFailure> {
        let action = {
            let mut state = self
                .state
                .lock()
                .map_err(|_| RunFailure::Error("任务服务已失效。".into()))?;
            let job = state
                .jobs
                .iter_mut()
                .find(|job| job.project == project && job.id == id)
                .ok_or_else(|| RunFailure::Error("任务不存在。".into()))?;
            if job
                .last_run
                .as_ref()
                .is_some_and(|run| run.status == Status::Cancelled)
                || self.is_cancelled(run_id)
            {
                return Err(RunFailure::Cancelled);
            }
            if let Some(run) = &mut job.last_run {
                run.status = Status::Running;
                run.started_at = Some(Utc::now());
            }
            let action = job.action.clone();
            let cwd = job.cwd.clone();
            self.persist_locked(&state)
                .map_err(|error| RunFailure::Error(error.to_string()))?;
            (action, cwd)
        };
        let (action, cwd) = action;
        match action {
            Action::Command { argv } => {
                let root = cwd
                    .as_deref()
                    .map(PathBuf::from)
                    .map_or_else(|| owner.project_root(project), Ok)
                    .map_err(|error: LocalError| RunFailure::Error(error.to_string()))?;
                let mut command = tokio::process::Command::new(&argv[0]);
                command
                    .args(&argv[1..])
                    .current_dir(root)
                    .kill_on_drop(true);
                let output = tokio::select! {
                    result = command.output() => match result {
                        Ok(output) => output,
                        Err(error) => return Err(RunFailure::Error(error.to_string())),
                    },
                    () = wait_for_cancellation(self.cancellation_token(run_id)) => return Err(RunFailure::Cancelled),
                    () = tokio::time::sleep(RUN_TIMEOUT) => return Err(RunFailure::TimedOut),
                };
                let (stdout, stdout_truncated) = bounded_output(&output.stdout);
                let (stderr, stderr_truncated) = bounded_output(&output.stderr);
                Ok((
                    output.status.code().unwrap_or(1),
                    stdout,
                    stderr,
                    stdout_truncated || stderr_truncated,
                ))
            }
            Action::Prompt { text } => {
                if self.is_cancelled(run_id) {
                    return Err(RunFailure::Cancelled);
                }
                let (prompt_project, temporary) = self
                    .prompt_project(&owner, project, id, cwd.as_deref())
                    .await?;
                let session = owner
                    .create_session(Some(&prompt_project))
                    .await
                    .map_err(|error| RunFailure::Error(error.to_string()))?;
                let result = tokio::select! {
                    result = run_prompt(&owner, &session, &text) => result,
                    () = wait_for_cancellation(self.cancellation_token(run_id)) => Err(RunFailure::Cancelled),
                    () = tokio::time::sleep(RUN_TIMEOUT) => Err(RunFailure::TimedOut),
                };
                let _ = tokio::time::timeout(CLEANUP_TIMEOUT, owner.delete_session(&session)).await;
                if let Some((temporary_id, path)) = temporary {
                    let _ = owner.remove_project(&temporary_id).await;
                    if let Some(path) = path {
                        let parent = path.parent().map(Path::to_owned);
                        let _ = fs::remove_dir_all(path);
                        if let Some(parent) = parent {
                            let _ = fs::remove_dir(parent);
                        }
                    }
                }
                let text = result?;
                let (stdout, truncated) = bounded_string(text);
                Ok((0, stdout, String::new(), truncated))
            }
        }
    }

    fn finish(
        &self,
        project: &str,
        id: &str,
        run_id: &str,
        result: Result<(i32, String, String, bool), RunFailure>,
    ) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let Some(job) = state
            .jobs
            .iter_mut()
            .find(|job| job.project == project && job.id == id)
        else {
            return;
        };
        let Some(run) = job.last_run.as_mut().filter(|run| run.id == run_id) else {
            return;
        };
        if run.status == Status::Cancelled {
            let _ = self.persist_locked(&state);
            if let Ok(mut cancellations) = self.cancellations.lock() {
                cancellations.remove(run_id);
            }
            return;
        }
        run.finished_at = Some(Utc::now());
        match result {
            Ok((code, stdout, stderr, truncated)) => {
                run.exit_code = Some(code);
                run.stdout = Some(stdout);
                run.stderr = Some(stderr);
                run.output_truncated = truncated;
                run.status = if code == 0 {
                    Status::Succeeded
                } else {
                    Status::Failed
                };
            }
            Err(RunFailure::Cancelled) => run.status = Status::Cancelled,
            Err(RunFailure::TimedOut) => run.status = Status::TimedOut,
            Err(RunFailure::Error(error)) => {
                run.status = Status::Failed;
                run.error = Some(error);
            }
        }
        let _ = self.persist_locked(&state);
        if let Ok(mut cancellations) = self.cancellations.lock() {
            cancellations.remove(run_id);
        }
    }

    fn clone_arc(&self) -> Arc<Self> {
        self.self_ref
            .get()
            .and_then(Weak::upgrade)
            .expect("job service owner was not initialized")
    }

    fn owner(&self) -> Option<Weak<Inner>> {
        self.owner.lock().ok()?.clone()
    }
    fn persist_locked(&self, state: &State) -> Result<(), LocalError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temporary = self.path.with_extension("json.tmp");
        fs::write(&temporary, serde_json::to_vec_pretty(state)?)?;
        fs::rename(temporary, &self.path)?;
        Ok(())
    }
}

// Subscribe before submission so that a fast answer cannot race the acknowledgement.
async fn run_prompt(
    owner: &LocalWorkspace,
    session: &str,
    text: &str,
) -> Result<String, RunFailure> {
    let failure = |error: super::WorkspaceError| RunFailure::Error(error.to_string());
    let mut events = owner.subscribe(session, 0).await.map_err(failure)?;
    let response = owner.prompt(session, text).await.map_err(failure)?;
    if !response.success
        || response
            .data
            .as_ref()
            .is_none_or(|data| data["accepted"] != true)
    {
        return Err(RunFailure::Error(
            response
                .error
                .unwrap_or_else(|| "job_prompt_rejected".into()),
        ));
    }
    let mut last_text = String::new();
    while let Some(event) = events.next().await {
        let event = event.map_err(failure)?;
        let data = &event.data;
        if data["lane"].as_str().is_some_and(|lane| lane != "main") {
            continue;
        }
        match event.event_type.as_str() {
            "message_end" if data["message"]["role"] == "assistant" => {
                last_text = work_core::api::events::content_text(&data["message"]["content"]);
            }
            "agent_settled" => return prompt_result(data, last_text),
            "ui_dialog_request" => {
                return Err(RunFailure::Error("job_prompt_requires_input".into()));
            }
            "resync_required" => return Err(RunFailure::Error("job_prompt_events_lost".into())),
            _ => {}
        }
    }
    Err(RunFailure::Error("job_prompt_disconnected".into()))
}

fn prompt_result(data: &Value, fallback: String) -> Result<String, RunFailure> {
    let outcome = data["outcome"].as_str();
    if data["aborted"] == true || matches!(outcome, Some("aborted" | "cancelled")) {
        return Err(RunFailure::Cancelled);
    }
    if outcome != Some("completed") || data["pendingResume"] == true || !data["error"].is_null() {
        let message = data["error"]
            .as_str()
            .or_else(|| data["error"]["message"].as_str())
            .unwrap_or("job_prompt_failed");
        return Err(RunFailure::Error(message.to_owned()));
    }
    Ok(data["finalText"]
        .as_str()
        .filter(|text| !text.is_empty())
        .map_or(fallback, str::to_owned))
}

fn summary(job: &Job) -> Value {
    json!({"id":job.id,"title":job.title,"enabled":job.enabled,"schedule":job.schedule,"nextAt":job.next_at})
}
fn receipt_key(project: &str, request_id: Option<&Value>) -> String {
    let request_id = request_id
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map_or_else(new_id, str::to_owned);
    format!("{project}:{request_id}")
}
fn check_revision(args: &Value, current: u64) -> Result<(), String> {
    let expected = args.get("revision").and_then(Value::as_u64).unwrap_or(0);
    if expected == current {
        Ok(())
    } else {
        Err("任务列表已变化，请刷新后重试。".into())
    }
}
fn trim_receipts(receipts: &mut std::collections::HashMap<String, Value>) {
    while receipts.len() > 128 {
        let Some(key) = receipts.keys().next().cloned() else {
            break;
        };
        receipts.remove(&key);
    }
}
fn required_id(args: &Value) -> Result<String, String> {
    args.get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or("缺少任务 ID。".into())
}
fn new_id() -> String {
    format!(
        "job-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    )
}
async fn wait_for_cancellation(token: Arc<std::sync::atomic::AtomicBool>) {
    loop {
        if token.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn truncate_text(value: &mut String, limit: usize) {
    let mut end = value.len().min(limit);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value.truncate(end);
}

fn bounded_string(mut value: String) -> (String, bool) {
    let truncated = value.len() > MAX_REPLY_BYTES;
    truncate_text(&mut value, MAX_REPLY_BYTES);
    (value, truncated)
}
fn bounded_output(bytes: &[u8]) -> (String, bool) {
    bounded_string(String::from_utf8_lossy(bytes).into_owned())
}
fn normalize_cwd(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let path = Path::new(value);
    if !path.is_absolute() || !path.is_dir() {
        return Err("工作目录必须是存在的绝对目录。".into());
    }
    Ok(Some(
        fs::canonicalize(path)
            .map_err(|_| "工作目录无法访问。")?
            .to_string_lossy()
            .into_owned(),
    ))
}

fn validate_schedule(schedule: &Schedule) -> Result<(), String> {
    match schedule {
        Schedule::Manual | Schedule::At { .. } => Ok(()),
        Schedule::Every { seconds } if *seconds > 0 => Ok(()),
        Schedule::Every { .. } => Err("间隔必须大于零。".into()),
        Schedule::Cron { expression, offset } => {
            if expression.split_whitespace().count() != 5 {
                return Err("Cron 必须包含五段。".into());
            }
            Cron::new(expression)
                .parse()
                .map_err(|error| error.to_string())?;
            offset
                .parse::<FixedOffset>()
                .map_err(|_| "UTC 偏移无效。".to_owned())?;
            Ok(())
        }
    }
}
fn validate_action(action: &Action) -> Result<(), String> {
    match action {
        Action::Prompt { text } if text.trim().is_empty() || text.len() > 24_000 => {
            Err("提示词无效。".into())
        }
        Action::Command { argv }
            if argv.is_empty() || argv.iter().any(|arg| arg.contains('\0')) =>
        {
            Err("命令参数无效。".into())
        }
        Action::Command { argv } if argv[0].trim().is_empty() => Err("可执行程序不能为空。".into()),
        Action::Prompt { .. } | Action::Command { .. } => Ok(()),
    }
}
fn next_at(
    schedule: &Schedule,
    now: DateTime<Utc>,
    consumed: Option<DateTime<Utc>>,
) -> Result<Option<DateTime<Utc>>, String> {
    match schedule {
        Schedule::Manual => Ok(None),
        Schedule::At { time } => Ok(consumed.is_none().then_some(*time)),
        Schedule::Every { seconds } => {
            let base = consumed.unwrap_or(now);
            Ok(Some(base + TimeDelta::seconds(i64::from(*seconds))))
        }
        Schedule::Cron { expression, offset } => {
            let cron = Cron::new(expression)
                .parse()
                .map_err(|error| error.to_string())?;
            let offset = offset
                .parse::<FixedOffset>()
                .map_err(|_| "UTC 偏移无效。".to_owned())?;
            cron.find_next_occurrence(&now.with_timezone(&offset), false)
                .map(|value| Some(value.to_utc()))
                .map_err(|error| error.to_string())
        }
    }
}

impl Drop for JobService {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prompt_requires_a_successful_settlement() {
        for event in [
            json!({"accepted":true}),
            json!({"outcome":"failed","error":"model failed"}),
            json!({"outcome":"completed","pendingResume":true}),
        ] {
            assert!(matches!(
                prompt_result(&event, "partial".into()),
                Err(RunFailure::Error(_))
            ));
        }
        assert!(matches!(
            prompt_result(&json!({"outcome":"aborted"}), String::new()),
            Err(RunFailure::Cancelled)
        ));
        assert_eq!(
            prompt_result(
                &json!({"outcome":"completed","finalText":"answer"}),
                "partial".into()
            )
            .unwrap(),
            "answer"
        );
    }

    #[test]
    fn restart_unblocks_stale_runs_and_limits_escaped_output() {
        let root = tempfile::tempdir().unwrap();
        let service = JobService::open(root.path()).unwrap();
        let output = "测\n\"".repeat(MAX_REPLY_BYTES);
        let (text, truncated) = bounded_string(output);
        assert!(truncated && text.len() <= MAX_REPLY_BYTES);
        let state: State = serde_json::from_value(json!({"revision":1,"jobs":[{
            "id":"test","project":"project","title":"Job","revision":1,"enabled":true,
            "schedule":{"type":"manual"},"action":{"type":"command","argv":["git"]},
            "lastRun":{"id":"run","status":"running","stdout":text}
        }]}))
        .unwrap();
        service.persist_locked(&state).unwrap();
        drop(service);
        let restored = JobService::open(root.path()).unwrap();
        let detail = restored.get("project", &json!({"id":"test"})).unwrap();
        assert_eq!(detail["lastRun"]["status"], "interrupted");
        assert_eq!(detail["lastRun"]["outputTruncated"], true);
        assert!(serde_json::to_vec(&detail).unwrap().len() <= MAX_REPLY_BYTES);
        assert_eq!(
            restored.state.lock().unwrap().jobs[0]
                .last_run
                .as_ref()
                .unwrap()
                .stdout
                .as_deref(),
            Some(text.as_str())
        );
    }

    #[test]
    fn validates_and_computes_schedule_kinds() {
        let now = "2026-11-27T02:00:00Z".parse().unwrap();
        assert_eq!(next_at(&Schedule::Manual, now, None).unwrap(), None);
        assert_eq!(
            next_at(&Schedule::Every { seconds: 30 }, now, None).unwrap(),
            Some("2026-11-27T02:00:30Z".parse().unwrap())
        );
        assert!(
            validate_schedule(&Schedule::Cron {
                expression: "0 9 * * 1-5".into(),
                offset: "+08:00".into()
            })
            .is_ok()
        );
    }

    #[test]
    fn persists_jobs_by_project_and_enforces_revisions() {
        let root = tempfile::tempdir().unwrap();
        let service = JobService::open(root.path()).unwrap();
        let create = json!({
            "__workProject": "project-a",
            "title": "Git status",
            "schedule": {"type": "manual"},
            "action": {"type": "command", "argv": ["git", "status", "--short"]}
        });
        let receipt = service.call(Operation::Save, create, true).unwrap();
        let id = receipt["id"].as_str().unwrap().to_owned();
        let list = service
            .call(Operation::List, json!({"__workProject": "project-a"}), true)
            .unwrap();
        assert_eq!(list["jobs"].as_array().unwrap().len(), 1);
        assert_eq!(
            service
                .call(Operation::List, json!({"__workProject": "project-b"}), true)
                .unwrap()["jobs"]
                .as_array()
                .unwrap()
                .as_slice(),
            &[] as &[Value]
        );
        let detail = service
            .call(
                Operation::Get,
                json!({"__workProject": "project-a", "id": id}),
                true,
            )
            .unwrap();
        assert_eq!(detail["job"]["title"], "Git status");
        let error = service
            .call(
                Operation::Save,
                json!({
                    "__workProject": "project-a", "id": detail["job"]["id"],
                    "revision": 0, "title": "Changed",
                    "schedule": {"type": "manual"},
                    "action": {"type": "command", "argv": ["git"]}
                }),
                true,
            )
            .unwrap_err();
        assert!(error.contains("列表已变化"));
    }
}
