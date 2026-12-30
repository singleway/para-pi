use std::{collections::BTreeMap, time::Duration};

use gpui::{Context, FocusHandle, Pixels, Point, Window, anchored, div, point, prelude::*, px};
use serde::{Deserialize, Serialize};
use work_core::api::{NavigationIcon, NavigationIcons, PackageAppearance};

use super::{Shell, icon};
use crate::data::{ProjectItem, SessionItem};

#[derive(Clone, Copy)]
pub(in crate::shell) enum IconTarget {
    Project,
    Session,
}

impl IconTarget {
    fn icon(self, icons: NavigationIcons) -> Option<NavigationIcon> {
        match self {
            Self::Project => icons.project,
            Self::Session => icons.session,
        }
    }

    fn automatic(self, package: Option<&PackageAppearance>) -> NavigationIcon {
        package
            .and_then(|p| self.icon(p.icons))
            .unwrap_or_else(|| self.default_icon())
    }

    fn default_icon(self) -> NavigationIcon {
        match self {
            Self::Project => NavigationIcon::Folder,
            Self::Session => NavigationIcon::MessageCircle,
        }
    }
}

type NodeIcons = BTreeMap<String, NavigationIcon>;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct IconPreferences {
    projects: NodeIcons,
    sessions: NodeIcons,
}

impl IconPreferences {
    fn key(node: &str, id: &str) -> String {
        format!("{}:{node}{id}", node.len())
    }

    fn icons(&self, target: IconTarget) -> &NodeIcons {
        match target {
            IconTarget::Project => &self.projects,
            IconTarget::Session => &self.sessions,
        }
    }

    fn get(&self, target: IconTarget, node: &str, id: &str) -> Option<NavigationIcon> {
        self.icons(target).get(&Self::key(node, id)).copied()
    }

    fn resolve(
        &self,
        target: IconTarget,
        node: &str,
        id: &str,
        package: Option<&PackageAppearance>,
    ) -> (NavigationIcon, bool) {
        match self.get(target, node, id) {
            Some(icon) => (icon, true),
            None => (target.automatic(package), false),
        }
    }

    fn set(&mut self, target: IconTarget, node: &str, id: &str, value: Option<NavigationIcon>) {
        let icons = match target {
            IconTarget::Project => &mut self.projects,
            IconTarget::Session => &mut self.sessions,
        };
        let key = Self::key(node, id);
        if let Some(value) = value {
            icons.insert(key, value);
        } else {
            icons.remove(&key);
        }
    }
}

const CHOICES: &[(NavigationIcon, &str, &str, &str)] = &[
    (NavigationIcon::Folder, "folder", "文件夹", "Folder"),
    (
        NavigationIcon::MessageCircle,
        "message-circle",
        "对话",
        "Conversation",
    ),
    (NavigationIcon::Blocks, "blocks", "扩展", "Extension"),
    (NavigationIcon::CodeXml, "code-xml", "代码", "Code"),
    (NavigationIcon::Database, "database", "数据", "Data"),
    (NavigationIcon::FileText, "file-text", "文档", "Document"),
    (NavigationIcon::GitBranch, "git-branch", "分支", "Branch"),
    (NavigationIcon::Globe, "globe", "网络", "Web"),
    (NavigationIcon::Goal, "goal", "目标", "Goal"),
    (NavigationIcon::ListChecks, "list-checks", "任务", "Tasks"),
    (NavigationIcon::Terminal, "terminal", "终端", "Terminal"),
    (NavigationIcon::Layers, "layers", "图层", "Layers"),
];

fn shape(value: NavigationIcon) -> &'static str {
    CHOICES
        .iter()
        .find(|choice| choice.0 == value)
        .map_or("folder", |choice| choice.1)
}

pub(super) struct IconMenu {
    target: IconTarget,
    node: String,
    id: String,
    anchor: Point<Pixels>,
    trigger: Option<FocusHandle>,
    scope: FocusHandle,
    first: FocusHandle,
}

impl Shell {
    pub(in crate::shell) fn resource_icon_preview(
        &self,
        target: IconTarget,
        id: &str,
        package: Option<&PackageAppearance>,
    ) -> (&'static str, bool) {
        let (value, manual) = self.preferences.navigation.icons.resolve(
            target,
            &self.navigation_node_key(),
            id,
            package,
        );
        (shape(value), manual)
    }

    pub(in crate::shell) fn project_icon(&self, project: &ProjectItem) -> &'static str {
        self.resource_icon_preview(
            IconTarget::Project,
            &project.id,
            project.package_appearance.as_ref(),
        )
        .0
    }

    pub(in crate::shell) fn session_icon(&self, session: &SessionItem) -> &'static str {
        self.resource_icon_preview(
            IconTarget::Session,
            &session.id,
            session.package_appearance.as_ref(),
        )
        .0
    }

    pub(in crate::shell) fn open_navigation_icon_menu(
        &mut self,
        target: IconTarget,
        id: String,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first = cx.focus_handle().tab_stop(true);
        let trigger = window.focused(cx);
        first.focus(window);
        self.navigation.icon_menu = Some(IconMenu {
            target,
            node: self.navigation_node_key(),
            id,
            anchor,
            trigger,
            scope: cx.focus_handle(),
            first,
        });
        cx.notify();
    }

    pub(in crate::shell) fn dismiss_navigation_icon_menu(&mut self, window: &mut Window) -> bool {
        let Some(menu) = self.navigation.icon_menu.take() else {
            return false;
        };
        if let Some(trigger) = menu.trigger {
            trigger.focus(window);
        }
        true
    }

    fn icon_menu_appearance<'a>(
        &'a self,
        menu: &IconMenu,
    ) -> Option<Option<&'a PackageAppearance>> {
        if menu.node != self.navigation_node_key() {
            return None;
        }
        match menu.target {
            IconTarget::Project => self
                .snapshot
                .projects
                .iter()
                .find(|item| item.id == menu.id && !item.removed)
                .map(|item| item.package_appearance.as_ref()),
            IconTarget::Session => self
                .snapshot
                .sessions
                .iter()
                .find(|item| item.id == menu.id && item.visible())
                .map(|item| item.package_appearance.as_ref()),
        }
    }

    fn save_navigation_icon(
        &mut self,
        value: Option<NavigationIcon>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.navigation.icon_menu.as_ref() else {
            return;
        };
        if self.icon_menu_appearance(menu).is_none() {
            self.dismiss_navigation_icon_menu(window);
            cx.notify();
            return;
        }
        let (target, node, id) = (menu.target, menu.node.clone(), menu.id.clone());
        let previous = self.preferences.navigation.icons.get(target, &node, &id);
        self.dismiss_navigation_icon_menu(window);
        if previous != value {
            self.preferences
                .navigation
                .icons
                .set(target, &node, &id, value);
            self.save_device_preferences();
            if self.device_preferences_save_failed() {
                self.preferences
                    .navigation
                    .icons
                    .set(target, &node, &id, previous);
                self.show_workbench_notice(
                    self.tr("无法保存图标。", "Could not save the icon."),
                    Duration::from_secs(3),
                    cx,
                );
            }
        }
        cx.notify();
    }

    pub(in crate::shell) fn navigation_icon_menu(
        &self,
        cx: &Context<Self>,
    ) -> Option<gpui::Anchored> {
        let menu = self.navigation.icon_menu.as_ref()?;
        let package = self.icon_menu_appearance(menu)?;
        let selected = self
            .preferences
            .navigation
            .icons
            .get(menu.target, &menu.node, &menu.id);
        let automatic = menu.target.automatic(package);
        let palette = self.palette;
        let popup = div()
            .id("navigation-icon-menu")
            .track_focus(&menu.scope)
            .map(|popup| super::super::project_management::trap_dialog_focus(popup, &menu.scope))
            .w(px(230.0))
            .p_1()
            .map(|panel| palette.menu_surface(panel))
            .occlude()
            .on_mouse_down_out(cx.listener(|shell, _, window, cx| {
                if shell.dismiss_navigation_icon_menu(window) {
                    cx.notify();
                }
            }))
            .child(
                self.selectable_button("automatic-navigation-icon", selected.is_none())
                    .w_full()
                    .gap_2()
                    .justify_start()
                    .track_focus(&menu.first)
                    .child(icon(shape(automatic), 16.0, palette.muted))
                    .child(
                        self.text(
                            self.tr("跟随主包图标", "Follow Package Icon"),
                            13.0,
                            palette.text,
                        )
                        .flex_1(),
                    )
                    .when(selected.is_none(), |button| {
                        button.child(icon("check", 14.0, palette.muted))
                    })
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.save_navigation_icon(None, window, cx)
                    })),
            )
            .children(CHOICES.chunks(6).enumerate().map(|(row, choices)| {
                div()
                    .flex()
                    .p_1()
                    .gap_1()
                    .children(choices.iter().enumerate().map(
                        |(column, &(value, glyph, zh, en))| {
                            let button = self
                                .selectable_button(
                                    ("navigation-icon-choice", row * 6 + column),
                                    selected == Some(value),
                                )
                                .w(px(32.0))
                                .px_0()
                                .child(icon(glyph, 16.0, palette.muted))
                                .tab_stop(true)
                                .on_click(cx.listener(move |shell, _, window, cx| {
                                    shell.save_navigation_icon(Some(value), window, cx)
                                }));
                            self.navigation_tooltip(button, self.tr(zh, en).to_owned())
                        },
                    ))
            }))
            .child(
                div()
                    .id("plugin-navigation-icons")
                    .max_h(px(140.0))
                    .overflow_y_scroll()
                    .children(
                        self.desktop_plugins
                            .navigation_plugins()
                            .filter_map(|plugin| {
                                let value = menu.target.icon(plugin.navigation_icons?)?;
                                Some(
                                    self.selectable_button(
                                        gpui::SharedString::from(format!(
                                            "plugin-navigation-icon-{}",
                                            plugin.id
                                        )),
                                        selected == Some(value),
                                    )
                                    .w_full()
                                    .gap_2()
                                    .justify_start()
                                    .tab_stop(true)
                                    .child(icon(shape(value), 16.0, palette.muted))
                                    .child(
                                        self.text(plugin.name.clone(), 13.0, palette.text)
                                            .truncate(),
                                    )
                                    .on_click(cx.listener(
                                        move |shell, _, window, cx| {
                                            shell.save_navigation_icon(Some(value), window, cx)
                                        },
                                    )),
                                )
                            }),
                    ),
            );
        Some(
            anchored()
                .position(menu.anchor)
                .offset(point(px(2.0), px(2.0)))
                .snap_to_window_with_margin(px(8.0))
                .child(self.motion.appear("icons-menu-enter", popup)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_corresponding_package_icon_overrides_the_builtin() {
        let appearance = PackageAppearance {
            package: "review".into(),
            icons: NavigationIcons {
                project: Some(NavigationIcon::CodeXml),
                session: None,
            },
        };
        assert_eq!(
            IconTarget::Project.automatic(Some(&appearance)),
            NavigationIcon::CodeXml
        );
        assert_eq!(
            IconTarget::Session.automatic(Some(&appearance)),
            NavigationIcon::MessageCircle
        );
        assert_eq!(IconTarget::Project.automatic(None), NavigationIcon::Folder);
        let mut prefs = IconPreferences::default();
        prefs.set(
            IconTarget::Project,
            "local",
            "p",
            Some(NavigationIcon::Globe),
        );
        assert_eq!(
            prefs.resolve(IconTarget::Project, "local", "p", Some(&appearance)),
            (NavigationIcon::Globe, true)
        );
        prefs.set(IconTarget::Project, "local", "p", None);
        assert_eq!(
            prefs.resolve(IconTarget::Project, "local", "p", Some(&appearance)),
            (NavigationIcon::CodeXml, false)
        );
    }

    #[test]
    fn navigation_icons_are_independent_per_target_and_node() {
        let mut preferences = IconPreferences::default();
        preferences.set(
            IconTarget::Project,
            "local",
            "id",
            Some(NavigationIcon::Blocks),
        );
        preferences.set(
            IconTarget::Session,
            "local",
            "id",
            Some(NavigationIcon::Terminal),
        );
        preferences.set(
            IconTarget::Project,
            "remote",
            "id",
            Some(NavigationIcon::Globe),
        );
        let mut preferences: IconPreferences =
            serde_json::from_value(serde_json::to_value(preferences).unwrap()).unwrap();
        preferences.set(IconTarget::Project, "local", "id", None);
        assert_eq!(preferences.get(IconTarget::Project, "local", "id"), None);
        assert_eq!(
            preferences.get(IconTarget::Session, "local", "id"),
            Some(NavigationIcon::Terminal)
        );
        assert_eq!(
            preferences.get(IconTarget::Project, "remote", "id"),
            Some(NavigationIcon::Globe)
        );
    }
}
