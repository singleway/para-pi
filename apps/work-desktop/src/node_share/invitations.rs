use std::num::NonZeroU64;
use std::time::Duration;

use gpui::{ClipboardItem, Context, Div, Entity, FontWeight, Task, Window, div, prelude::*, px};
use gpui_component::{
    Disableable, Sizable,
    checkbox::Checkbox,
    input::{Input, InputState},
};
use work_client::ClientError;

use super::{LOGIN_QR_SIDE, Qr, Shell, scope::Editor, unix_seconds};
use crate::data::sharing_invitations::{CreatedInvitation, InvitationList, Request, Response};
use work_core::api::InvitationScope;

pub(super) struct Invitations {
    pub(super) visible: bool,
    pub(super) editor: Editor,
    pub(super) scroll: gpui::ScrollHandle,
    invite: DurationField,
    access: DurationField,
    list: Option<InvitationList>,
    created: Option<DisplayedInvitation>,
    pending: Option<Task<()>>,
    expiry: Option<Task<()>>,
    error: Option<&'static str>,
}

impl Invitations {
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub(super) fn clear_link(&mut self) {
        self.created = None;
        self.expiry = None;
        self.error = None;
    }
}

struct DurationField {
    input: Entity<InputState>,
    permanent: bool,
}

impl DurationField {
    fn new(default: &'static str, window: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self {
            input: cx.new(|cx| InputState::new(window, cx).default_value(default)),
            permanent: false,
        }
    }

    fn seconds(&self, cx: &Context<Shell>) -> Result<Option<NonZeroU64>, ()> {
        duration_seconds(self.permanent, self.input.read(cx).value().as_str())
    }
}

fn duration_seconds(permanent: bool, text: &str) -> Result<Option<NonZeroU64>, ()> {
    if permanent {
        return Ok(None);
    }
    text.trim().parse().map(Some).map_err(|_| ())
}

struct DisplayedInvitation {
    invitation: CreatedInvitation,
    qr: Option<Qr>,
    copied: bool,
}

impl Shell {
    pub(super) fn select_share_invitations(
        &mut self,
        show: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.node_share.open || self.node_share.is_background() || !self.is_local_workbench() {
            return;
        }
        if show {
            let invitations = self
                .node_share
                .invitations
                .get_or_insert_with(|| Invitations {
                    visible: true,
                    editor: Editor::default(),
                    scroll: gpui::ScrollHandle::new(),
                    invite: DurationField::new("120", window, cx),
                    access: DurationField::new("86400", window, cx),
                    list: None,
                    created: None,
                    pending: None,
                    expiry: None,
                    error: None,
                });
            invitations.visible = true;
            self.request_share_invitations(Request::List, cx);
        } else if let Some(invitations) = self.node_share.invitations.as_mut() {
            invitations.visible = false;
            self.request_node_qr(cx);
        }
        self.node_share.scope.focus(window);
        cx.notify();
    }

    fn create_share_invitation(&mut self, cx: &mut Context<Self>) {
        let Some(inv) = self.node_share.invitations.as_ref() else {
            return;
        };
        if inv.busy() || !inv.editor.valid(&self.snapshot) || !self.is_local_workbench() {
            return;
        }
        let scope = inv.editor.scope.clone();
        if let Some((id, revision)) = &inv.editor.device {
            self.request_share_invitations(
                Request::UpdateDevice {
                    id: id.clone(),
                    revision: *revision,
                    scope,
                },
                cx,
            );
            return;
        }
        if !self.relay_available() || self.app_authorization_target().is_none() {
            return;
        }
        let invalid = self.tr(
            "请输入大于零的整数秒，或选择永久。",
            "Enter a positive whole number of seconds or choose Permanent.",
        );
        let Some(invitations) = self.node_share.invitations.as_mut() else {
            return;
        };
        let (Ok(invite_seconds), Ok(access_seconds)) = (
            invitations.invite.seconds(cx),
            invitations.access.seconds(cx),
        ) else {
            invitations.error = Some(invalid);
            cx.notify();
            return;
        };
        self.request_share_invitations(
            Request::CreateScoped {
                scope,
                invite_seconds,
                access_seconds,
            },
            cx,
        );
    }

    fn request_share_invitations(&mut self, request: Request, cx: &mut Context<Self>) {
        let Some(invitations) = self.node_share.invitations.as_mut() else {
            return;
        };
        if invitations.pending.is_some() {
            return;
        }
        let Some(node) = self.node.clone() else {
            return;
        };
        let Some(call) = node.sharing_invitations(request.clone()) else {
            return;
        };
        invitations.error = None;
        invitations.pending = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            let _ = this.update(cx, |shell, cx| {
                if shell
                    .node
                    .as_ref()
                    .is_some_and(|current| current.same_connection(&node))
                {
                    shell.finish_share_invitation_request(request, result.ok().transpose(), cx);
                }
            });
        }));
        cx.notify();
    }

    fn finish_share_invitation_request(
        &mut self,
        request: Request,
        result: Result<Option<Response>, ClientError>,
        cx: &mut Context<Self>,
    ) {
        let unavailable = self.tr(
            "本机节点尚未提供可配置邀请。",
            "Configurable invitations are unavailable on this local node.",
        );
        let failure = match request {
            Request::List => self.tr(
                "无法读取邀请和设备。",
                "Could not load invitations and devices.",
            ),
            Request::UpdateDevice { .. } => self.tr(
                "权限未确认，请刷新列表后重新选择设备。",
                "Access change unconfirmed. Refresh and select the device again.",
            ),
            Request::CreateScoped { .. } => self.tr(
                "无法创建邀请。请刷新列表查看结果。",
                "Could not create an invitation. Refresh the list to check the result.",
            ),
            _ => self.tr(
                "无法撤销。请刷新列表查看结果。",
                "Could not revoke access. Refresh the list to check the result.",
            ),
        };
        let Some(invitations) = self.node_share.invitations.as_mut() else {
            return;
        };
        invitations.pending = None;
        match result {
            Ok(Some(Response::List(list))) => {
                if invitations.created.as_ref().is_some_and(|created| {
                    !list
                        .invitations
                        .iter()
                        .any(|invite| invite.id == created.invitation.id)
                }) {
                    invitations.created = None;
                    invitations.expiry = None;
                }
                if let Some((id, revision)) = &invitations.editor.device
                    && !list
                        .devices
                        .iter()
                        .any(|device| device.id == *id && device.revision == Some(*revision))
                {
                    invitations.editor = Editor::default();
                }
                invitations.list = Some(list);
            }
            Ok(Some(Response::Created(invitation))) => {
                invitations.scroll.set_offset(Default::default());
                let expiry = invitation.invite_expires_at;
                let qr = Qr::encode(&invitation.link).ok();
                invitations.created = Some(DisplayedInvitation {
                    invitation,
                    qr,
                    copied: false,
                });
                invitations.expiry = expiry.map(|expires_at| {
                    cx.spawn(async move |this, cx| {
                        loop {
                            let left = expires_at.saturating_sub(unix_seconds());
                            if left == 0 {
                                break;
                            }
                            cx.background_executor()
                                .timer(Duration::from_secs(left.min(86_400)))
                                .await;
                        }
                        let _ = this.update(cx, |shell, cx| {
                            if let Some(invitations) = shell.node_share.invitations.as_mut() {
                                invitations.created = None;
                                cx.notify();
                            }
                        });
                    })
                });
                self.request_share_invitations(Request::List, cx);
            }
            Ok(Some(Response::Updated)) => {
                invitations.editor = Editor::default();
                self.request_share_invitations(Request::List, cx);
            }
            Ok(Some(Response::Revoked)) => {
                match request {
                    Request::RevokeInvite { id } => {
                        if let Some(list) = invitations.list.as_mut() {
                            list.invitations.retain(|invite| invite.id != id);
                        }
                        if invitations
                            .created
                            .as_ref()
                            .is_some_and(|created| created.invitation.id == id)
                        {
                            invitations.created = None;
                            invitations.expiry = None;
                        }
                    }
                    Request::RevokeDevice { id } => {
                        if let Some(list) = invitations.list.as_mut() {
                            list.devices.retain(|device| device.id != id);
                        }
                    }
                    _ => {}
                }
                self.request_share_invitations(Request::List, cx);
            }
            Err(ClientError::Unsupported { .. }) => invitations.error = Some(unavailable),
            Err(_) | Ok(None) => invitations.error = Some(failure),
        }
        cx.notify();
    }

    pub(super) fn share_invitations_body(
        &self,
        invitations: &Invitations,
        cx: &Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let busy = invitations.pending.is_some();
        let editing = invitations.editor.device.as_ref();
        let edit_name = editing.and_then(|(id, _)| {
            invitations
                .list
                .as_ref()?
                .devices
                .iter()
                .find(|d| d.id == *id)
        });
        let can_create = !busy
            && invitations.editor.valid(&self.snapshot)
            && invitations.list.is_some()
            && if editing.is_some() {
                edit_name.is_some()
            } else {
                self.relay_available() && self.app_authorization_target().is_some()
            };
        let action = if editing.is_some() {
            self.tr("保存权限", "Save Access")
        } else {
            self.tr("创建邀请", "Create Invitation")
        };
        let mut body = div().flex().flex_col().gap_3();
        if let Some(created) = invitations.created.as_ref().filter(|created| {
            created
                .invitation
                .invite_expires_at
                .is_none_or(|until| until > unix_seconds())
        }) {
            body = body
                .child(self.text(
                    self.scope_summary(Some(&invitations.editor.scope)),
                    13.,
                    palette.text,
                ))
                .child(self.display_created_invitation(created, cx));
        }
        if !self.relay_available() && !busy {
            body=body.child(self.text(self.tr(
                "请先在「工作协同 → 外网发现」启用跨网配对和自动重连，再打开分享邀请。",
                "Enable remote pairing under Collaboration → Remote Discovery, then reopen Share Invitations."
            ),13.,palette.muted));
        }
        if let Some(device) = edit_name {
            body=body.child(self.text(format!("{} · {}",self.tr("编辑设备权限","Edit device access"),device.device_name),14.,palette.text))
                .child(self.text(self.tr(
                    "更改权限后该设备需重新连接。由它转发的邀请和设备授权也将撤销。",
                    "Changing access disconnects this device and revokes invitations and device grants it issued."
                ),12.,palette.muted));
        }
        body = body.child(self.invitation_editor(&invitations.editor, busy, cx));
        if editing.is_none() {
            body = body
                .child(self.invitation_duration_field(true, &invitations.invite, busy, cx))
                .child(self.invitation_duration_field(false, &invitations.access, busy, cx));
        }
        let mut actions = div().flex().flex_wrap().gap_2().child(
            self.dialog_button("create-pairing-invitation", action, can_create, true)
                .when(can_create, |button| {
                    button
                        .tab_index(0)
                        .on_click(cx.listener(|shell, _, _, cx| shell.create_share_invitation(cx)))
                }),
        );
        if editing.is_some() {
            actions = actions.child(
                self.dialog_button(
                    "cancel-edit-device",
                    self.tr("取消", "Cancel"),
                    !busy,
                    false,
                )
                .when(!busy, |button| {
                    button.tab_index(0).on_click(cx.listener(|shell, _, _, cx| {
                        if let Some(inv) = shell.node_share.invitations.as_mut() {
                            inv.editor = Editor::default();
                            inv.error = None;
                            cx.notify();
                        }
                    }))
                }),
            );
        }
        let refresh = if busy {
            self.tr("处理中…", "Working…")
        } else {
            self.tr("刷新列表", "Refresh List")
        };
        actions = actions.child(
            self.dialog_button("refresh-pairing-invitations", refresh, !busy, false)
                .when(!busy, |button| {
                    button.tab_index(0).on_click(cx.listener(|shell, _, _, cx| {
                        shell.request_share_invitations(Request::List, cx)
                    }))
                }),
        );
        body.child(actions)
            .when_some(invitations.error, |body, message| {
                body.child(self.text(message, 13., palette.danger))
            })
            .when_some(invitations.list.as_ref(), |body, list| {
                body.child(self.invitation_list_body(list, busy, cx))
            })
    }

    fn invitation_duration_field(
        &self,
        is_invite: bool,
        field: &DurationField,
        busy: bool,
        cx: &Context<Self>,
    ) -> Div {
        let (id, label) = if is_invite {
            (
                "pairing-invite-permanent",
                self.tr("邀请有效期（秒）", "Invitation Validity (seconds)"),
            )
        } else {
            (
                "pairing-access-permanent",
                self.tr("设备访问时长（秒）", "Device Access Duration (seconds)"),
            )
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.text(label, 13.0, self.palette.text))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&field.input)
                                .small()
                                .disabled(busy || field.permanent),
                        ),
                    )
                    .child(
                        Checkbox::new(id)
                            .label(self.tr("永久", "Permanent"))
                            .checked(field.permanent)
                            .disabled(busy)
                            .on_click(cx.listener(move |shell, checked, _, cx| {
                                if let Some(invitations) = shell.node_share.invitations.as_mut() {
                                    let field = if is_invite {
                                        &mut invitations.invite
                                    } else {
                                        &mut invitations.access
                                    };
                                    field.permanent = *checked;
                                    cx.notify();
                                }
                            })),
                    ),
            )
    }

    fn display_created_invitation(&self, created: &DisplayedInvitation, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.text(
                self.tr(
                    "手机可扫码，桌面可导入二维码图片或粘贴邀请链接。",
                    "Scan with your phone, or import the QR image or paste the link on Desktop.",
                ),
                13.0,
                palette.text,
            ))
            .child(self.text(
                self.invitation_expiry(created.invitation.invite_expires_at),
                12.0,
                palette.muted,
            ))
            .child(
                div().flex().child(
                    self.dialog_button(
                        "copy-pairing-invitation",
                        if created.copied {
                            self.tr("已复制", "Copied")
                        } else {
                            self.tr("复制链接", "Copy Link")
                        },
                        true,
                        false,
                    )
                    .tab_index(0)
                    .on_click(cx.listener(|shell, _, _, cx| {
                        let Some(created) = shell
                            .node_share
                            .invitations
                            .as_mut()
                            .and_then(|state| state.created.as_mut())
                        else {
                            return;
                        };
                        if created
                            .invitation
                            .invite_expires_at
                            .is_none_or(|until| until > unix_seconds())
                        {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                created.invitation.link.clone(),
                            ));
                            created.copied = true;
                            cx.notify();
                        }
                    })),
                ),
            )
            .when_some(created.qr.as_ref(), |body, qr| {
                body.child(qr.element(px(LOGIN_QR_SIDE as f32)))
            })
            .when(created.qr.is_none(), |body| {
                body.child(self.text(
                    self.tr("无法生成二维码。", "Could not display a QR code."),
                    13.0,
                    palette.danger,
                ))
            })
    }

    fn invitation_list_body(&self, list: &InvitationList, busy: bool, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let now = unix_seconds();
        let pending = list
            .invitations
            .iter()
            .filter(|invite| invite.invite_expires_at.is_none_or(|until| until > now));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                self.text(
                    self.tr("待使用邀请", "Pending Invitations"),
                    13.0,
                    palette.text,
                )
                .font_weight(FontWeight::SEMIBOLD),
            )
            .when(pending.clone().next().is_none(), |body| {
                body.child(self.text(
                    self.tr("暂无待使用邀请。", "No pending invitations."),
                    12.0,
                    palette.muted,
                ))
            })
            .children(pending.enumerate().map(|(index, invite)| {
                let access = self.tr("设备访问时长", "Device access duration");
                let duration = invite.access_seconds.map_or_else(
                    || self.tr("永久", "Permanent").into(),
                    |seconds| format!("{seconds} {}", self.tr("秒", "s")),
                );
                self.invitation_revoke_row(
                    ("revoke-pairing-invitation", index),
                    format!(
                        "{} · {}",
                        invite.id.get(..8).unwrap_or(&invite.id),
                        self.invitation_expiry(invite.invite_expires_at)
                    ),
                    format!(
                        "{} · {access} · {duration}",
                        self.scope_summary(invite.scope.as_ref())
                    ),
                    Request::RevokeInvite {
                        id: invite.id.clone(),
                    },
                    busy,
                    cx,
                )
            }))
            .child(
                self.text(self.tr("已签发设备", "Issued Devices"), 13.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .when(list.devices.is_empty(), |body| {
                body.child(self.text(
                    self.tr("暂无已签发设备。", "No issued devices."),
                    12.0,
                    palette.muted,
                ))
            })
            .children(list.devices.iter().enumerate().map(|(index, device)| {
                let id = device.id.clone();
                let scope = device.scope.clone().unwrap_or_else(|| InvitationScope {
                    read_only: false,
                    ..Default::default()
                });
                let revision = device.revision;
                self.invitation_revoke_row(
                    ("revoke-pairing-device", index),
                    device.device_name.clone(),
                    format!(
                        "{} · {}",
                        self.scope_summary(device.scope.as_ref()),
                        self.invitation_expiry(device.expires_at)
                    ),
                    Request::RevokeDevice {
                        id: device.id.clone(),
                    },
                    busy,
                    cx,
                )
                .when_some(
                    revision.filter(|_| device.expires_at.is_none_or(|at| at > now)),
                    |row, revision| {
                        row.child(
                            self.dialog_button(
                                ("edit-share", index),
                                self.tr("编辑", "Edit"),
                                !busy,
                                false,
                            )
                            .when(!busy, |button| {
                                button
                                    .tab_index(0)
                                    .on_click(cx.listener(move |shell, _, _, cx| {
                                        if let Some(inv) = shell.node_share.invitations.as_mut() {
                                            inv.clear_link();
                                            inv.scroll.set_offset(Default::default());
                                            inv.editor = Editor {
                                                scope: scope.clone(),
                                                device: Some((id.clone(), revision)),
                                            };
                                            cx.notify();
                                        }
                                    }))
                            }),
                        )
                    },
                )
            }))
    }

    fn invitation_revoke_row(
        &self,
        key: impl Into<gpui::ElementId>,
        title: String,
        detail: String,
        request: Request,
        busy: bool,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(self.text(title, 13.0, self.palette.text).truncate())
                    .child(self.text(detail, 12.0, self.palette.muted)),
            )
            .child(
                self.dialog_button(key, self.tr("撤销", "Revoke"), !busy, false)
                    .when(!busy, |button| {
                        button
                            .tab_index(0)
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                shell.request_share_invitations(request.clone(), cx);
                            }))
                    }),
            )
    }

    fn invitation_expiry(&self, timestamp: Option<u64>) -> String {
        let Some(timestamp) = timestamp else {
            return self.tr("永久有效", "No expiration").into();
        };
        let Some(date) = i64::try_from(timestamp)
            .ok()
            .and_then(|timestamp| chrono::DateTime::from_timestamp(timestamp, 0))
        else {
            return self.tr("到期时间未知", "Unknown expiration").into();
        };
        let date = date
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M:%S");
        format!("{} {date}", self.tr("到期于", "Expires"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "ui-tests")]
    #[gpui::test]
    fn share_picker_preselects_the_target_and_never_issues_a_login_qr(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::{
            Workbench,
            data::{Node, Snapshot},
        };
        use work_core::api::InvitationTarget;
        let root = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::updates::Updates::initialize(vec![], cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Shell::new(Snapshot::fixture(), None, window.appearance(), cx));
            Workbench::root(view, window, cx)
        });
        let view = cx.update(|window, cx| {
            let view = Workbench::from_window(window, cx)
                .unwrap()
                .read(cx)
                .active();
            view.update(cx, |shell, cx| {
                shell.open_settings(window, cx);
                shell.node = Some(Node::share_test_node(root.path()));
                let target =
                    InvitationTarget::Sessions([shell.snapshot.sessions[1].id.clone()].into());
                shell.share_selection(target.clone(), window, cx);
                let inv = shell.node_share.invitations.as_mut().unwrap();
                inv.pending = None;
                assert_eq!(inv.editor.scope.target, target);
                assert!(inv.editor.scope.read_only);
                assert!(shell.node_share.pending.is_none() && shell.node_share.ready.is_none());
            });
            view
        });
        cx.simulate_resize(gpui::size(px(1040.), px(920.)));
        cx.run_until_parked();
        for selector in ["share-permission-1", "share-target-1"] {
            let button = cx.debug_bounds(selector).unwrap();
            cx.simulate_click(button.center(), Default::default());
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            let shell = view.read(cx);
            let editor = &shell.node_share.invitations.as_ref().unwrap().editor;
            assert!(!editor.scope.read_only);
            assert!(matches!(editor.scope.target, InvitationTarget::Projects(_)));
            assert!(!editor.valid(&shell.snapshot));
        });
        let first = cx.debug_bounds("share-entry-0").unwrap();
        cx.simulate_click(
            gpui::point(first.left() + px(8.), first.center().y),
            Default::default(),
        );
        cx.run_until_parked();
        cx.update(|_, cx| {
            let shell = view.read(cx);
            let editor = &shell.node_share.invitations.as_ref().unwrap().editor;
            assert!(editor.valid(&shell.snapshot));
            assert_eq!(
                editor.scope.target,
                InvitationTarget::Projects([shell.snapshot.projects[0].id.clone()].into())
            );
        });
    }

    #[test]
    fn invitation_duration_requires_positive_seconds_or_permanent() {
        assert_eq!(duration_seconds(false, " 90 "), Ok(NonZeroU64::new(90)));
        assert_eq!(duration_seconds(true, ""), Ok(None));
        for invalid in ["", "0", "-1", "1.5", "18446744073709551616"] {
            assert_eq!(duration_seconds(false, invalid), Err(()));
        }
    }
}
