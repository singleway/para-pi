use gpui::{Context, Div, div, prelude::*, px};
use serde_json::Value;

use super::{Shell, ToolOutput};
use crate::shell::icon;

#[path = "tool_todo.rs"]
mod todo;

const MAX_VISIBLE_ROWS: usize = 100;
const TODO_SUFFIX: &str = " completed";

struct Row<'a> {
    id: String,
    title: &'a str,
    status: &'a str,
    note: String,
}

struct List<'a> {
    heading: Option<&'a str>,
    status: Option<&'a str>,
    note: Option<&'a str>,
    rows: Vec<Row<'a>>,
    counted: bool,
}

fn detail_text(value: &Value, field: &str) -> String {
    value[field].as_str().unwrap_or_default().to_owned()
}

fn rows<'a>(
    items: &'a Value,
    title: &str,
    note: impl Fn(&Value) -> String,
) -> Option<Vec<Row<'a>>> {
    items
        .as_array()?
        .iter()
        .map(|item| {
            let id = item["id"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| item["id"].as_u64().map(|id| format!("#{id}")))?;
            let status = item["status"].as_str().or_else(|| {
                item["done"]
                    .as_bool()
                    .map(|done| if done { "completed" } else { "pending" })
            })?;
            Some(Row {
                id,
                title: item[title].as_str()?,
                status,
                note: note(item),
            })
        })
        .collect()
}

fn parse_lists<'a>(name: &str, value: &'a Value) -> Option<Vec<List<'a>>> {
    let list = |rows, counted| List {
        heading: None,
        status: None,
        note: None,
        rows,
        counted,
    };
    let lists = match name {
        "todo" => {
            let mut list = list(rows(&value["todos"], "text", |_| String::new())?, true);
            list.note = value["error"].as_str();
            vec![list]
        }
        "plan" => vec![list(
            rows(&value["nodes"], "task", |item| {
                item["deps"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })?,
            true,
        )],
        "durable" if value["version"].as_u64() == Some(1) => {
            if let Some(run) = value.pointer("/state/run").filter(|run| !run.is_null()) {
                let tools = run["tools"]
                    .as_array()?
                    .iter()
                    .map(|tool| {
                        Some(Row {
                            id: String::new(),
                            title: tool["name"].as_str()?,
                            status: tool["status"].as_str()?,
                            note: String::new(),
                        })
                    })
                    .collect::<Option<_>>()?;
                return Some(vec![List {
                    heading: Some(run["id"].as_str()?),
                    status: Some(run["status"].as_str()?),
                    note: None,
                    rows: tools,
                    counted: true,
                }]);
            }
            let state = value
                .pointer("/outcome/snapshot/state")
                .or_else(|| value.pointer("/state/state"))?;
            let queue = rows(&state["queue"], "text", |item| detail_text(item, "note"))?;
            let workflow = &state["workflow"];
            let mut lists = Vec::new();
            if !workflow.is_null() {
                lists.push(List {
                    heading: Some(workflow["name"].as_str()?),
                    status: Some(workflow["status"].as_str()?),
                    note: workflow["reason"].as_str(),
                    rows: rows(&workflow["steps"], "title", |item| {
                        detail_text(item, "note")
                    })?,
                    counted: true,
                });
            }
            if !queue.is_empty() || lists.is_empty() {
                lists.push(list(queue, false));
            }
            lists
        }
        _ => return None,
    };
    Some(lists)
}

fn progress_counts(counts: &str) -> Option<(usize, usize)> {
    let (completed, total) = counts.split_once('/')?;
    let completed = completed.parse().ok()?;
    let total = total.parse().ok()?;
    (completed <= total).then_some((completed, total))
}

fn legacy_list<'a>(name: &str, text: &'a str) -> Option<List<'a>> {
    let (empty, suffix) = match name {
        "todo" => ("No todos", TODO_SUFFIX),
        "plan" => ("plan is empty", " done"),
        _ => return None,
    };
    let mut lines = text.trim().lines();
    let heading = lines.next()?;
    let note = if heading == empty {
        None
    } else {
        progress_counts(heading.strip_suffix(suffix)?)?;
        Some(heading)
    };
    let rows = lines
        .map(|line| {
            let (mark, body) = line.strip_prefix('[')?.split_once("] ")?;
            let status = match mark {
                "x" | "✓" => "completed",
                "~" | "•" => "running",
                "!" => "failed",
                "-" => "skipped",
                " " => "pending",
                _ => return None,
            };
            let (id, title, note) = if name == "todo" {
                let (id, title) = body.split_once(": ")?;
                (id.to_owned(), title, String::new())
            } else {
                let (node, deps) = body
                    .rsplit_once(" deps=[")
                    .and_then(|(node, deps)| Some((node, deps.strip_suffix(']')?)))
                    .unwrap_or((body, ""));
                let (id, state) = node.rsplit_once(' ')?;
                if !matches!(state, "pending" | "running" | "done" | "failed" | "skipped") {
                    return None;
                }
                (String::new(), id, deps.to_owned())
            };
            Some(Row {
                id,
                title,
                status,
                note,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(List {
        heading: None,
        status: None,
        note,
        rows,
        counted: false,
    })
}

fn mark(shell: &Shell, status: &str, id: impl Into<gpui::ElementId>) -> gpui::Stateful<Div> {
    let (shape, label, color) = match status {
        "done" | "completed" => (
            "check",
            shell.tr("已完成", "Completed"),
            shell.palette.success,
        ),
        "running" | "in_progress" | "claimed" => (
            "spinner",
            shell.tr("进行中", "In progress"),
            shell.palette.info,
        ),
        "failed" => (
            "circle-alert",
            shell.tr("失败", "Failed"),
            shell.palette.danger,
        ),
        "paused" => ("clock", shell.tr("已暂停", "Paused"), shell.palette.warning),
        "skipped" => ("x", shell.tr("已跳过", "Skipped"), shell.palette.muted),
        "cancelled" => ("x", shell.tr("已取消", "Cancelled"), shell.palette.warning),
        "queued" | "pending" => ("clock", shell.tr("待处理", "Pending"), shell.palette.muted),
        other => ("info", other, shell.palette.muted),
    };
    shell.navigation_tooltip(
        div().id(id).flex_none().child(icon(shape, 14.0, color)),
        label.to_owned(),
    )
}

pub(super) fn render(shell: &Shell, output: ToolOutput<'_>, _: &Context<Shell>) -> Option<Div> {
    let parsed = (output.text.len() <= 1024 * 1024 && output.text.trim_start().starts_with('{'))
        .then(|| serde_json::from_str::<Value>(output.text).ok())
        .flatten();
    let lists = output
        .details
        .and_then(|value| parse_lists(output.name, value))
        .or_else(|| {
            parsed
                .as_ref()
                .and_then(|value| parse_lists(output.name, value))
        })
        .or_else(|| legacy_list(output.name, output.text).map(|list| vec![list]))?;
    let palette = shell.palette;
    Some(
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap_2()
            .children(lists.into_iter().enumerate().map(|(index, list)| {
                let count = list
                    .rows
                    .iter()
                    .filter(|row| matches!(row.status, "completed" | "done"))
                    .count();
                let queue = output.name == "durable" && !list.counted;
                let heading = list.heading.or(queue.then(|| shell.tr("队列", "Queue")));
                let limit = MAX_VISIBLE_ROWS;
                let remaining = list.rows.len().saturating_sub(limit);
                div()
                    .id(("workflow-list", index))
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap_1()
                    .when(heading.is_some() || list.counted, |panel| {
                        panel.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .children(
                                    list.status
                                        .map(|status| mark(shell, status, "workflow-status")),
                                )
                                .children(
                                    heading.map(|title| {
                                        shell.text(title.to_owned(), 13.0, palette.text)
                                    }),
                                )
                                .child(div().flex_1())
                                .when(list.counted, |row| {
                                    row.child(shell.text(
                                        format!("{count}/{}", list.rows.len()),
                                        12.0,
                                        palette.muted,
                                    ))
                                }),
                        )
                    })
                    .children(
                        list.note
                            .map(|note| shell.text(note.to_owned(), 12.0, palette.muted)),
                    )
                    .when(list.rows.is_empty(), |panel| {
                        panel.child(shell.text(
                            shell.tr("暂无条目", "No items"),
                            12.0,
                            palette.muted,
                        ))
                    })
                    .when(!list.rows.is_empty(), |panel| {
                        panel.child(
                            div()
                                .min_w_0()
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(palette.line)
                                .bg(palette.subtle)
                                .children(list.rows.into_iter().take(limit).enumerate().map(
                                    |(i, row)| {
                                        let note = if output.name == "plan" && !row.note.is_empty()
                                        {
                                            format!(
                                                "{} {}",
                                                shell.tr("依赖", "Depends on"),
                                                row.note
                                            )
                                        } else {
                                            row.note
                                        };
                                        div()
                                            .min_w_0()
                                            .flex()
                                            .items_start()
                                            .gap_2()
                                            .px_2()
                                            .py_1()
                                            .when(i != 0, |row| {
                                                row.border_t_1().border_color(palette.line)
                                            })
                                            .child(mark(
                                                shell,
                                                row.status,
                                                ("workflow-row-status", i),
                                            ))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .child(shell.text(
                                                        row.title.to_owned(),
                                                        13.0,
                                                        palette.text,
                                                    ))
                                                    .when(!note.is_empty(), |row| {
                                                        row.child(shell.text(
                                                            note,
                                                            11.0,
                                                            palette.muted,
                                                        ))
                                                    }),
                                            )
                                            .when(!row.id.is_empty(), |line| {
                                                line.child(
                                                    shell
                                                        .text(row.id, 11.0, palette.muted)
                                                        .flex_none()
                                                        .max_w(px(120.0))
                                                        .truncate(),
                                                )
                                            })
                                    },
                                )),
                        )
                    })
                    .when(remaining > 0, |panel| {
                        panel.child(shell.text(
                            format!("+{remaining} · {}", shell.tr("原始输出", "Raw output")),
                            11.0,
                            palette.muted,
                        ))
                    })
            })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_plan_descriptions_dependencies_and_legacy_ids() {
        let details = json!({"nodes":[{"id":"check","task":"Check the layout","status":"pending","deps":["edit"]}]});
        let plan = parse_lists("plan", &details).unwrap();
        assert_eq!(plan[0].rows[0].title, "Check the layout");
        assert_eq!(plan[0].rows[0].note, "edit");
        assert_eq!(
            legacy_list("plan", "0/1 done\n[ ] check layout pending deps=[edit]")
                .unwrap()
                .rows[0]
                .title,
            "check layout"
        );
        assert!(legacy_list("plan", "Proposed implementation").is_none());
    }

    #[test]
    fn keeps_todo_ids_and_handles_durable_observations_and_outcomes() {
        let todos = json!({"todos":[{"id":41,"text":"Review","done":true}]});
        let parsed = parse_lists("todo", &todos).unwrap();
        assert_eq!(parsed[0].rows[0].id, "#41");
        assert_eq!(parsed[0].rows[0].status, "completed");
        let state = json!({"state":{"workflow":{"name":"Review","status":"paused","steps":[{"id":"first","title":"Read","status":"in_progress"}]},"queue":[{"id":"item-1","text":"Check output","status":"claimed"}]}});
        for result in [
            json!({"version":1,"state":state}),
            json!({"version":1,"outcome":{"snapshot":state}}),
        ] {
            let parsed = parse_lists("durable", &result).unwrap();
            assert_eq!(parsed[0].status, Some("paused"));
            assert_eq!(parsed[1].rows[0].status, "claimed");
        }
        let execution = json!({"version":1,"state":{"run":{"id":"run-1","status":"interrupted","tools":[{"name":"read","status":"unknown"}]}}});
        let lists = parse_lists("durable", &execution).unwrap();
        assert_eq!(lists[0].heading, Some("run-1"));
        assert_eq!(lists[0].rows[0].status, "unknown");
    }
}
