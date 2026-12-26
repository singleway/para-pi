//! Workbench entry point for the session's advertised /goal command.
use super::{Goal, Shell, start_arguments};
use crate::{
    data::{Prompt, goal::Action},
    shell::{
        feature_entries::{GOAL_PACKAGE, Installation},
        project_management::trap_dialog_focus,
        settings::Integration,
    },
};
use gpui::{
    Context, Div, Entity, EntityInputHandler, FocusHandle, Focusable, Subscription, Task, Window,
    div, prelude::*,
};
use gpui_component::input::{Input, InputEvent, InputState};
use serde_json::json;

pub(super) struct Dialog {
    focus: FocusHandle,
    original: Option<Goal>,
    title: Entity<InputState>,
    notes: Entity<InputState>,
    budget: Entity<InputState>,
    checking: Option<Task<()>>,
    error: Option<&'static str>,
    _events: Vec<Subscription>,
}

// rpi-goal's public start command accepts a positive token budget, including k/m units.
fn token_limit(text: &str) -> Result<Option<u64>, ()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let (number, scale) = match text.as_bytes().last() {
        Some(b'k' | b'K') => (&text[..text.len() - 1], 1000),
        Some(b'm' | b'M') => (&text[..text.len() - 1], 1_000_000),
        _ => (text, 1),
    };
    number
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(scale))
        .filter(|&n| n > 0)
        .map(Some)
        .ok_or(())
}

fn unchanged(expected: Option<&Goal>, current: Option<&Goal>) -> bool {
    match (expected, current) {
        (None, None) => true,
        (Some(a), Some(b)) => a.matches(b),
        _ => false,
    }
}

impl Shell {
    pub(in crate::shell) fn goal_dialog_open(&self) -> bool {
        self.composer.goal.dialog.is_some()
    }

    pub(in crate::shell) fn open_goal_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.navigation_keyboard_enabled() || self.composer_is_marked() {
            return;
        }
        self.dismiss_drawer(window);
        self.composer.config.close_menu();
        self.composer.inputs.end_drag();
        self.browser.restore_composer_focus();
        const OBJECTIVE_ROWS: usize = 3;
        const NOTES_ROWS: usize = 2;
        let title = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .rows(OBJECTIVE_ROWS)
                .placeholder(self.tr(
                    "描述要完成的工作和验收条件",
                    "Describe the work and how to verify it",
                ))
        });
        let notes = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .rows(NOTES_ROWS)
                .placeholder(self.tr(
                    "补充约束或注意事项（可选）",
                    "Constraints or reminders (optional)",
                ))
        });
        let budget = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(self.tr("例如 100k，留空不限", "e.g. 100k, blank for no limit"))
        });
        let events = [&title, &notes, &budget]
            .into_iter()
            .map(|input| {
                cx.subscribe(input, |s, _, event, cx| {
                    if matches!(event, InputEvent::Change)
                        && let Some(form) = &mut s.composer.goal.dialog
                    {
                        form.error = None;
                        form.checking = None;
                        cx.notify();
                    }
                })
            })
            .collect();
        let focus = cx.focus_handle();
        focus.focus(window);
        self.composer.goal.dialog = Some(Dialog {
            focus,
            original: None,
            title,
            notes,
            budget,
            checking: None,
            error: None,
            _events: events,
        });
        if self.goal_available() {
            self.refresh_goal(cx);
        } else {
            self.recheck_goal_setup(cx);
        }
        cx.notify();
    }

    pub(super) fn edit_goal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.goal_available() || self.composer.goal.stale {
            return;
        }
        let Some(goal) = self.composer.goal.current.clone() else {
            return;
        };
        if !self.goal_dialog_open() {
            self.open_goal_dialog(window, cx);
        }
        let Some(form) = &mut self.composer.goal.dialog else {
            return;
        };
        form.title
            .update(cx, |i, cx| i.set_value(goal.title.clone(), window, cx));
        form.notes
            .update(cx, |i, cx| i.set_value(goal.notes.clone(), window, cx));
        let budget = goal.token_budget.map(|n| n.to_string()).unwrap_or_default();
        form.budget
            .update(cx, |i, cx| i.set_value(budget, window, cx));
        form.original = Some(goal);
        form.title.focus_handle(cx).focus(window);
        cx.notify();
    }

    pub(in crate::shell) fn recheck_goal_setup(&mut self, cx: &mut Context<Self>) {
        if self.node.is_none() || !self.goal_dialog_open() {
            return;
        }
        if !self.extension_downloading(GOAL_PACKAGE) {
            self.read_resource_catalog(cx);
        }
        if self.session.is_some() && self.runtime.frame.is_some() {
            self.reload_goal_commands(cx);
        }
    }

    pub(in crate::shell) fn close_goal_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.composer.goal.dialog.take().is_none() {
            return false;
        }
        self.focus_composer(window);
        cx.notify();
        true
    }

    fn ready_to_start_goal(&self) -> bool {
        let panel = &self.composer.goal;
        self.goal_available()
            && self.session_controls().send
            && !self.session_is_compacting()
            && self.session.is_some_and(|i| !self.queue.has_deferred(i))
            && panel
                .dialog
                .as_ref()
                .is_some_and(|form| unchanged(form.original.as_ref(), panel.current.as_ref()))
            && panel.write.is_none()
            && !panel.stale
            && panel.read.is_none()
    }

    fn start_goal_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready_to_start_goal() {
            return;
        }
        let (Some(index), Some(node), Some(frame), Some(form)) = (
            self.session,
            self.node.as_ref(),
            self.runtime.frame.as_ref(),
            self.composer.goal.dialog.as_mut(),
        ) else {
            return;
        };
        if form.checking.is_some()
            || [&form.title, &form.notes, &form.budget]
                .into_iter()
                .any(|field| field.update(cx, |i, cx| i.marked_text_range(window, cx).is_some()))
        {
            return;
        }
        let locale = self.preferences.locale;
        let title = form.title.read(cx).value();
        let notes = form.notes.read(cx).value();
        let Ok(budget) = token_limit(&form.budget.read(cx).value()) else {
            form.error = Some(locale.text(
                "请输入正整数，可带 k 或 m 后缀。",
                "Use a positive integer with an optional k or m suffix.",
            ));
            cx.notify();
            return;
        };
        // Public rpi-goal start contract, counted as Unicode scalar values.
        const MAX_OBJECTIVE_CHARS: usize = 4_000;
        const MAX_NOTES_CHARS: usize = 20_000;
        if title.trim().chars().count() > MAX_OBJECTIVE_CHARS
            || notes.trim().chars().count() > MAX_NOTES_CHARS
        {
            form.error = Some(locale.text(
                "目标或备注过长，请缩短后重试。",
                "Shorten the goal or notes before starting.",
            ));
            cx.notify();
            return;
        }
        let Some(args) = start_arguments(title.trim(), notes.trim(), budget) else {
            form.error = Some(locale.text(
                "请填写目标，并检查引号是否配对。",
                "Enter a goal and check that quotes are balanced.",
            ));
            cx.notify();
            return;
        };
        // A start archives any current goal. Re-read before submitting, and never
        // issue the command from a dismissed or changed editor.
        let session = frame.session_id.clone();
        let revision = self.navigation_revision;
        let editor = form.title.entity_id();
        let original = form.original.clone();
        let request = node.read_goal(session.clone());
        let abort = crate::data::AbortRead(request.abort_handle());
        form.error = None;
        form.checking = Some(cx.spawn_in(window, async move |this, cx| {
            let _abort = abort;
            let result = request.await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |s, cx| {
                    let Some(form) = s
                        .composer
                        .goal
                        .dialog
                        .as_mut()
                        .filter(|d| d.title.entity_id() == editor)
                    else {
                        return;
                    };
                    form.checking = None;
                    if s.navigation_revision != revision
                        || s.session != Some(index)
                        || s.runtime
                            .frame
                            .as_ref()
                            .is_none_or(|frame| frame.session_id != session)
                    {
                        s.close_goal_dialog(window, cx);
                        return;
                    }
                    if !matches!(result, Ok(Ok(ref found)) if unchanged(original.as_ref(),found.as_ref())) || !s.ready_to_start_goal() {
                        s.composer.goal.dialog.as_mut().unwrap().error = Some(locale.text(
                            "会话或目标状态已变化，请核对后重试。",
                            "Check the current conversation and goal before retrying.",
                        ));
                        s.refresh_goal(cx);
                        cx.notify();
                        return;
                    }
                    s.close_goal_dialog(window, cx);
                    // Use normal command admission and receipt handling, leaving the chat draft intact.
                    s.submit_prompt(
                        index,
                        Prompt::Command {
                            kind: "execute_command",
                            payload: json!({"command":"goal","args":args}),
                        },
                        false,
                        cx,
                    );
                })
            });
        }));
        cx.notify();
    }

    fn goal_start_fields(&self, form: &Dialog, cx: &Context<Self>) -> Div {
        let busy = form.checking.is_some();
        let ready = self.ready_to_start_goal();
        let enabled = ready && !busy && !form.title.read(cx).value().trim().is_empty();
        let p = self.palette;
        let label = |text: &'static str| self.text(text, 13., p.text);
        let title = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(label(self.tr("目标", "Objective")))
            .child(
                div()
                    .debug_selector(|| "goal-title-field".into())
                    .child(Input::new(&form.title)),
            );
        let notes = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(label(self.tr("备注", "Notes")))
            .child(Input::new(&form.notes));
        let budget = div()
            .flex()
            .items_center()
            .gap_2()
            .child(label(self.tr("Token 预算", "Token budget")))
            .child(div().flex_1().min_w_0().child(Input::new(&form.budget)));
        let replacing = form.original.is_some();
        let hint = if !unchanged(form.original.as_ref(), self.composer.goal.current.as_ref()) {
            self.tr(
                "原目标已更改，请关闭后重新打开。",
                "The original goal changed. Close and reopen this dialog.",
            )
        } else if busy {
            self.tr("正在核对目标状态…", "Checking goal status…")
        } else if !ready {
            self.tr(
                "请等待当前会话空闲后再开始。",
                "Wait for the conversation to become idle.",
            )
        } else if replacing {
            self.tr("替换会归档原目标，重置计时、轮次和时限，并自动开始新目标。", "Replacing archives the old goal, resets the timer and turn and time limits, and starts the new goal.")
        } else {
            self.tr(
                "开始后，智能体会自动继续工作，直到目标完成、受阻、等待或达到限制。",
                "The agent continues until the goal completes, blocks, waits or reaches a limit.",
            )
        };
        let start = self
            .dialog_button(
                "goal-start",
                if replacing {
                    self.tr("替换并开始", "Replace and start")
                } else {
                    self.tr("开始目标", "Start goal")
                },
                enabled,
                true,
            )
            .debug_selector(|| "goal-start".into())
            .when(enabled, |b| {
                b.tab_index(0)
                    .on_click(cx.listener(|s, _, w, cx| s.start_goal_dialog(w, cx)))
            });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(title)
            .child(notes)
            .child(budget)
            .child(self.text(
                form.error.unwrap_or(hint),
                12.,
                if form.error.is_some() {
                    p.danger
                } else {
                    p.muted
                },
            ))
            .child(div().flex().justify_end().child(start))
    }

    fn goal_setup_body(&self, cx: &Context<Self>) -> Div {
        let body = div().flex().flex_col().gap_3();
        if self.node.is_none() || self.local_node_unavailable() {
            let hint = self.tr(
                "连接执行节点后，工作台会检查 rpi-goal 扩展。",
                "Connect to the execution node to check for rpi-goal.",
            );
            let connect = self
                .dialog_button(
                    "goal-connect",
                    self.tr("连接节点", "Connect to node"),
                    true,
                    true,
                )
                .debug_selector(|| "goal-connect".into())
                .tab_index(0)
                .on_click(cx.listener(|s, _, w, cx| {
                    s.close_goal_dialog(w, cx);
                    s.open_connection_settings(w, cx);
                }));
            return body
                .child(self.text(hint, 13., self.palette.muted))
                .child(div().child(connect));
        }
        if self.loading_slash_commands() {
            return body.child(self.text(
                self.tr("正在读取会话命令…", "Loading conversation commands…"),
                13.,
                self.palette.muted,
            ));
        }
        if self.has_extension_command("goal") {
            let hint = if self.session_controls().online {
                self.tr(
                    "当前会话已加载目标扩展，请检查宿主版本和目标操作权限。",
                    "Goal mode is loaded. Check the host version and goal permissions.",
                )
            } else {
                self.tr(
                    "请等待当前会话连接后重新检测。",
                    "Reconnect the conversation and recheck.",
                )
            };
            return body.child(self.text(hint, 13., self.palette.muted)).child(
                div().child(
                    self.setting_choice("goal-recheck", self.tr("重新检测", "Recheck"), false)
                        .on_click(cx.listener(|s, _, _, cx| s.recheck_goal_setup(cx))),
                ),
            );
        }
        let installed = self.extension_installation(GOAL_PACKAGE) == Some(Installation::Installed);
        let can_create = installed
            && !self.extension_downloading(GOAL_PACKAGE)
            && self.can_create_session()
            && self.creation.readback_project().is_none();
        let acp = self
            .runtime
            .frame
            .as_ref()
            .and_then(|f| f.access.as_ref())
            .is_some_and(|a| a.descriptor.identity.protocol != "rpi");
        body.when(acp, |b| {
            b.child(self.text(
                self.tr(
                    "目标模式需要 RPI 对话，当前 ACP 对话会保留。",
                    "Goal mode requires RPI. Your current ACP chat will be preserved.",
                ),
                13.,
                self.palette.muted,
            ))
        })
        .children(self.extension_guide(Integration::Goal, cx))
        .when(can_create, |b| {
            b.child(
                div().flex().justify_end().child(
                    self.dialog_button(
                        "goal-new-chat",
                        self.tr("新建 RPI 对话", "New RPI chat"),
                        true,
                        true,
                    )
                    .debug_selector(|| "goal-new-chat".into())
                    .tab_index(0)
                    .on_click(cx.listener(|s, _, w, cx| {
                        if s.extension_installation(GOAL_PACKAGE) == Some(Installation::Installed)
                            && s.creation.readback_project().is_none()
                            && s.can_create_session()
                        {
                            s.close_goal_dialog(w, cx);
                            s.create_session(crate::shell::SessionCreation::Goal, cx);
                        }
                    })),
                ),
            )
        })
    }

    fn goal_dialog_body(&self, form: &Dialog, cx: &Context<Self>) -> Div {
        let panel = &self.composer.goal;
        let p = self.palette;
        let body = div().flex().flex_col().gap_3();
        if !self.goal_available() {
            return self.goal_setup_body(cx);
        }
        if panel.stale || (panel.read.is_some() && panel.current.is_none()) {
            let loading = panel.read.is_some();
            let message = if loading {
                self.tr("正在读取当前目标…", "Loading current goal…")
            } else {
                self.tr(
                    "未能核对当前目标，暂时无法开始新目标。",
                    "Could not verify the current goal. Starting a new goal is disabled.",
                )
            };
            return body
                .child(self.text(message, 13., p.muted))
                .when(!loading, |row| {
                    row.child(
                        self.setting_choice("goal-retry", self.tr("重新读取", "Retry"), false)
                            .on_click(cx.listener(|s, _, _, cx| s.refresh_goal(cx))),
                    )
                });
        }
        if form.original.is_some() {
            return self.goal_start_fields(form, cx);
        }
        let Some(goal) = panel.current.as_ref() else {
            return self.goal_start_fields(form, cx);
        };
        let enabled = panel.write.is_none();
        let action = goal.toggle();
        let toggle = if action == Action::Pause {
            self.tr("暂停目标", "Pause goal")
        } else {
            self.tr("继续目标", "Resume goal")
        };
        let expected = goal.clone();
        let toggle = self
            .dialog_button("goal-dialog-toggle", toggle, enabled, true)
            .debug_selector(|| "goal-dialog-toggle".into())
            .when(enabled, |b| {
                b.tab_index(0).on_click(
                    cx.listener(move |s, _, _, cx| s.change_goal(expected.clone(), action, cx)),
                )
            });
        let edit = self
            .dialog_button(
                "goal-dialog-edit",
                self.tr("编辑并替换", "Edit and replace"),
                enabled,
                false,
            )
            .when(enabled, |b| {
                b.tab_index(0).on_click(cx.listener(|s, _, w, cx| {
                    s.edit_goal(w, cx);
                }))
            });
        let clear = self
            .dialog_button(
                "goal-dialog-clear",
                self.tr("清除目标", "Clear goal"),
                enabled,
                false,
            )
            .when(enabled, |b| {
                b.tab_index(0)
                    .on_click(cx.listener(|s, _, w, cx| s.clear_goal(w, cx)))
            });
        let label = self
            .goal_status_label(goal.status, false)
            .unwrap_or_default();
        body.child(self.text(label, 13., p.muted))
            .child(self.text(goal.title.clone(), 16., p.text))
            .when(!goal.notes.is_empty(), |b| {
                b.child(self.text(goal.notes.clone(), 13., p.muted))
            })
            .when_some(goal.token_budget, |b, n| {
                b.child(self.text(
                    format!("{} {n}", self.tr("Token 预算", "Token budget")),
                    13.,
                    p.muted,
                ))
            })
            .when_some(panel.error, |b, msg| b.child(self.text(msg, 12., p.danger)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(toggle)
                    .child(edit)
                    .child(clear),
            )
    }

    pub(in crate::shell) fn goal_dialog(
        &self,
        viewport: (f32, f32),
        cx: &Context<Self>,
    ) -> Option<Div> {
        let form = self.composer.goal.dialog.as_ref()?;
        let modal = self.settings_modal(
            ("session-goal-dialog", self.tr("目标模式", "Goal Mode")),
            &form.focus,
            viewport,
            self.goal_dialog_body(form, cx),
            Self::close_goal_dialog,
            cx,
        );
        let wrapper = div()
            .id("goal-dialog-focus")
            .absolute()
            .inset_0()
            .debug_selector(|| "goal-dialog".into())
            .child(modal)
            .capture_key_down(cx.listener(|s, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key != "escape" || event.keystroke.modifiers.modified() {
                    return;
                }
                let Some(form) = &s.composer.goal.dialog else {
                    return;
                };
                if [&form.title, &form.notes, &form.budget]
                    .into_iter()
                    .any(|input| {
                        input.focus_handle(cx).is_focused(window)
                            && input.update(cx, |i, cx| i.marked_text_range(window, cx).is_some())
                    })
                {
                    return;
                }
                s.close_goal_dialog(window, cx);
                cx.stop_propagation();
                window.prevent_default();
            }));
        Some(
            div()
                .absolute()
                .inset_0()
                .child(trap_dialog_focus(wrapper, &form.focus)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn goal_start_separates_literal_flags_notes_and_positive_budgets() {
        assert_eq!(token_limit(""), Ok(None));
        assert_eq!(token_limit(" 100k "), Ok(Some(100000)));
        assert_eq!(token_limit("2M"), Ok(Some(2000000)));
        for invalid in ["0", "--notes", "1k extra", "-2", "18446744073709551615m"] {
            assert!(token_limit(invalid).is_err());
        }
        assert_eq!(
            start_arguments("验证 --tokens 999", "--notes 只读", Some(8000)).unwrap(),
            r#"start "验证 --tokens 999" --notes "--notes 只读" --tokens 8000"#
        );
        assert!(start_arguments("   ", "", None).is_none());
        assert!(start_arguments("unclosed \"", "", None).is_none());
    }

    #[cfg(feature = "ui-tests")]
    #[gpui::test]
    fn goal_shortcuts_open_a_dialog_and_keep_the_current_draft(cx: &mut gpui::TestAppContext) {
        use crate::shell::feature_entries::Entry;
        use gpui::{px, size};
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
                if !shell.preferences.entries.shows(Entry::Goal) {
                    shell.preferences.entries.toggle(Entry::Goal);
                }
                let key = shell.draft_key();
                shell.drafts.edit(key).input.replace(None, "草稿保留");
                shell
            });
            crate::prepare_node_view(&view, window, cx, false);
            crate::Workbench::root(view, window, cx)
        });
        cx.simulate_resize(size(px(1200.), px(850.)));
        cx.run_until_parked();
        let shell = cx.update(|w, cx| {
            crate::Workbench::from_window(w, cx)
                .unwrap()
                .read(cx)
                .active()
        });
        for entry in ["rail-goal", "quick-open-goal", "mobile-goal"] {
            if entry == "quick-open-goal" {
                cx.update(|w, cx| shell.update(cx, |s, cx| s.open_feature_settings(w, cx)));
            }
            if entry == "mobile-goal" {
                cx.simulate_resize(size(px(540.), px(810.)));
                cx.run_until_parked();
                cx.update(|w, cx| shell.update(cx, |s, cx| s.toggle_navigation(true, w, cx)));
            }
            cx.run_until_parked();
            let point = cx
                .debug_bounds(entry)
                .unwrap_or_else(|| panic!("missing {entry}"))
                .center();
            cx.simulate_click(point, Default::default());
            cx.run_until_parked();
            assert!(cx.debug_bounds("goal-connect").is_some(), "{entry}");
            assert!(cx.debug_bounds("goal-start").is_none());
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            cx.update(|_, cx| {
                let s = shell.read(cx);
                assert!(!s.goal_dialog_open());
                assert!(!s.settings.open);
                assert_eq!(s.drafts.get(&s.draft_key()).unwrap().input.text, "草稿保留");
            });
        }
    }
    #[cfg(feature = "ui-tests")]
    #[gpui::test]
    fn only_a_synced_idle_goal_session_can_start_or_replace(cx: &mut gpui::TestAppContext) {
        use crate::{
            data::{Node, SessionFrame, Snapshot},
            shell::composer_commands::SessionCatalog,
        };
        use work_core::{
            AgentDescriptor, CapabilitySet, ConnectionState, RunPhase, RunProjection,
            TransportIdentity,
        };
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::updates::Updates::initialize(vec![], cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Shell::new(Snapshot::fixture(), None, window.appearance(), cx));
            crate::prepare_node_view(&view, window, cx, false);
            crate::Workbench::root(view, window, cx)
        });
        cx.simulate_resize(gpui::size(gpui::px(1040.), gpui::px(780.)));
        let shell = cx.update(|window, cx| {
            crate::Workbench::from_window(window, cx)
                .unwrap()
                .read(cx)
                .active()
        });
        cx.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.open_goal_dialog(w, cx);
                assert!(!s.ready_to_start_goal());
                let id = s.snapshot.sessions[s.session.unwrap()].id.clone();
                s.node = Some(Node::column_test_node());
                let mut projection = RunProjection::new(&id);
                projection.connection = ConnectionState::Online;
                projection.phase = RunPhase::Ready;
                s.runtime.frame = Some(SessionFrame {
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
                assert!(!s.ready_to_start_goal());
                s.composer.slash_catalog = SessionCatalog::with_goal();
                assert!(s.ready_to_start_goal());
                s.composer.goal.stale = true;
                assert!(!s.ready_to_start_goal());
                s.composer.goal.stale = false;
                s.runtime.frame.as_mut().unwrap().projection.phase = RunPhase::Text;
                assert!(!s.ready_to_start_goal());
                s.runtime.frame.as_mut().unwrap().projection.phase = RunPhase::Ready;
                s.runtime
                    .frame
                    .as_mut()
                    .unwrap()
                    .access
                    .as_mut()
                    .unwrap()
                    .descriptor
                    .identity
                    .protocol = "acp".into();
                assert!(!s.ready_to_start_goal());
                s.runtime
                    .frame
                    .as_mut()
                    .unwrap()
                    .access
                    .as_mut()
                    .unwrap()
                    .descriptor
                    .identity
                    .protocol = "rpi".into();
                let key = s.draft_key();
                s.drafts.edit(key).input.replace(None, "原消息");
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("goal-start").is_some());
        cx.update(|_,cx|shell.update(cx,|s,cx|{
            s.composer.goal.current=Some(serde_json::from_value(json!({"id":"g1","title":"完成检查","notes":"保留草稿","status":"paused","tokenBudget":12000})).unwrap());
            assert!(!s.ready_to_start_goal());cx.notify();
        }));
        cx.run_until_parked();
        assert!(cx.debug_bounds("goal-dialog-toggle").is_some());
        cx.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.edit_goal(w, cx);
                let form = s.composer.goal.dialog.as_ref().unwrap();
                assert_eq!(form.title.read(cx).value().as_str(), "完成检查");
                assert_eq!(form.budget.read(cx).value().as_str(), "12000");
                assert_eq!(s.drafts.get(&s.draft_key()).unwrap().input.text, "原消息");
                assert!(s.ready_to_start_goal());
                s.composer.goal.current.as_mut().unwrap().notes = "changed".into();
                assert!(!s.ready_to_start_goal());
                s.composer.goal.current = None;
                assert!(!s.ready_to_start_goal());
                s.composer.reset_session();
                assert!(!s.goal_dialog_open());
            })
        });
    }
}
