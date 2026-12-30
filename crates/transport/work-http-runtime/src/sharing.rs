//! Desktop-owned access policy, independent from listener and agent lifetimes.
use crate::totp::Totp;
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, Mutex, RwLock},
    vec::Vec,
};
use tokio::sync::watch;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CollaborationScope {
    /// None means every project. An empty list means no project is shared.
    pub projects: Option<Vec<String>>,
    /// None means every session. An empty list means no session is shared.
    pub sessions: Option<Vec<String>>,
    #[serde(default)]
    pub read_only: bool,
}
impl CollaborationScope {
    pub fn validate(&self) -> Result<(), String> {
        for ids in [&self.projects, &self.sessions].into_iter().flatten() {
            if ids.len() > 4096
                || ids
                    .iter()
                    .any(|id| id.is_empty() || id.len() > 128 || id.chars().any(char::is_control))
            {
                return Err("协同范围标识无效或过多。".into());
            }
        }
        Ok(())
    }
    #[must_use]
    pub fn allows_project(&self, project: &str) -> bool {
        self.projects
            .as_ref()
            .is_none_or(|ids| ids.iter().any(|id| id == project))
    }
    #[must_use]
    pub fn allows_session(&self, session: &str) -> bool {
        self.sessions
            .as_ref()
            .is_none_or(|ids| ids.iter().any(|id| id == session))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Access {
    pub enabled: bool,
    pub generation: u64,
}

#[derive(Clone)]
pub struct SharingControl(
    watch::Sender<Access>,
    Arc<Mutex<Option<Totp>>>,
    Arc<RwLock<CollaborationScope>>,
);
impl SharingControl {
    pub fn new(enabled: bool) -> Self {
        Self(
            watch::channel(Access {
                enabled,
                generation: 0,
            })
            .0,
            Arc::default(),
            Arc::new(RwLock::new(CollaborationScope::default())),
        )
    }

    pub fn scope(&self) -> CollaborationScope {
        self.2.read().map_or_else(
            |_| CollaborationScope {
                projects: Some(Vec::new()),
                sessions: Some(Vec::new()),
                read_only: true,
            },
            |scope| scope.clone(),
        )
    }
    pub fn set_scope(&self, scope: CollaborationScope) -> Result<(), String> {
        scope.validate()?;
        let mut stored = self.2.write().map_err(|_| "协同范围不可用。")?;
        if *stored != scope {
            *stored = scope;
            self.revoke_access();
        }
        Ok(())
    }

    pub fn set_totp(&self, totp: Option<Totp>) {
        *self
            .1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = totp;
    }

    // Called inside while_current. A failed session commit leaves the code usable.
    pub(crate) fn commit_password_login<T>(
        &self,
        provided: Option<&str>,
        commit: impl FnOnce() -> Result<T, axum::http::StatusCode>,
    ) -> Result<T, axum::http::StatusCode> {
        use axum::http::StatusCode;
        let mut policy = self
            .1
            .lock()
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let Some(totp) = policy.as_mut() else {
            return commit();
        };
        let step = provided
            .and_then(|code| totp.verify(code))
            .ok_or(StatusCode::PRECONDITION_REQUIRED)?;
        let result = commit()?;
        totp.consume(step);
        Ok(result)
    }

    #[must_use]
    pub fn enabled(&self) -> bool {
        self.snapshot().enabled
    }
    /// Changes the access epoch, revoking old logins and streams, not agent work.
    pub fn set_enabled(&self, enabled: bool) {
        self.0.send_if_modified(|access| {
            if access.enabled == enabled {
                return false;
            }
            access.enabled = enabled;
            access.generation = access.generation.wrapping_add(1);
            true
        });
    }
    /// Invalidate current credentials while preserving the sharing switch.
    pub fn revoke_access(&self) {
        self.0
            .send_modify(|access| access.generation = access.generation.wrapping_add(1));
    }
    pub fn snapshot(&self) -> Access {
        *self.0.borrow()
    }
    pub fn subscribe(&self) -> watch::Receiver<Access> {
        self.0.subscribe()
    }
    pub fn permits(&self, access: Access) -> bool {
        access.enabled && self.snapshot() == access
    }
    /// A short synchronous commit, preventing a stale login from pruning a
    /// newer epoch's tokens. The closure must never await or change policy.
    pub fn while_current<T>(&self, access: Access, commit: impl FnOnce() -> T) -> Option<T> {
        let current = self.0.borrow();
        if access.enabled && *current == access {
            Some(commit())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_scope_shares_everything_and_explicit_lists_narrow_access() {
        let all = CollaborationScope::default();
        assert!(all.allows_project("project"));
        assert!(all.allows_session("session"));
        let selected = CollaborationScope {
            projects: Some(vec!["project".into()]),
            sessions: Some(vec!["session".into()]),
            read_only: true,
        };
        assert!(selected.allows_project("project"));
        assert!(!selected.allows_project("other"));
        assert!(selected.allows_session("session"));
        assert!(!selected.allows_session("other"));
        assert!(selected.read_only);
    }

    #[test]
    fn scope_rejects_unbounded_or_control_character_ids() {
        assert!(CollaborationScope {
            projects: Some(vec!["bad\nproject".into()]),
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(CollaborationScope {
            sessions: Some((0..4097).map(|i| i.to_string()).collect()),
            ..Default::default()
        }
        .validate()
        .is_err());
    }
}
