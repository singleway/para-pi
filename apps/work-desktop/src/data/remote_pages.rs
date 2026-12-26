//! Recent remote conversation pages, scoped to one authenticated node client.
//! Disk I/O and vault operations run off the UI thread. Failure is a cache miss.
use ring::{
    aead,
    rand::{SecureRandom, SystemRandom},
};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    fs,
    io::{Read, Write},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};
use work_client::SessionCheckpoint;
use zeroize::Zeroizing;

const MEMORY_PAGES: usize = 8;
const DISK_PAGES: usize = 32;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const VAULT: &str = "com.pirust.rpiwork.transcript-cache.v1";
const DIRECTORY: &str = "remote-transcripts-v1";

fn digest(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

fn directory(login: &str) -> Option<PathBuf> {
    Some(
        work_client::native_config_directory()?
            .join(DIRECTORY)
            .join(digest(&[login])),
    )
}

pub(crate) fn forget_login(login: &str) {
    if let Ok(entry) = keyring::Entry::new(VAULT, login) {
        let _ = entry.delete_credential();
    }
    if let Some(dir) = directory(login) {
        let _ = fs::remove_dir_all(dir);
    }
}

struct Disk {
    dir: PathBuf,
    key: aead::LessSafeKey,
}

impl Disk {
    fn open(login: &str) -> Option<Self> {
        let dir = directory(login)?;
        let entry = keyring::Entry::new(VAULT, login).ok()?;
        let secret = match entry.get_secret() {
            Ok(bytes) => Zeroizing::new(bytes),
            Err(keyring::Error::NoEntry) => {
                let mut bytes = Zeroizing::new(vec![0; aead::AES_256_GCM.key_len()]);
                SystemRandom::new().fill(&mut bytes).ok()?;
                entry.set_secret(&bytes).ok()?;
                bytes
            }
            Err(_) => return None,
        };
        Self::new(dir, &secret)
    }

    fn new(dir: PathBuf, secret: &[u8]) -> Option<Self> {
        let key = aead::UnboundKey::new(&aead::AES_256_GCM, secret).ok()?;
        Some(Self {
            dir,
            key: aead::LessSafeKey::new(key),
        })
    }

    fn read(&self, scope: &str) -> Option<SessionCheckpoint> {
        let file = fs::File::open(self.dir.join(scope)).ok()?;
        let max = MAX_BYTES + aead::NONCE_LEN + aead::AES_256_GCM.tag_len();
        let mut record = Zeroizing::new(Vec::new());
        file.take(max as u64 + 1).read_to_end(&mut record).ok()?;
        if record.len() > max || record.len() <= aead::NONCE_LEN {
            return None;
        }
        let (nonce, ciphertext) = record.split_at_mut(aead::NONCE_LEN);
        let plaintext = self
            .key
            .open_in_place(
                aead::Nonce::try_assume_unique_for_key(nonce).ok()?,
                aead::Aad::from(scope.as_bytes()),
                ciphertext,
            )
            .ok()?;
        serde_json::from_slice(plaintext).ok()
    }

    fn write(&self, scope: &str, mut bytes: Vec<u8>) -> Option<()> {
        if bytes.len() > MAX_BYTES {
            return None;
        }
        let mut nonce = [0; aead::NONCE_LEN];
        SystemRandom::new().fill(&mut nonce).ok()?;
        self.key
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(scope.as_bytes()),
                &mut bytes,
            )
            .ok()?;
        fs::create_dir_all(&self.dir).ok()?;
        let mut temp = tempfile::NamedTempFile::new_in(&self.dir).ok()?;
        temp.write_all(&nonce).ok()?;
        temp.write_all(&bytes).ok()?;
        temp.persist(self.dir.join(scope)).ok()?;
        let mut files: Vec<_> = fs::read_dir(&self.dir)
            .ok()?
            .flatten()
            .filter_map(|file| {
                let name = file.file_name();
                let name = name.to_str()?;
                if name.len() != 64 || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                Some((file.metadata().ok()?.modified().ok()?, file.path()))
            })
            .collect();
        files.sort_unstable_by_key(|(time, _)| std::cmp::Reverse(*time));
        for (_, path) in files.into_iter().skip(DISK_PAGES) {
            let _ = fs::remove_file(path);
        }
        Some(())
    }
}

#[derive(Default)]
pub(super) struct Cache {
    disk: OnceLock<Disk>,
    generation: OnceLock<u64>,
    revoked: AtomicBool,
    pages: Mutex<VecDeque<(String, Arc<SessionCheckpoint>)>>,
    writes: Mutex<()>,
}

impl Cache {
    fn remember(&self, scope: &str, page: Arc<SessionCheckpoint>) {
        let mut pages = self.pages.lock().unwrap();
        if self.revoked.load(Ordering::Acquire) {
            return;
        }
        pages.retain(|(key, _)| key != scope);
        pages.push_front((scope.into(), page));
        pages.truncate(MEMORY_PAGES);
    }

    fn memory(&self, scope: &str) -> Option<Arc<SessionCheckpoint>> {
        let mut pages = self.pages.lock().unwrap();
        let index = pages.iter().position(|(key, _)| key == scope)?;
        let entry = pages.remove(index)?;
        let page = entry.1.clone();
        pages.push_front(entry);
        Some(page)
    }
}

#[derive(Clone)]
pub(crate) struct Slot {
    cache: Arc<Cache>,
    scope: String,
    generation: u64,
}

impl Slot {
    pub(super) fn valid(&self, client: &work_client::WorkClient) -> bool {
        !self.cache.revoked.load(Ordering::Acquire)
            && client.session_generation() == self.generation
    }

    pub(super) fn revoke(&self) {
        self.cache.revoked.store(true, Ordering::Release);
        self.cache.pages.lock().unwrap().clear();
        let cache = self.cache.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = cache.writes.lock().unwrap();
            if let Some(disk) = cache.disk.get() {
                let _ = fs::remove_dir_all(&disk.dir);
            }
        });
    }

    pub(super) fn memory(&self) -> Option<Arc<SessionCheckpoint>> {
        if self.cache.revoked.load(Ordering::Acquire) {
            return None;
        }
        self.cache.memory(&self.scope)
    }

    pub(super) async fn load(&self) -> Option<(Arc<SessionCheckpoint>, &'static str)> {
        if let Some(page) = self.memory() {
            return Some((page, "memory"));
        }
        self.cache.disk.get()?;
        let slot = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = slot.cache.writes.lock().ok()?;
            let page = Arc::new(slot.cache.disk.get()?.read(&slot.scope)?);
            if slot.cache.revoked.load(Ordering::Acquire) {
                return None;
            }
            Some((page, "disk"))
        })
        .await
        .ok()?
    }

    pub(super) fn save(&self, page: SessionCheckpoint) {
        if self.cache.revoked.load(Ordering::Acquire) {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(&page) else {
            return;
        };
        if bytes.len() > MAX_BYTES {
            self.forget();
            return;
        }
        let page = Arc::new(page);
        self.cache.remember(&self.scope, page.clone());
        if self.cache.disk.get().is_none() {
            return;
        }
        let slot = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = slot.cache.writes.lock().unwrap();
            if slot
                .cache
                .pages
                .lock()
                .unwrap()
                .iter()
                .any(|(key, p)| key == &slot.scope && Arc::ptr_eq(p, &page))
            {
                let _ = slot.cache.disk.get().unwrap().write(&slot.scope, bytes);
            }
        });
    }

    pub(super) fn forget(&self) {
        self.cache
            .pages
            .lock()
            .unwrap()
            .retain(|(key, _)| key != &self.scope);
        if self.cache.disk.get().is_none() {
            return;
        }
        let slot = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = slot.cache.writes.lock().unwrap();
            if slot.cache.memory(&slot.scope).is_none() {
                let _ = fs::remove_file(slot.cache.disk.get().unwrap().dir.join(&slot.scope));
            }
        });
    }
}

impl super::Node {
    pub(crate) fn enable_saved_pages(&self, login: &str) {
        if let Some(disk) = Disk::open(login) {
            let _ = self.pages.disk.set(disk);
        }
    }

    pub(crate) fn page_slot(&self, catalog: &super::Snapshot, index: usize) -> Option<Slot> {
        let work_client::WorkspaceClient::Remote(client) = &self.client else {
            return None;
        };
        let item = catalog.sessions.get(index)?;
        let identity = catalog.node_id.as_deref().filter(|id| !id.is_empty())?;
        if self.is_local() || item.project_id.is_empty() {
            return None;
        }
        let generation = client.session_generation();
        if *self.pages.generation.get_or_init(|| generation) != generation
            || self.pages.revoked.load(Ordering::Acquire)
        {
            return None;
        }
        Some(Slot {
            cache: self.pages.clone(),
            scope: digest(&[
                &catalog.node,
                identity,
                self.certificate_pin.as_deref().unwrap_or_default(),
                &item.project_id,
                &item.id,
            ]),
            generation,
        })
    }

    pub(crate) fn forget_page(&self, catalog: &super::Snapshot, index: usize) {
        if let Some(slot) = self.page_slot(catalog, index) {
            let _entered = self.runtime.enter();
            slot.forget();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> SessionCheckpoint {
        serde_json::from_value(serde_json::json!({"owner":"owner","page":{"sessionId":"session","messages":[{"role":"user","content":"private message"}]}})).unwrap()
    }

    #[tokio::test]
    async fn memory_is_bounded_and_revocation_fences_existing_slots() {
        let cache = Arc::new(Cache::default());
        let slot = Slot {
            cache: cache.clone(),
            scope: "session".into(),
            generation: 0,
        };
        slot.save(fixture());
        let (load, _) = super::super::SessionLoad::new(Some(slot.clone()));
        assert_eq!(
            load.memory_preview("session").unwrap()[0]["content"],
            "private message"
        );
        assert!(load.memory_preview("wrong").is_none());
        assert_eq!(slot.load().await.unwrap().1, "memory");
        let client = work_client::WorkClient::new("http://localhost").unwrap();
        let slot = Slot {
            generation: client.session_generation(),
            ..slot
        };
        assert!(slot.valid(&client));
        for i in 0..MEMORY_PAGES {
            cache.remember(&i.to_string(), Arc::new(fixture()));
        }
        assert!(slot.load().await.is_none());
        slot.save(fixture());
        slot.revoke();
        slot.save(fixture());
        assert!(!slot.valid(&client));
        assert!(slot.load().await.is_none());
    }

    #[test]
    fn restart_decrypts_only_the_original_login_node_project_and_session() {
        let tmp = tempfile::tempdir().unwrap();
        let disk = |byte| Disk::new(tmp.path().into(), &[byte; 32]).unwrap();
        let scope = digest(&["node", "project", "session"]);
        disk(1)
            .write(&scope, serde_json::to_vec(&fixture()).unwrap())
            .unwrap();
        let path = tmp.path().join(&scope);
        let mut sealed = fs::read(&path).unwrap();
        assert!(!String::from_utf8_lossy(&sealed).contains("private message"));
        assert_eq!(
            disk(1).read(&scope).unwrap().page().messages[0]["content"],
            "private message"
        );
        assert!(disk(2).read(&scope).is_none());
        for other in [
            ["other", "project", "session"],
            ["node", "other", "session"],
            ["node", "project", "other"],
        ] {
            let other = digest(&other);
            fs::copy(&path, tmp.path().join(&other)).unwrap();
            assert!(disk(1).read(&other).is_none());
        }
        sealed[0] ^= 1;
        fs::write(&path, sealed).unwrap();
        assert!(disk(1).read(&scope).is_none());
        fs::File::create(path)
            .unwrap()
            .set_len((MAX_BYTES * 2) as u64)
            .unwrap();
        assert!(disk(1).read(&scope).is_none());
    }
}
