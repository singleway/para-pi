//! Restore only explicitly remembered logins. The sidebar also lists addresses
//! with no active login, including manually disconnected and expired entries.
use super::{
    Lookup, Node, NodeHistory, NodeOpenError, Shell, Workbench, find_open_node, persist_native,
    try_read_history,
};
use crate::data::{
    OpenedNode,
    node_login::{Grant, Login},
};
use futures_util::{StreamExt, stream};
use gpui::{App, Context, Window, prelude::*};
use serde::{Deserialize, Serialize};
use work_viewmodel::connection::DesktopResume;
use zeroize::Zeroizing;

const SERVICE: &str = "com.pirust.rpiwork.node-resume";
const PARALLEL_RESTORES: usize = 2;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    address: String,
    identity: String,
    grant: Grant,
}

impl Record {
    fn write(&self, entry: &keyring::Entry) -> Option<()> {
        let bytes = Zeroizing::new(serde_json::to_vec(self).ok()?);
        entry.set_secret(&bytes).ok()
    }

    fn read(entry: &keyring::Entry, address: &str, identity: &str) -> Option<Grant> {
        let bytes = Zeroizing::new(entry.get_secret().ok()?);
        Self::decode(&bytes, address, identity)
    }

    fn decode(bytes: &[u8], address: &str, identity: &str) -> Option<Grant> {
        let record: Self = serde_json::from_slice(bytes).ok()?;
        (record.address == address && record.identity == identity).then_some(record.grant)
    }
}

pub(super) fn save(address: String, identity: String, grant: Grant) -> Option<DesktopResume> {
    let key = uuid::Uuid::new_v4().simple().to_string();
    let entry = keyring::Entry::new(SERVICE, &key).ok()?;
    Record {
        address,
        identity,
        grant,
    }
    .write(&entry)?;
    Some(DesktopResume {
        key,
        automatic: true,
    })
}

fn read(address: &str, identity: &str, key: &str) -> Option<Grant> {
    Record::read(&keyring::Entry::new(SERVICE, key).ok()?, address, identity)
}

// Generate a new reference for each saved login. Cleanup of an earlier login
// can never erase a replacement at the same address.
pub(super) fn remove_key(key: String, cx: &App) {
    cx.background_executor()
        .spawn(async move {
            crate::data::remote_pages::forget_login(&key);
            if let Ok(entry) = keyring::Entry::new(SERVICE, &key) {
                let _ = entry.delete_credential();
            }
        })
        .detach();
}

pub(super) fn persist(previous: &NodeHistory, next: &NodeHistory, cx: &App) -> bool {
    if !persist_native(next) {
        return false;
    }
    for (address, record) in &previous.desktop_resume {
        if next
            .desktop_resume
            .get(address)
            .is_none_or(|next| next.key != record.key)
        {
            remove_key(record.key.clone(), cx);
        } else if record.automatic && !next.desktop_resume[address].automatic {
            let login = record.key.clone();
            cx.background_executor()
                .spawn(async move {
                    crate::data::remote_pages::forget_login(&login);
                })
                .detach();
        }
    }
    true
}

type ConnectionResult = (
    Result<Option<OpenedNode>, NodeOpenError>,
    Option<String>,
    Option<String>,
);

// A failed restore must not silently turn a pinned connection into a plain
// one when the user enters a password or completes a second factor.
pub(super) fn retry_route(
    address: &str,
    identity: Option<&str>,
    history: &NodeHistory,
    pin: Option<String>,
) -> Result<(Option<String>, Option<work_client::InvitationBridge>), NodeOpenError> {
    let Some(id) = identity.filter(|id| history.identity(address) == Some(*id)) else {
        return Ok((pin, None));
    };
    let Some(record) = history.desktop_resume.get(address) else {
        return Ok((pin, None));
    };
    if let Some(grant) = read(address, id, &record.key) {
        return bound_route(&grant, pin);
    }
    // A missing vault entry must not lock out a manual login on a known
    // direct route. An HTTPS history entry could have required a QR pin.
    if pin.is_some() || address.starts_with("http://") {
        Ok((pin, None))
    } else {
        Err(NodeOpenError::ResumeFailed)
    }
}

fn bound_route(
    grant: &Grant,
    pin: Option<String>,
) -> Result<(Option<String>, Option<work_client::InvitationBridge>), NodeOpenError> {
    if let (Some(existing), Some(saved)) = (pin.as_deref(), grant.pin())
        && existing != saved
    {
        return Err(NodeOpenError::IdentityChanged);
    }
    Ok((
        pin.or_else(|| grant.pin().map(str::to_owned)),
        grant.bridge(),
    ))
}

pub(super) fn reconnect(
    address: &str,
    identity: &str,
    record: &DesktopResume,
    pin: Option<String>,
    syncing: tokio::sync::oneshot::Sender<()>,
) -> ConnectionResult {
    let failure = || (Err(NodeOpenError::ResumeFailed), None, None);
    let Some(grant) = read(address, identity, &record.key) else {
        return failure();
    };
    let (pin, bridge) = match bound_route(&grant, pin) {
        Ok(route) => route,
        Err(error) => return (Err(error), None, None),
    };
    let (login, credential) =
        if matches!(grant, Grant::SavedPassword | Grant::PinnedPassword { .. }) {
            let lookup = Lookup::for_address(address);
            let Some(saved) = lookup.read().filter(|saved| saved.node_id == identity) else {
                return failure();
            };
            (Login::Plain(bridge), Some(saved.value.to_string()))
        } else {
            (Login::Resume(grant), None)
        };
    let result = Node::open(
        address.to_owned(),
        Some(identity.to_owned()),
        credential.clone(),
        None,
        login,
        pin,
        syncing,
    );
    if let Ok(Some(opened)) = &result {
        opened.node.enable_saved_pages(&record.key);
    } else if matches!(
        result,
        Ok(None)
            | Err(NodeOpenError::LoginRejected
                | NodeOpenError::AccessDenied
                | NodeOpenError::IdentityChanged
                | NodeOpenError::ResumeFailed)
    ) {
        crate::data::remote_pages::forget_login(&record.key);
    }
    let saved_id = credential.as_ref().map(|_| identity.to_owned());
    (result, credential, saved_id)
}

pub(super) fn remember(
    address: &str,
    identity: Option<&str>,
    prior: Option<&DesktopResume>,
    saved: Option<DesktopResume>,
    cx: &App,
) -> Result<NodeHistory, ()> {
    let previous = try_read_history()?;
    if prior.is_some() && previous.desktop_resume.get(address) != prior {
        return Err(());
    }
    let mut history = previous.clone();
    history.remember_desktop(address, identity);
    if let Some(mut record) = saved
        && identity.is_some()
        && identity == history.identity(address)
    {
        record.automatic = true;
        history.desktop_resume.insert(address.to_owned(), record);
    }
    persist(&previous, &history, cx)
        .then_some(history)
        .ok_or(())
}

fn active(history: &NodeHistory, address: &str, id: &str, record: &DesktopResume) -> bool {
    record.automatic
        && history.identity(address) == Some(id)
        && history.desktop_resume.get(address) == Some(record)
}

impl Shell {
    pub(in crate::shell) fn restore_remembered_nodes(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let history = &self.node_connection.history;
        let requests: Vec<_> = history
            .recent
            .iter()
            .filter_map(|address| {
                let id = history.identity(address)?;
                let record = history.desktop_resume.get(address)?;
                (record.automatic
                    && !self.is_current_node(address, Some(id))
                    && find_open_node(address, Some(id), window, cx).is_none())
                .then(|| (address.clone(), id.to_owned(), record.clone()))
            })
            .collect();
        if requests.is_empty() {
            return;
        }
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let mut attempts = stream::iter(requests)
                .map(|(address, id, record)| {
                    executor.spawn(async move {
                        if !active(&try_read_history().ok()?, &address, &id, &record) {
                            return None;
                        }
                        let (syncing, _) = tokio::sync::oneshot::channel();
                        let opened = reconnect(&address, &id, &record, None, syncing).0.ok()??;
                        Some((address, id, record, opened))
                    })
                })
                .buffer_unordered(PARALLEL_RESTORES);
            while let Some(result) = attempts.next().await {
                let Some((address, id, record, opened)) = result else {
                    continue;
                };
                let _ = cx.update(|window, cx| {
                    let _ = this.update(cx, |shell, cx| {
                        let Some(workbench) = Workbench::from_window(window, cx) else {
                            return;
                        };
                        if !try_read_history().is_ok_and(|h| active(&h, &address, &id, &record))
                            || shell.is_current_node(&address, Some(&id))
                            || find_open_node(&address, Some(&id), window, cx).is_some()
                        {
                            return;
                        }
                        let target = cx.new(|cx| {
                            Shell::new(opened.snapshot, Some(opened.node), window.appearance(), cx)
                        });
                        crate::prepare_node_view(&target, window, cx, false);
                        workbench.update(cx, |workbench, cx| workbench.add(target, cx));
                    });
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_key_and_stable_route_survive_vault_roundtrip_and_deletion() {
        use ring::{
            rand::SystemRandom,
            signature::{Ed25519KeyPair, KeyPair},
        };
        let entry =
            keyring::Entry::new_with_credential(Box::<keyring::mock::MockCredential>::default());
        let origin = "https://example.test";
        let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let public = Ed25519KeyPair::from_pkcs8(key.as_ref())
            .unwrap()
            .public_key()
            .as_ref()
            .to_vec();
        let record = Record {
            address: origin.into(),
            identity: "node".into(),
            grant: Grant::Device {
                pin: "a".repeat(64),
                key: key.as_ref().to_vec(),
                bridge: Some(work_client::InvitationBridge {
                    url: "wss://example.test/bridge".into(),
                    channel: "b".repeat(64),
                }),
            },
        };
        record.write(&entry).unwrap();
        drop(record);
        let restored = Record::read(&entry, origin, "node").unwrap();
        let Grant::Device { pin, key, bridge } = &restored else {
            panic!()
        };
        assert_eq!(pin, &"a".repeat(64));
        assert_eq!(bridge.as_ref().unwrap().channel, "b".repeat(64));
        assert_eq!(
            Ed25519KeyPair::from_pkcs8(key)
                .unwrap()
                .public_key()
                .as_ref(),
            public
        );
        entry.delete_credential().unwrap();
        assert!(Record::read(&entry, origin, "node").is_none());
    }

    #[test]
    fn manual_retry_keeps_the_bound_route_and_refuses_conflicting_pins() {
        let pin = "a".repeat(64);
        let grant = Grant::PinnedPassword {
            pin: pin.clone(),
            bridge: Some(work_client::InvitationBridge {
                url: "wss://example.test/bridge".into(),
                channel: "b".repeat(64),
            }),
        };
        let record = serde_json::to_vec(&Record {
            address: "https://example.test".into(),
            identity: "node".into(),
            grant,
        })
        .unwrap();
        let grant = Record::decode(&record, "https://example.test", "node").unwrap();
        let (saved, bridge) = bound_route(&grant, None).ok().unwrap();
        assert_eq!(saved.as_deref(), Some(pin.as_str()));
        assert_eq!(bridge.unwrap().channel, "b".repeat(64));
        assert!(matches!(
            bound_route(&grant, Some("c".repeat(64))),
            Err(NodeOpenError::IdentityChanged)
        ));
        assert_eq!(
            bound_route(&Grant::SavedPassword, Some(pin.clone()))
                .ok()
                .unwrap()
                .0,
            Some(pin)
        );
    }

    #[test]
    fn restart_rejects_wrong_identity_changed_record_disconnect_and_removal() {
        let address = "https://node.test";
        let bytes = serde_json::to_vec(&Record {
            address: address.into(),
            identity: "node".into(),
            grant: Grant::SavedPassword,
        })
        .unwrap();
        assert!(Record::decode(&bytes, address, "node").is_some());
        assert!(Record::decode(&bytes, address, "other").is_none());
        assert!(Record::decode(&bytes, "https://other.test", "node").is_none());
        let mut h = NodeHistory::default();
        h.remember_desktop(address, Some("node"));
        let r = DesktopResume {
            key: "a".repeat(32),
            automatic: true,
        };
        h.desktop_resume.insert(address.into(), r.clone());
        let mut h = NodeHistory::restore_desktop(&h.value());
        assert!(active(&h, address, "node", &r));
        h.desktop_resume.get_mut(address).unwrap().automatic = false;
        assert!(!active(&h, address, "node", &r));
        h.desktop_resume.insert(
            address.into(),
            DesktopResume {
                key: "b".repeat(32),
                automatic: true,
            },
        );
        assert!(!active(&h, address, "node", &r));
        h.forget_desktop(Some(address), Some("node"));
        assert!(!active(&h, address, "node", &r));
    }
}
