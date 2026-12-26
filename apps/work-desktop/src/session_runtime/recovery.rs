//! The catalog can outpace the selected event stream. Use it as a hint to
//! obtain fresh evidence, never as permission to send or resend a message.
use super::{Context, Duration, Instant, SessionFrame, Shell};
use crate::{data::SessionItem, shell::draft_storage::DraftKey};
use serde_json::Value;
use work_core::{ConnectionState, RunPhase, SettlementOutcome, api::SessionActivity};

const STALLED_AFTER: Duration = Duration::from_secs(4);
const CHECK_INTERVAL: Duration = Duration::from_secs(10);
// The latest operation boundary is normally the last record. Allow a few
// trailing metadata writes without downloading a conversation or scanning it.
const HISTORY_TAIL: u64 = 8;

#[derive(Debug, PartialEq, Eq)]
enum Check {
    Subscribe,
    Replay,
    History,
}

fn check(frame: &SessionFrame, row: &SessionItem, awaiting: bool) -> Option<Check> {
    let run = &frame.projection;
    let latest = &row.catalog_run;
    if row.id != frame.session_id
        || !row.visible()
        || row.activity != Some(SessionActivity::Inactive)
        || run.connection != ConnectionState::Online
        || !frame.dialogs.is_empty()
        || run.compaction_active == Some(true)
        || frame.observed_at.elapsed() < STALLED_AFTER
    {
        return None;
    }
    // An idle owner can have an empty event journal after unloading the host.
    // Replace a contradictory active projection even at the same/lower cursor.
    // A catalog entry alone never completes the submission.
    if !matches!(run.phase, RunPhase::Ready | RunPhase::Settled(_)) {
        return Some(Check::Subscribe);
    }
    if !awaiting || frame.pending_resume {
        return None;
    }
    if let Some(settlement) = latest.settlement.as_ref()
        && (!settlement.is_object()
            || settlement.get("lane").is_some_and(|lane| lane != "main")
            || settlement
                .get("type")
                .is_some_and(|t| t != "agent_settled" && t != "operation_finished"))
    {
        return None;
    }
    match run.cursor {
        Some(cursor) if latest.cursor > cursor => Some(Check::Subscribe),
        Some(cursor)
            if latest.cursor == cursor
                && latest.settlement.is_some()
                && matches!(run.phase, RunPhase::Settled(_)) =>
        {
            Some(Check::Replay)
        }
        _ => Some(Check::History),
    }
}

fn final_entry(frame: &SessionFrame) -> Option<&str> {
    if frame.projection.connection != ConnectionState::Online
        || !matches!(
            frame.projection.phase,
            RunPhase::Ready | RunPhase::Settled(SettlementOutcome::Completed)
        )
        || frame.projection.compaction_active == Some(true)
        || frame.pending_resume
        || !frame.dialogs.is_empty()
    {
        return None;
    }
    let message = frame.history.last()?;
    if message["role"] != "assistant" || message["stopReason"] != "stop" {
        return None;
    }
    work_client::canonical_entry_id(message)
}

fn completed_run<'a>(records: &'a [Value], entry: &str) -> Option<&'a str> {
    // get_history uses durable record IDs. Its seq is unrelated to afterSeq
    // on the live subscription. Never cross a newer operation on this lane.
    let last = records.iter().rev().find(|record| {
        record["lane"] == "main"
            && matches!(
                record["type"].as_str(),
                Some("operation_started" | "operation_finished")
            )
    })?;
    if last["type"] != "operation_finished"
        || last["outcome"] != "completed"
        || last["result"]["finalEntryId"] != entry
        || last["result"]
            .get("assistantEntryId")
            .is_some_and(|id| id != entry)
    {
        return None;
    }
    last["runId"].as_str().filter(|id| !id.is_empty())
}

impl Shell {
    pub(in crate::shell) fn check_selected_settlement(
        &mut self,
        listed: &[SessionItem],
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.session else {
            return;
        };
        let Some(frame) = self.runtime.frame.as_ref() else {
            return;
        };
        if self
            .runtime
            .last_settlement_check
            .is_some_and(|last| last.elapsed() < CHECK_INTERVAL)
        {
            return;
        }
        let Some(row) = listed.iter().find(|row| row.id == frame.session_id) else {
            return;
        };
        let key = DraftKey::Session(index);
        let awaiting = self
            .drafts
            .get(&key)
            .is_some_and(|draft| draft.pending().awaiting_reply);
        let Some(action) = check(frame, row, awaiting) else {
            return;
        };
        self.runtime.last_settlement_check = Some(Instant::now());
        match action {
            Check::Subscribe => {
                // Replace only the stream. Keep draft, local queue, configuration
                // and the last visible frame until the new subscription is ready.
                self.watch_selected_session(cx);
            }
            Check::History => {
                self.verify_finished_prompt(index, cx);
            }
            Check::Replay => {
                // The first replay may have failed during a reconnect. Retry
                // against this frame's cursor, never against a future turn.
                let Some(draft) = self.drafts.get_mut(&key) else {
                    return;
                };
                let replay = draft.observe("", &frame.projection, frame.settlement.as_deref());
                if !draft.pending().awaiting_reply {
                    self.queue.clear_remote_prompt(index);
                    self.send_deferred_prompt(cx);
                    cx.notify();
                } else {
                    if let Some((after, through)) = replay {
                        self.verify_settlement(index, row.id.clone(), after, through, cx);
                    }
                    self.verify_finished_prompt(index, cx);
                }
            }
        }
    }

    fn verify_finished_prompt(&self, index: usize, cx: &mut Context<Self>) {
        let key = DraftKey::Session(index);
        let Some(frame) = self.runtime.frame.as_ref() else {
            return;
        };
        let Some(entry) = final_entry(frame) else {
            return;
        };
        let Some(identity) = self
            .drafts
            .get(&key)
            .filter(|draft| draft.can_verify_final_entry(entry))
            .and_then(crate::prompt::Draft::submission_identity)
        else {
            return;
        };
        let Some(node) = self.node.as_ref() else {
            return;
        };
        if !frame
            .access
            .as_ref()
            .is_some_and(|a| a.supports_command("get_history"))
        {
            return;
        }
        let entry = entry.to_owned();
        let id = frame.session_id.clone();
        let request = node.read_operation_tail(id.clone(), HISTORY_TAIL, CHECK_INTERVAL);
        let node = node.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Some(history)) = request.await else {
                return;
            };
            let _ = this.update(cx, |shell, cx| {
                if shell
                    .node
                    .as_ref()
                    .is_some_and(|current| current.same_connection(&node))
                    && shell.session == Some(index)
                    && shell
                        .runtime
                        .frame
                        .as_ref()
                        .is_some_and(|frame| frame.session_id == id)
                {
                    shell.apply_finished_prompt(&identity, &entry, &history.records, cx);
                }
            });
        })
        .detach();
    }

    fn apply_finished_prompt(
        &mut self,
        identity: &std::sync::Arc<()>,
        entry: &str,
        records: &[Value],
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.session else { return };
        let Some(run) = completed_run(records, entry) else {
            return;
        };
        if self.runtime.frame.as_ref().and_then(final_entry) != Some(entry)
            || !self
                .drafts
                .get_mut(&DraftKey::Session(index))
                .is_some_and(|draft| draft.confirm_final_entry(identity, entry, run))
        {
            return;
        }
        self.queue.clear_remote_prompt(index);
        self.repaint_transcript(cx);
        self.send_deferred_prompt(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{CatalogRun, Snapshot};
    use serde_json::json;
    use work_core::{RunProjection, SettlementOutcome};

    #[test]
    fn inactive_catalog_only_requests_fresh_evidence_for_a_stalled_turn() {
        let mut row = Snapshot::fixture().sessions.remove(0);
        row.activity = Some(SessionActivity::Inactive);
        row.catalog_run = CatalogRun {
            cursor: 700,
            settlement: Some(json!({"type":"agent_settled","lane":"main","outcome":"completed"})),
        };
        let mut projection = RunProjection::new(row.id.clone());
        projection.cursor = Some(699);
        projection.phase = RunPhase::Tool;
        let mut frame = SessionFrame {
            session_id: row.id.clone(),
            projection,
            history: Default::default(),
            message_page: Default::default(),
            settlement: None,
            access: None,
            dialogs: vec![],
            pending_resume: false,
            event: "tool_execution_end".into(),
            tool_call_id: None,
            thinking_boundary: None,
            compaction_active: None,
            output_tokens: None,
            observed_at: Instant::now(),
        };
        assert_eq!(check(&frame, &row, true), None);
        frame.observed_at -= Duration::from_secs(5);
        assert_eq!(check(&frame, &row, true), Some(Check::Subscribe));
        frame.projection.cursor = Some(700);
        assert_eq!(check(&frame, &row, true), Some(Check::Subscribe));
        row.catalog_run.cursor = 0;
        assert_eq!(check(&frame, &row, false), Some(Check::Subscribe));
        row.catalog_run.cursor = 700;
        frame.projection.phase = RunPhase::Settled(SettlementOutcome::Completed);
        assert_eq!(check(&frame, &row, true), Some(Check::Replay));
        assert_eq!(check(&frame, &row, false), None);
        frame.projection.compaction_active = Some(true);
        assert_eq!(check(&frame, &row, true), None);
        frame.projection.compaction_active = None;
        for activity in [
            SessionActivity::Running,
            SessionActivity::AwaitingApproval,
            SessionActivity::Unknown,
        ] {
            row.activity = Some(activity);
            assert_eq!(check(&frame, &row, true), None);
        }
        row.activity = Some(SessionActivity::Inactive);
        row.catalog_run.settlement = Some(json!({"lane":"child"}));
        assert_eq!(check(&frame, &row, true), None);
        row.catalog_run.settlement = None;
        assert_eq!(check(&frame, &row, true), Some(Check::History));
        assert_eq!(check(&frame, &row, false), None);
        frame.projection.cursor = Some(0);
        row.catalog_run.cursor = 0;
        frame.history = std::sync::Arc::new(vec![
            json!({"role":"assistant","entryId":"answer","stopReason":"stop"}),
        ]);
        assert_eq!(final_entry(&frame), Some("answer"));
        frame.pending_resume = true;
        assert_eq!(final_entry(&frame), None);
        frame.pending_resume = false;
        frame.projection.phase = RunPhase::AwaitingSettlement;
        assert_eq!(final_entry(&frame), None);
    }

    #[test]
    fn persisted_completion_requires_the_latest_main_run_and_exact_final_entry() {
        let finish = json!({"type":"operation_finished","lane":"main","runId":"run","outcome":"completed","result":{"finalEntryId":"answer","assistantEntryId":"answer"}});
        let metadata = json!({"type":"custom","lane":"main"});
        assert_eq!(
            completed_run(&[finish.clone(), metadata], "answer"),
            Some("run")
        );
        assert_eq!(completed_run(std::slice::from_ref(&finish), "older"), None);
        for (key, value) in [
            ("lane", json!("child")),
            ("outcome", json!("aborted")),
            ("runId", Value::Null),
            (
                "result",
                json!({"finalEntryId":"answer","assistantEntryId":"older"}),
            ),
        ] {
            let mut bad = finish.clone();
            bad[key] = value;
            assert_eq!(completed_run(&[bad], "answer"), None);
        }
        let started = json!({"type":"operation_started","lane":"main"});
        assert_eq!(completed_run(&[finish, started], "answer"), None);
    }
}

#[cfg(all(test, feature = "ui-tests"))]
#[gpui::test]
fn settlement_after_reconnect_unblocks_the_next_message(cx: &mut gpui::TestAppContext) {
    use crate::data::Snapshot;
    use gpui::AppContext;
    use work_core::{
        AgentDescriptor, CapabilitySet, RunProjection, SettlementOutcome, TransportIdentity,
    };
    use work_viewmodel::session_controls::DraftAction;
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::updates::Updates::initialize(vec![], cx);
    });
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Shell::new(Snapshot::fixture(), None, window.appearance(), cx));
        crate::prepare_node_view(&view, window, cx, false);
        crate::Workbench::root(view, window, cx)
    });
    cx.update(|window, cx| {
        let shell = crate::Workbench::from_window(window, cx)
            .unwrap()
            .read(cx)
            .active();
        shell.update(cx, |shell, cx| {
            let index = shell.session.unwrap();
            let key = DraftKey::Session(index);
            let session_id = shell.snapshot.sessions[index].id.clone();
            let draft = shell.drafts.edit(key);
            draft.input.replace(None, "first prompt");
            draft.begin(true, "prompt", Some(12), None);
            draft.accept_request(Some(serde_json::json!("native-42")));
            draft.input.replace(None, "next message");
            let mut projection = RunProjection::new(&session_id);
            projection.phase = RunPhase::Settled(SettlementOutcome::Completed);
            projection.cursor = Some(1012);
            let frame = |request: &str| SessionFrame {
                session_id: session_id.clone(),
                history: Default::default(),
                message_page: Default::default(),
                projection: projection.clone(),
                settlement: Some(std::sync::Arc::new(work_client::SessionSettlement {
                    seq: None,
                    run_id: None,
                    execution_id: None,
                    request_id: Some(serde_json::json!(request)),
                })),
                access: Some(work_client::SessionAccess {
                    descriptor: AgentDescriptor {
                        identity: TransportIdentity::new("rpi", None, "rpc"),
                        capabilities: CapabilitySet::http_default(),
                    },
                    supported_commands: vec!["prompt".into()],
                    snapshot_limit: true,
                    dialog_reply: false,
                    prompt_content: None,
                }),
                dialogs: vec![],
                pending_resume: false,
                event: "connection_online".into(),
                tool_call_id: None,
                thinking_boundary: None,
                compaction_active: None,
                output_tokens: None,
                observed_at: Instant::now(),
            };
            shell.apply_frame(index, frame("old"), cx);
            assert!(shell.reply_progress().is_some());
            assert!(!shell.session_controls().send);
            shell.apply_frame(index, frame("native-42"), cx);
            assert!(shell.reply_progress().is_none());
            let controls = shell.session_controls();
            assert!(controls.send, "{}", controls.reason);
            assert_eq!(shell.draft_action(&controls), DraftAction::Send);
            assert_eq!(shell.drafts.get(&key).unwrap().message(), "next message");

            // Long run, then an idle replacement host with no live event journal.
            let draft = shell.drafts.edit(key);
            draft.begin(true, "prompt", Some(1012), None);
            draft.remember_prompt_tail(&[serde_json::json!({"entryId":"previous"})]);
            let identity = draft.submission_identity().unwrap();
            draft.accept();
            draft.input.replace(None, "unsent edits");
            let mut active = frame("old");
            active.event = "message_update".into();
            active.projection.phase = RunPhase::Text;
            active.projection.cursor = Some(5012);
            shell.apply_frame(index, active, cx);
            let mut recovered = frame("old");
            recovered.projection.cursor = Some(0);
            recovered.settlement = None;
            recovered.history = std::sync::Arc::new(vec![serde_json::json!({"entryId":"answer","role":"assistant","content":"done","stopReason":"stop"})]);
            shell.apply_frame(index, recovered, cx);
            assert!(shell.reply_progress().is_some());
            assert!(!shell.session_controls().send);
            let completed = serde_json::json!({"type":"operation_finished","outcome":"completed","lane":"main","runId":"run","result":{"finalEntryId":"answer"}});
            shell.apply_finished_prompt(&identity, "answer", &[completed], cx);
            assert!(shell.reply_progress().is_none());
            assert!(shell.session_controls().send);
            assert!(!shell.session_controls().busy);
            assert_eq!(shell.drafts.get(&key).unwrap().message(), "unsent edits");
        });
    });
}
