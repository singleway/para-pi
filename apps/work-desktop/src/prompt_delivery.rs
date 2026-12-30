//! Submit composer and deferred prompts, then reconcile their acknowledgements.
//! A receipt confirms admission only. Run completion comes from the session frame.

use std::{collections::HashMap, sync::Arc};

use gpui::{Context, Window};
use serde_json::Value;
use work_client::ClientError;
use work_core::api::{
    HostResponse,
    realtime::{OperationRef, OperationStatus},
};
use work_viewmodel::session_receipts::{command_admission, interpret_receipt};

use super::{
    DraftKey, SessionCreation, Shell, attachments, draft_storage::Drafts, message_queue,
    session_action,
};
use crate::{data::Prompt, prompt::Draft};

pub(super) const NO_DELIVERY_RECEIPT: &str = "暂无可验证的发送回执，草稿已保留";

type PromptResult = Result<Result<HostResponse<Value>, ClientError>, String>;

enum Acknowledgement {
    Accepted {
        output: Option<String>,
        native_request: Option<Value>,
    },
    Rejected(String),
    Unknown(Option<OperationRef>),
    NoReceipt,
}

fn requires_acceptance(kind: &str) -> bool {
    matches!(kind, "compact" | "invoke_package_command")
}

impl Acknowledgement {
    fn response(kind: &str, result: Option<PromptResult>) -> Self {
        Self::with_output(kind, result, |data| {
            (kind == "execute_command").then(|| slash_output(data))
        })
    }

    fn with_output(
        kind: &str,
        result: Option<PromptResult>,
        output: impl FnOnce(Option<&Value>) -> Option<String>,
    ) -> Self {
        match result {
            Some(Ok(Ok(reply))) => {
                let output = output(reply.data.as_ref());
                let native_request = reply.id.clone();
                match command_admission(reply, Some(kind), requires_acceptance(kind)) {
                    Some(Ok(())) => Self::Accepted {
                        output,
                        native_request,
                    },
                    Some(Err(reason)) => Self::Rejected(reason),
                    None => Self::Unknown(None),
                }
            }
            Some(Ok(Err(ClientError::OperationOutcomeUnknown { operation }))) => {
                Self::Unknown(Some(operation))
            }
            Some(Ok(Err(error))) => {
                session_action::rejection(&error).map_or(Self::Unknown(None), Self::Rejected)
            }
            Some(Err(error)) => Self::Rejected(error),
            None => Self::Unknown(None),
        }
    }

    // Goal owns its feedback. Route only admitted output away from the draft,
    // keeping rejection, unknown delivery and receipt handling identical.
    fn goal_response(result: Option<PromptResult>) -> (Self, Option<String>) {
        let mut outcome = Self::with_output("execute_command", result, |data| {
            let data = data?;
            let text = if data["kind"] == "message" {
                &data["text"]
            } else {
                data
            };
            text.as_str()
                .filter(|s| !s.trim().is_empty())
                .map(|_| slash_output(Some(text)))
        });
        let feedback = match &mut outcome {
            Self::Accepted { output, .. } => output.take(),
            _ => None,
        };
        (outcome, feedback)
    }

    fn receipt(kind: &str, status: Option<OperationStatus>) -> Self {
        // Use the native HostResponse ID, never the outer Work operation ID.
        let native_request = match &status {
            Some(OperationStatus::KnownResult {
                outcome: work_core::api::realtime::OperationOutcome::Succeeded { value },
            }) => value.get("id").cloned(),
            _ => None,
        };
        match status
            .and_then(|status| interpret_receipt(status, Some(kind), requires_acceptance(kind)))
        {
            Some(Ok(())) => Self::Accepted {
                output: None,
                native_request,
            },
            Some(Err(reason)) => Self::Rejected(reason),
            None => Self::NoReceipt,
        }
    }

    fn apply(self, index: usize, drafts: &mut Drafts, queue: &mut message_queue::Panel) {
        let Some(draft) = drafts.get_mut(&DraftKey::Session(index)) else {
            return;
        };
        if !matches!(self, Self::Accepted { .. }) {
            queue.clear_remote_prompt(index);
        }
        match self {
            Self::Accepted {
                output,
                native_request,
            } => {
                queue.finish_deferred(index, true);
                draft.accept_request(native_request);
                if draft.request_kind().is_none() {
                    queue.clear_remote_prompt(index);
                }
                draft.notice = output;
            }
            Self::Rejected(reason) => {
                queue.finish_deferred(index, false);
                draft.reject(reason);
            }
            Self::Unknown(operation) => draft.unknown(operation),
            Self::NoReceipt => draft.notice = Some(NO_DELIVERY_RECEIPT.into()),
        }
    }
}

#[derive(Default)]
pub(super) struct Delivery {
    checking: HashMap<usize, OperationRef>,
}

impl Delivery {
    pub(super) fn checking(&self, index: usize) -> bool {
        self.checking.contains_key(&index)
    }

    fn start_check(
        &mut self,
        index: usize,
        drafts: &Drafts,
    ) -> Option<(OperationRef, &'static str)> {
        if self.checking(index) {
            return None;
        }
        let draft = drafts.get(&DraftKey::Session(index))?;
        let operation = draft.receipt()?.clone();
        let kind = draft.request_kind()?;
        self.checking.insert(index, operation.clone());
        Some((operation, kind))
    }

    fn finish_check(
        &mut self,
        index: usize,
        outcome: Acknowledgement,
        drafts: &mut Drafts,
        queue: &mut message_queue::Panel,
    ) {
        let Some(operation) = self.checking.remove(&index) else {
            return;
        };
        // The draft may have been removed or replaced while the query was in flight.
        if drafts
            .get(&DraftKey::Session(index))
            .and_then(Draft::receipt)
            == Some(&operation)
        {
            outcome.apply(index, drafts, queue);
        }
    }
}

fn slash_output(data: Option<&Value>) -> String {
    let Some(data) = data.filter(|value| !value.is_null()) else {
        return "命令已完成。".into();
    };
    let text = data
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| data.to_string());
    let mut chars = text.chars();
    let mut preview = chars.by_ref().take(400).collect::<String>();
    if chars.next().is_some() {
        preview.push('…');
    }
    preview
}

impl Shell {
    pub(super) fn welcome_can_send(&self) -> bool {
        self.can_start_welcome_session()
            && self
                .drafts
                .get(&self.draft_key())
                .is_some_and(Draft::can_send)
    }

    pub(super) fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.remote_session_pending() || self.question.is_some() {
            return;
        }
        if let Some(dialog) = self.pending_text_question().cloned() {
            self.open_question(dialog, window, cx);
            return;
        }
        if self.submit_plugin_slash(window, cx) || self.send_slash_command(cx) {
            return;
        }
        if self.welcome_can_send() {
            let Some(draft) = self.drafts.get(&self.draft_key()) else {
                return;
            };
            self.create_session(SessionCreation::from_draft(draft), cx);
        } else if self.can_enqueue(&self.session_controls()) {
            self.enqueue(cx);
        } else {
            self.send_prompt(false, cx);
        }
    }

    pub(super) fn attachment_prompt(
        &self,
        index: usize,
        message: String,
        items: &[attachments::Attachment],
    ) -> Result<Prompt, String> {
        self.attachment_prompt_for(index, message, items, self.supports_attachments())
    }

    pub(super) fn local_attachment_directory(
        &self,
        index: usize,
    ) -> Option<attachments::AttachmentDirectory> {
        let session = self.snapshot.sessions.get(index)?;
        self.node.as_ref().filter(|node| node.is_local())?;
        self.snapshot
            .projects
            .iter()
            .find(|project| project.id == session.project_id && !project.removed)
            .filter(|project| std::path::Path::new(&project.path).is_absolute())?;
        Some(attachments::AttachmentDirectory::for_session(
            attachments::attachment_work_dir()?,
            &session.project_id,
            &session.id,
        ))
    }

    pub(super) fn attachment_prompt_for(
        &self,
        index: usize,
        message: String,
        items: &[attachments::Attachment],
        supports_attachments: bool,
    ) -> Result<Prompt, String> {
        if items.is_empty() {
            return Ok(Prompt::Text(message));
        }
        if !supports_attachments {
            return Err("当前会话尚未确认支持附件。".into());
        }
        let content = attachments::content_blocks(message, items)?;
        let project_files = if items.iter().any(|file| file.project_bytes() > 0) {
            let directory = self
                .local_attachment_directory(index)
                .ok_or("二进制附件需要本机会话和可用的工作目录。")?;
            Some((directory, items.to_vec()))
        } else {
            None
        };
        Ok(Prompt::Attachments {
            content,
            project_files,
        })
    }

    pub(super) fn send_prompt(&mut self, review: bool, cx: &mut Context<Self>) {
        let Some(index) = self.session.filter(|_| self.session_controls().send) else {
            return;
        };
        let key = DraftKey::Session(index);
        let input = if review {
            Prompt::Text(work_viewmodel::diff_view::WORKTREE_REVIEW_PROMPT.into())
        } else {
            if self.queue.blocks_composer_send(index) || self.drafts.loading_attachments(key) {
                return;
            }
            let Some(draft) = self.drafts.get(&key).filter(|draft| draft.can_send()) else {
                return;
            };
            match self.attachment_prompt(index, draft.message(), &draft.attachments) {
                Ok(input) => input,
                Err(error) => {
                    self.drafts.edit(key).attachment_notice = Some(error);
                    cx.notify();
                    return;
                }
            }
        };
        // Only an explicit send should leave history. Background queue dispatch
        // and incoming stream updates must preserve the user's reading position.
        self.show_latest_messages();
        self.submit_prompt(index, input, !review, cx);
    }

    pub(super) fn submit_prompt(
        &mut self,
        index: usize,
        input: Prompt,
        include_draft: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(frame) = self
            .runtime
            .frame
            .as_ref()
            .filter(|_| self.session == Some(index))
        else {
            return;
        };
        self.dispatch_prompt(
            index,
            input,
            include_draft,
            frame.projection.cursor,
            frame.settlement.clone(),
            cx,
        );
    }

    pub(super) fn dispatch_prompt(
        &mut self,
        index: usize,
        input: Prompt,
        include_draft: bool,
        cursor: Option<u64>,
        settlement: Option<Arc<work_client::SessionSettlement>>,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.node.as_ref() else {
            return;
        };
        let key = DraftKey::Session(index);
        let draft = self.drafts.edit(key);
        let id = self.snapshot.sessions[index].id.clone();
        if self
            .runtime
            .actions
            .get(&index)
            .is_some_and(|request| !request.locked())
        {
            self.runtime.actions.remove(&index);
        }
        self.queue.clear_notice(index);
        let kind = input.kind();
        if self.session == Some(index) && kind == "prompt" && self.transcript.rows.is_empty() {
            self.transcript.reading.show_start(&self.transcript.scroll);
        }
        if self.session == Some(index) {
            self.runtime.error_view = None;
        }
        draft.begin(include_draft, kind, cursor, settlement);
        if kind == "prompt"
            && self.session == Some(index)
            && let Some(frame) = self
                .runtime
                .frame
                .as_ref()
                .filter(|frame| frame.session_id == id)
        {
            draft.remember_prompt_tail(&frame.history);
            if include_draft && !node.is_local() {
                self.queue
                    .preview_remote_prompt(index, draft, &frame.history);
            }
        }
        if include_draft {
            self.drafts.persist(key, &self.queue);
        }
        let goal_command = matches!(&input, Prompt::Command { kind: "execute_command", payload }
            if payload["command"] == "goal")
        .then(|| (self.navigation_revision, self.composer.goal.current.clone()));
        crate::data::plugin_sessions::control::take_over(&id);
        let request = node.prompt(id, input);
        if self.session == Some(index) {
            self.repaint_transcript(cx);
        }
        cx.spawn(async move |this, cx| {
            let result = request.await.ok();
            let (outcome, feedback) = if goal_command.is_some() {
                Acknowledgement::goal_response(result)
            } else {
                (Acknowledgement::response(kind, result), None)
            };
            this.update(cx, |shell, cx| {
                if std::env::var_os("RPI_GPUI_TRACE").is_some() {
                    let label = match &outcome {
                        Acknowledgement::Accepted { .. } => "accepted",
                        Acknowledgement::Rejected(_) => "rejected",
                        _ => "unknown",
                    };
                    eprintln!("prompt acknowledgement: {label}");
                }
                if kind == "prompt" && matches!(outcome, Acknowledgement::Accepted { .. }) {
                    shell.request_session_catalog_refresh();
                }
                outcome.apply(index, &mut shell.drafts, &mut shell.queue);
                if shell.session == Some(index) {
                    shell.repaint_transcript(cx);
                }
                if let Some((revision, previous)) = goal_command
                    && shell.session == Some(index)
                    && shell.navigation_revision == revision
                {
                    shell.refresh_goal_after_command(previous, feedback, cx);
                }
                shell.send_deferred_prompt(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn check_receipt(&mut self, cx: &mut Context<Self>) {
        let Some((node, index)) = self.node.as_ref().zip(self.session) else {
            return;
        };
        if !self.session_controls().online {
            return;
        }
        let Some((operation, kind)) = self.delivery.start_check(index, &self.drafts) else {
            return;
        };
        let task = node.receipt(operation);
        cx.spawn(async move |this, cx| {
            let outcome = Acknowledgement::receipt(kind, task.await.ok().and_then(Result::ok));
            this.update(cx, |shell, cx| {
                shell
                    .delivery
                    .finish_check(index, outcome, &mut shell.drafts, &mut shell.queue);
                shell.send_deferred_prompt(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use work_core::api::realtime::OperationOutcome;

    fn reply(command: &str, data: Value) -> Value {
        json!({"type": "response", "command": command, "success": true, "data": data})
    }

    fn direct(kind: &str, response: Value) -> Acknowledgement {
        Acknowledgement::response(
            kind,
            Some(Ok(Ok(serde_json::from_value(response).unwrap()))),
        )
    }

    fn recovered(kind: &str, value: Value) -> Acknowledgement {
        Acknowledgement::receipt(
            kind,
            Some(OperationStatus::KnownResult {
                outcome: OperationOutcome::Succeeded { value },
            }),
        )
    }

    #[test]
    fn direct_and_recovered_results_check_the_command_and_required_acceptance() {
        for (kind, response) in [
            ("prompt", reply("compact", json!({"accepted":true}))),
            ("compact", reply("compact", json!({}))),
            (
                "invoke_package_command",
                reply("invoke_package_command", json!({"accepted":"true"})),
            ),
        ] {
            assert!(matches!(
                direct(kind, response.clone()),
                Acknowledgement::Unknown(None)
            ));
            assert!(matches!(
                recovered(kind, response),
                Acknowledgement::NoReceipt
            ));
        }
        let refusal = reply("prompt", json!({"accepted":false}));
        assert!(matches!(
            direct("prompt", refusal.clone()),
            Acknowledgement::Rejected(_)
        ));
        assert!(matches!(
            recovered("prompt", refusal),
            Acknowledgement::Rejected(_)
        ));
    }

    fn uncertain(drafts: &mut Drafts, queue: &mut message_queue::Panel, id: &str) {
        let draft = drafts.edit(DraftKey::Session(0));
        draft.begin(true, "prompt", None, None);
        let operation = OperationRef {
            owner_epoch: "node".into(),
            operation_id: id.into(),
        };
        let lost = ClientError::OperationOutcomeUnknown { operation };
        Acknowledgement::response("prompt", Some(Ok(Err(lost)))).apply(0, drafts, queue);
    }

    #[test]
    fn rejected_skill_keeps_the_draft_and_the_confirmed_reason() {
        use work_core::api::realtime::{RealtimeError, RealtimeErrorCode, SessionConflict};
        let message = SessionConflict::SkillName.message();
        let remote = ClientError::Api {
            status: reqwest::StatusCode::CONFLICT,
            message: message.into(),
        };
        let local = ClientError::Local(work_client::LocalError::Service {
            kind: rpi_extcore::reply::ReplyKind::Conflict,
            message: message.into(),
        });
        let receipt = OperationStatus::KnownResult {
            outcome: OperationOutcome::Failed {
                error: RealtimeError {
                    code: RealtimeErrorCode::Conflict,
                    message: message.into(),
                },
            },
        };
        for result in [
            Acknowledgement::response("prompt", Some(Ok(Err(remote)))),
            Acknowledgement::response("prompt", Some(Ok(Err(local)))),
            Acknowledgement::receipt("prompt", Some(receipt)),
        ] {
            let mut drafts = Drafts::default();
            let mut queue = message_queue::Panel::default();
            let key = DraftKey::Session(0);
            drafts.edit(key).input.replace(None, "/skill:understand");
            drafts.edit(key).begin(true, "prompt", None, None);
            result.apply(0, &mut drafts, &mut queue);
            let draft = drafts.get(&key).unwrap();
            assert_eq!(draft.message(), "/skill:understand");
            assert!(draft.rejection.as_deref().unwrap().ends_with(message));
            assert!(!draft.pending().uncertain);
            assert!(draft.can_send());
        }
    }

    #[test]
    fn unverified_receipt_is_retryable_and_confirmation_preserves_later_edits() {
        let mut delivery = Delivery::default();
        let mut drafts = Drafts::default();
        let mut queue = message_queue::Panel::default();
        let key = DraftKey::Session(0);
        drafts.edit(key).input.replace(None, "first");
        uncertain(&mut drafts, &mut queue, "one");
        let (_, kind) = delivery.start_check(0, &drafts).unwrap();
        assert!(delivery.start_check(0, &drafts).is_none());
        assert!(delivery.start_check(1, &drafts).is_none());
        delivery.finish_check(
            0,
            Acknowledgement::receipt(kind, None),
            &mut drafts,
            &mut queue,
        );
        let draft = drafts.get(&key).unwrap();
        assert_eq!(draft.message(), "first");
        assert_eq!(draft.notice.as_deref(), Some(NO_DELIVERY_RECEIPT));
        assert!(draft.pending().uncertain);
        let (_, kind) = delivery.start_check(0, &drafts).unwrap();
        drafts.edit(key).input.replace(None, " edited");
        delivery.finish_check(
            0,
            recovered(kind, reply(kind, json!({"accepted": true}))),
            &mut drafts,
            &mut queue,
        );
        let draft = drafts.get(&key).unwrap();
        assert_eq!(draft.message(), "first edited");
        assert!(draft.pending().awaiting_reply);
        assert!(draft.notice.is_none());
        assert!(delivery.start_check(0, &drafts).is_none());
    }

    #[test]
    fn remote_preview_only_remains_after_a_confirmed_send_and_keeps_unconfirmed_drafts() {
        for (ack, accepted) in [
            (
                direct("prompt", reply("prompt", json!({"accepted":true}))),
                true,
            ),
            (
                direct("prompt", reply("prompt", json!({"accepted":false}))),
                false,
            ),
            (Acknowledgement::Unknown(None), false),
        ] {
            let mut drafts = Drafts::default();
            let mut queue = message_queue::Panel::default();
            let key = DraftKey::Session(0);
            let draft = drafts.edit(key);
            draft.input.replace(None, "remote");
            queue.preview_remote_prompt(0, draft, &[]);
            draft.begin(true, "prompt", None, None);
            assert_eq!(queue.immediate_rows().count(), 1);
            ack.apply(0, &mut drafts, &mut queue);
            assert_eq!(queue.immediate_rows().count(), usize::from(accepted));
            assert_eq!(
                drafts.get(&key).unwrap().message(),
                if accepted { "" } else { "remote" }
            );
        }
    }

    #[test]
    fn matching_native_ack_recovers_first_long_reply_and_preserves_next_draft() {
        use work_core::{RunPhase, RunProjection, SettlementOutcome};
        let response = json!({"type":"response","command":"prompt","success":true,"id":"native-42","data":{"accepted":true}});
        for ack in [
            direct("prompt", response.clone()),
            recovered("prompt", response),
        ] {
            let mut drafts = Drafts::default();
            let mut queue = message_queue::Panel::default();
            let key = DraftKey::Session(0);
            let draft = drafts.edit(key);
            draft.input.replace(None, "first");
            draft.begin(true, "prompt", Some(12), None);
            ack.apply(0, &mut drafts, &mut queue);
            let draft = drafts.edit(key);
            draft.input.replace(None, "next");
            let mut run = RunProjection::new("session");
            run.phase = RunPhase::Settled(SettlementOutcome::Completed);
            run.cursor = Some(1012);
            let mut settled = work_client::SessionSettlement {
                seq: None,
                run_id: None,
                execution_id: None,
                request_id: Some(json!("other")),
            };
            assert_eq!(
                draft.observe("connection_online", &run, Some(&settled)),
                Some((12, 1012))
            );
            assert!(draft.pending().awaiting_reply);
            settled.request_id = Some(json!("native-42"));
            assert_eq!(
                draft.observe("connection_online", &run, Some(&settled)),
                None
            );
            assert!(!draft.pending().awaiting_reply);
            assert!(draft.can_send());
            assert_eq!(draft.message(), "next");
        }
    }

    #[test]
    fn shared_draft_lifecycle() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/session-interactions.json"
        ))
        .unwrap();
        for case in fixture["drafts"].as_array().unwrap() {
            let mut drafts = Drafts::default();
            let mut queue = message_queue::Panel::default();
            let key = DraftKey::Session(0);
            let draft = drafts.edit(key);
            draft.input.replace(None, "原文");
            draft.begin(true, "prompt", None, None);
            if let Some(edit) = case["edit"].as_str() {
                draft.input.select_all();
                draft.input.replace(None, edit);
            }
            let outcome = match case["outcome"].as_str().unwrap() {
                "accepted" => direct("prompt", reply("prompt", json!({"accepted":true}))),
                "rejected" => direct("prompt", reply("prompt", json!({"accepted":false}))),
                "unknown" => Acknowledgement::response("prompt", None),
                other => panic!("Unknown outcome {other}"),
            };
            outcome.apply(0, &mut drafts, &mut queue);
            let draft = drafts.get(&key).unwrap();
            assert_eq!(draft.message(), case["expected"], "{case}");
            assert_eq!(draft.pending().uncertain, case["outcome"] == "unknown");
        }
    }

    #[test]
    fn late_receipt_cannot_settle_a_different_operation() {
        let mut delivery = Delivery::default();
        let mut drafts = Drafts::default();
        let mut queue = message_queue::Panel::default();
        let key = DraftKey::Session(0);
        drafts.edit(key).input.replace(None, "message");
        uncertain(&mut drafts, &mut queue, "one");
        delivery.start_check(0, &drafts).unwrap();
        uncertain(&mut drafts, &mut queue, "two");
        delivery.finish_check(
            0,
            Acknowledgement::Accepted {
                output: None,
                native_request: None,
            },
            &mut drafts,
            &mut queue,
        );
        assert_eq!(drafts.get(&key).unwrap().message(), "message");
        assert_eq!(
            delivery.start_check(0, &drafts).unwrap().0.operation_id,
            "two"
        );
    }

    #[cfg(feature = "ui-tests")]
    #[gpui::test]
    fn active_goal_shows_its_strip_without_a_command_status(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext as _, px, size};
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::updates::Updates::initialize(vec![], cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let mut shell = Shell::new(
                    crate::data::Snapshot::fixture(),
                    None,
                    window.appearance(),
                    cx,
                );
                let index = shell.session.unwrap();
                shell.set_test_goal_frame(work_core::RunPhase::Text);
                shell.drafts.edit(DraftKey::Session(index)).begin(
                    false,
                    "execute_command",
                    None,
                    None,
                );
                let response = reply(
                    "execute_command",
                    json!({"kind":"message","text":"🎯 Goal started: demo"}),
                );
                let (ack, _) = Acknowledgement::goal_response(Some(Ok(Ok(
                    serde_json::from_value(response).unwrap(),
                ))));
                ack.apply(index, &mut shell.drafts, &mut shell.queue);
                shell.composer.goal.current = Some(
                    serde_json::from_value(json!({"id":"test","title":"demo","status":"active"}))
                        .unwrap(),
                );
                shell
            });
            crate::prepare_node_view(&view, window, cx, false);
            crate::Workbench::root(view, window, cx)
        });
        cx.simulate_resize(size(px(1240.), px(900.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("goal-summary").is_some());
        assert!(cx.debug_bounds("composer-operation-status").is_none());
        cx.update(|window, cx| {
            let view = crate::Workbench::from_window(window, cx)
                .unwrap()
                .read(cx)
                .active();
            view.update(cx, |shell, cx| {
                shell.refresh_goal_after_command(None, Some("query".into()), cx);
                assert_eq!(
                    shell.composer.goal.notice.as_ref().unwrap().0.as_str(),
                    "query"
                );
                shell.composer.reset_session();
                assert!(shell.composer.goal.notice.is_none());
            });
        });
    }

    #[test]
    fn goal_acknowledgement_never_writes_the_command_envelope_to_the_footer() {
        for include_draft in [false, true] {
            let mut drafts = Drafts::default();
            let mut queue = message_queue::Panel::default();
            let key = DraftKey::Session(0);
            let draft = drafts.edit(key);
            draft.input.replace(
                None,
                if include_draft {
                    "/goal start demo"
                } else {
                    "keep me"
                },
            );
            draft.begin(include_draft, "execute_command", None, None);
            let text = "🎯 Goal started: demo\nturns 0";
            let response = reply(
                "execute_command",
                json!({"kind":"message", "text":text, "accepted":true}),
            );
            let (outcome, feedback) = Acknowledgement::goal_response(Some(Ok(Ok(
                serde_json::from_value(response).unwrap(),
            ))));
            outcome.apply(0, &mut drafts, &mut queue);
            let draft = drafts.get(&key).unwrap();
            assert!(draft.notice.is_none());
            assert!(draft.request_kind().is_none());
            assert_eq!(draft.message(), if include_draft { "" } else { "keep me" });
            assert_eq!(feedback.as_deref(), Some(text));
        }
    }

    #[test]
    fn goal_feedback_never_changes_admission_or_displays_arbitrary_objects() {
        let result = |data| {
            Some(Ok(Ok(serde_json::from_value(reply(
                "execute_command",
                data,
            ))
            .unwrap())))
        };
        let (rejected, feedback) = Acknowledgement::goal_response(result(
            json!({"kind":"message","text":"ignored","accepted":false}),
        ));
        assert!(matches!(rejected, Acknowledgement::Rejected(_)));
        assert!(feedback.is_none());
        assert!(matches!(
            Acknowledgement::goal_response(None),
            (Acknowledgement::Unknown(None), None)
        ));
        assert_eq!(
            Acknowledgement::goal_response(result(json!("legacy")))
                .1
                .as_deref(),
            Some("legacy")
        );
        for invalid in [
            json!({"kind":"message","text":{}}),
            json!({"other":true}),
            Value::Null,
        ] {
            assert!(Acknowledgement::goal_response(result(invalid)).1.is_none());
        }
    }

    #[test]
    fn staging_failure_preserves_draft_and_confirmed_slash_command_shows_output() {
        let mut drafts = Drafts::default();
        let mut queue = message_queue::Panel::default();
        let key = DraftKey::Session(0);
        let draft = drafts.edit(key);
        draft.input.replace(None, "/help");
        draft.begin(true, "prompt", None, None);
        Acknowledgement::response("prompt", Some(Err("unreadable".into()))).apply(
            0,
            &mut drafts,
            &mut queue,
        );
        let draft = drafts.edit(key);
        assert_eq!(draft.message(), "/help");
        assert_eq!(draft.rejection.as_deref(), Some("unreadable"));
        draft.begin(true, "execute_command", None, None);
        direct("execute_command", reply("execute_command", json!("output"))).apply(
            0,
            &mut drafts,
            &mut queue,
        );
        let draft = drafts.get(&key).unwrap();
        assert_eq!(draft.message(), "");
        assert_eq!(draft.notice.as_deref(), Some("output"));
        assert!(draft.request_kind().is_none());
    }
}
