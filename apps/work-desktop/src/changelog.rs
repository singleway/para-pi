//! Packaged release notes and per-version launch state.

use std::sync::LazyLock;

use gpui::{ClipboardItem, Context, Div, FocusHandle, FontWeight, Window, div, prelude::*, px};
use work_viewmodel::conversation::markdown;

use super::{
    Shell,
    project_management::trap_dialog_focus,
    rich_text::{ReadingScroll, selectable_plain},
};

struct Notes {
    body: markdown::MarkdownView,
    changes: Option<String>,
}

impl Notes {
    fn parse(source: &str) -> Self {
        use markdown::{Element, Node};

        let mut body = markdown::present(source);
        let changes = if let Some(Node::Element {
            tag: Element::P,
            children,
            ..
        }) = body.nodes.last()
            && let [
                Node::Link {
                    href: Some(url),
                    path: _,
                    children,
                },
            ] = children.as_slice()
            && matches!(children.as_slice(), [Node::Text { text }] if text == "查看完整变更")
        {
            let url = url.clone();
            body.nodes.pop();
            Some(url)
        } else {
            None
        };
        Self { body, changes }
    }
}

static NOTES: LazyLock<Notes> = LazyLock::new(|| Notes::parse(include_str!("../RELEASE.md")));

pub(super) struct Dialog {
    focus: FocusHandle,
    reading: FocusHandle,
    back: Option<FocusHandle>,
}

/// Local crash-report modal: shows the complete persisted panic report with
/// selectable text, a Copy action and an Ignore action. No GitHub feedback.
pub(super) struct CrashReportDialog {
    focus: FocusHandle,
    reading: FocusHandle,
    back: Option<FocusHandle>,
    report: String,
}

/// Fork design decision: launching/updating the app must not automatically
/// pop up the changelog, and the About entry is removed in this fork;
/// crash-report prompts still appear.
pub(super) const AUTO_OPEN_CHANGELOG: bool = false;

fn startup_changelog_auto_opens() -> bool {
    AUTO_OPEN_CHANGELOG
}

impl Shell {
    pub(crate) fn show_startup_notices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(report) = crate::crash_report::pending() {
            self.open_crash_report(report, window, cx);
        } else if startup_changelog_auto_opens() {
            self.open_changelog(window, cx);
        }
    }

    fn open_crash_report(&mut self, report: String, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = CrashReportDialog {
            focus: cx.focus_handle(),
            reading: cx.focus_handle().tab_stop(true),
            back: window.focused(cx),
            report,
        };
        dialog.reading.focus(window);
        self.crash_report = Some(dialog);
        cx.notify();
    }

    fn close_crash_report(&mut self, copy: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.crash_report.take() else {
            return;
        };
        if copy {
            cx.write_to_clipboard(ClipboardItem::new_string(dialog.report.clone()));
        }
        crate::crash_report::clear_pending();
        if let Some(back) = dialog.back {
            back.focus(window);
        } else {
            self.focus_composer(window);
        }
        cx.notify();
    }

    pub(super) fn open_changelog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = Dialog {
            focus: cx.focus_handle(),
            reading: cx.focus_handle().tab_stop(true),
            back: window.focused(cx),
        };
        dialog.reading.focus(window);
        self.changelog = Some(dialog);
        cx.notify();
    }

    fn close_changelog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.changelog.take() else {
            return;
        };
        if let Some(back) = dialog.back {
            back.focus(window);
        } else {
            self.focus_composer(window);
        }
        cx.notify();
    }

    pub(super) fn changelog_dialog(&self, height: f32, cx: &mut Context<Self>) -> Option<Div> {
        let dialog = self.changelog.as_ref()?;
        let palette = self.palette;
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(gpui::rgba(if self.dark { 0x00000088 } else { 0x00000040 }))
                .child(
                    div()
                        .id("changelog-dialog")
                        .track_focus(&dialog.focus)
                        .map(|content| trap_dialog_focus(content, &dialog.focus))
                        .tab_group()
                        .w_full()
                        .max_w(px(680.0))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .map(|panel| palette.dialog_surface(panel))
                        .capture_key_down(cx.listener(
                            |shell, event: &gpui::KeyDownEvent, window, cx| {
                                let keys = &event.keystroke;
                                if keys.key == "escape" && !keys.modifiers.modified() {
                                    shell.close_changelog(window, cx);
                                    window.prevent_default();
                                    cx.stop_propagation();
                                }
                            },
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .h(px(48.0))
                                .flex_none()
                                .pl_5()
                                .pr_2()
                                .border_b_1()
                                .border_color(palette.line)
                                .child(
                                    self.text(self.tr("更新日志", "Changelog"), 17.0, palette.text)
                                        .flex_1()
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .when_some(NOTES.changes.as_deref(), |header, url| {
                                    header.child(
                                        self.setting_choice(
                                            "changelog-full-changes",
                                            self.tr("查看完整变更", "View Full Changelog"),
                                            false,
                                        )
                                        .on_click(move |_, _, cx| cx.open_url(url)),
                                    )
                                })
                                .child(
                                    self.navigation_tooltip(
                                        self.icon_button("changelog-close", "x", 32.0)
                                            .h(px(32.0))
                                            .tab_index(0)
                                            .border_1()
                                            .border_color(gpui::transparent_black())
                                            .focus(|button| {
                                                button.border_color(palette.strong_line)
                                            })
                                            .on_click(cx.listener(|shell, _, window, cx| {
                                                shell.close_changelog(window, cx);
                                            })),
                                        self.tr("关闭", "Close"),
                                    ),
                                ),
                        )
                        .child(ReadingScroll {
                            id: "changelog-body",
                            keyboard: true,
                            click_to_scroll: false,
                            focus: palette.strong_line,
                            viewport: div()
                                .track_focus(&dialog.reading)
                                .max_h(px((height - 82.0).clamp(0.0, 620.0)))
                                .border_1()
                                .border_color(gpui::transparent_black())
                                .px_5()
                                .py_3()
                                .child(self.render_markdown(
                                    "changelog-notes",
                                    &NOTES.body,
                                    false,
                                    true,
                                )),
                        }),
                ),
        )
    }

    pub(super) fn crash_report_dialog(&self, height: f32, cx: &mut Context<Self>) -> Option<Div> {
        let dialog = self.crash_report.as_ref()?;
        let palette = self.palette;
        let report = dialog.report.clone();
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(gpui::rgba(if self.dark { 0x00000088 } else { 0x00000040 }))
                .child(
                    div()
                        .id("crash-report-dialog")
                        .debug_selector(|| "crash-report-dialog".into())
                        .track_focus(&dialog.focus)
                        .map(|content| trap_dialog_focus(content, &dialog.focus))
                        .tab_group()
                        .w_full()
                        .max_w(px(680.0))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .rounded(px(14.0))
                        .border_1()
                        .border_color(palette.line)
                        .shadow_lg()
                        .bg(palette.bg)
                        .capture_key_down(cx.listener(
                            |shell, event: &gpui::KeyDownEvent, window, cx| {
                                let keys = &event.keystroke;
                                if keys.key == "escape" && !keys.modifiers.modified() {
                                    shell.close_crash_report(false, window, cx);
                                    window.prevent_default();
                                    cx.stop_propagation();
                                }
                            },
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .h(px(48.0))
                                .flex_none()
                                .pl_5()
                                .pr_2()
                                .border_b_1()
                                .border_color(palette.line)
                                .child(
                                    self.text(
                                        self.tr("发现上次崩溃日志", "Previous crash report found"),
                                        17.0,
                                        palette.text,
                                    )
                                        .flex_1()
                                        .font_weight(FontWeight::SEMIBOLD),
                                ),
                        )
                        .child(
                            div()
                                .px_5()
                                .py_3()
                                .flex_none()
                                .child(
                                    self.text(
                                        self.tr(
                                            "ParaPi 上次启动时发生了崩溃。完整错误信息如下（只保存在本机）：",
                                            "ParaPi crashed during the previous launch. Full error details (stored locally only):",
                                        ),
                                        13.0,
                                        palette.muted,
                                    ),
                                ),
                        )
                        .child(ReadingScroll {
                            id: "crash-report-body",
                            keyboard: true,
                            click_to_scroll: false,
                            focus: palette.strong_line,
                            viewport: div()
                                .debug_selector(|| "crash-report-body".into())
                                .track_focus(&dialog.reading)
                                .max_h(px((height - 182.0).clamp(160.0, 520.0)))
                                .border_1()
                                .border_color(gpui::transparent_black())
                                .px_5()
                                .py_3()
                                .font(self.preferences.code_font())
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(palette.text)
                                .child(selectable_plain(&report, palette)),
                        })
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_end()
                                .gap_2()
                                .pt_2()
                                .pb_2()
                                .px_5()
                                .child(
                                    self.button("crash-report-copy", self.tr("复制错误", "Copy error"))
                                        .debug_selector(|| "crash-report-copy".into())
                                        .on_click(cx.listener(|shell, _, window, cx| {
                                            shell.close_crash_report(true, window, cx);
                                        })),
                                )
                                .child(
                                    self.button("crash-report-ignore", self.tr("忽略", "Ignore"))
                                        .debug_selector(|| "crash-report-ignore".into())
                                        .on_click(cx.listener(|shell, _, window, cx| {
                                            shell.close_crash_report(false, window, cx);
                                        })),
                                ),
                        ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_does_not_auto_open_the_changelog() {
        // Fork design: after an update/launch the changelog must not pop up on
        // its own, and the About entry is removed in this fork.
        assert!(
            !startup_changelog_auto_opens(),
            "AUTO_OPEN_CHANGELOG must stay false so updates do not pop up the changelog"
        );
    }

    #[test]
    fn uses_the_generated_compare_link_as_an_action() {
        let url = "https://example.com/compare/v1...v2";
        let notes = Notes::parse(&format!("## Changes\n\n[查看完整变更]({url})"));
        assert_eq!(notes.changes.as_deref(), Some(url));
        assert_eq!(notes.body.nodes.len(), 1);
        let other = Notes::parse(&format!("## Changes\n\n[Documentation]({url})"));
        assert!(other.changes.is_none());
        assert_eq!(other.body.nodes.len(), 2);
    }

    #[cfg(feature = "ui-tests")]
    #[gpui::test]
    fn crash_report_dialog_renders_the_local_copy_and_ignore_actions(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::{Workbench, data::Snapshot};
        use gpui::{px, size};
        let report =
            "{\"panic\":\"full crash report\",\"backtrace\":\"frame 1\\nframe 2\"}".to_owned();
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::updates::Updates::initialize(vec![], cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Shell::new(Snapshot::fixture(), None, window.appearance(), cx));
            crate::prepare_node_view(&view, window, cx, false);
            Workbench::root(view, window, cx)
        });
        cx.simulate_resize(size(px(1100.), px(800.)));
        let view = cx.update(|window, cx| {
            let view = Workbench::from_window(window, cx)
                .unwrap()
                .read(cx)
                .active();
            view.update(cx, |shell, cx| {
                shell.open_crash_report(report.clone(), window, cx);
            });
            view
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("crash-report-dialog").is_some());
        assert!(cx.debug_bounds("crash-report-body").is_some());
        assert!(cx.debug_bounds("crash-report-copy").is_some());
        assert!(cx.debug_bounds("crash-report-ignore").is_some());
        cx.update(|_, cx| {
            let shell = view.read(cx);
            assert_eq!(
                shell.crash_report.as_ref().unwrap().report.clone(),
                report.clone()
            );
        });
    }
}
