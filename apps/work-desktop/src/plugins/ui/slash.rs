//! Slash actions are explicit user gestures. Suggestions never become callbacks.
use super::{Contribution, Shell, Surface, UiAction, UiSlot, action_icon_path};
use gpui::{Context, Window};
use work_plugin_api::TAKE_SLASH_COMMAND;

#[derive(Clone, Eq, PartialEq)]
pub(in crate::shell) struct SlashCommand {
    pub token: String,
    pub label: String,
    pub icon: &'static str,
    pub takes_args: bool,
    target: Surface,
    slot: UiSlot,
    revision: (u64, u64),
}

pub(super) struct Invocation {
    pub command: SlashCommand,
    pub args: String,
}

impl Shell {
    fn command_granted(&self, plugin: &str) -> bool {
        self.desktop_plugins
            .archives
            .records()
            .iter()
            .any(|record| {
                record.enabled
                    && record.manifest.id == plugin
                    && record.inspector_grants.contains(TAKE_SLASH_COMMAND)
            })
    }

    pub(in crate::shell) fn plugin_slash_commands(&self) -> Vec<SlashCommand> {
        let catalog = &self.desktop_plugins;
        let revision = (catalog.archives.revision, self.navigation_revision);
        let mut commands = Vec::new();
        for entry in catalog.entries(UiSlot::ComposerCommands) {
            let Contribution::Ui {
                title,
                text,
                scope,
                action: Some(action),
                icon,
                ..
            } = entry.view
            else {
                continue;
            };
            if self.plugin_binding(*scope).is_none() {
                continue;
            }
            let takes_args = matches!(action, UiAction::RunCommand { .. });
            let (target, slot) = match action {
                UiAction::OpenPanel { target } | UiAction::RunCommand { target } => {
                    if takes_args && !self.command_granted(entry.plugin) {
                        continue;
                    }
                    let Some(surface) =
                        self.resolve_panel_target(entry.plugin.into(), target.clone())
                    else {
                        continue;
                    };
                    let Some(slot) = UiSlot::PANELS
                        .iter()
                        .copied()
                        .find(|slot| self.plugin_surface(&surface, *slot).is_some())
                    else {
                        continue;
                    };
                    (surface, slot)
                }
                UiAction::OpenSettings { target } => {
                    let slot = UiSlot::SettingsSections;
                    let Some(surface) =
                        self.resolve_plugin_target(entry.plugin.into(), target.clone(), slot)
                    else {
                        continue;
                    };
                    (surface, slot)
                }
                _ => continue,
            };
            let detail = text.as_deref().unwrap_or_else(|| {
                if takes_args {
                    self.tr("执行插件命令", "Run plugin command")
                } else if slot == UiSlot::SettingsSections {
                    self.tr("打开插件设置", "Open plugin settings")
                } else {
                    self.tr("打开插件面板", "Open plugin panel")
                }
            });
            commands.push(SlashCommand {
                token: title.clone(),
                label: format!("{} · {detail}", entry.plugin),
                icon: icon.map_or("blocks", action_icon_path),
                takes_args,
                target,
                slot,
                revision,
            });
        }
        self.append_panel_shortcuts(&mut commands, revision);
        commands
    }

    // Older plugins get a navigation shortcut only. Don't displace a registered
    // command or an existing completion, including a dynamically supplied one.
    fn append_panel_shortcuts(&self, commands: &mut Vec<SlashCommand>, revision: (u64, u64)) {
        let catalog = &self.desktop_plugins;
        let mut reserved: std::collections::HashSet<_> = self
            .plugin_completions("/")
            .into_iter()
            .map(|(token, _)| token.to_ascii_lowercase())
            .collect();
        for record in catalog.archives.records() {
            for root in record
                .manifest
                .contributions
                .iter()
                .filter_map(Contribution::command_root)
            {
                reserved.insert(format!("/{root}"));
            }
        }
        for record in catalog
            .archives
            .records()
            .iter()
            .filter(|record| record.enabled)
        {
            let manifest = &record.manifest;
            let root = format!("/{}", manifest.id);
            if reserved.contains(&root)
                || manifest.contributions.iter().any(|item| {
                    matches!(
                        item,
                        Contribution::Ui {
                            slot: UiSlot::ComposerCommands,
                            ..
                        }
                    )
                })
            {
                continue;
            }
            let panels = manifest.contributions.iter().filter_map(|item| match item {
                Contribution::Ui {
                    slot, id, title, ..
                } if slot.is_panel() => Some((*slot, id, title)),
                _ => None,
            });
            let multiple = panels.clone().nth(1).is_some();
            for (slot, id, title) in panels {
                let Some(target) =
                    self.resolve_plugin_target(manifest.id.clone(), id.clone(), slot)
                else {
                    continue;
                };
                let token = if multiple {
                    format!("{root} {id}")
                } else {
                    root.clone()
                };
                if !UiSlot::valid_completion(&token, None) {
                    continue;
                }
                commands.push(SlashCommand {
                    token,
                    label: format!("{} · {title}", self.tr("打开插件", "Open plugin")),
                    icon: "blocks",
                    takes_args: false,
                    target,
                    slot,
                    revision,
                });
            }
        }
    }

    pub(in crate::shell) fn open_slash_command(
        &mut self,
        command: SlashCommand,
        args: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if command.slot == UiSlot::SettingsSections {
            self.open_plugin_settings(command.target, window, cx);
        } else {
            self.show_plugin_panel(command.target.clone(), window, cx);
            if command.takes_args {
                // This command owns a fresh inspector document. Mounting is asynchronous;
                // the approved panel pulls the invocation once after its port is ready.
                self.sync_plugin_panel(UiSlot::InspectorTabs, true, true, cx);
                if let Some(doc) = self.plugin_ui.inspector_document.as_mut() {
                    doc.slash = Some(Invocation { command, args });
                }
            }
        }
    }

    pub(super) fn take_slash_command(
        &mut self,
        token: &std::sync::Arc<()>,
    ) -> Option<serde_json::Value> {
        let doc = self.plugin_ui.document_for_mut(token)?;
        let Invocation { command, args } = doc.slash.take()?;
        if doc.surface != command.target
            || doc.slot != UiSlot::InspectorTabs
            || !self.plugin_slash_commands().contains(&command)
        {
            return None;
        }
        Some(serde_json::json!({"command":command.token,"args":args}))
    }
}

#[cfg(all(test, feature = "ui-tests"))]
mod tests {
    use super::*;
    use crate::shell::{desktop_plugins::Store, workbench::Workbench};
    use gpui::{prelude::*, px};
    use serde_json::json;

    fn catalog(grant: bool, enabled: bool) -> Store {
        let manifest: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../examples/work-plugin-commands/plugin.json"
        ))
        .unwrap();
        let approved = if grant {
            vec![TAKE_SLASH_COMMAND]
        } else {
            vec![]
        };
        Store(serde_json::from_value(json!({"records":[
            {"manifest":manifest,"enabled":enabled,"sha256":"a".repeat(64),"inspector_grants":approved},
            {"manifest":{"schemaVersion":2,"id":"timer","name":"Timer","version":"1.0.0","engines":{"work":"*"},
                "contributions":[{"type":"ui","id":"jobs","slot":"sidebar.tabs","title":"Timer","scope":"project"}]},
             "enabled":true,"sha256":"b".repeat(64)},
            {"manifest":{"schemaVersion":2,"id":"goal","name":"Test native conflict","version":"1.0.0","engines":{"work":"*"},
                "contributions":[{"type":"ui","id":"test","slot":"inspector.tabs","title":"Test","scope":"session"}]},
             "enabled":true,"sha256":"c".repeat(64)}
        ]})).unwrap())
    }

    #[gpui::test]
    fn plugin_slash_menu_opens_panels_and_keeps_tab_as_completion(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::shell::editor::bind_keys(cx);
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
                shell.desktop_plugins.set_archives(catalog(true, true));
                shell.composer.slash_catalog =
                    crate::shell::composer_commands::SessionCatalog::with_goal();
                shell
            });
            crate::prepare_node_view(&view, window, cx, false);
            Workbench::root(view, window, cx)
        });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();
        let view = cx.update(|window, cx| {
            Workbench::from_window(window, cx)
                .unwrap()
                .read(cx)
                .active()
        });
        let input = |cx: &mut gpui::VisualTestContext, value: &str| {
            cx.update(|window, cx| {
                view.update(cx, |shell, cx| {
                    // A right-side drawer must close before a new draft is editable.
                    shell.dismiss_drawer(window);
                    let key = shell.draft_key();
                    let draft = shell.drafts.edit(key);
                    draft.input.select_all();
                    draft.input.replace(None, value);
                    shell.focus_composer(window);
                    cx.notify();
                })
            });
            cx.run_until_parked();
        };
        input(cx, "/tim");
        assert!(cx.debug_bounds("completion-/timer").is_some());
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let s = view.read(cx);
            assert_eq!(s.drafts.get(&s.draft_key()).unwrap().input.text, "/timer ");
            assert!(!s.sidebar_plugin_open());
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).sidebar_plugin_open()));
        input(cx, "/stats");
        let point = cx.debug_bounds("completion-/stats").unwrap().center();
        cx.simulate_click(point, Default::default());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let s = view.read(cx);
            assert_eq!(
                s.plugin_ui.inspector.as_ref().unwrap().key.contribution,
                "tools"
            );
            assert_eq!(s.drafts.get(&s.draft_key()).unwrap().input.text, "");
        });
        input(cx, "/stats count 你好 world");
        cx.update(|window, cx| {
            view.update(cx, |shell, cx| {
                assert!(shell.layout.overlay.is_none());
                assert!(shell.submit_plugin_slash(window, cx));
                let draft = shell.drafts.get(&shell.draft_key()).unwrap();
                assert!(draft.input.text.is_empty(), "{:?}", draft.notice);
                assert!(
                    shell
                        .plugin_ui
                        .inspector_document
                        .as_ref()
                        .unwrap()
                        .slash
                        .is_some()
                );
                let token = shell
                    .plugin_ui
                    .inspector_document
                    .as_ref()
                    .unwrap()
                    .request
                    .clone();
                assert!(shell.take_slash_command(&std::sync::Arc::new(())).is_none());
                assert_eq!(
                    shell.take_slash_command(&token),
                    Some(json!({"command":"/stats count","args":"你好 world"}))
                );
                assert!(shell.take_slash_command(&token).is_none());
                let key = shell.draft_key();
                shell.drafts.edit(key).input.replace(None, "/goal");
                assert!(!shell.submit_plugin_slash(window, cx));
            })
        });
        for change in ["switch", "revoke", "unmount"] {
            input(cx, "/stats count previous");
            cx.update(|window, cx| {
                view.update(cx, |shell, cx| {
                    shell.desktop_plugins.set_archives(catalog(true, true));
                    assert!(shell.submit_plugin_slash(window, cx));
                    let token = shell
                        .plugin_ui
                        .inspector_document
                        .as_ref()
                        .unwrap()
                        .request
                        .clone();
                    assert!(
                        shell
                            .plugin_ui
                            .inspector_document
                            .as_ref()
                            .unwrap()
                            .slash
                            .is_some()
                    );
                    match change {
                        "switch" => shell.navigation_revision += 1,
                        "revoke" => shell.desktop_plugins.set_archives(catalog(false, true)),
                        _ => shell.plugin_ui.suspend_inspector(),
                    }
                    assert!(shell.take_slash_command(&token).is_none());
                })
            });
        }
        for rejected in ["/stats unknown", "/stats count a\nb"] {
            input(cx, rejected);
            cx.update(|window, cx| {
                view.update(cx, |shell, cx| {
                    assert!(shell.submit_plugin_slash(window, cx));
                    let draft = shell.drafts.get(&shell.draft_key()).unwrap();
                    assert!(draft.notice.is_some());
                    assert_eq!(draft.input.text, rejected);
                })
            });
        }
        for (granted, enabled) in [(false, true), (true, false)] {
            input(cx, "/stats count confidential");
            cx.update(|window, cx| {
                view.update(cx, |shell, cx| {
                    shell
                        .desktop_plugins
                        .set_archives(catalog(granted, enabled));
                    assert!(shell.submit_plugin_slash(window, cx));
                    let draft = shell.drafts.get(&shell.draft_key()).unwrap();
                    assert_eq!(draft.input.text, "/stats count confidential");
                    assert!(draft.notice.is_some());
                })
            });
        }
    }
}
