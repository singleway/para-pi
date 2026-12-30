//! Provider-independent login interactions from the authenticated node.
use super::*;

fn authorization_host(provider: &str, display: &OAuthDisplay) -> Option<String> {
    if !display.valid()
        || legacy_provider(provider).is_some_and(|p| !p.accepts_authorization_url(&display.url))
    {
        return None;
    }
    let url = reqwest::Url::parse(&display.url).ok()?;
    if !url.username().is_empty() || url.password().is_some() || url.domain().is_none() {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

enum Outcome {
    Prompt(Box<Authorization>),
    Saved(ProviderCatalog),
    Unconfirmed,
}

impl Shell {
    pub(super) fn runtime_login_choices(&self, form: Div, id: &str, cx: &Context<Self>) -> Div {
        let id = id.to_owned();
        let replacing = self
            .provider_settings
            .provider_entry(&id)
            .is_some_and(|p| p.stored_credential != StoredCredential::None);
        let offer_key = self
            .provider_settings
            .quick_setup
            .as_ref()
            .and_then(|s| s.registration(&id))
            .is_some_and(|p| p.is_subscription != Some(true))
            && !replacing;
        form.child(self.text(
            format!("{} · {}", self.navigation_node_label(), id),
            13.,
            self.palette.muted,
        ))
        .child(self.text(
            if replacing {
                self.tr(
                    "继续登录可能替换此节点上的现有凭据。",
                    "Signing in may replace the saved credentials on this node.",
                )
            } else {
                self.tr(
                    "由当前节点上的扩展完成登录。已有登录时可直接绑定。",
                    "The extension on this node handles sign-in and may reuse an existing login.",
                )
            },
            13.,
            self.palette.text,
        ))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    self.provider_button("start-runtime-login", self.tr("授权登录", "Sign In"))
                        .debug_selector(|| "start-runtime-login".into())
                        .on_click(cx.listener(|shell, _, _, cx| shell.runtime_login(None, cx))),
                )
                .when(offer_key, |row| {
                    row.child(
                        self.provider_button(
                            "use-provider-key",
                            self.tr("使用 API Key", "Use an API Key"),
                        )
                        .on_click(cx.listener(
                            move |shell, _, window, cx| {
                                if shell.provider_settings.subscription.as_ref().is_some_and(
                                    |dialog| {
                                        dialog.provider == id
                                            && matches!(dialog.state, LoginState::Choose)
                                    },
                                ) {
                                    shell.provider_settings.subscription = None;
                                    shell.begin_credential_edit(
                                        &id,
                                        CredentialChange::SetKey,
                                        window,
                                        cx,
                                    );
                                }
                            },
                        )),
                    )
                }),
        )
    }

    pub(super) fn runtime_login_prompt(
        &self,
        form: Div,
        dialog: &Dialog,
        auth: &Authorization,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(display) = &auth.display else {
            return form;
        };
        let Some(origin) = authorization_host(&dialog.provider, display) else {
            return form;
        };
        let mut form = form
            .child(self.text(origin, 13., self.palette.muted))
            .children(
                display
                    .instructions
                    .iter()
                    .map(|line| self.text(line.clone(), 13., self.palette.text)),
            )
            .child(
                div().child(
                    self.provider_button(
                        "open-subscription-authorization",
                        self.tr("打开授权页面", "Open Authorization Page"),
                    )
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.open_subscription_authorization(window, cx)
                    })),
                ),
            );
        if let Some(code) = &display.user_code {
            let code = code.clone();
            form = form
                .child(self.text(
                    format!("{} · {code}", self.tr("确认码", "Code")),
                    15.,
                    self.palette.text,
                ))
                .child(
                    div().child(
                        self.provider_button(
                            "check-runtime-login",
                            self.tr("已完成授权，检查登录", "Check Sign-In"),
                        )
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.runtime_login(Some(code.clone()), cx)
                        })),
                    ),
                );
        } else if dialog.accepting_callback() {
            form = form
                .child(self.text(
                    self.tr(
                        "完成授权后粘贴回调地址或授权码。",
                        "Paste the callback URL or code after authorization.",
                    ),
                    13.,
                    self.palette.muted,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .h(px(44.))
                        .px_2()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(self.palette.strong_line)
                        .child(self.search_input_element(cx)),
                );
        } else if dialog.listener.is_some() {
            form = form.child(self.text(
                self.tr("正在等待浏览器授权…", "Waiting for browser authorization…"),
                13.,
                self.palette.muted,
            ));
        }
        form
    }

    pub(super) fn runtime_login(&mut self, value: Option<String>, cx: &mut Context<Self>) {
        let origin = self.navigation_node_key();
        let Some(node) = self.node.as_ref() else {
            return;
        };
        let runtime = node.provider_request_runtime().handle().clone();
        let runtime_id = runtime.id();
        let panel = &mut self.provider_settings;
        let Some(catalog) = panel.writable_catalog() else {
            return;
        };
        let revision = catalog.revision.clone();
        let Some(dialog) = panel.subscription.as_mut() else {
            return;
        };
        let provider = dialog.provider.clone();
        let client = node.resource_client();
        let (request, deadline, previous) = match (&dialog.state, value) {
            (
                LoginState::Choose | LoginState::Unavailable | LoginState::CallbackFailed(_),
                None,
            ) => (
                ProviderLogin::Begin {
                    provider: provider.clone(),
                    expected_revision: revision,
                },
                tokio::time::Instant::now() + work_core::api::SUBSCRIPTION_LOGIN_TIMEOUT,
                None,
            ),
            (LoginState::Authorize(auth), Some(value))
                if auth.display.is_some() && auth.runtime.id() == runtime_id =>
            {
                let request = ProviderLogin::Exchange {
                    flow_id: auth.challenge.flow_id.clone(),
                    value,
                };
                let deadline = auth.deadline;
                let LoginState::Authorize(previous) =
                    std::mem::replace(&mut dialog.state, LoginState::Unavailable)
                else {
                    unreachable!()
                };
                (request, deadline, Some(previous))
            }
            _ => return,
        };
        let request_runtime = runtime.clone();
        let id = provider.clone();
        let job = runtime.spawn(async move {
            let limit = if previous.is_some() {
                EXCHANGE_TIMEOUT
            } else {
                START_TIMEOUT
            };
            let step = tokio::time::timeout_at(
                deadline.min(tokio::time::Instant::now() + limit),
                client.provider_login(request),
            )
            .await
            .ok()?
            .ok()?;
            match step {
                ProviderLoginStep::Interaction { flow_id, display } => {
                    if let Some(mut old) = previous {
                        if old.challenge.flow_id != flow_id {
                            return None;
                        }
                        // Transfer cancellation to the continuation of this same flow.
                        old.challenge.flow_id.clear();
                    }
                    let auth = Authorization {
                        challenge: SubscriptionChallenge {
                            flow_id,
                            url: display.url.clone(),
                        },
                        display: Some(display),
                        runtime: request_runtime,
                        deadline,
                        client,
                    };
                    authorization_host(&id, auth.display.as_ref()?)?;
                    Some(Outcome::Prompt(Box::new(auth)))
                }
                ProviderLoginStep::Authenticated { revision } => {
                    let catalog = work_viewmodel::config_requests::bounded(
                        "回读订阅凭据状态",
                        client.provider_catalog(),
                    )
                    .await;
                    Some(match catalog {
                        Ok(catalog)
                            if catalog.revision == revision
                                && catalog.providers.iter().any(|entry| {
                                    entry.id == id
                                        && entry.stored_credential == StoredCredential::OAuth
                                }) =>
                        {
                            Outcome::Saved(catalog)
                        }
                        _ => Outcome::Unconfirmed,
                    })
                }
            }
        });
        dialog.listener = None;
        dialog.state = LoginState::Starting {
            _task: cx.spawn(async move |this, cx| {
                let outcome = job.await.ok().flatten();
                let _ = this.update(cx, |shell, cx| {
                    let same_node = origin == shell.navigation_node_key()
                        && shell.node.as_ref().is_some_and(|n| {
                            n.provider_request_runtime().handle().id() == runtime_id
                        });
                    let panel = &mut shell.provider_settings;
                    let Some(dialog) = panel.subscription.as_mut().filter(|dialog| {
                        dialog.provider == provider
                            && matches!(dialog.state, LoginState::Starting { .. })
                    }) else {
                        return;
                    };
                    if !same_node {
                        panel.leave();
                        shell.refresh_open_provider_catalog(cx);
                        cx.notify();
                        return;
                    }
                    match outcome {
                        Some(Outcome::Prompt(auth)) => dialog.state = LoginState::Authorize(auth),
                        Some(Outcome::Saved(catalog)) => {
                            panel.leave_for_write(Some(&provider));
                            panel.catalog_node = Some(origin);
                            panel.catalog = Some(Ok(catalog));
                            panel.reveal_provider(provider);
                            panel.notice = Some(Notice::Saved {
                                requires_restart: true,
                            });
                            shell.refresh_saved_picker_models(cx);
                        }
                        Some(Outcome::Unconfirmed) => {
                            panel.leave();
                            panel.needs_refresh = true;
                            panel.notice = Some(Notice::SubscriptionUnconfirmed);
                        }
                        None => dialog.state = LoginState::Unavailable,
                    }
                    cx.notify();
                });
            }),
        };
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscriptions_follow_registry_even_without_model_definitions() {
        let setup = QuickSetup::Ready(ProviderDirectory {
            providers: vec!["new-auth".into(), "openai-codex".into()],
            oauth: Some(vec![OAuthProvider {
                id: "new-auth".into(),
                display_name: Some("New Auth".into()),
                is_subscription: None,
            }]),
        });
        assert!(setup.group("new-auth") == DirectoryGroup::Subscription);
        assert_eq!(setup.name("new-auth", None), "New Auth");
        assert!(setup.group("openai-codex") != DirectoryGroup::Subscription);
        let old = QuickSetup::Ready(ProviderDirectory {
            providers: vec!["openai-codex".into()],
            oauth: None,
        });
        assert!(old.group("openai-codex") == DirectoryGroup::Subscription);
        assert!(old.group("new-auth") != DirectoryGroup::Subscription);
    }

    #[cfg(feature = "ui-tests")]
    #[gpui::test]
    fn discovered_provider_opens_login_choice_without_a_preexisting_model(
        cx: &mut gpui::TestAppContext,
    ) {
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
        cx.simulate_resize(gpui::size(px(1100.), px(780.)));
        cx.update(|window, cx| {
            let view = Workbench::from_window(window, cx)
                .unwrap()
                .read(cx)
                .active();
            view.update(cx, |shell, cx| {
                shell.open_provider_settings(window, cx);
                shell.node = Some(Node::column_test_node());
                shell.observe_remote_health(true, shell.remote_health_revision(), cx);
                let panel = &mut shell.provider_settings;
                panel.catalog = Some(Ok(serde_json::from_value(
                    serde_json::json!({"providers":[],"revision":"sample"}),
                )
                .unwrap()));
                panel.quick_setup = Some(QuickSetup::Ready(ProviderDirectory {
                    providers: vec!["not-in-desktop".into()],
                    oauth: Some(vec![OAuthProvider {
                        id: "not-in-desktop".into(),
                        display_name: None,
                        is_subscription: Some(true),
                    }]),
                }));
                shell.open_provider_directory(window, cx);
                shell.select_quick_provider("not-in-desktop", window, cx);
                assert!(
                    shell
                        .provider_settings
                        .subscription
                        .as_ref()
                        .is_some_and(|d| matches!(d.state, LoginState::Choose))
                );
                assert!(shell.provider_settings.editor.is_none());
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("start-runtime-login").is_some());
    }

    #[test]
    fn only_safe_browser_origins_are_presented_and_legacy_pins_remain() {
        let mut display = OAuthDisplay {
            url: "https://example.org/login?state=private".into(),
            user_code: Some("1234".into()),
            instructions: vec![],
        };
        assert_eq!(
            authorization_host("new-auth", &display).as_deref(),
            Some("https://example.org")
        );
        assert!(authorization_host("openai-codex", &display).is_none());
        for invalid in [
            "http://example.org",
            "file:///example",
            "https://user@example.org",
            "https://127.0.0.1/",
            "https://example.org/\ncode",
        ] {
            display.url = invalid.into();
            assert!(authorization_host("new-auth", &display).is_none());
        }
    }
}
