//! Local-only invitation editor. Store stable IDs even if the sidebar reorders.
use super::*;
use gpui::Div;
use gpui_component::{Disableable, checkbox::Checkbox};
use work_core::api::{InvitationScope, InvitationTarget};

const PICKER_HEIGHT: f32 = 172.;

#[derive(Default)]
pub(super) struct Editor {
    pub(super) scope: InvitationScope,
    pub(super) device: Option<(String, u64)>,
}

impl Editor {
    pub(super) fn valid(&self, snapshot: &crate::data::Snapshot) -> bool {
        self.scope.valid()
            && match &self.scope.target {
                InvitationTarget::All => true,
                InvitationTarget::Projects(ids) => ids
                    .iter()
                    .all(|id| snapshot.registered_projects().any(|(_, p)| p.id == *id)),
                InvitationTarget::Sessions(ids) => ids.iter().all(|id| {
                    snapshot
                        .sessions
                        .iter()
                        .any(|s| s.id == *id && s.visible() && !s.project_id.is_empty())
                }),
            }
    }
}

impl Shell {
    pub(in crate::shell) fn share_selection(
        &mut self,
        target: InvitationTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_local_workbench() || self.local_node_unavailable() {
            return;
        }
        self.open_collaboration_settings(window, cx);
        if !self.collaboration_settings_open() {
            return;
        }
        self.open_share_invitations(window, cx);
        if let Some(inv) = self.node_share.invitations.as_mut() {
            inv.editor.scope.target = target;
        }
    }

    fn change_invitation(&mut self, update: impl FnOnce(&mut Editor), cx: &mut Context<Self>) {
        if let Some(inv) = self.node_share.invitations.as_mut().filter(|i| !i.busy()) {
            inv.clear_link();
            update(&mut inv.editor);
            cx.notify();
        }
    }

    pub(super) fn scope_summary(&self, scope: Option<&InvitationScope>) -> String {
        let Some(scope) = scope else {
            return self
                .tr("旧版邀请 · 原有权限", "Legacy invitation · original access")
                .into();
        };
        let mode = if scope.read_only {
            self.tr("只读", "Read only")
        } else {
            self.tr("可写", "Read and write")
        };
        let label = match &scope.target {
            InvitationTarget::All => self.tr("全部项目", "All projects").to_owned(),
            InvitationTarget::Projects(ids) => {
                format!("{} ({})", self.tr("指定项目", "Projects"), ids.len())
            }
            InvitationTarget::Sessions(ids) => {
                format!("{} ({})", self.tr("指定会话", "Conversations"), ids.len())
            }
        };
        format!("{label} · {mode}")
    }

    pub(super) fn invitation_editor(&self, editor: &Editor, busy: bool, cx: &Context<Self>) -> Div {
        let scope = &editor.scope;
        let targets = [
            (self.tr("全部项目", "All projects"), InvitationTarget::All),
            (
                self.tr("指定项目", "Projects"),
                InvitationTarget::Projects(Default::default()),
            ),
            (
                self.tr("指定会话", "Conversations"),
                InvitationTarget::Sessions(Default::default()),
            ),
        ];
        let mut form =
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.text(self.tr("分享范围", "Share scope"), 13., self.palette.text))
                .child(div().flex().flex_wrap().gap_1().children(
                    targets.into_iter().enumerate().map(|(i, (label, target))| {
                        let selected = std::mem::discriminant(&scope.target)
                            == std::mem::discriminant(&target);
                        self.dialog_button(("share-target", i), label, !busy, selected)
                            .debug_selector(move || format!("share-target-{i}"))
                            .when(!busy && !selected, |button| {
                                button
                                    .tab_index(0)
                                    .on_click(cx.listener(move |shell, _, _, cx| {
                                        shell.change_invitation(
                                            |editor| editor.scope.target = target.clone(),
                                            cx,
                                        );
                                    }))
                            })
                    }),
                ));
        if let InvitationTarget::Projects(ids) | InvitationTarget::Sessions(ids) = &scope.target {
            let mut rows = Vec::new();
            for (_, p) in self.snapshot.registered_projects() {
                if matches!(scope.target, InvitationTarget::Projects(_)) {
                    rows.push((p.id.clone(), p.name.clone()));
                } else {
                    for session in self
                        .snapshot
                        .sessions
                        .iter()
                        .filter(|s| s.project_id == p.id && s.visible())
                    {
                        let title = if session.title.is_empty() {
                            self.tr("未命名会话", "Untitled conversation")
                        } else {
                            session.title.as_str()
                        };
                        rows.push((session.id.clone(), format!("{} · {title}", p.name)));
                    }
                }
            }
            // Keep unavailable IDs removable when editing an older device grant.
            for id in ids {
                if !rows.iter().any(|(key, _)| key == id) {
                    rows.push((
                        id.clone(),
                        format!("{} · {id}", self.tr("已不可用", "Unavailable")),
                    ));
                }
            }
            form = form
                .child(
                    div()
                        .id("share-choices")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .max_h(px(PICKER_HEIGHT))
                        .overflow_y_scroll()
                        .children(rows.into_iter().enumerate().map(|(i, (id, label))| {
                            div()
                                .debug_selector(move || format!("share-entry-{i}"))
                                .flex_none()
                                .min_w_0()
                                .child(
                                    Checkbox::new(("share-choice", i))
                                        .label(label)
                                        .checked(ids.contains(&id))
                                        .disabled(busy)
                                        .on_click(cx.listener(move |shell, checked, _, cx| {
                                            shell.change_invitation(
                                                |editor| {
                                                    if let InvitationTarget::Projects(ids)
                                                    | InvitationTarget::Sessions(ids) =
                                                        &mut editor.scope.target
                                                    {
                                                        if *checked {
                                                            ids.insert(id.clone());
                                                        } else {
                                                            ids.remove(&id);
                                                        }
                                                    }
                                                },
                                                cx,
                                            );
                                        })),
                                )
                        })),
                )
                .when(!editor.valid(&self.snapshot), |form| {
                    form.child(self.text(
                        self.tr(
                            "请至少选择一项有效内容，并移除不可用项。",
                            "Select at least one entry and remove unavailable entries.",
                        ),
                        12.,
                        self.palette.muted,
                    ))
                });
        }
        let hint = if scope.read_only {
            self.tr(
                "仅查看消息、历史和实时进度，不能发送或执行任务。",
                "View messages, history and live progress without running tasks.",
            )
        } else {
            self.tr("可发送消息和运行任务。工具使用会话已有的权限，仅向可信设备开放。","Can send messages and run tasks with the conversation’s existing tool permissions. Only share with trusted devices.")
        };
        form.child(self.text(self.tr("访问权限", "Access"), 13., self.palette.text))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .children([true, false].into_iter().enumerate().map(|(i, read_only)| {
                        let label = if read_only {
                            self.tr("只读", "Read only")
                        } else {
                            self.tr("可写", "Read and write")
                        };
                        self.dialog_button(
                            ("share-permission", i),
                            label,
                            !busy,
                            scope.read_only == read_only,
                        )
                        .debug_selector(move || format!("share-permission-{i}"))
                        .when(!busy, |button| {
                            button
                                .tab_index(0)
                                .on_click(cx.listener(move |shell, _, _, cx| {
                                    shell.change_invitation(
                                        |editor| editor.scope.read_only = read_only,
                                        cx,
                                    )
                                }))
                        })
                    })),
            )
            .child(self.text(hint, 12., self.palette.muted))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_to_read_only_and_never_widens_a_missing_selection() {
        let mut snapshot = crate::data::Snapshot::fixture();
        let mut editor = Editor::default();
        assert!(editor.scope.read_only && editor.valid(&snapshot));
        editor.scope.target = InvitationTarget::Projects(Default::default());
        assert!(!editor.valid(&snapshot));
        editor.scope.target = InvitationTarget::Sessions([snapshot.sessions[0].id.clone()].into());
        snapshot.sessions.reverse();
        assert!(editor.valid(&snapshot));
        snapshot.sessions.last_mut().unwrap().deleted = true;
        assert!(!editor.valid(&snapshot));
    }
}
