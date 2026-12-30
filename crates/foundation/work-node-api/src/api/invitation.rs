//! Device invitation grants are stored by the issuing node. QR codes carry
//! only the one-time ticket, never an editable copy of the grant.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// A selection is exclusive. An empty selection never means all resources.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InvitationTarget {
    All,
    Projects(BTreeSet<String>),
    Sessions(BTreeSet<String>),
}

/// The host must explicitly request write access. Missing fields are invalid.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InvitationScope {
    pub target: InvitationTarget,
    pub read_only: bool,
}

impl Default for InvitationScope {
    fn default() -> Self {
        Self {
            target: InvitationTarget::All,
            read_only: true,
        }
    }
}

impl InvitationScope {
    /// Bound persisted policy size. IDs are opaque single path segments.
    #[must_use]
    pub fn valid(&self) -> bool {
        const MAX_IDS: usize = 256;
        const MAX_ID_BYTES: usize = 128;
        let ids = match &self.target {
            InvitationTarget::All => return true,
            InvitationTarget::Projects(ids) | InvitationTarget::Sessions(ids) => ids,
        };
        !ids.is_empty()
            && ids.len() <= MAX_IDS
            && ids.iter().all(|id| {
                !id.is_empty()
                    && id.len() <= MAX_ID_BYTES
                    && id.trim() == id
                    && !matches!(id.as_str(), "." | "..")
                    && !id.contains(['/', '\\'])
                    && !id.chars().any(char::is_control)
            })
    }
}
