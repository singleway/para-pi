//! Settings for ParaPi's session launch mode.
use gpui::{Context, Div, Entity, PromptButton, PromptLevel, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState};

use super::Shell;
use crate::host_mode::{self, Preferences};

#[derive(Default)]
pub(super) struct Panel {
    preferences: Option<Preferences>,
    supported: Option<bool>,
    reading: bool,
    saving: bool,
    notice: Option<(String, bool)>,
    max_input: Option<Entity<InputState>>,
    idle_input: Option<Entity<InputState>>,
}

fn parse_host_limits(max: &str, idle: &str) -> Option<(u16, u32)> {
    let max = max.trim().parse().ok()?;
    let idle = idle.trim().parse().ok()?;
    Some((max, idle))
}

impl Shell {
    pub(super) fn read_rpi_host_preferences(&mut self, cx: &mut Context<Self>) {
        if !cfg!(unix) || self.rpi_hosts.reading || self.rpi_hosts.saving {
            return;
        }
        self.rpi_hosts.reading = true;
        let selected = cx
            .global::<crate::updates::Updates>()
            .host_runtime
            .as_ref()
            .map(|runtime| runtime.path.clone());
        let job = cx.background_executor().spawn(async move {
            let prefs = host_mode::read_preferences()?;
            let runtime = selected.or_else(|| work_host::setup::runtime_executable().ok());
            let supported = runtime.as_deref().is_some_and(host_mode::supported);
            Ok::<_, String>((prefs, supported))
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |shell, cx| {
                let panel = &mut shell.rpi_hosts;
                panel.reading = false;
                match result {
                    Ok((prefs, supported)) => {
                        panel.preferences = Some(prefs);
                        panel.supported = Some(supported);
                    }
                    Err(error) => panel.notice = Some((error, true)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn save_host_preferences(
        &mut self,
        prefs: Preferences,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = &mut self.rpi_hosts;
        let Some(expected) = panel.preferences.clone() else {
            return;
        };
        if panel.saving || panel.reading || expected == prefs {
            return;
        }
        panel.saving = true;
        panel.notice = None;
        let save = cx.background_executor().spawn(async move {
            host_mode::save_preferences(&expected, &prefs)?;
            Ok::<_, String>(prefs)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = save.await;
            let prompt = cx.update(|window, cx| this.update(cx, |shell, cx| {
                let supported = shell.rpi_hosts.supported == Some(true);
                shell.rpi_hosts.saving = false;
                let answer = match result {
                    Ok(saved) => {
                        shell.rpi_hosts.preferences = Some(saved);
                        let notice = shell.tr("已保存。新会话将使用此设置。", "Saved. New conversations will use this setting.");
                        shell.rpi_hosts.notice = Some((notice.to_owned(), false));
                        if supported && shell.node.as_ref().is_some_and(crate::data::Node::is_local) && !shell.local_node_unavailable() {
                            Some(window.prompt(PromptLevel::Warning,
                                shell.tr("将新设置应用到已有会话？", "Apply the new settings to existing conversations?"),
                                Some(shell.tr("重启会话可能中断正在执行的任务。立即应用只会重启空闲会话。选择取消后，设置只在新开的会话中生效。", "Restarting conversations can interrupt tasks. Apply now restarts idle conversations only. Cancel keeps the change for newly opened conversations.")),
                                &[PromptButton::ok(shell.tr("重启空闲会话", "Restart Idle Conversations")), PromptButton::cancel(shell.tr("取消，仅用于新会话", "Cancel and Apply to New Conversations"))], cx))
                        } else { None }
                    }
                    Err(error) => {
                        shell.rpi_hosts.notice = Some((error, true));
                        None
                    }
                };
                cx.notify();
                answer
            }));
            if let Ok(Ok(Some(answer))) = prompt && answer.await == Ok(0) {
                let _ = this.update(cx, |shell, cx| shell.apply_host_preferences(cx));
            } else {
                let _ = this.update(cx, |shell, cx| shell.read_rpi_host_preferences(cx));
            }
        }).detach();
        cx.notify();
    }

    fn apply_host_preferences(&mut self, cx: &mut Context<Self>) {
        let Some(node) = self.node.as_ref().filter(|node| node.is_local()) else {
            return;
        };
        let request = node.release_idle_session_hosts();
        self.rpi_hosts.saving = true;
        cx.spawn(async move |this, cx| {
            let report = request.await.ok().and_then(Result::ok);
            let _ = this.update(cx, |shell, cx| {
                shell.rpi_hosts.saving = false;
                let (notice, error) = match &report {
                    Some(report) if report.blocked.is_empty() => (shell.tr("空闲会话已应用新设置。", "The new settings were applied to idle conversations."), false),
                    Some(_) => (shell.tr("部分会话仍在使用，新设置会在下次打开时生效。", "Some conversations are still in use and will pick up the settings when reopened."), false),
                    None => (shell.tr("设置已保存。无法重启已有会话。", "The settings were saved. Existing conversations could not be restarted."), true),
                };
                shell.rpi_hosts.notice = Some((notice.to_owned(), error));
                if report.is_some_and(|report| shell.session.is_some_and(|index| {
                    shell.snapshot.sessions.get(index).is_some_and(|row| report.released.contains(&row.id))
                })) {
                    shell.rebind_session(cx);
                }
                shell.read_rpi_host_preferences(cx);
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    /// Recreates the inline session-limit inputs from the on-disk preferences.
    /// Called whenever the Agents section becomes visible.
    pub(super) fn refresh_agent_host_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(prefs) = host_mode::read_preferences() else {
            return;
        };
        let panel = &mut self.rpi_hosts;
        panel.preferences = Some(prefs.clone());
        panel.max_input = Some(
            cx.new(|cx| InputState::new(window, cx).default_value(prefs.max_agents.to_string())),
        );
        panel.idle_input = Some(cx.new(|cx| {
            InputState::new(window, cx).default_value(prefs.idle_timeout_seconds.to_string())
        }));
        cx.notify();
    }

    fn save_rpi_host_limits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut prefs) = self.rpi_hosts.preferences.clone() else {
            return;
        };
        let (Some(max_input), Some(idle_input)) =
            (&self.rpi_hosts.max_input, &self.rpi_hosts.idle_input)
        else {
            return;
        };
        let max = max_input.read(cx).value();
        let idle = idle_input.read(cx).value();
        let Some((max_agents, idle_timeout_seconds)) = parse_host_limits(&max, &idle) else {
            self.rpi_hosts.notice = Some((
                self.tr(
                    "请输入有效的最大数量和闲置超时秒数。",
                    "Enter a valid session limit and idle timeout in seconds.",
                )
                .to_owned(),
                true,
            ));
            cx.notify();
            return;
        };
        prefs.max_agents = max_agents;
        prefs.idle_timeout_seconds = idle_timeout_seconds;
        self.save_host_preferences(prefs, window, cx);
    }

    pub(super) fn rpi_host_limits_control(&self, cx: &Context<Self>) -> Div {
        let panel = &self.rpi_hosts;
        let palette = self.palette;
        let ready = cfg!(unix)
            && panel.preferences.is_some()
            && !panel.reading
            && !panel.saving
            && panel.max_input.is_some()
            && panel.idle_input.is_some();
        let field = |label: &str, input: &Option<Entity<InputState>>| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(self.text(label.to_owned(), 12.0, palette.muted))
                .child(div().w(px(64.)).child(input.as_ref().map_or_else(
                    || self.text("—", 12.0, palette.muted).into_any_element(),
                    |input| Input::new(input).disabled(!ready).into_any_element(),
                )))
        };
        div()
            .debug_selector(|| "settings-rpi-host-row".into())
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(field(
                        self.tr("最大会话数", "Max conversations"),
                        &panel.max_input,
                    ))
                    .child(field(
                        self.tr("闲置超时（秒）", "Idle timeout (s)"),
                        &panel.idle_input,
                    ))
                    .child(
                        self.setting_choice("rpi-host-save", self.tr("保存", "Save"), false)
                            .debug_selector(|| "rpi-host-save".into())
                            .tab_stop(ready)
                            .when(!ready, |button| button.opacity(0.55).cursor_default())
                            .when(ready, |button| {
                                button.on_click(cx.listener(|shell, _, window, cx| {
                                    shell.save_rpi_host_limits(window, cx)
                                }))
                            }),
                    ),
            )
            .when(!cfg!(unix) || panel.supported == Some(false), |body| {
                body.child(self.text(
                    if cfg!(unix) {
                        self.tr(
                            "当前 rpi 版本暂不支持 ParaPi Host 模式。",
                            "This rpi version does not yet support ParaPi Host mode.",
                        )
                    } else {
                        self.tr(
                            "Host 模式目前支持 macOS 和 Linux。",
                            "Host mode is available on macOS and Linux.",
                        )
                    },
                    12.0,
                    palette.muted,
                ))
            })
            .when_some(panel.notice.as_ref(), |body, (notice, error)| {
                body.child(self.text(
                    notice.clone(),
                    12.0,
                    if *error {
                        palette.danger
                    } else {
                        palette.muted
                    },
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::parse_host_limits;

    #[test]
    fn host_limits_parse_valid_numbers() {
        assert_eq!(parse_host_limits("12", "90"), Some((12, 90)));
        assert_eq!(parse_host_limits(" 256 ", " 0 "), Some((256, 0)));
        assert_eq!(parse_host_limits("1", "4294967295"), Some((1, u32::MAX)));
    }

    #[test]
    fn host_limits_reject_invalid_numbers() {
        assert_eq!(parse_host_limits("", "90"), None);
        assert_eq!(parse_host_limits("12", "x"), None);
        assert_eq!(parse_host_limits("0x10", "90"), None);
        assert_eq!(parse_host_limits("-1", "90"), None);
        assert_eq!(parse_host_limits("1.5", "90"), None);
    }

    #[test]
    fn host_limits_only_guard_the_numeric_shape() {
        // Out-of-range values such as 257 or 0 parse fine here; the range
        // check (1..=256) happens later in Preferences::validate on save.
        assert_eq!(parse_host_limits("257", "90"), Some((257, 90)));
        assert_eq!(parse_host_limits("0", "90"), Some((0, 90)));
    }
}
