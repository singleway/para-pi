//! One-shot requests between a supervised rpi session and its owning workbench.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use tempfile::TempDir;

pub const DIRECTORY: &str = "desktop-tools";
pub const ENV: &str = "PARA_PI_DESKTOP_TOOLS_DIR";
pub const TIMEOUT: Duration = Duration::from_secs(20);
const REQUEST_LIMIT: u64 = 256 * 1024;
const REPLY_LIMIT: u64 = 6 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub struct Request {
    pub session: String,
    pub action: String,
    pub arguments: Value,
    expires: SystemTime,
    // Only serve() can bind this path. Never accept it from a serialized request.
    #[serde(skip)]
    claimed: Option<PathBuf>,
}

impl Request {
    pub fn new(session: &str, action: &str, arguments: Value) -> Self {
        Self {
            session: session.into(),
            action: action.into(),
            arguments,
            expires: SystemTime::now() + TIMEOUT,
            claimed: None,
        }
    }
    pub fn expired(&self) -> bool {
        SystemTime::now() >= self.expires
            || self.claimed.as_ref().is_some_and(|path| !path.is_file())
    }
}
pub type Reply = Result<Value, String>;

pub fn prepare(root: &Path) -> io::Result<()> {
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    for dir in [root.to_owned(), root.join("inbox")] {
        match builder.create(dir) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            result => result?,
        }
    }
    Ok(())
}

fn read<T: serde::de::DeserializeOwned>(path: &Path, limit: u64) -> io::Result<T> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}
fn staged<T: Serialize>(
    dir: &Path,
    name: &str,
    target: &Path,
    value: &T,
    limit: u64,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() as u64 > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let tmp = dir.join(name);
    fs::write(&tmp, bytes)?;
    fs::rename(tmp, target)
}
pub struct Call {
    dir: TempDir,
    ticket: PathBuf,
}
impl Call {
    pub fn submit(root: &Path, request: &Request) -> io::Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("call-")
            .rand_bytes(20)
            .tempdir_in(root)?;
        let ticket = root.join("inbox").join(dir.path().file_name().unwrap());
        staged(dir.path(), "pending", &ticket, request, REQUEST_LIMIT)?;
        Ok(Self { dir, ticket })
    }
    pub fn reply(&self) -> io::Result<Option<Reply>> {
        match read(&self.dir.path().join("reply"), REPLY_LIMIT) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            result => result.map(Some),
        }
    }
}
impl Drop for Call {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.ticket);
    }
}
/// The single reply to a claimed call. A native callback can finish it after the UI returns.
pub struct Response(PathBuf);

impl Response {
    pub fn send(self, reply: Reply) {
        let dir = self.0;
        let target = dir.join("reply");
        if staged(&dir, "answer", &target, &reply, REPLY_LIMIT).is_err() && dir.exists() {
            let fallback: Reply =
                Err("Could not deliver desktop result within the response limit".into());
            let _ = staged(&dir, "answer", &target, &fallback, REPLY_LIMIT);
        }
    }
}

/// Claim each published ticket once. Closing or cancelling a call removes its ticket.
pub fn serve(root: &Path, mut dispatch: impl FnMut(Request, Response)) -> io::Result<()> {
    for entry in fs::read_dir(root.join("inbox"))? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|s| s.strip_prefix("call-")) else {
            continue;
        };
        if id.len() != 20 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            continue;
        }
        let dir = root.join(&name);
        let claimed = dir.join("claimed");
        if fs::rename(entry.path(), &claimed).is_err() {
            continue;
        }
        let response = Response(dir);
        match read::<Request>(&claimed, REQUEST_LIMIT) {
            Ok(mut request) => {
                request.claimed = Some(claimed);
                if request.expired() {
                    response.send(Err("Desktop request expired or cancelled".into()));
                } else {
                    dispatch(request, response);
                }
            }
            Err(_) => response.send(Err("Invalid desktop request".into())),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delayed_images_can_outlive_dispatch_and_cancelled_calls_discard_the_reply() {
        let root = tempfile::tempdir().unwrap();
        prepare(root.path()).unwrap();
        let call = Call::submit(
            root.path(),
            &Request::new("s", "browser.screenshot", Value::Null),
        )
        .unwrap();
        let mut pending = None;
        serve(root.path(), |_, response| pending = Some(response)).unwrap();
        assert!(call.reply().unwrap().is_none());
        let image = Value::String("a".repeat(300_000));
        pending.take().unwrap().send(Ok(image.clone()));
        assert_eq!(call.reply().unwrap(), Some(Ok(image)));
        let cancelled = Call::submit(
            root.path(),
            &Request::new("s", "browser.screenshot", Value::Null),
        )
        .unwrap();
        serve(root.path(), |_, response| pending = Some(response)).unwrap();
        let dir = cancelled.dir.path().to_owned();
        drop(cancelled);
        pending.unwrap().send(Ok(Value::Null));
        assert!(!dir.exists());
    }
    #[test]
    fn pending_approval_expires_with_its_own_caller_only() {
        let root = tempfile::tempdir().unwrap();
        prepare(root.path()).unwrap();
        let submit = |session| {
            Call::submit(
                root.path(),
                &Request::new(session, "plugins.call_tool", Value::Null),
            )
            .unwrap()
        };
        let cancelled = submit("first");
        let live = submit("second");
        let mut requests = Vec::new();
        serve(root.path(), |request, response| {
            assert!(!request.expired());
            assert!(
                serde_json::to_value(&request)
                    .unwrap()
                    .get("claimed")
                    .is_none()
            );
            requests.push((request, response));
        })
        .unwrap();
        assert_eq!(requests.len(), 2);
        drop(cancelled);
        for (request, response) in requests {
            assert_eq!(request.expired(), request.session == "first");
            if !request.expired() {
                response.send(Ok(Value::Bool(true)));
            }
        }
        assert_eq!(live.reply().unwrap(), Some(Ok(Value::Bool(true))));
    }
    #[test]
    fn requests_are_at_most_once_and_cancelled_or_expired_calls_do_not_run() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(DIRECTORY);
        prepare(&root).unwrap();
        let req = Request::new("session", "state", Value::Null);
        let call = Call::submit(&root, &req).unwrap();
        drop(Call::submit(&root, &req).unwrap());
        let expired = Call::submit(
            &root,
            &Request {
                expires: SystemTime::UNIX_EPOCH,
                ..req
            },
        )
        .unwrap();
        assert!(call.reply().unwrap().is_none());
        let mut count = 0;
        serve(&root, |r, response| {
            count += 1;
            assert_eq!(r.session, "session");
            response.send(Ok(Value::Bool(true)));
        })
        .unwrap();
        serve(&root, |_, _| panic!("replayed request")).unwrap();
        assert_eq!(count, 1);
        assert_eq!(call.reply().unwrap(), Some(Ok(Value::Bool(true))));
        assert!(expired.reply().unwrap().unwrap().is_err());
    }
}
