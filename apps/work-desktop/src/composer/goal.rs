//! Session-scoped Goal status beside the composer. History retains its own notices.
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    Context, Div, Entity, FontWeight, PromptButton, PromptLevel, Task, WeakEntity, Window, div,
    prelude::*, px,
};
use work_core::ConnectionState;

use super::Shell;
use crate::data::{
    AbortRead,
    goal::{Action, Goal, Status},
};
use crate::icons::icon;

#[path = "goal_dialog.rs"]
mod dialog;

pub(super) struct Panel {
    dialog: Option<dialog::Dialog>,
    pub(super) open_when_bound: bool,
    pub(super) current: Option<Goal>,
    clock: Entity<Clock>,
    read: Option<(Task<()>, AbortRead)>,
    again: bool,
    feedback: Option<CommandFeedback>,
    pub(super) notice: Option<(gpui::SharedString, Task<()>)>,
    scheduled: Option<Task<()>>,
    write: Option<Task<()>>,
    stale: bool,
    error: Option<&'static str>,
}

// The extension returns both successful changes and warnings as messages.
// Only a fresh checkpoint can tell us whether the goal strip covers the reply.
struct CommandFeedback {
    previous: Option<Goal>,
    text: String,
}

impl CommandFeedback {
    fn remaining(self, current: Option<&Goal>, stale: bool) -> Option<String> {
        (stale || dialog::unchanged(self.previous.as_ref(), current)).then_some(self.text)
    }
}

const GOAL_FEEDBACK_DURATION: Duration = Duration::from_secs(6);

impl Panel {
    pub(super) fn new(cx: &mut Context<Shell>) -> Self {
        let owner = cx.weak_entity();
        Self {
            dialog: None,
            open_when_bound: false,
            clock: cx.new(|_| Clock { owner, tick: None }),
            current: None,
            read: None,
            again: false,
            feedback: None,
            notice: None,
            scheduled: None,
            write: None,
            stale: false,
            error: None,
        }
    }

    pub(super) fn reset(&mut self) {
        self.dialog = None;
        self.open_when_bound = false;
        self.current = None;
        self.read = None;
        self.again = false;
        self.feedback = None;
        self.notice = None;
        self.scheduled = None;
        self.write = None;
        self.error = None;
        self.stale = false;
    }
}

fn duration(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60),
    }
}

// Only invalidate the clock once a second, never the whole transcript.
struct Clock {
    owner: WeakEntity<Shell>,
    tick: Option<Task<()>>,
}

impl Render for Clock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(owner) = self.owner.upgrade() else {
            return div();
        };
        let shell = owner.read(cx);
        let panel = &shell.composer.goal;
        let Some(goal) = panel.current.as_ref().filter(|_| !panel.stale) else {
            return div();
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let Some(elapsed) = goal.elapsed(now) else {
            return div();
        };
        let label = shell
            .text(duration(elapsed), 12., shell.palette.muted)
            .flex_none();
        if goal.status == Status::Active && goal.active_since.is_some() && self.tick.is_none() {
            let delay = cx.background_executor().timer(Duration::from_secs(1));
            self.tick = Some(cx.spawn(async move |clock, cx| {
                delay.await;
                let _ = clock.update(cx, |clock, cx| {
                    clock.tick = None;
                    cx.notify();
                });
            }));
        }
        label
    }
}

impl Shell {
    fn goal_available(&self) -> bool {
        self.node.is_some()
            && self
                .session
                .and_then(|i| self.snapshot.sessions.get(i))
                .is_some_and(|session| {
                    self.runtime
                        .frame
                        .as_ref()
                        .is_some_and(|frame| frame.session_id == session.id)
                })
            && self.has_extension_command("goal")
            && !self.local_node_unavailable()
            && self.runtime.frame.as_ref().is_some_and(|frame| {
                frame.projection.connection == ConnectionState::Online
                    && frame.access.as_ref().is_some_and(|access| {
                        access.descriptor.identity.protocol == "rpi"
                            && access.supports_command("get_session_branch")
                            && access.supports_command("execute_command")
                    })
            })
    }

    fn show_goal_notice(&mut self, text: String, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(GOAL_FEEDBACK_DURATION);
        let expiry = cx.spawn(async move |shell, cx| {
            timer.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.composer.goal.notice = None;
                cx.notify();
            });
        });
        self.composer.goal.notice = Some((text.into(), expiry));
        cx.notify();
    }

    pub(super) fn refresh_goal_after_command(
        &mut self,
        previous: Option<Goal>,
        feedback: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.composer.goal.notice = None;
        self.composer.goal.feedback = None;
        if let Some(text) = feedback {
            if !self.goal_available() || self.composer.goal.write.is_some() {
                self.show_goal_notice(text, cx);
                return;
            }
            self.composer.goal.feedback = Some(CommandFeedback { previous, text });
        }
        self.refresh_goal(cx);
    }

    pub(super) fn refresh_goal(&mut self, cx: &mut Context<Self>) {
        if !self.goal_available() {
            return;
        }
        let Some((node, frame)) = self.node.as_ref().zip(self.runtime.frame.as_ref()) else {
            return;
        };
        let panel = &mut self.composer.goal;
        if panel.write.is_some() {
            return;
        }
        if panel.read.is_some() {
            panel.again = true;
            return;
        }
        panel.scheduled = None;
        let revision = self.navigation_revision;
        let request = node.read_goal(frame.session_id.clone());
        let abort = AbortRead(request.abort_handle());
        let task = cx.spawn(async move |this, cx| {
            let result = request.await.ok().and_then(Result::ok);
            let _ = this.update(cx, |shell, cx| {
                if shell.navigation_revision != revision {
                    return;
                }
                let panel = &mut shell.composer.goal;
                panel.read = None;
                let stale = result.is_none();
                let changed =
                    panel.stale != stale || result.as_ref().is_some_and(|g| *g != panel.current);
                panel.stale = stale;
                if let Some(current) = result {
                    panel.current = current;
                }
                if changed || panel.dialog.is_some() {
                    panel.clock.update(cx, |_, cx| cx.notify());
                    cx.notify();
                }
                if std::mem::take(&mut panel.again) {
                    shell.refresh_goal(cx);
                    return;
                }
                let feedback = panel
                    .feedback
                    .take()
                    .and_then(|reply| reply.remaining(panel.current.as_ref(), stale));
                if panel.current.is_some() {
                    // Pick up a pause, clear or revision on another device even
                    // when the session is quiet. Never poll empty sessions.
                    let timer = cx.background_executor().timer(Duration::from_secs(10));
                    panel.scheduled = Some(cx.spawn(async move |this, cx| {
                        timer.await;
                        let _ = this.update(cx, |shell, cx| shell.refresh_goal(cx));
                    }));
                }
                if let Some(text) = feedback {
                    shell.show_goal_notice(text, cx);
                }
            });
        });
        panel.read = Some((task, abort));
    }

    fn change_goal(&mut self, expected: Goal, action: Action, cx: &mut Context<Self>) {
        if !self.goal_available() {
            return;
        }
        let Some((node, frame)) = self.node.as_ref().zip(self.runtime.frame.as_ref()) else {
            return;
        };
        let panel = &mut self.composer.goal;
        if panel.write.is_some()
            || panel.stale
            || !panel.current.as_ref().is_some_and(|g| g.matches(&expected))
        {
            return;
        }
        panel.read = None;
        panel.scheduled = None;
        panel.again = false;
        panel.error = None;
        let request = node.change_goal(frame.session_id.clone(), expected, action);
        let revision = self.navigation_revision;
        panel.write = Some(cx.spawn(async move |this, cx| {
            let confirmed = matches!(request.await, Ok(Ok(())));
            let _ = this.update(cx, |shell, cx| {
                if shell.navigation_revision != revision {
                    return;
                }
                shell.composer.goal.write = None;
                if !confirmed {
                    shell.composer.goal.error = Some(shell.tr(
                        "未确认操作结果，请核对目标状态。",
                        "Could not confirm the action. Check the current goal.",
                    ));
                }
                shell.refresh_goal(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn clear_goal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(goal) = self.composer.goal.current.clone() else {
            return;
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            self.tr(
                "清除当前目标？此操作无法撤销。",
                "Clear this goal? This cannot be undone.",
            ),
            Some(&goal.title),
            &[
                PromptButton::ok(self.tr("清除目标", "Clear Goal")),
                PromptButton::cancel(self.tr("取消", "Cancel")),
            ],
            cx,
        );
        let revision = self.navigation_revision;
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |shell, cx| {
                    if shell.navigation_revision == revision {
                        shell.change_goal(goal, Action::Clear, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn goal_status_label(&self, status: Status, narrow: bool) -> Option<&'static str> {
        Some(match status {
            Status::Active if !narrow => self.tr("进行中的目标", "Active goal"),
            Status::Active => self.tr("进行中", "Active"),
            Status::Paused => self.tr("已暂停", "Paused"),
            Status::Waiting => self.tr("等待中", "Waiting"),
            Status::Blocked => self.tr("受阻", "Blocked"),
            Status::UsageLimited => self.tr("用量受限", "Usage limit"),
            Status::BudgetLimited => self.tr("预算受限", "Budget limit"),
            Status::Complete => return None,
        })
    }

    pub(super) fn goal_strip(&self, width: f32, cx: &Context<Self>) -> Option<Div> {
        let panel = &self.composer.goal;
        let goal = panel.current.as_ref()?;
        let palette = self.palette;
        let narrow = width < 420.;
        let label = if panel.stale {
            self.tr("状态待核对", "Status unknown")
        } else {
            self.goal_status_label(goal.status, narrow)?
        };
        let enabled = panel.write.is_none() && !panel.stale && self.goal_available();
        let toggle = goal.toggle();
        let (shape, tip) = if toggle == Action::Pause {
            ("circle-pause", self.tr("暂停目标", "Pause Goal"))
        } else {
            ("circle-play", self.tr("继续目标", "Resume Goal"))
        };
        let button = |id: &'static str, shape: &'static str, tip: &'static str| {
            self.navigation_tooltip(
                self.activity_button(id, enabled).child(icon(
                    shape,
                    15.,
                    if enabled {
                        palette.muted
                    } else {
                        palette.strong_line
                    },
                )),
                tip,
            )
        };
        let preview = goal.title.split_whitespace().collect::<Vec<_>>().join(" ");
        let title = self.navigation_tooltip(
            div()
                .id("goal-summary")
                .cursor_pointer()
                .on_click(cx.listener(|shell, _, window, cx| shell.open_goal_dialog(window, cx)))
                .debug_selector(|| "goal-summary".into())
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_2()
                .child(icon("goal", 15., palette.muted).flex_none())
                .child(
                    self.text(label, 12., palette.text)
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex_none(),
                )
                .child(
                    self.text(preview, 13., palette.muted)
                        .flex_1()
                        .min_w_0()
                        .line_clamp(1)
                        .truncate(),
                ),
            goal.title.clone(),
        );
        let controls = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .child(
                button("goal-clear", "trash", self.tr("清除目标", "Clear Goal")).when(
                    enabled,
                    |b| {
                        b.on_click(cx.listener(|shell, _, window, cx| shell.clear_goal(window, cx)))
                    },
                ),
            )
            .child(button("goal-toggle", shape, tip).when(enabled, |b| {
                b.on_click(cx.listener(move |shell, _, _, cx| {
                    if let Some(goal) = shell.composer.goal.current.clone() {
                        shell.change_goal(goal, toggle, cx);
                    }
                }))
            }))
            .child(
                button(
                    "goal-edit",
                    "pencil",
                    self.tr("编辑并替换目标", "Edit and Replace Goal"),
                )
                .when(enabled, |b| {
                    b.on_click(cx.listener(|shell, _, window, cx| shell.edit_goal(window, cx)))
                }),
            );
        let row = div()
            .flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .pl_2()
            .min_h(px(28.))
            .child(title)
            .when(width >= 350. && !panel.stale, |row| {
                row.child(panel.clock.clone())
            })
            .child(controls);
        Some(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(row)
                .when_some(panel.error, |panel, error| {
                    panel.child(
                        div()
                            .flex()
                            .items_center()
                            .pl_2()
                            .gap_1()
                            .child(self.text(error, 12., palette.danger).flex_1().min_w_0())
                            .child(
                                self.navigation_tooltip(
                                    self.activity_button("goal-dismiss", true)
                                        .child(icon("x", 15., palette.muted))
                                        .on_click(cx.listener(|shell, _, _, cx| {
                                            shell.composer.goal.error = None;
                                            cx.notify();
                                        })),
                                    self.tr("关闭", "Dismiss"),
                                ),
                            ),
                    )
                }),
        )
    }
}

// rpi-goal toggles grouping on every double quote, treats backslashes
// literally and strips one pair of either kind of surrounding quote.
fn quoted_part(value: &str) -> Option<String> {
    let mut inside = false;
    let mut inner_space = false;
    let mut outer_space = false;
    for ch in value.chars() {
        if ch == '"' {
            inside = !inside;
        } else if ch.is_whitespace() {
            if inside {
                inner_space = true;
            } else {
                outer_space = true;
            }
        }
    }
    if inside {
        None
    } else if !inner_space {
        Some(format!("\"{value}\""))
    } else if !outer_space {
        Some(format!("'{value}'"))
    } else {
        None
    }
}

fn goal_argument(value: &str) -> Option<String> {
    if let Some(part) = quoted_part(value) {
        return Some(part);
    }
    // The parser joins parts with one ASCII space. Keep empty parts for
    // repeated spaces and quote every part so literal flags stay data.
    let mut inside = false;
    let parts = value
        .split(|ch| {
            if ch == '"' {
                inside = !inside;
            }
            ch == ' ' && !inside
        })
        .map(quoted_part)
        .collect::<Option<Vec<_>>>()?;
    Some(parts.join(" "))
}

// Use only the public objective and options, never the internal continuation prompt.
fn start_arguments(title: &str, notes: &str, budget: Option<u64>) -> Option<String> {
    if title.trim().is_empty() {
        return None;
    }
    let mut draft = format!("start {}", goal_argument(title)?);
    if !notes.trim().is_empty() {
        draft.push_str(" --notes ");
        draft.push_str(&goal_argument(notes)?);
    }
    if let Some(tokens) = budget {
        draft.push_str(&format!(" --tokens {tokens}"));
    }
    Some(draft)
}

#[cfg(all(test, feature = "ui-tests"))]
impl Shell {
    pub(super) fn set_test_goal_frame(&mut self, phase: work_core::RunPhase) {
        use crate::data::SessionFrame;
        use work_core::{
            AgentDescriptor, CapabilitySet, ConnectionState, RunProjection, TransportIdentity,
        };
        self.node = Some(crate::data::Node::column_test_node());
        let id = self.snapshot.sessions[self.session.unwrap()].id.clone();
        let mut projection = RunProjection::new(&id);
        projection.connection = ConnectionState::Online;
        projection.phase = phase;
        self.runtime.frame = Some(SessionFrame {
            session_id: id,
            history: Default::default(),
            message_page: Default::default(),
            projection,
            settlement: None,
            access: Some(work_client::SessionAccess {
                descriptor: AgentDescriptor {
                    identity: TransportIdentity::new("rpi", None, "rpc"),
                    capabilities: CapabilitySet::http_default(),
                },
                supported_commands: vec![
                    "prompt".into(),
                    "get_session_branch".into(),
                    "execute_command".into(),
                ],
                snapshot_limit: true,
                dialog_reply: false,
                prompt_content: None,
            }),
            dialogs: vec![],
            pending_resume: false,
            event: String::new(),
            tool_call_id: None,
            thinking_boundary: None,
            compaction_active: None,
            output_tokens: None,
            observed_at: std::time::Instant::now(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn goal_strip_replaces_success_feedback_but_not_queries_or_warnings() {
        let active: Goal = serde_json::from_value(serde_json::json!({
            "id":"goal-1", "title":"check", "status":"active"
        }))
        .unwrap();
        let feedback = |previous| CommandFeedback {
            previous,
            text: "message".into(),
        };
        assert!(feedback(None).remaining(Some(&active), false).is_none());
        let mut changed = active.clone();
        changed.status = Status::Paused;
        assert!(
            feedback(Some(active.clone()))
                .remaining(Some(&changed), false)
                .is_none()
        );
        changed = active.clone();
        changed.active_ms = Some(1000);
        assert_eq!(
            feedback(Some(active.clone()))
                .remaining(Some(&changed), false)
                .as_deref(),
            Some("message")
        );
        assert!(feedback(None).remaining(None, false).is_some());
        assert!(feedback(None).remaining(Some(&active), true).is_some());
    }

    #[test]
    fn goal_timer_and_edit_use_only_the_objective_and_user_options() {
        assert_eq!(duration(7), "7s");
        assert_eq!(duration(874), "14m 34s");
        assert_eq!(duration(3815), "1h 03m");
        let goal: Goal = serde_json::from_value(serde_json::json!({
            "id":"internal","title":"pause tests","notes":"preserve drafts",
            "status":"blocked","tokenBudget":1000
        }))
        .unwrap();
        assert_eq!(goal.elapsed(5000), None);
        assert_eq!(
            start_arguments(&goal.title, &goal.notes, goal.token_budget).unwrap(),
            r#"start "pause tests" --notes "preserve drafts" --tokens 1000"#
        );
    }

    #[test]
    fn goal_edit_keeps_quotes_backslashes_and_literal_flags() {
        let goal: Goal = serde_json::from_value(serde_json::json!({
            "id":"internal", "status":"blocked", "tokenBudget":1000,
            "title":r#"ship  "a --tokens 42" C:\tmp\"#,
            "notes":r#"'check' "--notes here" --tokens 7"#,
        }))
        .unwrap();
        assert_eq!(
            start_arguments(&goal.title, &goal.notes, goal.token_budget).unwrap(),
            r#"start "ship" "" '"a --tokens 42"' "C:\tmp\" --notes "'check'" '"--notes here"' "--tokens" "7" --tokens 1000"#
        );
        assert_eq!(
            goal_argument("start\n--notes").unwrap(),
            "\"start\n--notes\""
        );
        assert_eq!(goal_argument(r#"say \"ok\""#).unwrap(), r#""say \"ok\"""#);
    }

    #[test]
    fn goal_edit_declines_lossy_arguments() {
        let mut goal: Goal = serde_json::from_value(serde_json::json!({
            "id":"internal", "status":"blocked", "title":"unfinished \"quote", "notes":"keep"
        }))
        .unwrap();
        assert!(start_arguments(&goal.title, &goal.notes, goal.token_budget).is_none());
        goal.title = "valid".into();
        goal.notes = "before\n\"two words\"".into();
        assert!(start_arguments(&goal.title, &goal.notes, goal.token_budget).is_none());
    }
}
