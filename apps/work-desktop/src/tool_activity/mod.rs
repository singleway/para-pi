//! Group adjacent tool calls and reasoning in their execution order.

use super::status_animation::Mark;
use super::{
    Shell, desktop_plugins::Input as PluginInput, tool_progress, tool_result, tool_timing,
};
use crate::icons::icon;
use gpui::{
    Animation, AnimationExt, AnyElement, Context, Div, SharedString, Transformation, div,
    prelude::*, px, radians,
};
use std::time::{Duration, Instant};
use work_viewmodel::conversation::tool_display;
use work_viewmodel::conversation::transcript_view::{ActivityItem, ToolView};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolCategory {
    Delegate,
    Shell,
    Search,
    Read,
    List,
    Write,
    Edit,
}

impl ToolCategory {
    const ALL: [Self; 7] = [
        Self::Delegate,
        Self::Shell,
        Self::Search,
        Self::Read,
        Self::List,
        Self::Write,
        Self::Edit,
    ];

    pub(super) fn of(name: &str) -> Option<Self> {
        if tool_display::is_shell(name) {
            Some(Self::Shell)
        } else if tool_display::is_read(name) {
            Some(Self::Read)
        } else if tool_display::is_write(name) {
            Some(Self::Write)
        } else if tool_display::is_file_change(name) {
            Some(Self::Edit)
        } else if tool_display::is_list(name) {
            Some(Self::List)
        } else if tool_display::is_search(name) {
            Some(Self::Search)
        } else if tool_display::icon(name) == "branch" {
            Some(Self::Delegate)
        } else {
            None
        }
    }
}

// Only adjacent calls with a known action may share a disclosure. Never
// combine unrelated extension calls, skill reads, answers or reasoning.
fn same_operation(left: &ActivityItem, right: &ActivityItem) -> bool {
    let (ActivityItem::Tool { block: a, .. }, ActivityItem::Tool { block: b, .. }) = (left, right)
    else {
        return false;
    };
    ToolCategory::of(&a.name).is_some_and(|kind| ToolCategory::of(&b.name) == Some(kind))
}

const BRANCH_INSET: f32 = 8.;
const COMBINED_PREFIX: &str = "combined/";

fn distinct_paths(tools: &[&ToolView], history: &[serde_json::Value]) -> Option<usize> {
    use super::tool_files::FileLocation;
    let mut paths = std::collections::HashSet::new();
    for tool in tools {
        // A patch may touch several files. Its single target argument cannot
        // establish the total. Never infer filenames from tool output.
        if !tool_display::is_read(&tool.name)
            && !tool_display::is_edit(&tool.name)
            && !tool_display::is_write(&tool.name)
        {
            return None;
        }
        let path = match tool.historical_arguments(history) {
            Some(args) if args.is_object() => {
                if args["redacted"] == true {
                    return None;
                }
                FileLocation::from_arguments(args)?
            }
            _ => {
                let args: serde_json::Value =
                    serde_json::from_str(&tool.display_arguments(history)).ok()?;
                if args["redacted"] == true {
                    return None;
                }
                FileLocation::from_arguments(&args)?
            }
        };
        if path.trim().is_empty() || path.chars().any(char::is_control) {
            return None;
        }
        paths.insert(path);
    }
    Some(paths.len())
}

impl Shell {
    pub(super) fn activity_name(&self, kind: ToolCategory) -> &'static str {
        match kind {
            ToolCategory::Delegate => self.tr("委派任务", "Delegate task"),
            ToolCategory::Shell => self.tr("运行命令", "Run commands"),
            ToolCategory::Search => self.tr("搜索", "Search"),
            ToolCategory::Read => self.tr("读取文件", "Read files"),
            ToolCategory::List => self.tr("列出文件", "List files"),
            ToolCategory::Write => self.tr("写入文件", "Write files"),
            ToolCategory::Edit => self.tr("编辑文件", "Edit files"),
        }
    }

    pub(super) fn activity_branch(&self, content: impl IntoElement) -> Div {
        div()
            .min_w_0()
            .ml(px(BRANCH_INSET))
            .pl(px(BRANCH_INSET))
            .border_l_1()
            .border_color(self.palette.strong_line)
            .child(content)
    }

    pub(super) fn activity_transitioning(&self, key: &str) -> bool {
        self.motion.enabled()
            && self
                .transcript
                .reading
                .transitioning(key, self.motion.normal)
    }

    // Fade only the newly revealed content. The header, answer and scroll
    // bounds stay at their final positions throughout the transition.
    pub(super) fn fade_activity(&self, content: Div, fade: bool) -> AnyElement {
        if !fade || !self.motion.enabled() {
            return content.into_any_element();
        }
        content
            .with_animation(
                "activity-fade",
                Animation::new(self.motion.normal),
                |row, t| row.opacity(1. - (1. - t).powi(3)),
            )
            .into_any_element()
    }

    pub(super) fn activity_arrow(&self, key: &str, open: bool, size: f32) -> AnyElement {
        if !self.activity_transitioning(key) {
            return icon(
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                size,
                self.palette.muted,
            )
            .into_any_element();
        }
        icon("chevron-right", size, self.palette.muted)
            .with_animation(
                ("turn-arrow", usize::from(open)),
                Animation::new(self.motion.normal),
                move |svg, t| {
                    let f = (1. - t).powi(3);
                    svg.with_transformation(Transformation::rotate(radians(
                        std::f32::consts::FRAC_PI_2 * if open { 1. - f } else { f },
                    )))
                },
            )
            .into_any_element()
    }

    pub(super) fn completed_group_label(&self, tools: &[&ToolView]) -> Option<String> {
        if !tools.iter().all(|t| t.status == "completed") {
            return None;
        }
        let kind = ToolCategory::of(&tools.first()?.name)?;
        if !tools
            .iter()
            .all(|t| ToolCategory::of(&t.name) == Some(kind))
        {
            return None;
        }
        let zh = self.preferences.locale == super::settings::Locale::ZhCn;
        let calls = tools.len();
        match kind {
            ToolCategory::Shell => Some(if zh {
                format!("已运行 {calls} 条命令")
            } else {
                format!("Ran {calls} commands")
            }),
            ToolCategory::Search => Some(if zh {
                format!("已搜索 {calls} 次")
            } else {
                format!("Ran {calls} searches")
            }),
            ToolCategory::Read | ToolCategory::Edit | ToolCategory::Write => {
                let history = self
                    .transcript
                    .user_history
                    .context
                    .as_deref()
                    .map_or(&self.transcript.history, |page| &page.messages);
                let n = distinct_paths(tools, history)?;
                let verb = if kind == ToolCategory::Read {
                    self.tr("已查看", "Read")
                } else {
                    self.tr("已修改", "Edited")
                };
                Some(if zh {
                    format!("{verb} {n} 个文件")
                } else if n == 1 {
                    format!("{verb} 1 file")
                } else {
                    format!("{verb} {n} files")
                })
            }
            _ => None,
        }
    }

    // Keep marks below the history banner and jump-to-latest button when
    // those controls can overlap a row. Inline plugin views paint in place too.
    fn overlay_tool_marks(&self) -> bool {
        self.uses_transcript_cache()
            && !self.transcript.reading.later_content()
            && !self.transcript.earlier.has_status()
    }

    pub(super) fn tool_state_icon(&self, status: &str, animate: bool) -> gpui::Stateful<Div> {
        let palette = self.palette;
        let (shape, color, label) = match status {
            "running" => ("spinner", palette.info, self.tr("运行中", "Running")),
            "completed" => ("check", palette.success, self.tr("已完成", "Completed")),
            "failed" => ("circle-alert", palette.danger, self.tr("失败", "Failed")),
            "cancelled" => ("x", palette.warning, self.tr("已取消", "Cancelled")),
            _ => (
                "info",
                palette.muted,
                self.tr("结果未观察", "Result unavailable"),
            ),
        };
        let slot = div().id("tool-status").size(px(14.0)).flex_none();
        let slot = if status != "running" || !animate {
            slot.child(icon(shape, 14.0, color))
        } else if self.overlay_tool_marks() {
            slot.child(self.transcript.indicators.slot(Mark::ToolSpinner, color))
        } else {
            slot.child(self.status_spinner(
                "tool-running-spinner",
                Duration::from_millis(800),
                icon(shape, 14.0, color),
            ))
        };
        self.navigation_tooltip(slot, label)
    }

    pub(super) fn activity_progress_dot(&self, label: &'static str) -> gpui::Stateful<Div> {
        let color = self.palette.success;
        let dot = if self.overlay_tool_marks() {
            self.transcript
                .indicators
                .slot(Mark::ProgressDot, color)
                .into_any_element()
        } else {
            self.status_animation(
                "activity-progress-fade",
                Duration::from_millis(1500),
                move |phase| {
                    div()
                        .size(px(6.0))
                        .rounded_full()
                        .bg(color)
                        .opacity(Mark::pulse(phase))
                },
            )
            .into_any_element()
        };
        self.navigation_tooltip(
            div()
                .id("activity-progress")
                .size(px(12.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(dot),
            label,
        )
    }

    pub(super) fn preserve_activity_position(&self) {
        let transcript = &self.transcript;
        if let Some(page) = transcript.user_history.context.as_deref() {
            page.reading.preserve_offset(&page.scroll);
        } else {
            transcript.reading.preserve_offset(&transcript.scroll);
        }
    }

    pub(super) fn activity_disclosure(
        &self,
        id: &'static str,
        key: &str,
        open: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        let key = key.to_owned();
        self.button(id, "")
            .max_w_full()
            .min_w_0()
            .h(px((self.preferences.activity_size() + 8.0).max(28.0)))
            .px(px(4.0))
            .justify_start()
            .gap(px(7.0))
            .tab_index(0)
            .tab_stop(self.navigation_keyboard_enabled() && self.layout.overlay.is_none())
            .focus(|button| button.bg(palette.hover))
            .on_click(cx.listener(move |shell, _, _, cx| {
                if shell.preferences.minimal_activity
                    || key.starts_with(COMBINED_PREFIX)
                    || matches!(id, "turn-changes" | "todo-summary" | "todo-calls")
                {
                    shell.preserve_activity_position();
                }
                if shell.motion.enabled() {
                    shell.transcript.reading.start_transition(&key);
                }
                shell
                    .transcript
                    .reading
                    .set_open(shell.session, key.clone(), !open);
                shell.schedule_reading_save(cx);
                shell.repaint_transcript(cx);
                cx.notify();
            }))
    }
}
impl Shell {
    pub(super) fn activity_group(
        &self,
        key: &str,
        items: &[ActivityItem],
        progress: Option<&'static str>,
        tail: bool,
        history: &[serde_json::Value],
        cx: &Context<Self>,
    ) -> AnyElement {
        let expanded = self.preferences.expand_tool_activity;
        let mut group = div()
            .id(SharedString::from(key.to_owned()))
            .w_full()
            .flex()
            .flex_col()
            .gap_2();
        let now = Instant::now();
        let live = self.transcript.user_history.context.is_none();
        let mut sections =
            display_sections(items, self.preferences.merge_activity(), history).peekable();
        while let Some((section, combined)) = sections.next() {
            let last = sections.peek().is_none() && !expanded;
            let running = section.iter().any(|item| {
                matches!(item, ActivityItem::Tool { block, .. } if block.status == "running")
            });
            let progress = progress.filter(|_| running || (tail && last));
            if is_todo(&section[0]) {
                group = group.children(self.todo_activity(section, history, cx));
                continue;
            }
            if self.preferences.minimal_activity {
                group = group.children(section.chunk_by(same_operation).map(|calls| {
                    let item = &calls[0];
                    if let ActivityItem::Tool { key, .. } = item
                        && calls.len() > 1
                    {
                        return self
                            .tool_activity_group(
                                &format!("minimal/group/{key}"),
                                calls,
                                None,
                                None,
                                cx,
                            )
                            .into_any_element();
                    }
                    match item {
                        ActivityItem::Note { key, .. } => self
                            .reasoning_section(
                                &format!("minimal/thinking/{key}"),
                                std::slice::from_ref(item),
                                None,
                                None,
                                cx,
                            )
                            .into_any_element(),
                        ActivityItem::Tool { key, block } => {
                            if let Some(card) = self.recorded_question(key, block, history, cx) {
                                card.into_any_element()
                            } else {
                                self.tool_card(None, &format!("minimal/tool/{key}"), block, cx)
                            }
                        }
                    }
                }));
                continue;
            }
            let elapsed = (!expanded)
                .then(|| {
                    self.runtime
                        .tool_timings
                        .group_timing(section, history, live, now)
                })
                .flatten();
            if let [ActivityItem::Tool { key, block }] = section
                && block.skill_name.is_some()
            {
                group =
                    group.child(self.tool_card(None, &format!("activity/skill/{key}"), block, cx));
                continue;
            }
            if let [ActivityItem::Tool { key, block }] = section
                && let Some(card) = self.recorded_question(key, block, history, cx)
            {
                group = group.child(card);
                continue;
            }
            if combined {
                let (ActivityItem::Note { key, .. } | ActivityItem::Tool { key, .. }) = &section[0];
                let thinking = live
                    && section.iter().any(|item| match item {
                        ActivityItem::Note { key, .. } => {
                            self.runtime.tool_timings.is_thinking(key)
                        }
                        ActivityItem::Tool { .. } => false,
                    });
                group = group.child(self.tool_activity_group(
                    &format!("{COMBINED_PREFIX}{key}"),
                    section,
                    progress.filter(|_| running || thinking),
                    elapsed,
                    cx,
                ));
                continue;
            }
            group = match &section[0] {
                ActivityItem::Note { key, .. } => {
                    let key = if expanded {
                        format!("expanded/thinking/{key}")
                    } else {
                        format!("activity/{key}")
                    };
                    let progress = progress.filter(|_| {
                        matches!(section.last(), Some(ActivityItem::Note { key, .. })
                            if self.runtime.tool_timings.is_thinking(key))
                    });
                    group.child(self.reasoning_section(&key, section, progress, elapsed, cx))
                }
                ActivityItem::Tool { .. } if expanded => {
                    group.children(section.iter().filter_map(|item| {
                        let ActivityItem::Tool { key, block } = item else {
                            return None;
                        };
                        Some(self.tool_card(None, &format!("expanded/tool/{key}"), block, cx))
                    }))
                }
                ActivityItem::Tool { key, .. } => {
                    let key = format!("activity/{key}");
                    group.child(self.tool_activity_group(
                        &key,
                        section,
                        progress.filter(|_| running),
                        elapsed,
                        cx,
                    ))
                }
            };
        }
        if self.preferences.minimal_activity {
            self.activity_branch(group).into_any_element()
        } else {
            group.into_any_element()
        }
    }

    fn reasoning_section(
        &self,
        key: &str,
        items: &[ActivityItem],
        progress: Option<&'static str>,
        duration: Option<tool_timing::ToolTiming>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let palette = self.palette;
        let size = self.preferences.activity_label_size();
        let open = self.transcript.reading.is_open(
            self.session,
            key,
            self.preferences.expand_tool_activity && !self.preferences.minimal_activity,
        );
        div()
            .id(SharedString::from(key.to_owned()))
            .debug_selector(|| format!("thinking-{key}"))
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                self.activity_disclosure("thinking-summary", key, open, cx)
                    .debug_selector(|| "thinking-summary".into())
                    .child(icon("list-checks", 14.0, palette.muted).flex_none())
                    .child(
                        self.text(self.tr("思考过程", "Reasoning"), size, palette.muted)
                            .min_w_0()
                            .truncate(),
                    )
                    .child(self.activity_arrow(key, open, 11.0))
                    .when_some(progress, |button, label| {
                        button.child(self.activity_progress_dot(label))
                    })
                    .children(self.activity_duration(duration.filter(|_| !open), true, cx)),
            )
            .when(open, |group| {
                group.child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .ml(px(10.0))
                        .pl(px(12.0))
                        .border_l_1()
                        .border_color(palette.line)
                        .children(items.iter().filter_map(|item| match item {
                            ActivityItem::Note { key, text, .. } => {
                                Some(self.render_reasoning(key, text))
                            }
                            _ => None,
                        }))
                        .map(|content| {
                            self.fade_activity(content, self.activity_transitioning(key))
                        }),
                )
            })
    }

    fn activity_duration(
        &self,
        timing: Option<tool_timing::ToolTiming>,
        reasoning: bool,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let elapsed = self.tool_duration_label(timing?, reasoning, cx)?;
        Some(
            self.navigation_tooltip(
                div()
                    .id("activity-elapsed")
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .child(icon("clock", 13.0, self.palette.muted))
                    .child(elapsed.min_w_0().truncate()),
                self.tr("本组耗时", "Group elapsed time"),
            ),
        )
    }

    fn tool_activity_group(
        &self,
        key: &str,
        items: &[ActivityItem],
        progress: Option<&'static str>,
        duration: Option<tool_timing::ToolTiming>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let history = self
            .transcript
            .user_history
            .context
            .as_deref()
            .map_or(&self.transcript.history, |page| &page.messages);
        let default_open = !self.preferences.minimal_activity
            && items.iter().any(|item| match item {
                ActivityItem::Tool { block, .. } => {
                    tool_result::show_read_preview(block)
                        || tool_result::has_tool_images(block, history)
                }
                ActivityItem::Note { .. } => false,
            });
        let open = self
            .transcript
            .reading
            .is_open(self.session, key, default_open);
        div()
            .id(SharedString::from(key.to_owned()))
            .w_full()
            .flex()
            .flex_col()
            .min_w_0()
            .items_start()
            .gap_1()
            .child(self.tool_group_header(key, items, open, progress, duration, cx))
            .when(open, |group| {
                group.child(
                    self.fade_activity(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(5.0))
                            .pl_4()
                            .children(items.iter().map(|item| match item {
                                ActivityItem::Tool {
                                    key: tool_key,
                                    block,
                                } => {
                                    let scoped;
                                    let child_key = if self.preferences.minimal_activity {
                                        scoped = format!("minimal/tool/{tool_key}");
                                        &scoped
                                    } else {
                                        tool_key
                                    };
                                    self.tool_card(Some(key), child_key, block, cx)
                                }
                                ActivityItem::Note { key: note, .. } => {
                                    let note_items = std::slice::from_ref(item);
                                    let timing = self.runtime.tool_timings.group_timing(
                                        note_items,
                                        history,
                                        self.transcript.user_history.context.is_none(),
                                        Instant::now(),
                                    );
                                    self.reasoning_section(
                                        &format!("activity/{note}"),
                                        note_items,
                                        None,
                                        timing,
                                        cx,
                                    )
                                    .into_any_element()
                                }
                            })),
                        self.activity_transitioning(key),
                    ),
                )
            })
    }

    fn tool_group_header(
        &self,
        key: &str,
        items: &[ActivityItem],
        open: bool,
        progress: Option<&'static str>,
        duration: Option<tool_timing::ToolTiming>,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let tools: Vec<_> = items
            .iter()
            .filter_map(|item| match item {
                ActivityItem::Tool { block, .. } => Some(block),
                ActivityItem::Note { .. } => None,
            })
            .collect();
        let thoughts = items.len() - tools.len();
        let (mut label, status) = self.tool_group_label(&tools, open);
        if thoughts > 0 {
            label.push_str(" · ");
            label.push_str(&self.activity_count(self.tr("思考", "Reasoning"), thoughts));
        }
        let label = SharedString::from(label);
        let palette = self.palette;
        let group_meter = if open {
            None
        } else {
            sole_running_tool(&tools).and_then(|tool| {
                let progress = self.delegate_progress(tool)?;
                Some((
                    tool,
                    tool_progress::Progress {
                        compact: true,
                        ..progress
                    },
                ))
            })
        };
        self.activity_disclosure("activity-summary", key, open, cx)
            .debug_selector(|| format!("activity-summary-{key}"))
            .w_full()
            .px_2()
            .child(icon("layers", 14.0, palette.muted).flex_none())
            .child(
                self.text(
                    label.clone(),
                    self.preferences.activity_label_size(),
                    palette.muted,
                )
                .debug_selector(|| format!("activity-label-{label}"))
                .flex_1()
                .min_w_0()
                .line_clamp(1)
                .truncate(),
            )
            .when_some(status, |button, status| {
                button.child(self.tool_state_icon(status, false))
            })
            .when_some(group_meter, |button, (tool, meter)| {
                let instance = format!("{key}/progress/{}", tool.id);
                button
                    .when(tools.len() > 1, |row| {
                        row.child(self.text(
                            self.tr("委派", "Delegate"),
                            self.preferences.activity_size() - 2.0,
                            palette.muted,
                        ))
                    })
                    .children(self.plugin_tool_message_slot(
                        work_plugin_api::slots::TOOL_MESSAGE_STATUS,
                        PluginInput {
                            instance: Some(&instance),
                            tool: Some("delegate_task"),
                            message: None,
                        },
                        Some(meter),
                        vec![meter.render(self, Default::default()).into_any_element()],
                        cx,
                    ))
            })
            .when_some(
                progress.filter(|_| group_meter.is_none()),
                |button, label| {
                    let label = if tools.iter().any(|tool| tool.status == "running") {
                        self.tr("工具运行中", "Tool running")
                    } else {
                        label
                    };
                    button.child(self.activity_progress_dot(label))
                },
            )
            .children(self.activity_duration(duration, false, cx))
            .child(self.activity_arrow(key, open, 11.0))
    }

    fn activity_count(&self, label: &str, count: usize) -> String {
        let times = self.tr("次", "");
        if times.is_empty() {
            format!("{label} ×{count}")
        } else {
            format!("{label} {count} {times}")
        }
    }

    fn tool_group_label(&self, tools: &[&ToolView], open: bool) -> (String, Option<&'static str>) {
        if self.preferences.minimal_activity
            && let Some(label) = self.completed_group_label(tools)
        {
            return (label, None);
        }
        let mut counts = [0; ToolCategory::ALL.len()];
        for tool in tools {
            if let Some(kind) = ToolCategory::of(&tool.name) {
                counts[kind as usize] += 1;
            }
        }
        let status = if self.preferences.minimal_activity
            && !open
            && tools.iter().any(|t| t.status == "running")
        {
            Some("running")
        } else if !open
            && counts[ToolCategory::Delegate as usize] > 0
            && tools.iter().all(|tool| tool.status == "completed")
        {
            Some("completed")
        } else {
            ["failed", "cancelled", "unknown"]
                .into_iter()
                .find(|status| tools.iter().any(|tool| tool.status == *status))
        };
        let mut ranked: Vec<_> = ToolCategory::ALL
            .into_iter()
            .zip(counts)
            .filter(|(_, count)| *count != 0)
            .map(|(kind, count)| (self.activity_name(kind), count))
            .collect();
        ranked.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        let label = if ranked.is_empty() {
            match tools.len() {
                1 => self.tr("1 次工具调用", "1 tool call").to_owned(),
                count => format!("{count} {}", self.tr("次工具调用", "tool calls")),
            }
        } else {
            let shown = ranked.iter().take(2);
            let remaining = tools.len() - shown.clone().map(|(_, count)| count).sum::<usize>();
            let mut summary = shown
                .map(|(label, count)| self.activity_count(label, *count))
                .collect::<Vec<_>>()
                .join(" · ");
            if remaining != 0 {
                summary.push_str(&format!(" +{remaining}"));
            }
            summary
        };
        (label, status)
    }
}
// A group percentage is meaningful only when it refers to one identifiable running call.
pub(super) fn sole_running_tool<'a>(tools: &[&'a ToolView]) -> Option<&'a ToolView> {
    let mut running = tools
        .iter()
        .copied()
        .filter(|tool| tool.status == "running");
    let only = running.next()?;
    running.next().is_none().then_some(only)
}

pub(super) fn is_todo_tool(name: &str) -> bool {
    matches!(name, "todo" | "functions.todo")
}

fn is_todo(item: &ActivityItem) -> bool {
    matches!(item, ActivityItem::Tool { block, .. } if is_todo_tool(&block.name))
}

// Keep the old grouping for any stretch without a mixed run. Tool previews,
// questions and todo cards never become children of a combined disclosure.
fn display_sections<'a>(
    items: &'a [ActivityItem],
    merge: bool,
    history: &[serde_json::Value],
) -> impl Iterator<Item = (&'a [ActivityItem], bool)> + use<'a> {
    let mut sections = Vec::new();
    let mut ordinary = 0;
    if merge {
        let mut index = 0;
        while index < items.len() {
            let start = index;
            let mut notes = 0;
            while let Some(item) = items.get(index) {
                match item {
                    ActivityItem::Note { .. } => notes += 1,
                    ActivityItem::Tool { block, .. }
                        if tool_display::is_shell(&block.name)
                            && block.skill_name.is_none()
                            && !tool_result::has_tool_images(block, history) => {}
                    _ => break,
                }
                index += 1;
            }
            if notes > 0 && index - start > notes {
                sections
                    .extend(activity_sections(&items[ordinary..start]).map(|part| (part, false)));
                sections.push((&items[start..index], true));
                ordinary = index;
            }
            // Skip the boundary for scanning but leave it in the ordinary slice.
            index += 1;
        }
    }
    sections
        .into_iter()
        .chain(activity_sections(&items[ordinary..]).map(|part| (part, false)))
}

pub(super) fn activity_sections(items: &[ActivityItem]) -> impl Iterator<Item = &[ActivityItem]> {
    let standalone = |item: &ActivityItem| {
        matches!(item, ActivityItem::Tool {block, ..}
        if block.skill_name.is_some() || super::question::is_answer_result(block))
    };
    items.chunk_by(move |a, b| {
        !standalone(a)
            && !standalone(b)
            && is_todo(a) == is_todo(b)
            && matches!(a, ActivityItem::Note { .. }) == matches!(b, ActivityItem::Note { .. })
    })
}

pub(super) fn tool_glyph(name: &str) -> &'static str {
    match tool_display::icon(name) {
        "terminal" => "terminal-square",
        "file" => "file-text",
        "edit" if tool_display::is_write(name) => "file-code",
        "edit" => "pencil",
        "search" if tool_display::is_list(name) => "folder",
        "search" => "search",
        "globe" => "globe",
        "ask" => "circle-help",
        "branch" => "git-branch",
        "plan" => "list-checks",
        _ => "settings",
    }
}

#[cfg(test)]
#[test]
fn mixed_runs_stop_at_previews_other_tools_and_prose() {
    use super::{Row, present_rows};
    use serde_json::json;
    let history = [
        json!({"role":"assistant","entryId":"start","content":[
            {"type":"thinking","thinking":"start"},
            {"type":"toolCall","id":"a","name":"bash","arguments":{}},
            {"type":"toolCall","id":"b","name":"read","arguments":{}},
            {"type":"toolCall","id":"c","name":"ls","arguments":{}},
            {"type":"toolCall","id":"d","name":"functions.bash","arguments":{}},
            {"type":"thinking","thinking":"next"},
            {"type":"toolCall","id":"image","name":"bash","arguments":{}},
            {"type":"thinking","thinking":"last"},
            {"type":"text","text":"Visible reply"},
            {"type":"toolCall","id":"other","name":"bash","arguments":{}}
        ]}),
        json!({"role":"toolResult","toolCallId":"image","toolName":"bash","content":[
            {"type":"image","mimeType":"image/png","data":"AAAA"}
        ]}),
    ];
    let rows = present_rows(
        &mut Default::default(),
        "fixture",
        &history,
        &[],
        None,
        Default::default(),
        &[],
    );
    let [
        Row::Activity { items, .. },
        Row::Assistant { .. },
        Row::Activity { items: after, .. },
    ] = rows.as_slice()
    else {
        panic!("missing activity boundary")
    };
    let lengths = |items: &[ActivityItem], merge| {
        display_sections(items, merge, &history)
            .map(|(section, combined)| (section.len(), combined))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        lengths(items, true),
        [(2, true), (2, false), (2, true), (1, false), (1, false)]
    );
    assert_eq!(lengths(after, true), [(1, false)]);
    assert_eq!(
        lengths(items, false),
        activity_sections(items)
            .map(|s| (s.len(), false))
            .collect::<Vec<_>>()
    );
}
