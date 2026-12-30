//! The device grant can only narrow the listener policy. Unlisted routes are
//! denied to scoped guests, including future administrative and file APIs.
use crate::{CollaborationScope, ServerState, access::AuthLease, executor::RealtimeAction};
use serde_json::Value;
use work_node_api::api::{
    InvitationScope, InvitationTarget, SessionAccess, SessionSummary,
    realtime::RealtimeOperationKind,
};

pub(crate) struct Policy<'a> {
    listener: CollaborationScope,
    grant: Option<&'a InvitationScope>,
}

impl<'a> Policy<'a> {
    pub(crate) fn new(state: &ServerState, auth: Option<&'a AuthLease>) -> Self {
        Self {
            listener: state.sharing.scope(),
            grant: auth.and_then(AuthLease::invitation_scope),
        }
    }

    pub(crate) fn limited(&self) -> bool {
        self.grant.is_some()
            || self.listener.read_only
            || self.listener.sessions.is_some()
            || self.listener.projects.is_some()
    }

    pub(crate) fn read_only(&self) -> bool {
        self.listener.read_only || self.grant.is_some_and(|scope| scope.read_only)
    }

    pub(crate) fn sessions_only(&self) -> bool {
        self.listener.sessions.is_some()
            || matches!(
                self.grant.map(|g| &g.target),
                Some(InvitationTarget::Sessions(_))
            )
    }

    pub(crate) fn project(&self, project: &str) -> bool {
        self.listener.allows_project(project)
            && match self.grant.map(|g| &g.target) {
                Some(InvitationTarget::Projects(ids)) => ids.contains(project),
                _ => true,
            }
    }

    pub(crate) fn session(&self, row: &SessionSummary) -> bool {
        self.listener.allows_session(&row.session_id)
            && row
                .project_id
                .as_deref()
                .map_or_else(|| !self.limited(), |id| self.project(id))
            && match self.grant.map(|g| &g.target) {
                Some(InvitationTarget::Sessions(ids)) => ids.contains(&row.session_id),
                _ => true,
            }
    }

    async fn session_id(&self, state: &ServerState, id: &str) -> bool {
        !self.limited()
            || state
                .workspace
                .get_session(id)
                .await
                .is_ok_and(|row| row.session_id == id && self.session(&row))
    }

    pub(crate) fn command(&self, name: &str) -> bool {
        !self.limited()
            || matches!(
                name,
                "get_state"
                    | "get_messages"
                    | "get_history"
                    | "get_message_summaries"
                    | "get_message_window"
                    | "get_queue"
                    | "get_session_branch"
            )
            || (!self.read_only()
                && matches!(
                    name,
                    "prompt"
                        | "abort"
                        | "stop_run"
                        | "cancel"
                        | "queue_message"
                        | "cancel_queued"
                        | "clear_queue"
                        | "resume_pending"
                        | "compact"
                        | "ui_dialog_response"
                ))
    }

    pub(crate) fn filter_access(&self, access: &mut SessionAccess) {
        access.supported_commands.retain(|name| self.command(name));
        if self.read_only() {
            access.dialog_reply = false;
            access.prompt_content = None;
        } else if self.limited()
            && let Some(profile) = access
                .prompt_content
                .as_mut()
                .and_then(Value::as_object_mut)
        {
            // Do not advertise registration of phone-side tools to a guest.
            profile.remove("clientProfileVersion");
        }
    }

    fn payload(&self, body: &Value) -> bool {
        body["type"].as_str().is_some_and(|name| self.command(name))
            && !["clientProfile", "clientProfileToken", "rememberDefault"]
                .iter()
                .any(|key| body.get(*key).is_some())
    }

    pub(crate) async fn http(
        &self,
        state: &ServerState,
        method: &str,
        path: &str,
        bytes: &[u8],
    ) -> bool {
        if !self.limited() {
            return true;
        }
        let parts = path.split('/').collect::<Vec<_>>();
        let id = match (method, parts.as_slice()) {
            (
                "GET",
                ["projects" | "sessions" | "capabilities"] | ["realtime", "operations", _, _],
            ) => return true,
            (
                "GET",
                ["sessions", id]
                | [
                    "sessions",
                    id,
                    "access" | "snapshot" | "message-window" | "message-summaries"
                    | "configuration",
                ],
            )
            | ("POST", ["sessions", id, "open"] | ["sessions", id, "run-timings", "query"]) => id,
            ("POST", ["sessions", id, "dialogs"]) if !self.read_only() => id,
            ("POST", ["sessions", id, "commands"])
                if serde_json::from_slice::<Value>(bytes).is_ok_and(|v| self.payload(&v)) =>
            {
                id
            }
            _ => return false,
        };
        self.session_id(state, id).await
    }

    pub(crate) async fn realtime(&self, state: &ServerState, action: &RealtimeAction) -> bool {
        if !self.limited() {
            return true;
        }
        let id = match action {
            RealtimeAction::Reserve {
                session_id, kind, ..
            } if !self.read_only() && *kind != RealtimeOperationKind::SetConfiguration => {
                session_id
            }
            RealtimeAction::Query {
                session_id,
                payload,
            } if self.payload(payload) => session_id,
            RealtimeAction::Subscribe { session_id, .. }
            | RealtimeAction::Observe { session_id, .. }
            | RealtimeAction::ObserveChildren { session_id } => session_id,
            // Operation references are bound to the principal, session and kind at
            // reserve. Changing either policy retires the principal before reuse.
            RealtimeAction::Status { .. } => return true,
            RealtimeAction::Execute { .. } => return !self.read_only(),
            _ => return false,
        };
        self.session_id(state, id).await
    }

    pub(crate) fn execution(&self, kind: RealtimeOperationKind, payload: &Value) -> bool {
        !self.limited()
            || (!self.read_only()
                && match kind {
                    RealtimeOperationKind::SessionCommand => self.payload(payload),
                    RealtimeOperationKind::DialogResponse | RealtimeOperationKind::CancelDialog => {
                        true
                    }
                    RealtimeOperationKind::SetConfiguration => false,
                })
    }
}
