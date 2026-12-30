//! Workbench rail, title bar and welcome view.

use super::{COMPACT_NAVIGATION_WIDTH, Shell, WORKBENCH_RAIL_WIDTH, feature_entries, workbench};
use crate::icons::icon;
use gpui::{Context, Div, FontWeight, Window, WindowControlArea, div, prelude::*, px};
use std::time::Duration;
use work_core::{ConnectionState, RunPhase};
use work_plugin_api::UiSlot;

const HEADER_ACTIONS_WIDTH: f32 = 200.;
const LATENCY_LABEL_WIDTH: f32 = 58.;
const SIGNAL_BAR_HEIGHTS: [f32; 3] = [5., 9., 13.];
const SIGNAL_BAR_WIDTH: f32 = 3.;
const SIGNAL_BAR_GAP: f32 = 2.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RemoteLink {
    Offline,
    Syncing,
    Reconnecting,
    Unavailable,
    Connected(Option<Duration>),
}

impl RemoteLink {
    fn status(self, locale: super::settings::Locale) -> &'static str {
        match self {
            Self::Offline => locale.text("离线", "Offline"),
            Self::Unavailable => locale.text("会话未连接", "Not linked"),
            Self::Syncing => locale.text("同步中", "Syncing"),
            Self::Reconnecting => locale.text("重连中", "Retrying"),
            Self::Connected(_) => locale.text("已连接", "Connected"),
        }
    }

    fn reading(self) -> Option<String> {
        let Self::Connected(Some(elapsed)) = self else {
            return None;
        };
        Some(if elapsed.as_millis() == 0 {
            "<1 ms".to_owned()
        } else {
            format!("{} ms", elapsed.as_millis())
        })
    }
}

impl Shell {
    pub(super) fn rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let rail_button = |id, shape, label, active| {
            self.navigation_tooltip(
                self.navigation_control(self.icon_button(id, shape, 34.0), true)
                    .h(px(34.0))
                    .when(active, |button| button.bg(palette.selected_bg)),
                label,
            )
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .flex_none()
            .w(px(WORKBENCH_RAIL_WIDTH))
            .py(px(8.0))
            .gap(px(5.0))
            .bg(palette.titlebar)
            .child(
                rail_button(
                    "rail-conversation",
                    "terminal",
                    self.tr("对话", "Chat"),
                    false,
                )
                .on_click(cx.listener(|shell, _, window, _| {
                    shell.focus_composer(window);
                })),
            )
            .child(
                rail_button(
                    "rail-resources",
                    "blocks",
                    self.resource_entry_label(),
                    false,
                )
                .relative()
                .children(self.resource_badge())
                .on_click(cx.listener(|shell, _, window, cx| {
                    shell.open_resource_downloads(window, cx);
                })),
            )
            .when(
                self.preferences.entries.shows(feature_entries::Entry::Goal),
                |rail| {
                    rail.child(
                        rail_button(
                            "rail-goal",
                            "goal",
                            self.tr("目标模式", "Goal Mode"),
                            self.composer.goal.current.is_some(),
                        )
                        .debug_selector(|| "rail-goal".into())
                        .on_click(
                            cx.listener(|shell, _, window, cx| shell.open_goal_dialog(window, cx)),
                        ),
                    )
                },
            )
            .when(self.git_plugin_available(), |rail| {
                rail.child(
                    rail_button(
                        "rail-git",
                        "git-branch",
                        self.tr("Git 变更", "Git Changes"),
                        false,
                    )
                    .debug_selector(|| "rail-git".into())
                    .on_click(
                        cx.listener(|shell, _, window, cx| shell.open_git_shortcut(window, cx)),
                    ),
                )
            })
            .when(
                self.preferences
                    .entries
                    .shows(feature_entries::Entry::Collaboration),
                |rail| {
                    rail.child(
                        rail_button(
                            "rail-collaboration",
                            "laptop-phone",
                            self.tr("工作协同", "Collaboration"),
                            false,
                        )
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.open_collaboration_settings(window, cx)
                        })),
                    )
                },
            )
            .children(self.plugin_group("plugin-rail-actions", UiSlot::SidebarRailActions, cx))
            .child(div().flex_1())
            .child(
                rail_button("settings", "settings", self.tr("设置", "Settings"), false)
                    .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
            )
    }

    fn resource_badge(&self) -> Option<Div> {
        let palette = self.palette;
        let downloads = self.resource_download_count();
        if downloads > 0 {
            Some(
                div()
                    .absolute()
                    .top(px(-4.0))
                    .right(px(-2.0))
                    .h(px(12.0))
                    .min_w(px(12.0))
                    .px(px(3.0))
                    .rounded_full()
                    .bg(palette.info)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        self.text(downloads.to_string(), 10.0, palette.bg)
                            .line_height(px(12.0)),
                    ),
            )
        } else if self.has_new_resource_result() || self.known_resource_update().is_some() {
            Some(
                div()
                    .absolute()
                    .top(px(3.0))
                    .right(px(3.0))
                    .size(px(6.0))
                    .rounded_full()
                    .bg(palette.info),
            )
        } else {
            None
        }
    }

    pub(super) fn header(
        &self,
        window: &Window,
        width: f32,
        inspector_visible: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = self.palette;
        let compact = width <= COMPACT_NAVIGATION_WIDTH;
        let left_inset = if cfg!(target_os = "macos") {
            75.0
        } else {
            12.0
        };
        let focused = self.layout.immersive || self.layout.inspector_fullscreen;
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(38.0))
            .bg(palette.titlebar)
            .pr(px(if compact { 5.0 } else { 12.0 }))
            .pl(px(left_inset))
            .child(
                div()
                    .id("header-drag-area")
                    .absolute()
                    .left(px(left_inset))
                    .right_0()
                    .top_0()
                    .bottom_0()
                    .window_control_area(WindowControlArea::Drag)
                    // Windows handles caption double-clicks in the non-client area.
                    .when(!cfg!(target_os = "windows"), |area| {
                        area.on_click(|event, window, _| {
                            if event.click_count() == 2 && !window.is_fullscreen() {
                                window.zoom_window();
                            }
                        })
                    }),
            )
            .child(self.header_navigation(compact, focused, cx))
            .child(self.header_title(window, width, focused, left_inset, cx))
            .child(self.header_actions(inspector_visible, focused, compact, cx))
    }

    fn header_navigation(&self, compact: bool, focused: bool, cx: &mut Context<Self>) -> Div {
        div()
            .occlude()
            .flex()
            .items_center()
            .gap(px(2.0))
            .children(
                [
                    (
                        false,
                        "session-back",
                        "history-back",
                        self.history_target(false).is_some(),
                    ),
                    (
                        true,
                        "session-forward",
                        "history-forward",
                        self.history_target(true).is_some(),
                    ),
                ]
                .into_iter()
                .filter(|_| !compact && !focused)
                .map(|(forward, id, shape, enabled)| {
                    self.navigation_tooltip(
                        self.navigation_control(self.icon_button(id, shape, 26.0), enabled)
                            .h(px(26.0))
                            .when(!enabled, |button| button.opacity(0.35).cursor_default())
                            .when(enabled, |button| {
                                button.on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.step_history(forward, cx)
                                    }),
                                )
                            }),
                        if forward {
                            self.tr("前进", "Forward")
                        } else {
                            self.tr("后退", "Back")
                        },
                    )
                }),
            )
            .when(!focused, |left| {
                left.child(
                    self.navigation_tooltip(
                        self.navigation_control(
                            self.icon_button("navigation", "panel-left", 28.0),
                            true,
                        )
                        .track_focus(&self.navigation.toggle)
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.toggle_navigation(compact, window, cx),
                        )),
                        self.tr("切换侧栏", "Toggle Sidebar"),
                    ),
                )
            })
    }

    fn header_title(
        &self,
        window: &Window,
        width: f32,
        focused: bool,
        left_inset: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let compact = width <= COMPACT_NAVIGATION_WIDTH;
        let title_left = if focused {
            112.0
        } else {
            left_inset + if compact { 44.0 } else { 94.0 }
        };
        let title_left = (width * 0.22).max(title_left);
        let extra = if self.show_latency_label(compact) {
            LATENCY_LABEL_WIDTH
        } else {
            0.
        };
        let title_right = (width * 0.22).max(HEADER_ACTIONS_WIDTH + extra);
        let multiple_nodes = workbench::Workbench::from_window(window, cx)
            .is_some_and(|view| view.read(cx).nodes().len() > 1);
        div()
            .absolute()
            .left(px(title_left))
            .right(px(title_right))
            .top_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .min_w(px(0.0))
            .gap_1()
            .when_some(
                self.session
                    .and_then(|index| self.snapshot.sessions.get(index))
                    .map(|session| self.session_icon(session))
                    .or_else(|| {
                        self.project
                            .and_then(|index| self.snapshot.projects.get(index))
                            .map(|project| self.project_icon(project))
                    })
                    .filter(|shape| !matches!(*shape, "folder" | "message-circle")),
                |title, shape| title.child(icon(shape, 14.0, palette.muted)),
            )
            // Reserve room for the icon and conversation/plugin menus.
            .child(self.header_location(width - title_left - title_right - 90., multiple_nodes))
            .when(self.node.is_some() && self.session.is_some(), |header| {
                header.child(div().occlude().child(self.session_actions_button(cx)))
            })
            .children(self.plugin_group("plugin-header", UiSlot::HeaderActions, cx))
            .children(self.plugin_view_menu(cx))
    }

    fn show_latency_label(&self, compact: bool) -> bool {
        !compact && self.node.as_ref().is_some_and(|node| !node.is_local())
    }

    fn remote_link(&self) -> RemoteLink {
        if !self.remote_online() {
            return RemoteLink::Offline;
        }
        if self.session.is_none() {
            return RemoteLink::Connected(self.remote_probe_latency());
        }
        if self.runtime.load_error.is_some() {
            return RemoteLink::Unavailable;
        }
        match self
            .runtime
            .frame
            .as_ref()
            .map(|frame| &frame.projection.connection)
        {
            Some(ConnectionState::Online) => RemoteLink::Connected(self.runtime.latency),
            Some(ConnectionState::Reconnecting | ConnectionState::Offline) => {
                RemoteLink::Reconnecting
            }
            Some(ConnectionState::Resyncing) | None => RemoteLink::Syncing,
        }
    }

    fn header_node(&self, compact: bool) -> gpui::Stateful<Div> {
        let button = self
            .button("header-node", "")
            .px_0()
            .debug_selector(|| "header-node".into());
        let label = self.navigation_node_status_tooltip(&self.navigation_node_label());
        if self.node.as_ref().is_none_or(|node| node.is_local()) {
            return self.navigation_tooltip(
                button
                    .w(Self::COMPACT_ICON_SIZE)
                    .child(self.navigation_node_icon(16.)),
                label,
            );
        }
        let link = self.remote_link();
        let status = link.status(self.preferences.locale);
        let color = match link {
            RemoteLink::Offline | RemoteLink::Unavailable => self.palette.danger,
            RemoteLink::Syncing => self.palette.info,
            RemoteLink::Reconnecting => self.palette.warning,
            RemoteLink::Connected(_) => self.palette.success,
        };
        let reading = link.reading();
        let detail = if self.session.is_some() {
            self.tr("实时连接往返延迟", "Live connection round trip")
        } else {
            self.tr("节点健康检查耗时", "Node health check time")
        };
        let tip = match link {
            RemoteLink::Connected(_) => format!(
                "{label} · {detail} {}",
                reading
                    .as_deref()
                    .unwrap_or_else(|| self.tr("暂无读数", "No reading yet"))
            ),
            RemoteLink::Offline => label,
            _ => format!("{label} · {status}"),
        };
        let signal = if matches!(link, RemoteLink::Offline | RemoteLink::Unavailable) {
            div().child(icon("circle-alert", 15., color))
        } else {
            div()
                .flex()
                .flex_none()
                .items_end()
                .gap(px(SIGNAL_BAR_GAP))
                .children(SIGNAL_BAR_HEIGHTS.map(|height| {
                    div()
                        .rounded_full()
                        .w(px(SIGNAL_BAR_WIDTH))
                        .h(px(height))
                        .bg(color)
                }))
        };
        let button = button.child(signal);
        let button = if compact {
            button.w(Self::COMPACT_ICON_SIZE)
        } else {
            button
                .w(Self::COMPACT_ICON_SIZE + px(LATENCY_LABEL_WIDTH))
                .gap_1()
                .child(
                    self.text(
                        reading.unwrap_or_else(|| status.to_owned()),
                        11.,
                        self.palette.muted,
                    )
                    .min_w_0()
                    .truncate(),
                )
        };
        self.navigation_tooltip(button, tip)
    }

    fn header_actions(
        &self,
        inspector_visible: bool,
        focused: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let immersive = self.layout.immersive;
        let show_history = self.transcript_search_visible();
        div()
            .occlude()
            .flex()
            .items_center()
            .gap(px(4.0))
            .when(self.node.is_some(), |actions| {
                actions.child(
                    self.navigation_control(self.header_node(compact), true)
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.open_collaboration_settings(window, cx);
                        })),
                )
            })
            .when(
                self.session.is_some() && !self.layout.inspector_fullscreen,
                |actions| {
                    actions.child(
                        self.navigation_tooltip(
                            self.navigation_control(
                                self.icon_button(
                                    "header-immersive",
                                    if immersive { "minimize" } else { "maximize" },
                                    28.0,
                                ),
                                true,
                            )
                            .track_focus(
                                &self
                                    .layout
                                    .immersive_toggle
                                    .clone()
                                    .tab_stop(self.navigation_keyboard_enabled()),
                            )
                            .when(immersive, |button| button.bg(palette.selected_bg))
                            .on_click(cx.listener(
                                |shell, _, window, cx| shell.toggle_immersive(window, cx),
                            )),
                            if immersive {
                                self.tr("退出全屏查看", "Exit Full Screen")
                            } else {
                                self.tr("全屏查看", "Full Screen")
                            },
                        ),
                    )
                },
            )
            .when(self.session.is_some() && !focused, |actions| {
                actions.child(self.message_width_menu(cx))
            })
            .when(show_history, |actions| {
                actions.child(self.user_history_button(cx))
            })
            .when(
                !focused && self.node.is_some() && self.session.is_some() && self.project.is_some(),
                |actions| {
                    actions.child(
                        self.navigation_tooltip(
                            self.navigation_control(
                                self.icon_button("header-new-column", "columns", 28.),
                                true,
                            )
                            .on_click(cx.listener(
                                |_, _, window, cx| {
                                    workbench::Workbench::new_column(cx.entity(), window, cx);
                                },
                            )),
                            self.tr("在新分栏开始会话", "New Conversation in New Column"),
                        ),
                    )
                },
            )
            .when(!focused, |actions| {
                actions.child(
                    self.navigation_tooltip(
                        self.navigation_control(
                            self.icon_button("header-inspector", "panel-right", 28.0),
                            true,
                        )
                        .when(inspector_visible, |button| button.bg(palette.selected_bg))
                        .on_click(cx.listener(
                            move |shell, _, window, cx| {
                                if inspector_visible {
                                    shell.close_inspector_panel(window);
                                } else {
                                    shell.reveal_inspector(window);
                                }
                                cx.notify();
                            },
                        )),
                        if inspector_visible {
                            self.tr("关闭右侧边栏", "Close Right Sidebar")
                        } else {
                            self.tr("打开右侧边栏", "Open Right Sidebar")
                        },
                    ),
                )
            })
    }
}
impl Shell {
    pub(super) fn empty_workbench(&self) -> bool {
        self.node.is_some()
            && self.session.is_none()
            && self.snapshot.registered_projects().next().is_none()
    }

    pub(super) fn conversation_is_empty(&self) -> bool {
        if self.startup.is_some()
            || self.runtime.load_error.is_some()
            || self.local_node_unavailable()
            || self.transcript.search.open
            || self.transcript.user_history.browsing()
        {
            return false;
        }
        if self.session.is_none() {
            return self.project.is_some() && !self.empty_workbench();
        }
        self.session == self.transcript.session
            && self.transcript.rows.is_empty()
            && self.transcript.history.is_empty()
            && !self.creation.awaiting_bind()
            && self.runtime.frame.as_ref().is_some_and(|frame| {
                frame.projection.connection == ConnectionState::Online
                    && frame.projection.phase == RunPhase::Ready
                    && !frame.pending_resume
                    && frame.dialogs.is_empty()
                    && !frame.message_page.has_more
                    && frame.message_page.total == 0
            })
            && !self.session_controls().busy
    }

    pub(super) fn empty_workbench_view(&self, cx: &Context<Self>) -> Div {
        let available = !self.local_node_unavailable();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap_2()
            .px_4()
            .child(
                self.text(
                    self.tr("添加你的第一个项目", "Add your first project"),
                    22.0,
                    self.palette.text,
                )
                .font_weight(FontWeight::SEMIBOLD),
            )
            .child(self.text(
                self.tr(
                    "选择一个已有文件夹，开始对话。",
                    "Choose an existing folder to start a conversation.",
                ),
                13.0,
                self.palette.muted,
            ))
            .child(
                self.dialog_button(
                    "empty-add-project",
                    self.tr("添加项目", "Add Project"),
                    available,
                    true,
                )
                .mt_2()
                .h(px(34.0))
                .tab_index(0)
                .tab_stop(available && self.navigation_keyboard_enabled())
                .when(available, |button| {
                    button.on_click(
                        cx.listener(|shell, _, window, cx| shell.open_add_project(window, cx)),
                    )
                }),
            )
            .children(self.local_node_recovery_status(
                self.navigation_keyboard_enabled() && self.layout.overlay.is_none(),
                cx,
            ))
    }
}

#[cfg(test)]
mod connection_tests {
    use super::*;
    use crate::shell::settings::Locale;

    #[test]
    fn latency_uses_milliseconds_only_while_connected() {
        assert_eq!(
            RemoteLink::Connected(Some(Duration::from_micros(600)))
                .reading()
                .as_deref(),
            Some("<1 ms")
        );
        assert_eq!(
            RemoteLink::Connected(Some(Duration::from_millis(125)))
                .reading()
                .as_deref(),
            Some("125 ms")
        );
        for link in [
            RemoteLink::Offline,
            RemoteLink::Unavailable,
            RemoteLink::Reconnecting,
            RemoteLink::Syncing,
            RemoteLink::Connected(None),
        ] {
            assert!(link.reading().is_none());
            assert_ne!(link.status(Locale::ZhCn), link.status(Locale::EnUs));
        }
    }

    #[cfg(feature = "ui-tests")]
    #[gpui::test]
    fn remote_header_fits_compact_windows_and_hides_stale_readings(cx: &mut gpui::TestAppContext) {
        use crate::{
            Workbench,
            data::{Node, Snapshot},
        };
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::updates::Updates::initialize(vec![], cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Shell::new(Snapshot::fixture(), None, window.appearance(), cx));
            crate::prepare_node_view(&view, window, cx, false);
            Workbench::root(view, window, cx)
        });
        cx.update(|window, cx| {
            let view = Workbench::from_window(window, cx)
                .unwrap()
                .read(cx)
                .active();
            view.update(cx, |shell, cx| {
                shell.node = Some(Node::column_test_node());
                shell.observe_remote_health(true, shell.remote_health_revision(), cx);
                shell.runtime.latency = Some(Duration::from_millis(82));
                assert_eq!(shell.remote_link(), RemoteLink::Syncing);
                shell.runtime.load_error = Some("failed".into());
                assert_eq!(shell.remote_link(), RemoteLink::Unavailable);
                shell.observe_remote_health(false, shell.remote_health_revision(), cx);
                assert_eq!(shell.remote_link(), RemoteLink::Offline);
                shell.observe_remote_health(true, shell.remote_health_revision(), cx);
                shell.runtime.load_error = None;
                shell.preferences.locale = Locale::EnUs;
                cx.notify();
            });
        });
        for (width, expected) in [
            (1120., Shell::COMPACT_ICON_SIZE + px(LATENCY_LABEL_WIDTH)),
            (640., Shell::COMPACT_ICON_SIZE),
        ] {
            cx.simulate_resize(gpui::size(px(width), px(740.)));
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("header-node").unwrap().size.width, expected);
        }
    }
}
