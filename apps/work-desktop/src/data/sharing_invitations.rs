use std::num::NonZeroU64;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::task::JoinHandle;
use work_client::ClientError;
use work_core::api::InvitationScope;

use super::Node;

#[derive(Clone, Serialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(crate) enum Request {
    List,
    CreateScoped {
        scope: InvitationScope,
        invite_seconds: Option<NonZeroU64>,
        access_seconds: Option<NonZeroU64>,
    },
    UpdateDevice {
        id: String,
        revision: u64,
        scope: InvitationScope,
    },
    RevokeInvite {
        id: String,
    },
    RevokeDevice {
        id: String,
    },
}

pub(crate) enum Response {
    List(InvitationList),
    Created(CreatedInvitation),
    Updated,
    Revoked,
}

#[derive(Deserialize)]
pub(crate) struct InvitationList {
    pub(crate) invitations: Vec<PendingInvitation>,
    pub(crate) devices: Vec<IssuedDevice>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingInvitation {
    pub(crate) scope: Option<InvitationScope>,
    pub(crate) id: String,
    pub(crate) invite_expires_at: Option<u64>,
    pub(crate) access_seconds: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IssuedDevice {
    pub(crate) scope: Option<InvitationScope>,
    pub(crate) revision: Option<u64>,
    pub(crate) id: String,
    pub(crate) device_name: String,
    pub(crate) expires_at: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreatedInvitation {
    pub(crate) id: String,
    pub(crate) link: String,
    pub(crate) invite_expires_at: Option<u64>,
}

impl Request {
    fn decode(self, value: Value) -> Result<Response, ClientError> {
        let invalid = || ClientError::Protocol("Invalid invitation response".into());
        match self {
            Self::List => serde_json::from_value(value)
                .map(Response::List)
                .map_err(|_| invalid()),
            Self::CreateScoped { .. } => {
                let created: CreatedInvitation =
                    serde_json::from_value(value).map_err(|_| invalid())?;
                if !created
                    .link
                    .strip_prefix("parapi://pair#")
                    .is_some_and(|payload| !payload.is_empty())
                {
                    return Err(invalid());
                }
                Ok(Response::Created(created))
            }
            Self::UpdateDevice { .. } if value.as_object().is_some_and(|v| v.is_empty()) => {
                Ok(Response::Updated)
            }
            Self::RevokeInvite { .. } | Self::RevokeDevice { .. }
                if value.is_null() || value.as_object().is_some_and(|object| object.is_empty()) =>
            {
                Ok(Response::Revoked)
            }
            _ => Err(invalid()),
        }
    }
}

impl Node {
    #[cfg(all(test, feature = "ui-tests"))]
    pub(crate) fn share_test_node(root: &std::path::Path) -> Self {
        let mut node = Self::column_test_node();
        node.client = work_client::WorkspaceClient::local_rpc(
            std::env::current_exe().unwrap(),
            root.join("node"),
        )
        .unwrap();
        node
    }

    pub(crate) fn sharing_invitations(
        &self,
        request: Request,
    ) -> Option<JoinHandle<Result<Response, ClientError>>> {
        if !self.is_local() {
            return None;
        }
        let client = self.client.clone();
        Some(self.runtime.spawn(async move {
            let args = serde_json::to_value(&request)?;
            let response = work_viewmodel::config_requests::bounded(
                "Manage local pairing invitations",
                client.component_capability("node.sharing.invitations", args),
            )
            .await?;
            request.decode(response)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn invitation_requests_encode_custom_and_permanent_durations() {
        let custom = NonZeroU64::new(300);
        assert_eq!(
            serde_json::to_value(Request::CreateScoped {
                scope: InvitationScope::default(),
                invite_seconds: custom,
                access_seconds: None,
            })
            .unwrap(),
            json!({"op":"createScoped", "scope":{"target":"all","readOnly":true}, "inviteSeconds":300, "accessSeconds":null}),
        );
        assert_eq!(
            serde_json::to_value(Request::CreateScoped {
                scope: InvitationScope::default(),
                invite_seconds: None,
                access_seconds: custom,
            })
            .unwrap(),
            json!({"op":"createScoped", "scope":{"target":"all","readOnly":true}, "inviteSeconds":null, "accessSeconds":300}),
        );
        assert_eq!(
            serde_json::to_value(Request::List).unwrap(),
            json!({"op":"list"}),
        );
    }

    #[test]
    fn invitation_responses_accept_the_owner_contract() {
        let Response::List(list) = Request::List
            .decode(json!({
                "accessExpiresAt": null,
                "invitations": [{"id":"invite", "inviteExpiresAt":null, "accessSeconds":300}],
                "devices": [{"id":"device", "deviceName":"Phone", "expiresAt":600}]
            }))
            .unwrap()
        else {
            panic!("Expected invitation list");
        };
        assert_eq!(list.invitations[0].invite_expires_at, None);
        assert_eq!(list.invitations[0].access_seconds, Some(300));
        assert_eq!(list.devices[0].device_name, "Phone");
        assert_eq!(list.devices[0].expires_at, Some(600));

        let Response::Created(created) = (Request::CreateScoped {
            scope: InvitationScope::default(),
            invite_seconds: None,
            access_seconds: None,
        })
        .decode(json!({"id":"invite", "link":"parapi://pair#example", "inviteExpiresAt":null}))
        .unwrap() else {
            panic!("Expected created invitation");
        };
        assert_eq!(created.link, "parapi://pair#example");
        assert_eq!(created.invite_expires_at, None);

        for (request, op, receipt) in [
            (
                Request::RevokeInvite { id: "id".into() },
                "revokeInvite",
                json!({}),
            ),
            (
                Request::RevokeDevice { id: "id".into() },
                "revokeDevice",
                Value::Null,
            ),
        ] {
            assert_eq!(
                serde_json::to_value(&request).unwrap(),
                json!({"op":op, "id":"id"})
            );
            assert!(matches!(request.decode(receipt), Ok(Response::Revoked)));
        }
    }
}
