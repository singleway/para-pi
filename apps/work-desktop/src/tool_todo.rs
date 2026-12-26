//! A single checklist for consecutive todo snapshots. Original calls stay in
//! the transcript and are available through the normal tool detail cards.
use super::{MAX_VISIBLE_ROWS, Row, Shell, icon, legacy_list, progress_counts, rows};
use gpui::{AnyElement, Context, Div, FontWeight, SharedString, div, prelude::*, px, relative};
use serde_json::Value;
use work_viewmodel::conversation::transcript_view::ActivityItem;

const MARK_SIZE: f32 = 14.;
const BAR_WIDTH: f32 = 64.;
const BAR_HEIGHT: f32 = 4.;

fn completed(row: &Row<'_>) -> bool {
    matches!(row.status, "completed" | "done")
}

fn snapshot<'a>(text: &'a str, details: Option<&'a Value>) -> Option<Vec<Row<'a>>> {
    if let Some(details) = details {
        // The tool can return a successful envelope with an application error.
        if !details["error"].is_null() {
            return None;
        }
        if let Some(todos) = details.get("todos") {
            return rows(todos, "text", |_| String::new());
        }
    }
    // Live RPC may only expose the text. A filtered `list` omits finished
    // tasks, so don't let it replace a complete snapshot with a partial one.
    let list = legacy_list("todo", text)?;
    let counts = match list.note {
        Some(heading) => progress_counts(heading.strip_suffix(super::TODO_SUFFIX)?)?,
        None => (0, 0),
    };
    (counts
        == (
            list.rows.iter().filter(|row| completed(row)).count(),
            list.rows.len(),
        ))
        .then_some(list.rows)
}

impl Shell {
    pub(in crate::shell) fn todo_activity(
        &self,
        items: &[ActivityItem],
        history: &[Value],
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let mut cards = Vec::new();
        let mut calls = items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let ActivityItem::Tool { key, block } = item else {
                    unreachable!("todo section")
                };
                let details = block
                    .result_message
                    .and_then(|i| history.get(i)?.get("details"));
                let tasks = if block.status == "completed" && block.attachments.is_empty() {
                    snapshot(&block.output, details)
                } else {
                    None
                };
                (i, key, block, tasks)
            })
            .peekable();
        while let Some((start, key, block, list)) = calls.next() {
            let Some(mut latest) = list else {
                cards.push(self.tool_card(None, key, block, cx));
                continue;
            };
            let mut end = start + 1;
            // An empty snapshot (clear) separates two lists, even when IDs restart at zero.
            while !latest.is_empty()
                && let Some((_, _, _, Some(next))) = calls
                    .next_if(|(_, _, _, list)| list.as_ref().is_some_and(|rows| !rows.is_empty()))
            {
                latest = next;
                end += 1;
            }
            cards.push(self.todo_card(key, &items[start..end], &latest, cx));
        }
        cards
    }

    fn todo_card(
        &self,
        anchor: &str,
        calls: &[ActivityItem],
        tasks: &[Row<'_>],
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = self.palette;
        let prefix = if self.preferences.minimal_activity {
            "minimal/"
        } else {
            ""
        };
        let key = format!("{prefix}todo/{anchor}");
        let history_key = format!("{prefix}todo-calls/{anchor}");
        let reading = &self.transcript.reading;
        let open = reading.is_open(self.session, &key, !self.preferences.minimal_activity);
        let details = reading.is_open(self.session, &history_key, false);
        let done = tasks.iter().filter(|task| completed(task)).count();
        let total = tasks.len();
        let size = self.preferences.activity_size();
        let color = if done == total {
            palette.success
        } else {
            palette.info
        };
        let arrow = |shown| {
            icon(
                if shown {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                11.,
                palette.muted,
            )
            .flex_none()
        };
        let summary = self
            .activity_disclosure("todo-summary", &key, open, cx)
            .debug_selector(|| "todo-summary".into())
            .flex_1()
            .child(icon("list-checks", MARK_SIZE, palette.muted).flex_none())
            .child(
                self.text(self.tr("待办事项", "Tasks"), size, palette.text)
                    .font_weight(FontWeight::MEDIUM)
                    .min_w_0()
                    .truncate(),
            )
            .when(total > 0, |header| {
                header
                    .child(
                        self.text(format!("{done}/{total}"), size - 2., palette.muted)
                            .flex_none(),
                    )
                    .child(
                        div()
                            .w(px(BAR_WIDTH))
                            .min_w_0()
                            .h(px(BAR_HEIGHT))
                            .rounded_full()
                            .bg(palette.line)
                            .child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .bg(color)
                                    .w(relative(done as f32 / total as f32)),
                            ),
                    )
            })
            .child(arrow(open));
        let label = if calls.len() == 1 {
            self.tr("调用详情", "Details").to_owned()
        } else {
            format!("{} · {}", self.tr("调用记录", "Calls"), calls.len())
        };
        let history = self
            .activity_disclosure("todo-calls", &history_key, details, cx)
            .debug_selector(|| "todo-calls".into())
            .child(self.text(label, size - 3., palette.muted))
            .child(arrow(details));
        div()
            .id(SharedString::from(key))
            .debug_selector(|| format!("todo-card-{anchor}"))
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(palette.line)
            .bg(palette.bg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .gap_1()
                    .px_1()
                    .py_1()
                    .child(summary)
                    .child(history),
            )
            .when(open, |card| {
                card.child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .px_2()
                        .pb_2()
                        .gap_1()
                        .when(tasks.is_empty(), |list| {
                            list.child(self.text(
                                self.tr("暂无待办事项", "No tasks"),
                                size - 2.,
                                palette.muted,
                            ))
                        })
                        .children(
                            tasks
                                .iter()
                                .take(MAX_VISIBLE_ROWS)
                                .enumerate()
                                .map(|(i, row)| self.todo_row(i, row)),
                        )
                        .when(total > MAX_VISIBLE_ROWS, |list| {
                            list.child(self.text(
                                format!(
                                    "+{} · {}",
                                    total - MAX_VISIBLE_ROWS,
                                    self.tr("查看调用详情", "See call details")
                                ),
                                size - 3.,
                                palette.muted,
                            ))
                        }),
                )
            })
            .when(details, |card| {
                card.child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .gap_1()
                        .p_2()
                        .border_t_1()
                        .border_color(palette.line)
                        .children(calls.iter().filter_map(|call| {
                            let ActivityItem::Tool { key, block } = call else {
                                return None;
                            };
                            Some(self.tool_card(Some(&history_key), key, block, cx))
                        })),
                )
            })
            .into_any_element()
    }

    fn todo_row(&self, index: usize, row: &Row<'_>) -> Div {
        let palette = self.palette;
        let active = matches!(row.status, "running" | "in_progress");
        let size = self.preferences.activity_size() - 2.;
        let (shape, label, color) = match row.status {
            "completed" | "done" => ("check", self.tr("已完成", "Completed"), palette.success),
            "running" | "in_progress" => {
                ("spinner", self.tr("进行中", "In progress"), palette.info)
            }
            "pending" => ("square", self.tr("待处理", "Pending"), palette.muted),
            other => ("info", other, palette.muted),
        };
        let mark = self.navigation_tooltip(
            div()
                .id(("todo-state", index))
                .flex_none()
                .debug_selector(|| format!("todo-state-{index}-{shape}"))
                .h(px(size * 1.5))
                .flex()
                .items_center()
                .child(icon(shape, MARK_SIZE, color)),
            format!("{} · {label}", row.id),
        );
        div()
            .flex()
            .items_start()
            .min_w_0()
            .gap_2()
            .px_1()
            .py(px(2.))
            .rounded(px(5.))
            .when(active, |line| line.bg(palette.info.opacity(0.08)))
            .child(mark)
            .child(
                self.text(
                    row.title.to_owned(),
                    size,
                    if completed(row) {
                        palette.muted
                    } else {
                        palette.text
                    },
                )
                .flex_1()
                .min_w_0()
                .line_height(px(size * 1.5))
                .whitespace_normal()
                .when(active, |text| text.font_weight(FontWeight::MEDIUM)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_full_successful_todo_snapshots_replace_the_checklist() {
        let live = "1/3 completed\n[✓] #0: Check\n[•] #1: Verify\n[ ] #2: Fix";
        let tasks = snapshot(live, None).unwrap();
        assert_eq!(tasks.len(), 3);
        assert!(completed(&tasks[0]));
        assert_eq!(tasks[1].status, "running");
        assert_eq!(tasks[2].id, "#2");
        assert!(snapshot("No todos", None).unwrap().is_empty());
        assert!(snapshot("1/2 completed\n[ ] #1: Verify", None).is_none());
        assert!(snapshot("invalid", None).is_none());
        assert!(snapshot(live, Some(&json!({"error":"missing", "todos":[]}))).is_none());
        assert!(snapshot(live, Some(&json!({"todos":[{}]}))).is_none());
        let details = json!({"todos":[{"id":42,"text":"Updated", "done":true}]});
        let saved = snapshot(live, Some(&details)).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].title, "Updated");
        assert!(completed(&saved[0]));
    }
}
