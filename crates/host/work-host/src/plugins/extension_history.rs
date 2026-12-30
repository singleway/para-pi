//! Generic local extension export. SQL, paths and session selection cannot be supplied by a panel.
use super::{Archive, InspectorAdmission, Store, write_settings};
use rusqlite::{Connection, OpenFlags, limits::Limit};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use work_plugin_api::NativeKind;

const READ: &str = "desktop.readExtensionHistory";
const CONFIGURE: &str = "desktop.setExtensionCollection";
const INVALID: &str = "Extension history unavailable";
const PAGE_BYTES: usize = 48 * 1024;
const MAX_ROWS: usize = 128;
const MAX_RANGE: i64 = 366 * 86_400_000;
const MAX_BODY: i32 = 16 * 1024;
const QUERY_BUDGET: Duration = Duration::from_secs(2);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    history: bool,
    context: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    at: i64,
    id: i64,
    revision: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Query {
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    cursor: Option<Cursor>,
    #[serde(default)]
    after: i64,
    since_ms: Option<i64>,
    #[serde(default)]
    watch: bool,
}

fn directory(root: &Path, name: &str, create: bool) -> Result<PathBuf, String> {
    if !root.is_absolute() {
        return Err(INVALID.into());
    }
    let mut dir = root.canonicalize().map_err(|_| INVALID)?;
    for part in [
        "extension-snapshots-v1".to_owned(),
        Archive::digest(name.as_bytes()),
    ] {
        dir.push(part);
        if create {
            match fs::create_dir(&dir) {
                Ok(()) => (),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
                Err(_) => return Err(INVALID.into()),
            }
        }
        match fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() => (),
            Err(e) if e.kind() == ErrorKind::NotFound && !create => (),
            _ => return Err(INVALID.into()),
        }
    }
    Ok(dir)
}

impl InspectorAdmission {
    /// Blocking. Resolve only a declared extension's public namespace under the registry lease.
    pub fn extension_history(self, mut args: Value) -> Result<(Value, Option<PathBuf>), String> {
        let name = args
            .as_object_mut()
            .and_then(|m| m.remove("extension"))
            .and_then(|v| v.as_str().map(str::to_owned))
            .ok_or(INVALID)?;
        let store = Store::load_at(&self.directory)?;
        if !store.records.iter().any(|record| {
            record.manifest.id == self.plugin
                && record
                    .manifest
                    .dependencies
                    .iter()
                    .any(|d| d.kind == NativeKind::Extension && d.name == name)
        }) {
            return Err(INVALID.into());
        }
        let root = std::env::var_os("RPI_CODING_AGENT_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|p| p.join(".rpi/agent")))
            .ok_or(INVALID)?;
        match self.capability.as_str() {
            CONFIGURE => {
                let settings: Settings = serde_json::from_value(args).map_err(|_| INVALID)?;
                let dir = directory(&root, &name, true)?;
                let data = json!({"history":settings.history,"context":settings.context});
                write_settings(&dir.join("collection.json"), data.to_string().as_bytes())
                    .map_err(|_| INVALID)?;
                Ok((json!({"stored":true}), None))
            }
            READ => {
                let q: Query = serde_json::from_value(args).map_err(|_| INVALID)?;
                let dir = directory(&root, &name, q.watch)?;
                let result = read(&dir, &q)?;
                Ok((result, q.watch.then_some(dir)))
            }
            _ => Err(INVALID.into()),
        }
    }
}

fn open_index(path: &Path) -> Result<Connection, String> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|_| INVALID)?;
    db.busy_timeout(Duration::from_millis(250))
        .map_err(|_| INVALID)?;
    let start = Instant::now();
    db.progress_handler(1000, Some(move || start.elapsed() > QUERY_BUDGET));
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_BODY);
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; BEGIN;")
        .map_err(|_| INVALID)?;
    let version: i32 = db
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| INVALID)?;
    if version != 1 {
        return Err(INVALID.into());
    }
    Ok(db)
}

fn read(dir: &Path, q: &Query) -> Result<Value, String> {
    let mut reply =
        json!({"collection":null,"available":false,"revision":0,"rows":[],"nextCursor":null});
    let settings = dir.join("collection.json");
    if fs::symlink_metadata(&settings).is_ok_and(|m| m.is_file() && m.len() <= 1024) {
        let file = fs::File::open(settings).map_err(|_| INVALID)?;
        let s: Settings = serde_json::from_reader(file.take(1024)).map_err(|_| INVALID)?;
        reply["collection"] = json!({"history":s.history,"context":s.context});
    }
    let path = dir.join("stats.db");
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(reply),
        Ok(m) if m.is_file() => (),
        _ => return Err(INVALID.into()),
    }
    for sidecar in ["stats.db-wal", "stats.db-shm", "stats.db-journal"] {
        if fs::symlink_metadata(dir.join(sidecar)).is_ok_and(|m| !m.is_file()) {
            return Err(INVALID.into());
        }
    }
    let db = open_index(&path)?;
    let high: i64 = db
        .query_row("SELECT coalesce(max(seq),0) FROM panel_events", [], |row| {
            row.get(0)
        })
        .map_err(|_| INVALID)?;
    reply["available"] = json!(true);
    reply["revision"] = json!(high);
    let (from, to) = match (q.start_ms, q.end_ms) {
        (None, None) if q.cursor.is_none() && q.after == 0 => return Ok(reply),
        (Some(a), Some(b)) if a >= 0 && b > a && b - a <= MAX_RANGE && q.after >= 0 => (a, b),
        _ => return Err(INVALID.into()),
    };
    // Include both late commits and the newly visible end of a sliding range.
    let since = if q.after == 0 {
        from
    } else {
        q.since_ms.unwrap_or(to).clamp(from, to)
    };
    let (at, seq, revision) = match &q.cursor {
        Some(c)
            if (from..to).contains(&c.at)
                && c.id > 0
                && (c.id > q.after || c.at >= since)
                && c.id <= c.revision
                && c.revision <= high =>
        {
            (c.at, c.id, c.revision)
        }
        Some(_) => return Err(INVALID.into()),
        None => (from, 0, high),
    };
    reply["revision"] = json!(revision);
    // Disjoint branches keep newly committed old timestamps on the rowid
    // index and newly visible timestamps on the time index. The initial read
    // skips the first branch entirely. No scan over unchanged older rows.
    let mut query = db
        .prepare(
            "SELECT at_ms,seq,session_id,body FROM panel_events NOT INDEXED
         WHERE ?4>0 AND seq>?4 AND seq<=?5 AND (at_ms,seq)>(?1,?2) AND at_ms<?6
         UNION ALL
         SELECT at_ms,seq,session_id,body FROM panel_events INDEXED BY panel_events_time
         WHERE at_ms>=?6 AND (at_ms,seq)>(?1,?2) AND at_ms<?3 AND seq<=?5
         ORDER BY at_ms,seq LIMIT ?7",
        )
        .map_err(|_| INVALID)?;
    let limit = i64::try_from(MAX_ROWS + 1).map_err(|_| INVALID)?;
    let mut result = query
        .query([at, seq, to, q.after, revision, since, limit])
        .map_err(|_| INVALID)?;
    let mut rows = Vec::new();
    let mut size = 0;
    let mut last = None;
    while let Some(row) = result.next().map_err(|_| INVALID)? {
        let timestamp: i64 = row.get(0).map_err(|_| INVALID)?;
        let id: i64 = row.get(1).map_err(|_| INVALID)?;
        let session: String = row.get(2).map_err(|_| INVALID)?;
        let body: String = row.get(3).map_err(|_| INVALID)?;
        let value: Value = serde_json::from_str(&body).map_err(|_| INVALID)?;
        if session.len() > 256 || !value.is_object() {
            return Err(INVALID.into());
        }
        let item = json!({"id":id,"timestamp":timestamp,"sessionId":session,"value":value});
        size += item.to_string().len() + 1;
        if rows.len() == MAX_ROWS || size > PAGE_BYTES {
            reply["nextCursor"] = last.ok_or(INVALID)?;
            break;
        }
        last = Some(json!({"at":timestamp,"id":id,"revision":revision}));
        rows.push(item);
    }
    reply["rows"] = Value::Array(rows);
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(args: Value) -> Query {
        serde_json::from_value(args).unwrap()
    }
    #[test]
    fn bounded_snapshot_is_stable_and_isolated() {
        let temp = tempfile::tempdir().unwrap();
        let dir = directory(temp.path(), "demo", true).unwrap();
        assert!(dir.is_dir());
        let query = request(json!({"startMs":20,"endMs":40}));
        assert_eq!(read(&dir, &query).unwrap()["available"], false);
        let db = Connection::open(dir.join("stats.db")).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA user_version=1; CREATE TABLE panel_events(seq INTEGER PRIMARY KEY, at_ms INTEGER, session_id TEXT,body TEXT); CREATE INDEX panel_events_time ON panel_events(at_ms,seq);").unwrap();
        let add = |at| {
            db.execute(
                "INSERT INTO panel_events(at_ms,session_id,body) VALUES(?1,'s','{}')",
                [at],
            )
            .unwrap();
        };
        add(19);
        add(40);
        for _ in 0..130 {
            add(20);
        }
        let first = read(&dir, &query).unwrap();
        assert_eq!(first["rows"].as_array().unwrap().len(), 128);
        add(21);
        let last = read(
            &dir,
            &request(json!({"startMs":20,"endMs":40,"cursor":first["nextCursor"]})),
        )
        .unwrap();
        assert_eq!(last["rows"].as_array().unwrap().len(), 2);
        assert!(last["nextCursor"].is_null());
        let delta = read(
            &dir,
            &request(json!({"startMs":20,"endMs":40,"after":first["revision"]})),
        )
        .unwrap();
        assert_eq!(delta["rows"].as_array().unwrap().len(), 1);
        let slide = read(
            &dir,
            &request(json!({"startMs":20,"endMs":41,"after":first["revision"],"sinceMs":40})),
        )
        .unwrap();
        assert_eq!(slide["rows"].as_array().unwrap().len(), 2);
        assert!(read(&dir, &request(json!({"startMs":40,"endMs":39}))).is_err());
        assert!(serde_json::from_value::<Query>(json!({"sql":"no"})).is_err());
        assert_eq!(
            read(&directory(temp.path(), "other", false).unwrap(), &query).unwrap()["available"],
            false
        );
    }
}
