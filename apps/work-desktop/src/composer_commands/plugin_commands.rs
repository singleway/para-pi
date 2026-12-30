use super::{Context, Shell, SlashCommand, Window, split_command};

// Bound the single-line argument string before it crosses the panel bridge.
const MAX_ARGUMENT_BYTES: usize = 4096;

fn suffix<'a>(input: &'a str, token: &str) -> Option<&'a str> {
    let rest = input.strip_prefix(token)?;
    rest.is_empty()
        .then_some(rest)
        .or_else(|| rest.strip_prefix(' '))
}

impl Shell {
    fn slash_reserved(&self, name: &str) -> bool {
        let token = format!("/{name}");
        work_host::plugins::is_builtin(&token)
            || self
                .desktop_plugins
                .prompts()
                .any(|prompt| prompt.token == token)
            || self
                .composer
                .slash_catalog
                .result
                .as_ref()
                .is_some_and(|catalog| {
                    catalog
                        .commands
                        .iter()
                        .any(|entry| entry.name.eq_ignore_ascii_case(name))
                })
    }

    pub(super) fn slash_choices(&self, prefix: &str) -> impl Iterator<Item = SlashCommand> + '_ {
        let prefix = format!("/{}", prefix.to_ascii_lowercase());
        self.plugin_slash_commands()
            .into_iter()
            .filter(move |command| {
                command.token.starts_with(&prefix)
                    && split_command(&command.token)
                        .is_some_and(|(name, _)| !self.slash_reserved(name))
            })
    }

    pub(in crate::shell) fn submit_plugin_slash(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = self.draft_key();
        let Some(input) = self.drafts.get(&key).map(|draft| draft.input.text.trim()) else {
            return false;
        };
        let Some((name, _)) = split_command(input) else {
            return false;
        };
        if self.slash_reserved(name) {
            return false;
        }
        // Resolve the most specific declared path before filtering by visibility.
        // A disabled subcommand must never become arguments to a broader handler.
        let declared = self
            .desktop_plugins
            .archives
            .records()
            .iter()
            .flat_map(|record| &record.manifest.contributions)
            .filter_map(|item| match item {
                work_plugin_api::Contribution::Ui {
                    slot: work_plugin_api::UiSlot::ComposerCommands,
                    title,
                    ..
                } if item.command_root() == Some(name) => Some(title.as_str()),
                _ => None,
            });
        let registered = declared.clone().next().is_some();
        let selected = declared
            .filter(|token| suffix(input, token).is_some())
            .max_by_key(|token| token.len());
        let mut known = registered;
        for command in self.plugin_slash_commands() {
            if split_command(&command.token).is_none_or(|(root, _)| root != name) {
                continue;
            }
            known = true;
            if registered && selected != Some(command.token.as_str()) {
                continue;
            }
            let Some(rest) = suffix(input, &command.token) else {
                continue;
            };
            if !rest.is_empty() && !command.takes_args {
                continue;
            }
            let args = rest.trim().to_owned();
            self.execute_plugin_slash(command, args, window, cx);
            return true;
        }
        // Never submit an unavailable or mistyped registered command as a model prompt.
        if known {
            let msg = self.tr(
                "插件命令不可用或参数不匹配，请检查插件、权限和当前会话。",
                "Plugin command unavailable or invalid arguments. Check the plugin, permissions and conversation.",
            );
            self.drafts.edit(key).notice = Some(msg.into());
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn execute_plugin_slash(
        &mut self,
        command: SlashCommand,
        args: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = self.draft_key();
        let Some(draft) = self.drafts.get(&key) else {
            return;
        };
        if !draft.input.is_committed()
            || !self.navigation_keyboard_enabled()
            || self.layout.overlay.is_some()
        {
            return;
        }
        let error = if self.loading_slash_commands() {
            Some(self.tr(
                "正在读取会话命令，请稍后重试。",
                "Loading conversation commands. Try again shortly.",
            ))
        } else if !draft.attachments.is_empty()
            || !draft.references.is_empty()
            || !draft.feedback.is_empty()
            || self.drafts.loading_attachments(key)
        {
            Some(self.tr(
                "请先移除草稿中的附件、文件引用或反馈，再运行此命令。",
                "Remove attachments, references and feedback before running this command.",
            ))
        } else if args.len() > MAX_ARGUMENT_BYTES || args.chars().any(char::is_control) {
            Some(self.tr(
                "插件命令参数过长或包含换行、控制字符。",
                "Command arguments are too long or contain line breaks or control characters.",
            ))
        } else if !self.slash_choices("").any(|current| current == command) {
            Some(self.tr(
                "插件命令已变更，请重新选择。",
                "The plugin command changed. Select it again.",
            ))
        } else {
            None
        };
        if let Some(error) = error {
            self.drafts.edit(key).notice = Some(error.into());
            cx.notify();
            return;
        }
        let end = draft.input.text.len();
        self.replace_command(0..end, "");
        self.drafts.edit(key).notice = None;
        self.persist_drafts(cx.background_executor());
        self.open_slash_command(command, args, window, cx);
        cx.notify();
    }
}
