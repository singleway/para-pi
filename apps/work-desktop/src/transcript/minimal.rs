//! Per-turn presentation only. Keep the original row indices for history, search and diffs.
use super::{ActivityItem, Page, Row, Shell, question};
use crate::{icons::icon, shell::tool_timing};
use gpui::{Context, Div, Stateful, prelude::*};
use std::{collections::HashMap, time::Duration};
use work_core::{ConnectionState, RunPhase};
use work_viewmodel::conversation::tool_display;

#[derive(Default)]
pub(super) struct Fold {
    pub hidden: bool,
    pub header: Option<Summary>,
}

pub(super) struct Summary {
    key: String,
    pub(super) live: bool,
    expandable: bool,
    calls: usize,
    failed: bool,
    open: bool,
    elapsed: Option<String>,
}

fn turn_key(rows: &[Row], running: bool) -> String {
    let prefix = if running { "live-process" } else { "process" };
    format!("{prefix}/{}", rows[0].key())
}

fn tools(rows: &[Row]) -> impl DoubleEndedIterator<Item = &crate::shell::ToolView> {
    rows.iter()
        .flat_map(|row| match row {
            Row::Activity { items, .. } => items.as_slice(),
            _ => &[],
        })
        .filter_map(|item| match item {
            ActivityItem::Tool { block, .. } => Some(block),
            _ => None,
        })
}

// A reply can span several text blocks. The last one owns its copy/fork actions.
fn final_start(rows: &[Row]) -> usize {
    let mut start = rows.len();
    for (i, row) in rows.iter().enumerate().rev() {
        match row {
            Row::Assistant { reply, .. } => {
                if start < rows.len() && reply.is_some() {
                    break;
                }
                start = i;
            }
            Row::Activity { .. } if tools(std::slice::from_ref(row)).next().is_some() => break,
            _ => {}
        }
    }
    start
}

fn process_row(row: &Row, index: usize, final_start: usize) -> bool {
    match row {
        // Recorded answers are part of the conversation, even in a mixed group.
        Row::Activity { items, .. } => items.iter().any(|item| {
            !matches!(item, ActivityItem::Tool { block, .. } if question::is_answer_result(block))
        }),
        Row::Assistant { attachments, .. } => index < final_start && attachments.is_empty(),
        _ => false,
    }
}

impl Shell {
    pub(super) fn process_folds(&self, page: &Page<'_>) -> Vec<Fold> {
        if !self.preferences.minimal_activity {
            return Vec::new();
        }
        let rows = page.rows;
        let mut folds: Vec<_> = rows.iter().map(|_| Fold::default()).collect();
        let timestamps: HashMap<_, _> = page
            .history
            .iter()
            .filter_map(|message| {
                Some((message["entryId"].as_str()?, message["timestamp"].as_u64()?))
            })
            .collect();
        let mut offset = 0;
        for turn in rows.chunk_by(|_, next| !next.starts_turn()) {
            let end = offset + turn.len();
            let latest = end == rows.len() && page.show_live;
            let live = latest && self.minimal_run_active();
            let answer = final_start(turn);
            let key = turn_key(turn, live);
            let open = self.transcript.reading.is_open(self.session, &key, false);
            let mut first = None;
            for (i, row) in turn.iter().enumerate() {
                if process_row(row, i, answer) {
                    let index = offset + i;
                    first.get_or_insert(index);
                    folds[index].hidden = !open
                        && self.transcript.search.active_row() != Some(index)
                        && page.highlight != Some(row.key());
                }
            }
            // Leave the current answer visible as it streams. Earlier progress
            // messages fold into the same row as soon as another tool starts.
            let expandable = first.is_some();
            if live && !expandable && answer < turn.len() {
                first = Some(offset + answer);
            }
            if let Some(first) = first {
                let elapsed = (latest && !live)
                    .then(|| self.turn_duration_metric())
                    .flatten()
                    .map(|v| v.0)
                    .or_else(|| {
                        let Row::User {
                            entry_id: Some(id), ..
                        } = &turn[0]
                        else {
                            return None;
                        };
                        let last = turn
                            .get(answer..)?
                            .iter()
                            .rev()
                            .find_map(Row::reply_target)?
                            .1
                            .entry_id
                            .as_deref()?;
                        let ms = timestamps
                            .get(last)?
                            .checked_sub(*timestamps.get(id.as_str())?)?;
                        (ms > 0).then(|| tool_timing::format_elapsed(Duration::from_millis(ms)))
                    });
                folds[first].header = Some(Summary {
                    key,
                    live,
                    expandable,
                    open,
                    elapsed,
                    calls: tools(turn).count(),
                    failed: tools(turn).any(|tool| tool.status == "failed"),
                });
            }
            offset = end;
        }
        folds
    }

    pub(in crate::shell) fn minimal_run_active(&self) -> bool {
        self.preferences.minimal_activity
            && self.session.is_some()
            && self.transcript.session == self.session
            && !self.transcript.user_history.browsing()
            && self.runtime.frame.as_ref().is_some_and(|frame| {
                frame.projection.connection == ConnectionState::Online
                    && !matches!(
                        frame.projection.phase,
                        RunPhase::Ready | RunPhase::Settled(_)
                    )
            })
    }

    fn process_label(&self, calls: usize, failed: bool) -> String {
        let mut label = self.tr("执行过程", "Activity").to_owned();
        if calls > 0 {
            let unit = if calls == 1 {
                self.tr("次工具调用", "tool call")
            } else {
                self.tr("次工具调用", "tool calls")
            };
            label.push_str(&format!(" · {calls} {unit}"));
        }
        if failed {
            label.push_str(self.tr(" · 有工具失败", " · Tool failure"));
        }
        label
    }

    pub(super) fn process_header(&self, summary: &Summary, cx: &Context<Self>) -> Stateful<Div> {
        if summary.live {
            return self.minimal_progress(Some(summary), cx);
        }
        let label = summary.elapsed.as_ref().map_or_else(
            || self.tr("执行过程", "Activity").to_owned(),
            |elapsed| format!("{} {elapsed}", self.tr("已用时", "Worked for")),
        );
        let color = self.palette.muted;
        let button = self
            .activity_disclosure("process-summary", &summary.key, summary.open, cx)
            .debug_selector(|| "process-summary".into())
            .w_full()
            .child(self.text(label, 12., color).min_w_0().truncate())
            .child(icon(
                if summary.open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                12.,
                color,
            ))
            .child(gpui::div().flex_1().h(gpui::px(1.)).bg(self.palette.line));
        self.navigation_tooltip(button, self.process_label(summary.calls, summary.failed))
    }

    pub(super) fn minimal_progress(
        &self,
        summary: Option<&Summary>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let rows = &self.transcript.rows;
        let start = rows.iter().rposition(Row::starts_turn).unwrap_or(0);
        let turn = &rows[start..];
        let Some(frame) = self.runtime.frame.as_ref() else {
            return gpui::div().id("live-process");
        };
        let active = tools(turn).rev().find(|tool| tool.status == "running");
        let title = if !frame.dialogs.is_empty()
            || frame.projection.phase == RunPhase::AwaitingInput
        {
            self.tr("等待确认", "Waiting for input")
        } else if frame.projection.phase == RunPhase::Cancelling {
            self.tr("正在停止…", "Stopping…")
        } else if let Some(tool) = active {
            let name = &tool.name;
            if tool_display::is_shell(name) {
                self.tr("正在运行命令", "Running command")
            } else if tool_display::is_read(name) {
                self.tr("正在读取文件", "Reading file")
            } else if tool_display::is_file_change(name) {
                self.tr("正在编辑文件", "Editing file")
            } else if tool_display::is_search(name) {
                self.tr("正在搜索", "Searching")
            } else {
                name.as_str()
            }
        } else if matches!(turn.last(), Some(Row::Activity {items, ..}) if matches!(items.last(),Some(ActivityItem::Note { .. })))
        {
            self.tr("正在思考", "Thinking")
        } else {
            match frame.projection.phase {
                RunPhase::Text => self.tr("正在回复", "Responding"),
                RunPhase::AwaitingSettlement => self.tr("正在收尾", "Finishing"),
                _ => self.tr("正在处理", "Working"),
            }
        };
        let details = summary.filter(|s| s.expandable);
        let button = if let Some(s) = details {
            self.activity_disclosure("live-process", &s.key, s.open, cx)
        } else {
            gpui::div()
                .id("live-process")
                .flex()
                .items_center()
                .gap_2()
                .h(gpui::px(28.))
        };
        let button = button
            .debug_selector(|| "live-process".into())
            .max_w_full()
            .child(self.activity_progress_dot(self.tr("运行中", "Running")))
            .child(
                self.text(title.to_owned(), 12., self.palette.muted)
                    .min_w_0()
                    .truncate(),
            )
            .child(self.composer.turn_clock.clone())
            .when_some(details, |row, s| {
                row.child(icon(
                    if s.open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    12.,
                    self.palette.muted,
                ))
            });
        if let Some(s) = details {
            self.navigation_tooltip(button, self.process_label(s.calls, s.failed))
        } else {
            button
        }
    }
}

#[cfg(all(test, feature = "ui-tests"))]
mod tests {
    use super::*;
    use crate::data::{SessionFrame, Snapshot};
    use gpui::{AppContext, px};
    use serde_json::json;
    use std::{sync::Arc, time::Instant};
    use work_core::{MessageBlock, RunProjection, SettlementOutcome, ToolStatus};

    #[gpui::test]
    fn minimal_turn_keeps_answers_and_file_changes_and_collapses_live_details(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::updates::Updates::initialize(vec![], cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Shell::new(Snapshot::fixture(), None, window.appearance(), cx));
            crate::prepare_node_view(&view, window, cx, false);
            crate::Workbench::root(view, window, cx)
        });
        cx.simulate_resize(gpui::size(px(1200.), px(840.)));
        let view = cx.update(|window, cx| {
            crate::Workbench::from_window(window, cx)
                .unwrap()
                .read(cx)
                .active()
        });
        let frame = |live| {
            let mut projection = RunProjection::new("dark");
            let mut messages = vec![
                json!({"entryId":"q1","role":"user","content":"First question","timestamp":1000}),
                json!({"entryId":"a1","role":"assistant","content":[
                    {"type":"thinking","thinking":"checking input"},
                    {"type":"text","text":"I will update it"},
                    {"type":"toolCall","id":"edit1","name":"edit","arguments":{"path":"demo.rs"}}
                ]}),
                json!({"role":"toolResult","entryId":"result1","toolCallId":"edit1","toolName":"edit","isError":false,"content":"Updated"}),
                json!({"entryId":"end1","role":"assistant","content":"Updated demo.rs","timestamp":7000}),
                json!({"entryId":"q2","role":"user","content":"Second question"}),
            ];
            if live {
                projection.phase = RunPhase::Tool;
                projection.blocks = vec![
                    MessageBlock::Thinking {
                        id: "n".into(),
                        text: "checking details\n\n".repeat(70),
                    },
                    MessageBlock::Text {
                        id: "p".into(),
                        text: "Running checks".into(),
                    },
                    MessageBlock::ToolCall {
                        id: "call".into(),
                        name: "bash".into(),
                        arguments: "{}".into(),
                        output: String::new(),
                        status: ToolStatus::Running,
                    },
                ];
            } else {
                projection.phase = RunPhase::Settled(SettlementOutcome::Completed);
                messages.extend([
                    json!({"role":"assistant", "entryId":"step2", "content":[{"type":"toolCall","id":"call","name":"bash","arguments":{}}]}),
                    json!({"role":"toolResult","entryId":"result2","toolCallId":"call","toolName":"bash","isError":true,"content":"error"}),
                    json!({"role":"assistant","entryId":"end2","content":"Tests failed"}),
                ]);
            }
            SessionFrame {
                session_id: "dark".into(),
                history: Arc::new(messages),
                message_page: Default::default(),
                projection,
                settlement: None,
                access: None,
                dialogs: vec![],
                pending_resume: false,
                event: if live { "agent_start" } else { "agent_settled" }.into(),
                tool_call_id: None,
                thinking_boundary: None,
                compaction_active: None,
                observed_at: Instant::now(),
            }
        };
        cx.update(|_, cx| {
            view.update(cx, |shell, cx| {
                shell.preferences.minimal_activity = true;
                shell.apply_frame(shell.session.unwrap(), frame(true), cx);
            })
        });
        cx.run_until_parked();
        let check = |shell: &Shell, live: bool, open: bool| {
            let page = shell.transcript.visible_page(true, false, !live);
            let folds = shell.process_folds(&page);
            let headers: Vec<_> = folds.iter().filter_map(|f| f.header.as_ref()).collect();
            assert_eq!(headers.len(), 2);
            assert_eq!(headers[1].live, live);
            assert_eq!(headers[0].calls, 1);
            assert_eq!(headers[0].elapsed.as_deref(), Some("6 s"));
            assert!(!headers[0].open);
            if !live {
                assert!(headers[1].failed);
                assert_eq!(headers[1].open, open);
            }
            for (row, fold) in page.rows.iter().zip(folds) {
                match row {
                    Row::User { .. } | Row::Failure { .. } => assert!(!fold.hidden),
                    Row::Assistant { source, .. }
                        if source == "Updated demo.rs" || source == "Tests failed" =>
                    {
                        assert!(!fold.hidden)
                    }
                    Row::Assistant { source, .. } if source == "I will update it" => {
                        assert!(fold.hidden)
                    }
                    _ => (),
                }
            }
        };
        cx.update(|_, cx| check(view.read(cx), true, false));
        assert!(cx.debug_bounds("minimal-file-changes").is_some());
        let scroll = cx.update(|_, cx| view.read(cx).transcript.scroll.clone());
        let collapsed = scroll.max_offset().height;
        let button = cx.debug_bounds("live-process").unwrap().center();
        cx.simulate_click(button, Default::default());
        cx.run_until_parked();
        assert!(scroll.max_offset().height > collapsed + px(500.));
        cx.simulate_click(button, Default::default());
        cx.run_until_parked();
        assert_eq!(scroll.max_offset().height, collapsed);
        cx.update(|_, cx| {
            view.update(cx, |shell, cx| {
                let mut streaming = frame(true);
                streaming.projection.phase = RunPhase::Text;
                streaming.projection.blocks.pop();
                streaming.event = "message_update".into();
                shell.apply_frame(shell.session.unwrap(), streaming, cx);
                let page = shell.transcript.visible_page(true, false, false);
                let folds = shell.process_folds(&page);
                let text = page
                    .rows
                    .iter()
                    .position(|row| {
                        matches!(row,
                    Row::Assistant {source, ..} if source == "Running checks")
                    })
                    .unwrap();
                assert!(!folds[text].hidden);
                assert!(
                    folds
                        .iter()
                        .any(|f| f.header.as_ref().is_some_and(|h| h.live))
                );
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            view.update(cx, |shell, cx| {
                shell.apply_frame(shell.session.unwrap(), frame(false), cx)
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| check(view.read(cx), false, false));
        let button = cx.debug_bounds("process-summary").unwrap().center();
        cx.simulate_click(button, Default::default());
        cx.run_until_parked();
        cx.update(|_, cx| check(view.read(cx), false, true));
    }
}
