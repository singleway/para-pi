//! Shared presentation for project files, read-only checkouts and attachments.
//! Only the project Markdown caller may resolve relative image paths.
use super::{Shell, desktop_plugins::SandboxedView, settings::Locale, static_html};
use crate::theme::Palette;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui::{
    AnyElement, App, Context, IntoElement, RenderOnce, Task, Window, canvas, div, prelude::*, px,
};
use std::sync::Arc;
use work_core::api::PROJECT_TEXT_MAX_BYTES;
use work_viewmodel::conversation::{
    code_tokens,
    markdown::{self, CodeToken, Element, MarkdownView, Node},
};

// The native table lays out all cells, including those outside the viewport.
const MAX_ROWS: usize = 500;
const MAX_COLUMNS: usize = 64;
const MAX_CELLS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    Markdown,
    Html,
    Svg,
    Json,
    Code(&'static str),
    Mermaid,
    Table(u8),
}

impl Format {
    pub(super) fn for_path(path: &str) -> Option<Self> {
        let ext = std::path::Path::new(path)
            .extension()?
            .to_str()?
            .to_ascii_lowercase();
        match ext.as_str() {
            "mdx" | "mdwn" | "mkdn" | "mkdown" => Some(Self::Markdown),
            "xhtml" | "xht" | "shtml" => Some(Self::Html),
            "csv" => Some(Self::Table(b',')),
            "tsv" | "tab" => Some(Self::Table(b'\t')),
            "mmd" | "mermaid" => Some(Self::Mermaid),
            "json" | "geojson" | "webmanifest" => Some(Self::Json),
            "jsonl" | "ndjson" | "jsonc" => Some(Self::Code("json")),
            _ => match work_viewmodel::source_language::from_path(path)? {
                "markdown" => Some(Self::Markdown),
                "html" => Some(Self::Html),
                "svg" => Some(Self::Svg),
                _ => None,
            },
        }
    }

    pub(super) fn attachment(name: &str, mime: &str) -> Option<Self> {
        Self::for_path(name)
            .or_else(
                || match mime.split(';').next()?.trim().to_ascii_lowercase().as_str() {
                    "text/html" | "application/xhtml+xml" => Some(Self::Html),
                    "text/markdown" | "text/x-markdown" => Some(Self::Markdown),
                    "text/csv" => Some(Self::Table(b',')),
                    "text/tab-separated-values" => Some(Self::Table(b'\t')),
                    "image/svg+xml" => Some(Self::Svg),
                    "application/json" => Some(Self::Json),
                    "application/x-ndjson" => Some(Self::Code("json")),
                    _ => None,
                },
            )
            .or_else(|| work_viewmodel::source_language::from_path(name).map(Self::Code))
    }

    pub(super) fn present(self, text: &str, image: impl Fn(&str) -> Option<String>) -> Document {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut web = None;
        let mut limited = false;
        let view = match self {
            Self::Markdown => markdown::present_document(text, image),
            Self::Html => {
                web = Some(Arc::new(Page {
                    html: text.to_owned(),
                    interactive: text
                        .as_bytes()
                        .windows(b"<script".len())
                        .any(|s| s.eq_ignore_ascii_case(b"<script")),
                }));
                static_html::present(text)
            }
            Self::Svg => {
                // An image data URL keeps SVG scripts and external resources inert.
                let data = STANDARD.encode(text);
                web = Some(Arc::new(Page {
                    html: format!(
                        "<style>body{{margin:0;display:grid;place-items:center;height:100vh}}img{{max-width:100%;max-height:100vh}}</style><img src=\"data:image/svg+xml;base64,{data}\">"
                    ),
                    interactive: false,
                }));
                code(text, "svg")
            }
            Self::Json => code(pretty_json(text).as_deref().unwrap_or(text), "json"),
            Self::Code(language) => code(text, language),
            Self::Mermaid => code(text, "mermaid"),
            Self::Table(delimiter) => table(text, delimiter, &mut limited),
        };
        Document { view, web, limited }
    }
}

pub(super) struct Document {
    pub(super) view: MarkdownView,
    web: Option<Arc<Page>>,
    limited: bool,
}

impl Document {
    /// Only the project reader may add styles, before the page is shared with a view.
    pub(super) fn html_mut(&mut self) -> Option<&mut String> {
        Some(&mut Arc::get_mut(self.web.as_mut()?)?.html)
    }
}

#[cfg(all(test, feature = "ui-tests"))]
impl Document {
    // GPUI test windows have no native handle for a sandboxed WebView.
    pub(super) fn use_native_fallback(&mut self) {
        self.web = None;
    }
}

#[cfg(target_os = "linux")]
impl Document {
    pub(in crate::shell) fn is_web(&self) -> bool {
        self.web.is_some()
    }
}

// Formatting must preserve duplicate keys, numeric precision and escape sequences.
// Let serde validate the value, then change only whitespace outside strings.
fn pretty_json(text: &str) -> Option<String> {
    serde_json::from_str::<serde::de::IgnoredAny>(text).ok()?;
    let mut result = String::with_capacity(text.len());
    let mut indent = 0usize;
    let mut quoted = false;
    let mut escaped = false;
    let mut newline = false;
    for ch in text.chars() {
        if result.len() > PROJECT_TEXT_MAX_BYTES {
            return None;
        }
        if quoted {
            result.push(ch);
            if !escaped && ch == '"' {
                quoted = false;
            }
            escaped = !escaped && ch == '\\';
            continue;
        }
        if ch.is_ascii_whitespace() {
            continue;
        }
        if matches!(ch, '}' | ']') {
            indent = indent.checked_sub(1)?;
            newline = !result.ends_with(['{', '[']);
        }
        if newline {
            result.push('\n');
            result.extend(std::iter::repeat_n(' ', indent * 2));
        }
        result.push(ch);
        quoted = ch == '"';
        if ch == ':' {
            result.push(' ');
        }
        if matches!(ch, '{' | '[') {
            indent += 1;
        }
        newline = matches!(ch, '{' | '[' | ',');
    }
    (result.len() <= PROJECT_TEXT_MAX_BYTES).then_some(result)
}

fn code(text: &str, language: &str) -> MarkdownView {
    let tokens = code_tokens::tokenize(text, language)
        .into_iter()
        .map(|token| CodeToken {
            text: token.text.into(),
            class: token.class,
        })
        .collect();
    MarkdownView {
        nodes: vec![Node::CodeBlock {
            code: text.to_owned(),
            language: language.into(),
            tokens,
        }],
        plain: false,
        copy_text: text.into(),
    }
}

fn element(tag: Element, children: Vec<Node>) -> Node {
    Node::Element {
        tag,
        children,
        start: None,
    }
}

fn table(text: &str, delimiter: u8, limited: &mut bool) -> MarkdownView {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .from_reader(text.as_bytes());
    let mut rows = Vec::new();
    let mut remaining = MAX_CELLS;
    for record in reader.records() {
        let Ok(record) = record else {
            return code(text, "text");
        };
        if rows.len() == MAX_ROWS || remaining == 0 {
            *limited = true;
            break;
        }
        let count = record.len().min(MAX_COLUMNS).min(remaining);
        *limited |= count < record.len();
        remaining -= count;
        let tag = if rows.is_empty() {
            Element::Th
        } else {
            Element::Td
        };
        // Cells are literal text. Never interpret formulas, Markdown or HTML.
        let cells = record
            .iter()
            .take(count)
            .map(|text| element(tag, vec![Node::Text { text: text.into() }]))
            .collect();
        rows.push(element(Element::Tr, cells));
    }
    MarkdownView {
        nodes: vec![element(Element::Table, vec![element(Element::Tbody, rows)])],
        copy_text: text.to_owned(),
        plain: false,
    }
}

impl Shell {
    pub(super) fn document_preview(&self, key: &'static str, document: &Document) -> AnyElement {
        let fallback = if document.view.nodes.is_empty() {
            self.text(
                self.tr("没有可预览的内容。", "Nothing to preview."),
                13.,
                self.palette.muted,
            )
            .p_3()
            .into_any_element()
        } else {
            div()
                .id(key)
                .flex_1()
                .min_h_0()
                .min_w_0()
                .overflow_y_scroll()
                .child(
                    div()
                        .p_3()
                        .min_w_0()
                        .when(document.limited, |body| {
                            body.child(
                                self.text(
                                    self.tr(
                                        "表格仅显示部分内容，请切换到源码查看更多。",
                                        "Partial table. Switch to Source to see more.",
                                    ),
                                    12.,
                                    self.palette.muted,
                                )
                                .mb_2(),
                            )
                        })
                        .child(self.preview_markdown(
                            key,
                            &document.view,
                            self.project_keyboard_enabled(),
                        )),
                )
                .into_any_element()
        };
        let Some(page) = document
            .web
            .as_ref()
            .filter(|_| self.browser_surface_available())
        else {
            return fallback;
        };
        WebDocument {
            page: page.clone(),
            fallback,
            locale: self.preferences.locale,
            palette: self.palette,
        }
        .into_any_element()
    }
}

struct Page {
    html: String,
    interactive: bool,
}

#[derive(IntoElement)]
struct WebDocument {
    page: Arc<Page>,
    fallback: AnyElement,
    locale: Locale,
    palette: Palette,
}

struct Mount {
    view: Option<SandboxedView>,
    _watch: Task<()>,
}

impl Mount {
    fn new(window: &mut Window, cx: &mut Context<Self>, page: &Page, scripts: bool) -> Self {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let view = SandboxedView::document(window, &page.html, scripts, move || {
            let _ = tx.try_send(());
        });
        let watch = cx.spawn(async move |this, cx| {
            if rx.recv().await.is_some() {
                let _ = this.update(cx, |mount, cx| {
                    mount.view = None;
                    cx.notify();
                });
            }
        });
        Self {
            view,
            _watch: watch,
        }
    }
}

// GPUI's PopupMenu takes focus in the deferred drawing pass. Check the final
// dispatch tree when mounting, including for cached rows and tab menus. Empty
// bounds hide the native child without reloading the document on dismissal.
pub(in crate::shell) fn document_bounds(
    window: &Window,
    bounds: gpui::Bounds<gpui::Pixels>,
) -> gpui::Bounds<gpui::Pixels> {
    if window
        .context_stack()
        .iter()
        .any(|context| context.contains("PopupMenu"))
    {
        Default::default()
    } else {
        bounds
    }
}

impl RenderOnce for WebDocument {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            page,
            fallback,
            locale,
            palette,
        } = self;
        // Keep the page identity alive for exactly the consecutive frames in
        // which this preview is visible. A new file never inherits script consent.
        let id = Arc::as_ptr(&page) as usize;
        let mode = window.use_keyed_state(("document-mode", id), cx, |_, _| (page.clone(), false));
        let scripts = mode.read(cx).1;
        let key = if scripts {
            "interactive-document"
        } else {
            "static-document"
        };
        let mount = window.use_keyed_state((key, id), cx, |window, cx| {
            Mount::new(window, cx, &page, scripts)
        });
        if mount.read(cx).view.is_none() {
            return fallback;
        }
        let mount = mount.downgrade();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .when(page.interactive, |body| {
                let (label, action) = if scripts {
                    (
                        locale.text("交互预览", "Interactive preview"),
                        locale.text("关闭脚本", "Disable scripts"),
                    )
                } else {
                    (
                        locale.text("已禁用内嵌脚本", "Inline scripts disabled"),
                        locale.text("启用交互", "Enable interaction"),
                    )
                };
                body.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .bg(palette.subtle)
                        .text_size(px(12.))
                        .text_color(palette.muted)
                        .child(div().min_w_0().truncate().child(label))
                        .child(
                            div()
                                .id("toggle-document-scripts")
                                .tab_index(0)
                                .focus(|button| button.bg(palette.hover))
                                .hover(|button| button.bg(palette.hover))
                                .rounded_md()
                                .px_2()
                                .py_1()
                                .flex_none()
                                .cursor_pointer()
                                .text_color(palette.info)
                                .child(action)
                                .on_click(move |_, _, cx| {
                                    mode.update(cx, |(_, enabled), cx| {
                                        *enabled = !*enabled;
                                        cx.notify();
                                    })
                                }),
                        ),
                )
            })
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        let mount = mount.clone();
                        window.defer(cx, move |window, cx| {
                            if let Some(mount) = mount.upgrade()
                                && let Some(view) = &mount.read(cx).view
                            {
                                view.mount(window, document_bounds(window, bounds));
                            }
                        });
                    },
                )
                .flex_1()
                .min_h_0()
                .w_full(),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_and_attachment_formats_share_detection() {
        for (path, mime, format) in [
            (
                "/worktree/report.HTML",
                "text/html; charset=UTF-8",
                Format::Html,
            ),
            ("page.xHtMl", "application/xhtml+xml", Format::Html),
            ("notes.mdx", "text/markdown", Format::Markdown),
            ("vector.svg", "image/svg+xml", Format::Svg),
            ("table.CSV", "text/csv", Format::Table(b',')),
            (
                "table.tsv",
                "text/tab-separated-values",
                Format::Table(b'\t'),
            ),
            ("data.geojson", "application/json", Format::Json),
        ] {
            assert_eq!(Format::for_path(path), Some(format));
            assert_eq!(Format::attachment("unknown", mime), Some(format));
        }
        assert_eq!(Format::for_path("report.html.txt"), None);
        assert_eq!(Format::for_path("script.js"), None);
        assert_eq!(Format::for_path("flow.mmd"), Some(Format::Mermaid));
    }

    #[test]
    fn report_has_a_static_fallback_and_preserves_complete_interactive_source() {
        let html = format!(
            "<!doctype html><h1>测试报告</h1><style>body{{color:red}}</style><SCRIPT>{}</SCRIPT>",
            "/*script*/".repeat(8000)
        );
        let doc = Format::Html.present(&html, |_| None);
        let fallback = serde_json::to_string(&doc.view).unwrap();
        assert!(fallback.contains("测试报告"));
        assert!(!fallback.contains("/*script*/") && !fallback.contains("color:red"));
        let page = doc.web.unwrap();
        assert_eq!(page.html, html);
        assert!(page.interactive);
        let svg = Format::Svg
            .present("<svg><script>alert(0)</script></svg>", |_| None)
            .web
            .unwrap();
        assert!(!svg.interactive && !svg.html.contains("<script>"));
        assert!(svg.html.contains("data:image/svg+xml;base64,"));
    }

    #[test]
    fn tables_preserve_quoted_fields_and_never_turn_cell_text_into_links() {
        let doc = Format::Table(b',').present(
            "name,value\r\n\"a,b\",\"line 1\nline 2\"\r\n=foo,[label](https://example.org)",
            |_| None,
        );
        let nodes = serde_json::to_string(&doc.view.nodes).unwrap();
        assert!(nodes.contains("a,b") && nodes.contains("line 1\\nline 2"));
        assert!(nodes.contains("=foo") && nodes.contains("[label](https://example.org)"));
        assert!(!doc.limited);
        let doc = Format::Table(b'\t').present(&"a\tb\n".repeat(MAX_ROWS + 1), |_| None);
        assert!(doc.limited);
    }

    #[test]
    fn structured_data_and_mermaid_are_literal_code_blocks() {
        let json = Format::Json.present(r#"{"name":"test"}"#, |_| None);
        assert!(json.view.copy_text.contains("\n  \"name\": \"test\""));
        let exact = r#"{"x":"[ a, \" ]", "x":1234567890123456789012345,"list":[{},[]]}"#;
        let pretty = pretty_json(exact).unwrap();
        assert_eq!(pretty.matches("\"x\"").count(), 2);
        assert!(pretty.contains("1234567890123456789012345"));
        assert!(pretty.contains(r#"[ a, \" ]"#));
        let broken = Format::Json.present("{broken", |_| None);
        assert_eq!(broken.view.copy_text, "{broken");
        let diagram = Format::Mermaid.present("graph TD\nA-->B", |_| None);
        assert!(
            matches!(&diagram.view.nodes[..], [Node::CodeBlock {language,..}] if language == "mermaid")
        );
    }
}
