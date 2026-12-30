//! Local paths for the executables launched by the node.

use gpui::{Context, div, prelude::*, px};

use super::{Destination, Field, Preferences, Section, SettingsRow, Shell, Updates};
use crate::icons::icon;
use crate::updates::HostPathStatus;
#[path = "agent_setup.rs"]
mod setup;

use work_host::managed_acp::{self, Check};

pub(in crate::shell) fn local_agents() -> impl Iterator<Item = (&'static str, &'static str)> {
    std::iter::once(("rpi", "RPI")).chain(
        managed_acp::BACKENDS
            .iter()
            .map(|spec| (spec.id, spec.name)),
    )
}

impl Preferences {
    fn custom_name<'a>(&'a self, id: &'a str) -> &'a str {
        self.agent_profiles.get(id).map_or(id, |p| p.name.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NodeStatus {
    Local,
    RemoteOnline,
    RemoteOffline,
    Disconnected,
}

fn node_status(connected: bool, is_local: bool, remote_online: bool) -> NodeStatus {
    match (connected, is_local, remote_online) {
        (true, true, _) => NodeStatus::Local,
        (true, false, true) => NodeStatus::RemoteOnline,
        (true, false, false) => NodeStatus::RemoteOffline,
        (false, _, _) => NodeStatus::Disconnected,
    }
}

fn shorten_cli_path(value: &str) -> String {
    let path = std::path::Path::new(value);
    if value.chars().count() > 32
        && let Some(parent) = path.parent().and_then(std::path::Path::file_name)
        && let Some(file) = path.file_name()
    {
        return std::path::Path::new("…")
            .join(parent)
            .join(file)
            .display()
            .to_string();
    }
    value.to_owned()
}

impl Shell {
    pub(in crate::shell) fn agent_display_name<'a>(&'a self, id: &'a str) -> &'a str {
        if let Some((_, name)) = local_agents().find(|(key, _)| *key == id) {
            return name;
        }
        if self.node.as_ref().is_none_or(crate::data::Node::is_local) {
            self.preferences.custom_name(id)
        } else {
            id
        }
    }

    pub(super) fn agent_cli_path_setting(&self, cx: &Context<Self>) -> SettingsRow {
        let palette = self.palette;
        let update = cx.global::<Updates>();
        let pending = update.staged_host();
        let path = pending
            .or(update.host_runtime.as_ref())
            .map(|host| host.path.as_path())
            .or(update.configured_host_path.as_deref())
            .map(super::host_path::display);
        let can_choose = update.can_choose_host_path();
        let display = path.as_deref().map_or_else(
            || self.tr("自动检测", "Auto-detect").to_owned(),
            shorten_cli_path,
        );
        let hint = self.tr("选择本机 RPI 可执行文件", "Choose the local RPI executable");
        let tip = path
            .as_deref()
            .map_or_else(|| hint.to_owned(), |value| format!("{value}\n{hint}"));
        let choose = self
            .setting_choice("settings-agent-cli-path", "", false)
            .debug_selector(|| "settings-agent-cli-path".into())
            .flex_1()
            .min_w_0()
            .px_2()
            .gap_2()
            .border_color(gpui::transparent_black())
            .tab_stop(can_choose)
            .child(icon("folder", 14.0, palette.muted).flex_none())
            .child(
                self.text(
                    display,
                    12.0,
                    if path.is_some() {
                        palette.text
                    } else {
                        palette.muted
                    },
                )
                .min_w_0()
                .truncate(),
            )
            .when(!can_choose, |button| button.opacity(0.6).cursor_default())
            .when(can_choose, |button| {
                button.on_click(cx.listener(|shell, _, _, cx| shell.choose_host_path(cx)))
            });
        let status = node_status(
            self.node.is_some(),
            self.node.as_ref().is_some_and(|node| node.is_local()),
            self.remote_online(),
        );
        let (label, dot) = match status {
            NodeStatus::Local => (
                self.tr("本机已连接", "Local node connected"),
                palette.success,
            ),
            NodeStatus::RemoteOnline => (
                self.tr("远程已连接", "Remote node connected"),
                palette.success,
            ),
            NodeStatus::RemoteOffline => {
                (self.tr("远程离线", "Remote node offline"), palette.danger)
            }
            NodeStatus::Disconnected => (self.tr("未连接", "Not connected"), palette.strong_line),
        };
        let status = self.navigation_tooltip(
            div()
                .id("node-status")
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .child(div().size(px(5.0)).rounded_full().bg(dot))
                .child(self.text(label, 11.0, palette.muted)),
            self.tr("节点连接状态", "Node connection status"),
        );
        let host_note = match &update.host_path_status {
            HostPathStatus::Verifying => {
                Some((self.tr("正在验证 rpi…", "Verifying rpi…"), palette.muted))
            }
            HostPathStatus::Failed(error) => Some((error.as_str(), palette.danger)),
            _ if pending.is_some() => Some((
                self.tr(
                    "RPI 路径将在下次启动本机工作台时启用。",
                    "The RPI path applies on the next local workbench start.",
                ),
                palette.muted,
            )),
            _ => None,
        };
        let remote = self.node.as_ref().is_some_and(|node| !node.is_local());
        self.settings_row(
            Field::AgentBackend,
            div()
                .debug_selector(|| "settings-agent-cli-row".into())
                .w_full()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(self.navigation_tooltip(choose, tip))
                        .child(status),
                )
                .when_some(host_note, |panel, (text, color)| {
                    panel.child(self.text(text.to_owned(), 12.0, color))
                })
                .when(remote, |panel| {
                    panel.child(self.text(
                        self.tr(
                            "远程节点使用自己的 CLI 路径。",
                            "Remote nodes use their own CLI paths.",
                        ),
                        11.0,
                        palette.muted,
                    ))
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_status_covers_every_connection_shape() {
        assert_eq!(node_status(false, false, false), NodeStatus::Disconnected);
        assert_eq!(node_status(false, true, true), NodeStatus::Disconnected);
        assert_eq!(node_status(true, true, false), NodeStatus::Local);
        assert_eq!(node_status(true, true, true), NodeStatus::Local);
        assert_eq!(node_status(true, false, true), NodeStatus::RemoteOnline);
        assert_eq!(node_status(true, false, false), NodeStatus::RemoteOffline);
    }

    #[test]
    fn short_cli_paths_stay_unchanged() {
        assert_eq!(shorten_cli_path("/usr/local/bin/rpi"), "/usr/local/bin/rpi");
        assert_eq!(shorten_cli_path("rpi"), "rpi");
        let boundary = format!("/{}rpi", "a".repeat(28));
        assert_eq!(boundary.chars().count(), 32);
        assert_eq!(shorten_cli_path(&boundary), boundary);
    }

    #[test]
    fn long_cli_paths_keep_their_tail() {
        let long = format!("/{} deeper/bin/rpi", "a".repeat(40));
        assert!(long.chars().count() > 32);
        // The separator comes from the platform Path API, so assert the
        // semantics (ellipsis prefix, surviving tail components) instead.
        let shortened = shorten_cli_path(&long);
        assert!(shortened.starts_with('…'));
        assert!(shortened.contains("bin"));
        assert!(shortened.ends_with("rpi"));
    }

    #[test]
    fn long_paths_without_a_named_parent_stay_unchanged() {
        let root = format!("/{}rpi", "a".repeat(40));
        assert_eq!(shorten_cli_path(&root), root);
    }
}
