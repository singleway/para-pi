//! Settings that depend on an extension installed on the execution node.
use super::{Destination, Entry, Field, Section, SettingsRow, Shell};
use crate::shell::feature_entries::{GOAL_PACKAGE, Installation};
use gpui::{ClipboardItem, Context, Div, FontWeight, div, prelude::*, px};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::shell) enum Integration {
    Goal,
    Mcp,
    Chat,
}

impl Integration {
    pub(super) fn package(self) -> &'static str {
        match self {
            Self::Goal => GOAL_PACKAGE,
            Self::Mcp => "rpi-mcp-adapter",
            Self::Chat => "rpi-im-message",
        }
    }

    fn guide(self) -> &'static str {
        match self {
            Self::Goal => "PARA_PI_GOAL_GUIDE_URL",
            Self::Mcp => "PARA_PI_MCP_GUIDE_URL",
            Self::Chat => "PARA_PI_CHAT_GUIDE_URL",
        }
    }

    pub(super) fn destination(self) -> Destination {
        let (section, field) = match self {
            Self::Goal => (Section::General, Some(Field::GoalShortcut)),
            Self::Mcp => (Section::DesktopTools, Some(Field::McpServers)),
            Self::Chat => (Section::ChatIntegrations, None),
        };
        Destination { section, field }
    }
}

impl Shell {
    pub(in crate::shell) fn guided_review_visible(&self, name: &str) -> bool {
        self.settings.open
            && self.settings.section == Section::ResourceCatalog
            && self
                .settings
                .install_for
                .is_some_and(|integration| integration.package() == name)
            && !self.settings.browse
            && self.search.buffer.text.trim().is_empty()
    }

    // A direct setup request must work even when the optional rail icon is hidden.
    fn show_goal_guide(&self) -> bool {
        self.preferences.entries.shows(Entry::Goal)
            || self.settings.target == Some(Field::GoalShortcut)
    }

    pub(in crate::shell) fn integration_page_open(&self) -> bool {
        self.goal_dialog_open()
            || self.settings.open
                && (self.mcp_selected()
                    || self.settings.section == Section::ChatIntegrations
                    || (self.settings.section == Section::General && self.show_goal_guide()))
    }

    pub(super) fn mcp_selected(&self) -> bool {
        self.settings.section == Section::DesktopTools
            && self.settings.target == Some(Field::McpServers)
    }

    // Only open local configuration files when visiting their corresponding page.
    pub(super) fn read_integration_settings(&mut self, cx: &mut Context<Self>) -> bool {
        match self.settings.section {
            Section::General if self.show_goal_guide() => self.read_resource_catalog(cx),
            Section::Agents => {
                self.read_rpi_host_preferences(cx);
            }
            Section::DesktopTools if self.mcp_selected() => {
                self.read_resource_catalog(cx);
                self.read_mcp_config(cx);
            }
            Section::ChatIntegrations => self.read_chat_integrations(cx),
            _ => return false,
        }
        true
    }

    pub(super) fn quick_entry_settings(&self, cx: &Context<Self>) -> Vec<SettingsRow> {
        let mut rows = vec![self.settings_heading(self.tr("快捷入口", "Quick Access"), true)];
        for (entry, field) in [
            (Entry::Goal, Field::GoalShortcut),
            (Entry::Git, Field::GitShortcut),
            (Entry::Collaboration, Field::CollaborationShortcut),
        ] {
            let visible = self.preferences.entries.shows(entry);
            let action = match entry {
                Entry::Goal => Some(self.tr("打开目标", "Open goals")),
                Entry::Git if self.git_plugin_available() => {
                    Some(self.tr("查看变更", "View changes"))
                }
                Entry::Collaboration => Some(self.tr("打开协同", "Open collaboration")),
                _ => None,
            };
            let switch = self
                .setting_switch(entry.key(), visible)
                .on_click(cx.listener(move |shell, _, _, cx| {
                    shell.preferences.entries.toggle(entry);
                    shell.save_device_preferences();
                    if shell.device_preferences_save_failed() {
                        shell.preferences.entries.toggle(entry);
                    } else if entry == Entry::Git {
                        shell.reset_project_files(cx);
                    } else if entry == Entry::Goal && !shell.preferences.entries.shows(entry) {
                        shell.settings.target = None;
                    } else if entry == Entry::Goal {
                        shell.settings.target = Some(field);
                        shell.settings.reveal = true;
                        shell.read_resource_catalog(cx);
                    }
                    cx.notify();
                }));
            let controls = div()
                .flex()
                .items_center()
                .gap_2()
                .when_some(
                    action.filter(|_| {
                        visible || entry == Entry::Goal || entry == Entry::Collaboration
                    }),
                    |row, label| {
                        row.child(
                            self.setting_choice(("open-quick", entry as usize), label, false)
                                .debug_selector(move || format!("quick-open-{}", entry.key()))
                                .on_click(cx.listener(move |shell, _, window, cx| {
                                    if entry == Entry::Git && !shell.git_plugin_available() {
                                        return;
                                    }
                                    if entry == Entry::Collaboration {
                                        shell.select_settings_destination(
                                            Destination {
                                                section: Section::Collaboration,
                                                field: None,
                                            },
                                            window,
                                            cx,
                                        );
                                        return;
                                    }
                                    shell.close_settings(window, cx);
                                    match entry {
                                        Entry::Goal => shell.open_goal_dialog(window, cx),
                                        Entry::Git => shell.open_git_shortcut(window, cx),
                                        _ => (),
                                    }
                                })),
                        )
                    },
                )
                .child(switch);
            let mut row = self.settings_row(field, controls);
            if entry == Entry::Goal && self.show_goal_guide() {
                // Reveal the switch and its installation actions as one scroll target.
                row.1 = div()
                    .child(row.1)
                    .children(
                        self.extension_guide(Integration::Goal, cx)
                            .map(|guide| guide.mb_3()),
                    )
                    .into_any_element();
            }
            rows.push(row);
        }
        rows
    }

    pub(super) fn tools_settings(&self, width: f32, cx: &mut Context<Self>) -> Vec<SettingsRow> {
        let mcp = self.mcp_selected();
        let tabs = div()
            .flex()
            .gap_2()
            .mb_3()
            .child(
                self.setting_choice("tools-desktop", self.tr("桌面工具", "Desktop Tools"), !mcp)
                    .when(self.mcp_settings.editing(), |button| {
                        button.opacity(0.5).tab_stop(false).cursor_default()
                    })
                    .when(mcp && !self.mcp_settings.editing(), |button| {
                        button.on_click(cx.listener(|shell, _, window, cx| {
                            shell.select_settings_destination(
                                Destination {
                                    section: Section::DesktopTools,
                                    field: None,
                                },
                                window,
                                cx,
                            );
                        }))
                    }),
            )
            .child(
                self.setting_choice(
                    "tools-mcp",
                    Field::McpServers.label(self.preferences.locale),
                    mcp,
                )
                .debug_selector(|| "tools-mcp".into())
                .when(!mcp, |button| {
                    button.on_click(cx.listener(|shell, _, window, cx| {
                        shell.select_settings_destination(
                            Integration::Mcp.destination(),
                            window,
                            cx,
                        );
                    }))
                }),
            );
        let mut rows = vec![SettingsRow(
            Some(Field::McpServers),
            tabs.into_any_element(),
        )];
        if mcp {
            rows.push(SettingsRow(
                None,
                self.mcp_feature_settings(cx).into_any_element(),
            ));
        } else {
            rows.extend(self.desktop_tool_rows(width, cx));
        }
        rows
    }

    fn integration_active(&self, integration: Integration) -> bool {
        match integration {
            Integration::Goal => self.has_extension_command("goal"),
            Integration::Mcp => self.composer.config.observed.as_ref().is_some_and(|state| {
                state
                    .runtime
                    .active_tools
                    .iter()
                    .any(|tool| tool == "mcp_list")
            }),
            Integration::Chat => false,
        }
    }

    fn review_extension_setup(
        &mut self,
        integration: Integration,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let package = integration.package();
        if self.extension_installation(package) != Some(Installation::Missing)
            || self.integration_active(integration)
            || self.extension_downloading(package)
        {
            return;
        }
        if integration == Integration::Goal && self.goal_dialog_open() {
            self.close_goal_dialog(window, cx);
            if !self.navigation_keyboard_enabled() || self.composer_is_marked() {
                return;
            }
            self.settings.install_for = Some(integration);
            self.settings.return_to_goal = true;
            self.open_resource_catalog_settings(window, cx);
        } else if self.settings.open {
            self.settings.install_for = Some(integration);
            self.select_settings_destination(
                Destination {
                    section: Section::ResourceCatalog,
                    field: None,
                },
                window,
                cx,
            );
        }
    }

    pub(in crate::shell) fn extension_guide(
        &self,
        integration: Integration,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let package = integration.package();
        if self.extension_downloading(package) {
            return self.extension_download_progress(package, cx);
        }
        if self.integration_active(integration) {
            return None;
        }
        let installation = self.extension_installation(package);
        let installed = installation == Some(Installation::Installed);
        let missing = installation == Some(Installation::Missing);
        let from_goal = integration == Integration::Goal && self.goal_dialog_open();
        let install_label = if integration == Integration::Goal {
            self.tr("安装 rpi-goal", "Install rpi-goal")
        } else {
            self.tr("安装扩展", "Install Extension")
        };
        let palette = self.palette;
        let guidance = match (integration, installed) {
                (Integration::Goal, false) => self.tr("目标模式需要 rpi-goal。请先核对扩展来源和安装范围，再点击「信任并安装」。", "Goal mode requires rpi-goal. Review the source and scope before choosing Trust and Install."),
                (Integration::Mcp, false) => self.tr("可先添加服务器。要在 RPI 会话中调用工具，请先安装 MCP 扩展。", "You can add servers now. Install the MCP extension before using their tools in RPI."),
                (Integration::Chat, false) => self.tr("可先填写机器人配置。建议在运行机器人的电脑上选择「节点全局」安装，方便从任意目录启动。", "You can set up profiles now. Install globally on the bot computer to start it from any directory."),
                (Integration::Goal, true) => self.tr("已安装 rpi-goal。请在「资源配置」中启用它，然后新建 RPI 对话。", "Enable rpi-goal in Resource Configuration, then start a new RPI chat."),
                (Integration::Mcp, true) => self.tr("添加服务器后，在「资源配置」启用扩展。新建 RPI 会话，用 mcp_list 检查可用工具。", "Add a server, enable the extension in Resource Configuration, then use mcp_list in a new RPI chat."),
                (Integration::Chat, true) => self.tr("保存机器人配置后，复制启动命令并在本机终端运行。仅安装扩展不会启动机器人。", "After saving a profile, copy and run its start command in a local terminal. Installation alone does not start the bot."),
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(palette.line)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            self.text(package, 14.0, palette.text)
                                .font_weight(FontWeight::MEDIUM),
                        )
                        .child(self.text(
                            self.extension_status(package),
                            12.0,
                            if installed {
                                palette.success
                            } else {
                                palette.muted
                            },
                        )),
                )
                .when(installed || missing, |card| {
                    card.child(self.text(guidance, 13.0, palette.muted))
                })
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .when(missing, |row| {
                            row.child(
                                self.dialog_button(
                                    "integration-install",
                                    install_label,
                                    true,
                                    true,
                                )
                                .h(self.settings_choice_height())
                                .text_size(px(13.))
                                .tab_index(0)
                                .debug_selector(move || format!("integration-install-{package}"))
                                .on_click(cx.listener(
                                    move |shell, _, window, cx| {
                                        shell.review_extension_setup(integration, window, cx);
                                    },
                                )),
                            )
                        })
                        .when(missing, |row| {
                            row.child(
                                self.setting_choice(
                                    "integration-copy",
                                    self.tr("复制安装命令", "Copy Install Command"),
                                    false,
                                )
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(format!(
                                        "rpi install {package}"
                                    )))
                                }),
                            )
                        })
                        .when(installed && integration != Integration::Chat, |row| {
                            row.child(
                                self.setting_choice(
                                    "integration-enable",
                                    self.tr("资源配置", "Resource Configuration"),
                                    false,
                                )
                                .debug_selector(move || format!("integration-enable-{package}"))
                                .on_click(cx.listener(
                                    move |shell, _, window, cx| {
                                        if from_goal {
                                            if shell.integration_active(integration)
                                                || shell.extension_installation(package)
                                                    != Some(Installation::Installed)
                                                || !shell.close_goal_dialog(window, cx)
                                            {
                                                return;
                                            }
                                            if let Some(index) = shell.project.filter(|i| {
                                                shell
                                                    .snapshot
                                                    .projects
                                                    .get(*i)
                                                    .is_some_and(|p| !p.removed)
                                            }) {
                                                shell.open_project_resource_configuration(
                                                    index, window, cx,
                                                );
                                                return;
                                            }
                                        }
                                        shell.open_project_resource_settings(window, cx)
                                    },
                                )),
                            )
                        })
                        .child(
                            self.setting_choice(
                                "integration-docs",
                                self.tr("使用说明", "Guide"),
                                false,
                            )
                            .on_click(self.configured_link_action(integration.guide())),
                        )
                        .when(self.node.is_some(), |row| {
                            row.child(
                                self.setting_choice(
                                    "integration-refresh",
                                    self.tr("重新检测", "Recheck"),
                                    false,
                                )
                                .on_click(cx.listener(
                                    move |shell, _, _, cx| {
                                        if from_goal {
                                            shell.recheck_goal_setup(cx);
                                        } else {
                                            shell.read_integration_settings(cx);
                                        }
                                    },
                                )),
                            )
                        }),
                ),
        )
    }

    pub(in crate::shell) fn extension_return_link(&self, cx: &Context<Self>) -> Option<Div> {
        let integration = self.settings.install_for?;
        let label = match integration {
            Integration::Goal => self.tr("返回目标模式", "Back to Goal Mode"),
            Integration::Mcp => self.tr("返回 MCP 服务器", "Back to MCP Servers"),
            Integration::Chat => self.tr("返回聊天机器人", "Back to Chatbots"),
        };
        Some(
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_2()
                .mb_3()
                .child(
                    self.setting_choice("integration-return", label, false)
                        .debug_selector(|| "integration-return".into())
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            if integration == Integration::Goal && shell.settings.return_to_goal {
                                shell.close_settings(window, cx);
                                if !shell.settings.open {
                                    shell.open_goal_dialog(window, cx);
                                }
                                return;
                            }
                            shell.select_settings_destination(
                                integration.destination(),
                                window,
                                cx,
                            );
                        })),
                )
                .child(self.text(
                    format!(
                        "{} · {}",
                        integration.package(),
                        self.tr(
                            "返回后自动检测安装状态",
                            "Installation is checked on return"
                        )
                    ),
                    12.0,
                    self.palette.muted,
                )),
        )
    }
}
