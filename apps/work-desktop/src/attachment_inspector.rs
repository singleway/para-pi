//! Read-only previews owned by the workbench that opened the attachment.
use super::{
    OpenAttachment, PreviewContent, PreviewFiles, PreviewLink, Shell, action,
    image_viewer::{ImageEntry, Viewer},
};
use crate::shell::{
    Overlay, desktop_plugins,
    project_files::{Contents, Route, Tab},
    tool_files::{FileButton, FileLocation},
};
use gpui::{
    AnyElement, Context, Div, FocusHandle, ObjectFit, RenderImage, WeakFocusHandle, Window, div,
    img, prelude::*, px,
};
use std::path::Path;
use std::sync::Arc;
use work_viewmodel::conversation::markdown::FileReference;

#[cfg(target_os = "macos")]
#[path = "quick_look.rs"]
mod quick_look;

#[derive(Default)]
pub(in crate::shell) struct Panel {
    current: Option<Item>,
    pub(in crate::shell) images: super::remote_image::Cache,
    revision: u64,
    return_to: ReturnTo,
    pub(super) preview_link_focus: Option<(String, FocusHandle)>,
    pub(super) viewer: Option<Viewer>,
}

#[derive(Default)]
struct ReturnTo {
    tab: Tab,
    plugin: Option<(desktop_plugins::Surface, bool)>,
    focus: Option<WeakFocusHandle>,
    visible: bool,
    immersive: bool,
    immersive_overlay: Option<Overlay>,
}

struct Item {
    label: String,
    #[cfg(target_os = "macos")]
    native: Option<quick_look::Surface>,
    content: OpenAttachment,
}

impl Item {
    fn set(&mut self, content: OpenAttachment) {
        #[cfg(target_os = "macos")]
        {
            self.native = content.path().and_then(quick_look::Surface::new);
        }
        self.content = content;
    }
}

impl Panel {
    fn begin(&mut self, label: String, content: OpenAttachment) -> u64 {
        self.revision += 1;
        let mut item = Item {
            label,
            content: OpenAttachment::Loading,
            #[cfg(target_os = "macos")]
            native: None,
        };
        item.set(content);
        self.current = Some(item);
        self.revision
    }

    fn finish(&mut self, revision: u64, content: OpenAttachment) {
        if self.revision == revision
            && let Some(item) = &mut self.current
        {
            item.set(content);
        }
    }

    #[cfg(target_os = "macos")]
    pub(in crate::shell) fn hide_native(&self) {
        if let Some(surface) = self.current.as_ref().and_then(|item| item.native.as_ref()) {
            surface.hide();
        }
    }
}

impl OpenAttachment {
    fn path(&self) -> Option<&Path> {
        match self {
            Self::System(path) => Some(path),
            Self::Temporary(path) => Some(path.as_ref().as_ref()),
            _ => None,
        }
    }
}

impl Shell {
    // Keep the original conversation, editor tabs and drafts when the tool
    // modified a file in a different project on the same node.
    pub(in crate::shell) fn preview_change_source(
        &mut self,
        project: &str,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.node.clone() else {
            return;
        };
        let Some((_, owner)) = self
            .snapshot
            .registered_projects()
            .find(|(_, p)| p.id == project)
        else {
            return;
        };
        let label = format!("{} / {path}", owner.name);
        let request = node.read_project(project.to_owned(), Route::Source(path.to_owned()));
        self.preview_source_request(node, request, label, None, window, cx);
    }

    pub(in crate::shell) fn preview_checkout(
        &mut self,
        project: &str,
        file: &FileReference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.node.clone() else {
            return;
        };
        if !self
            .project
            .and_then(|i| self.snapshot.projects.get(i))
            .is_some_and(|p| !p.removed && p.id == project)
        {
            return;
        }
        let request = node.read_checkout(project.into(), file.path.clone());
        let label = format!("{} · {}", self.tr("只读", "Read only"), file.target());
        self.preview_source_request(node, request, label, Some(file.clone()), window, cx);
    }

    fn preview_source_request(
        &mut self,
        node: crate::data::Node,
        request: tokio::task::JoinHandle<Result<Contents, work_client::ClientError>>,
        label: String,
        checkout: Option<FileReference>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let line = checkout.as_ref().and_then(|file| file.line);
        let revision = self.show_attachment(label, OpenAttachment::Loading, window, cx);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let content = match request.await {
                Ok(Ok(Contents::Source(file))) => {
                    executor
                        .spawn(async move {
                            OpenAttachment::Preview(PreviewContent::source(
                                &file.path,
                                &file.content,
                                line,
                            ))
                        })
                        .await
                }
                Ok(Ok(Contents::Image(image))) => image
                    .into_parts()
                    .map_or(OpenAttachment::Failed, |(image, _)| {
                        OpenAttachment::Preview(PreviewContent::Image(image))
                    }),
                _ => OpenAttachment::Failed,
            };
            let _ = this.update(cx, |shell, cx| {
                if !shell
                    .node
                    .as_ref()
                    .is_some_and(|n| n.same_connection(&node))
                    || shell.attachment_panel.revision != revision
                    || shell.attachment_panel.current.is_none()
                {
                    return;
                }
                if matches!(content, OpenAttachment::Failed)
                    && let Some(file) = checkout
                    && super::is_raster_filename(&file.path)
                    && let Some(snapshot) = shell.read_image_snapshot(&file.path, None)
                {
                    let label = shell.read_snapshot_label(&file.path);
                    if let Some(item) = &mut shell.attachment_panel.current {
                        item.label = label;
                    }
                    shell.load_preview_raster(
                        revision,
                        move || snapshot.snapshot_raster(),
                        move |shell| {
                            shell
                                .node
                                .as_ref()
                                .is_some_and(|n| n.same_connection(&node))
                        },
                        cx,
                    );
                    return;
                }
                shell.finish_attachment(revision, content, cx);
            });
        })
        .detach();
    }

    pub(in crate::shell) fn clear_attachment_preview(&mut self) {
        self.attachment_panel.current = None;
        self.attachment_panel.viewer = None;
        self.attachment_panel.return_to = ReturnTo::default();
        self.attachment_panel.preview_link_focus = None;
        if self.files.tab == Tab::Attachment {
            self.files.tab = Tab::Files;
        }
    }

    pub(super) fn show_attachment(
        &mut self,
        label: String,
        content: OpenAttachment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        if let OpenAttachment::Preview(PreviewContent::Image(image)) = content {
            return self.show_image_attachment(label, image, None, window, cx);
        }
        self.show_attachment_in_inspector(label, content, window, cx)
    }

    pub(super) fn show_image_attachment(
        &mut self,
        label: String,
        image: Arc<RenderImage>,
        gallery: Option<(Arc<[ImageEntry]>, usize)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        let (entries, index) =
            gallery.unwrap_or_else(|| (Arc::from([ImageEntry::rendered(label.clone())]), 0));
        let revision = self.show_attachment_in_inspector(
            label,
            OpenAttachment::Preview(PreviewContent::Image(image.clone())),
            window,
            cx,
        );
        self.open_image_viewer(entries, index, image, true, window, cx);
        revision
    }

    fn show_attachment_in_inspector(
        &mut self,
        label: String,
        content: OpenAttachment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        if self.files.tab != Tab::Attachment
            || !self.layout.inspector_focus.contains_focused(window, cx)
        {
            self.attachment_panel.return_to.focus =
                window.focused(cx).map(|focus| focus.downgrade());
        }
        let revision = self.attachment_panel.begin(label, content);
        self.select_attachment_preview(window, cx);
        revision
    }

    fn select_attachment_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let overlay = if self.layout.immersive {
            self.layout.immersive_overlay
        } else {
            self.layout.overlay
        };
        let visible = self.desktop_inspector_open() || overlay == Some(Overlay::Inspector);
        let switching = self.files.tab != Tab::Attachment || self.plugin_ui.inspector.is_some();
        let origin = &mut self.attachment_panel.return_to;
        if switching {
            if self.files.tab != Tab::Attachment {
                origin.tab = self.files.tab;
            }
            origin.plugin = self
                .plugin_ui
                .inspector
                .clone()
                .map(|surface| (surface, self.plugin_ui.pinned));
        }
        if switching || self.layout.immersive || !visible {
            origin.visible = visible;
            origin.immersive = self.layout.immersive;
            origin.immersive_overlay = self.layout.immersive_overlay;
        }
        self.reveal_inspector(window);
        self.show_project_tab(Tab::Attachment, cx);
        cx.notify();
    }

    pub(in crate::shell) fn dismiss_focused_attachment_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.files.tab != Tab::Attachment
            || self.attachment_panel.current.is_none()
            || self.plugin_ui.inspector.is_some()
            || !(self.desktop_inspector_open() || self.layout.overlay == Some(Overlay::Inspector))
            || !self.layout.inspector_focus.contains_focused(window, cx)
        {
            return false;
        }
        self.close_attachment_preview(window, cx);
        true
    }

    pub(super) fn close_attachment_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A background tab can be closed without restoring its previous view or focus.
        if self.files.tab != Tab::Attachment || self.plugin_ui.inspector.is_some() {
            self.clear_attachment_preview();
            cx.notify();
            return;
        }
        let origin = std::mem::take(&mut self.attachment_panel.return_to);
        let tab = match origin.tab {
            Tab::Browser(id) if !self.browser_ids().contains(&id) => Tab::Files,
            tab => tab,
        };
        self.show_project_tab(tab, cx);
        self.attachment_panel.current = None;
        if let Some((surface, pinned)) = origin.plugin {
            self.plugin_ui.inspector = Some(surface);
            self.plugin_ui.pinned = pinned;
        }
        if origin.visible {
            self.layout.inspector_focus.focus(window);
        } else {
            self.close_inspector_panel(window);
        }
        if origin.immersive {
            self.toggle_immersive(window, cx);
            self.layout.immersive_overlay = origin.immersive_overlay;
        }
        if let Some(focus) = origin.focus.and_then(|focus| focus.upgrade())
            && (self.layout.overlay != Some(Overlay::Inspector)
                || self.layout.inspector_focus.contains(&focus, window))
        {
            focus.focus(window);
        }
        cx.notify();
    }

    pub(super) fn finish_attachment(
        &mut self,
        revision: u64,
        content: OpenAttachment,
        cx: &mut Context<Self>,
    ) {
        #[cfg(target_os = "linux")]
        if matches!(&content, OpenAttachment::Preview(PreviewContent::Document { document, .. }) if document.is_web())
        {
            self.ensure_gtk_events(cx);
        }
        self.attachment_panel.finish(revision, content);
        cx.notify();
    }

    pub(in crate::shell) fn attachment_panel_tab(&self, cx: &Context<Self>) -> Option<Div> {
        self.attachment_panel.current.as_ref()?;
        let selected = self.files.tab == Tab::Attachment && self.plugin_ui.inspector.is_none();
        let keyboard = self.project_keyboard_enabled();
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .rounded(px(6.0))
                .when(selected, |tab| tab.bg(self.palette.selected_bg))
                .child(
                    self.navigation_control(self.button_frame("attachment-tab"), keyboard)
                        .debug_selector(|| "attachment-tab".into())
                        .gap_1()
                        .pr_1()
                        .child(crate::icons::icon("file-text", 14.0, self.palette.muted))
                        .child(self.text(self.tr("预览", "Preview"), 12.0, self.palette.text))
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.select_attachment_preview(window, cx);
                        })),
                )
                .child(
                    self.navigation_tooltip(
                        self.navigation_control(
                            self.icon_button("close-attachment", "x", 24.0),
                            keyboard,
                        ),
                        self.tr("关闭文件预览", "Close File Preview"),
                    )
                    .debug_selector(|| "close-attachment".into())
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.close_attachment_preview(window, cx);
                    })),
                ),
        )
    }

    fn attachment_source_body(&self, body: &str, truncated: bool) -> AnyElement {
        let palette = self.palette;
        div()
            .id(("attachment-text", self.attachment_panel.revision))
            .debug_selector(|| "readonly-preview-source".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .text_size(px(14.0))
            .line_height(px(22.0))
            .text_color(palette.text)
            .child(crate::shell::rich_text::selectable_plain(body, palette))
            .when(truncated, |view| {
                view.child(self.text(
                    self.tr("仅预览部分内容（32 KiB）", "Partial preview (32 KiB)"),
                    12.0,
                    palette.muted,
                ))
            })
            .into_any_element()
    }

    pub(in crate::shell) fn attachment_panel_body(&self, cx: &Context<Self>) -> AnyElement {
        let Some(item) = self.attachment_panel.current.as_ref() else {
            return div().into_any_element();
        };
        let palette = self.palette;
        let keyboard = self.project_keyboard_enabled();
        let note = |message| {
            div()
                .px_3()
                .py_2()
                .child(self.text(message, 13.0, palette.muted))
                .into_any_element()
        };
        let body = match &item.content {
            OpenAttachment::Loading => note(self.tr("正在读取…", "Loading…")),
            OpenAttachment::Failed => {
                note(self.tr("无法读取此文件。", "Could not read this file."))
            }
            OpenAttachment::Preview(PreviewContent::Changes { diffs, incomplete }) => div()
                .id(("turn-file-diffs", self.attachment_panel.revision))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_2()
                .children(diffs.iter().enumerate().map(|(index, diff)| {
                    div()
                        .id(("turn-edit", index))
                        .mb_2()
                        .when(diffs.len() > 1, |row| {
                            row.child(
                                self.text(
                                    format!("{} {}", self.tr("改动", "Edit"), index + 1),
                                    12.0,
                                    palette.muted,
                                )
                                .mb_1(),
                            )
                        })
                        .child(self.tool_diff_preview(diff, false))
                }))
                .when(*incomplete, |body| {
                    let message = if diffs.is_empty() {
                        self.tr(
                            "此次操作未记录文本差异。",
                            "No text diff was recorded for this operation.",
                        )
                    } else {
                        self.tr(
                            "部分操作未记录文本差异。",
                            "Some operations did not record a text diff.",
                        )
                    };
                    body.child(note(message))
                })
                .when(
                    *incomplete || FileReference::parse(&item.label).is_some_and(|f| f.absolute()),
                    |body| {
                        body.children(self.tool_file_button(
                            "turn-current-file",
                            &FileLocation {
                                path: item.label.clone(),
                                line: None,
                            },
                            FileButton::ProjectLocation,
                            cx,
                        ))
                    },
                )
                .into_any_element(),
            OpenAttachment::Preview(PreviewContent::Text { body, truncated }) => {
                self.attachment_source_body(body, *truncated)
            }
            OpenAttachment::Preview(PreviewContent::Document {
                source,
                truncated,
                show_source,
                document,
            }) => {
                if *show_source {
                    self.attachment_source_body(source, *truncated)
                } else {
                    self.document_preview("readonly-file-preview", document)
                }
            }
            OpenAttachment::Preview(PreviewContent::Image(image)) => {
                let image = image.clone();
                let label = item.label.clone();
                PreviewLink {
                    button: self.navigation_tooltip(
                        div()
                            .id("enlarge-attachment-image")
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .p_2()
                            .cursor_pointer()
                            .child(
                                img(image.clone())
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                        self.tr("放大图片", "Enlarge Image"),
                    ),
                    keyboard,
                    open: move |shell: &mut Shell, window: &mut Window, cx: &mut Context<Shell>| {
                        let entries = Arc::from([ImageEntry::rendered(label.clone())]);
                        shell.open_image_viewer(entries, 0, image.clone(), false, window, cx);
                    },
                }
                .into_any_element()
            }
            OpenAttachment::Preview(PreviewContent::File(path)) => div()
                .p_3()
                .child(note(self.tr(
                    "此格式暂无内置预览。",
                    "No built-in preview for this format.",
                )))
                .when_some(path.clone(), |v, path| {
                    v.child(
                        action(
                            "reveal-attachment",
                            self.tr("在文件夹中显示", "Reveal in Folder"),
                            palette,
                            keyboard,
                        )
                        .on_click(move |_, _, cx| cx.reveal_path(&path)),
                    )
                })
                .into_any_element(),
            OpenAttachment::System(_) | OpenAttachment::Temporary(_) => {
                #[cfg(target_os = "macos")]
                if let Some(surface) = item.native.as_ref() {
                    if self.browser_surface_available() {
                        surface.element(self.dark)
                    } else {
                        div().flex_1().into_any_element()
                    }
                } else {
                    note(self.tr(
                        "此格式暂无内置预览。",
                        "No built-in preview for this format.",
                    ))
                }
                #[cfg(not(target_os = "macos"))]
                {
                    note(self.tr(
                        "此格式可用默认应用查看。",
                        "Use the default app to view this format.",
                    ))
                }
            }
        };
        let title = self.navigation_tooltip(
            self.text(item.label.clone(), 13.0, palette.text)
                .id("attachment-preview-name")
                .flex_1()
                .min_w_0()
                .truncate(),
            item.label.clone(),
        );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .h(px(36.0))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .bg(palette.subtle)
                    .border_b_1()
                    .border_color(palette.line)
                    .child(title)
                    .when_some(
                        match &item.content {
                            OpenAttachment::Preview(PreviewContent::Document {
                                show_source,
                                ..
                            }) => Some(*show_source),
                            _ => None,
                        },
                        |header, show_source| {
                            let revision = self.attachment_panel.revision;
                            header.children(
                                [
                                    (false, "readonly-preview-mode", self.tr("预览", "Preview")),
                                    (true, "readonly-source-mode", self.tr("源码", "Source")),
                                ]
                                .map(|(source, id, label)| {
                                    self.navigation_control(self.button(id, label), keyboard)
                                        .debug_selector(move || id.into())
                                        .h(px(24.0))
                                        .px(px(5.0))
                                        .when(show_source == source, |button| {
                                            button.bg(palette.hover)
                                        })
                                        .on_click(cx.listener(move |shell, _, _, cx| {
                                            let panel = &mut shell.attachment_panel;
                                            if panel.revision == revision
                                                && let Some(Item {
                                                    content:
                                                        OpenAttachment::Preview(
                                                            PreviewContent::Document {
                                                                show_source,
                                                                ..
                                                            },
                                                        ),
                                                    ..
                                                }) = panel.current.as_mut()
                                            {
                                                *show_source = source;
                                                cx.notify();
                                            }
                                        }))
                                }),
                            )
                        },
                    )
                    .when(item.content.path().is_some(), |header| {
                        header.child(
                            action(
                                "open-attachment-externally",
                                self.tr("用默认应用打开", "Open in Default App"),
                                palette,
                                keyboard,
                            )
                            .on_click(cx.listener(
                                |shell, _, _, cx| {
                                    if let Some(item) = &shell.attachment_panel.current {
                                        if let OpenAttachment::Temporary(file) = &item.content {
                                            if !cx.has_global::<PreviewFiles>() {
                                                cx.set_global(PreviewFiles::default());
                                            }
                                            let files = &mut cx.global_mut::<PreviewFiles>().0;
                                            if !files.iter().any(|f| Arc::ptr_eq(f, file)) {
                                                files.push(file.clone());
                                            }
                                        }
                                        if let Some(path) = item.content.path() {
                                            cx.open_with_system(path);
                                        }
                                    }
                                },
                            )),
                        )
                    }),
            )
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "ui-tests")]
    #[gpui::test]
    fn clicking_read_image_opens_the_captured_png_without_disk_access(
        cx: &mut gpui::TestAppContext,
    ) {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use serde_json::json;
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(403, 510, image::Rgb([42, 117, 212]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let path = "/outside-project/nonexistent-run/static-small.png";
        let mut snapshot = crate::data::Snapshot::fixture().column_catalog();
        snapshot.history = Arc::new(vec![
            json!({"role":"user","entryId":"u","content":"read"}),
            json!({"role":"assistant","entryId":"a","content":[{"type":"toolCall","id":"image-read","name":"read","arguments":{"path":path}}]}),
            json!({"role":"toolResult","entryId":"r","toolCallId":"image-read","toolName":"read","isError":false,"content":[{"type":"text","text":"PNG"},{"type":"image","mimeType":"image/png","data":STANDARD.encode(bytes.into_inner())}]}),
        ]);
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::updates::Updates::initialize(vec![], cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let mut shell = Shell::new(snapshot, None, window.appearance(), cx);
                shell.preferences.minimal_activity = false;
                shell
            });
            crate::prepare_node_view(&view, window, cx, false);
            crate::Workbench::root(view, window, cx)
        });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();
        let button = cx
            .debug_bounds("tool-read-image")
            .expect("read result image link");
        cx.simulate_click(button.center(), Default::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let view = crate::Workbench::from_window(window, cx)
                .unwrap()
                .read(cx)
                .active();
            let shell = view.read(cx);
            assert_eq!(shell.files.tab, Tab::Attachment);
            let item = shell.attachment_panel.current.as_ref().unwrap();
            assert_eq!(item.label, shell.read_snapshot_label(path));
            let OpenAttachment::Preview(PreviewContent::Image(image)) = &item.content else {
                panic!("expected captured image")
            };
            let size = image.size(0);
            assert_eq!((size.width.0, size.height.0), (403, 510));
        });
    }

    #[cfg(feature = "ui-tests")]
    #[gpui::test]
    fn embedded_html_image_opens_in_the_viewer_without_a_browser(cx: &mut gpui::TestAppContext) {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(800, 400)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let html = format!(
            r#"<article><p><img src="data:image/png;base64,{}" alt="Chart"></p></article>"#,
            STANDARD.encode(png.into_inner())
        );
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::updates::Updates::initialize(vec![], cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                Shell::new(
                    crate::data::Snapshot::fixture(),
                    None,
                    window.appearance(),
                    cx,
                )
            });
            crate::prepare_node_view(&view, window, cx, false);
            crate::Workbench::root(view, window, cx)
        });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.update(|window, cx| {
            let view = crate::Workbench::from_window(window, cx)
                .unwrap()
                .read(cx)
                .active();
            view.update(cx, |shell, cx| {
                let mut preview = PreviewContent::source("report.html", &html, None);
                let PreviewContent::Document { document, .. } = &mut preview else {
                    panic!("expected HTML preview")
                };
                document.use_native_fallback();
                shell.show_attachment(
                    "report.html".into(),
                    OpenAttachment::Preview(preview),
                    window,
                    cx,
                );
            });
        });
        cx.run_until_parked();
        let image = cx.debug_bounds("embedded-image").expect("inline chart");
        assert!(image.size.width > px(0.) && image.size.height > px(0.));
        assert!((image.size.width - image.size.height * 2.).abs() <= px(2.));
        cx.simulate_click(image.center(), Default::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("image-viewer-stage").is_some());
    }

    #[cfg(feature = "ui-tests")]
    #[gpui::test]
    fn preview_close_is_on_the_tab_and_preserves_other_tabs(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::updates::Updates::initialize(vec![], cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                Shell::new(
                    crate::data::Snapshot::fixture(),
                    None,
                    window.appearance(),
                    cx,
                )
            });
            crate::prepare_node_view(&view, window, cx, false);
            crate::Workbench::root(view, window, cx)
        });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        let view = cx.update(|window, cx| {
            crate::Workbench::from_window(window, cx)
                .unwrap()
                .read(cx)
                .active()
        });
        for background in [false, true] {
            cx.update(|window, cx| {
                view.update(cx, |shell, cx| {
                    shell.reveal_inspector(window);
                    shell.show_project_tab(Tab::Files, cx);
                    shell.show_attachment(
                        "preview.png".into(),
                        OpenAttachment::Loading,
                        window,
                        cx,
                    );
                    if background {
                        shell.show_project_tab(Tab::Changes, cx);
                    }
                })
            });
            cx.run_until_parked();
            let tab = cx.debug_bounds("attachment-tab").unwrap();
            let close = cx.debug_bounds("close-attachment").unwrap();
            assert_eq!(close.center().y, tab.center().y);
            assert_eq!(close.left(), tab.right());
            cx.simulate_click(close.center(), Default::default());
            cx.run_until_parked();
            cx.update(|_, cx| {
                let shell = view.read(cx);
                assert!(shell.attachment_panel.current.is_none());
                assert!(shell.desktop_inspector_open());
                assert!(shell.files.tab == if background { Tab::Changes } else { Tab::Files });
            });
        }
    }

    #[cfg(feature = "ui-tests")]
    #[gpui::test]
    fn readonly_documents_switch_modes_and_preserve_source_line(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::updates::Updates::initialize(vec![], cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                Shell::new(
                    crate::data::Snapshot::fixture(),
                    None,
                    window.appearance(),
                    cx,
                )
            });
            crate::prepare_node_view(&view, window, cx, false);
            crate::Workbench::root(view, window, cx)
        });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        let view = cx.update(|window, cx| {
            crate::Workbench::from_window(window, cx)
                .unwrap()
                .read(cx)
                .active()
        });
        for (path, text, line) in [
            ("/worktree/notes.md", "# Heading\n\n**Target**\n", None),
            ("/worktree/notes.md", "# Heading\n\n**Target**\n", Some(3)),
            ("/worktree/data.csv", "Heading,Value\nTarget,42", None),
            ("/worktree/data.csv", "Heading,Value\nTarget,42", Some(2)),
        ] {
            cx.update(|window, cx| {
                view.update(cx, |shell, cx| {
                    shell.show_attachment(
                        format!("只读 · {path}"),
                        OpenAttachment::Preview(PreviewContent::source(path, text, line)),
                        window,
                        cx,
                    );
                })
            });
            cx.run_until_parked();
            let mut source = line.is_some();
            for _ in 0..3 {
                cx.update(|_, cx| {
                    let shell = view.read(cx);
                    let item = shell.attachment_panel.current.as_ref().unwrap();
                    let OpenAttachment::Preview(PreviewContent::Document {
                        source: text,
                        document,
                        show_source,
                        ..
                    }) = &item.content
                    else {
                        panic!("expected a document preview");
                    };
                    assert_eq!(*show_source, source);
                    assert!(!document.view.plain);
                    assert!(document.view.copy_text.contains("Heading"));
                    assert_eq!(
                        text.trim_start_matches('*').starts_with("Target"),
                        line.is_some()
                    );
                    assert!(shell.files.tab == Tab::Attachment);
                });
                let mode = if source {
                    "readonly-preview-mode"
                } else {
                    "readonly-source-mode"
                };
                let button = cx.debug_bounds(mode).unwrap();
                cx.simulate_click(button.center(), Default::default());
                cx.run_until_parked();
                source = !source;
            }
        }
    }

    #[test]
    fn old_or_closed_preview_cannot_replace_new_content() {
        let mut panel = Panel::default();
        let first = panel.begin("a".into(), OpenAttachment::Loading);
        let second = panel.begin("b".into(), OpenAttachment::Loading);
        panel.finish(first, OpenAttachment::Failed);
        assert!(matches!(
            panel.current.as_ref().unwrap().content,
            OpenAttachment::Loading
        ));
        panel.finish(
            second,
            OpenAttachment::Preview(PreviewContent::text("ready")),
        );
        assert!(
            matches!(&panel.current.as_ref().unwrap().content, OpenAttachment::Preview(PreviewContent::Text {body, ..}) if body == "ready")
        );
        panel.current = None;
        panel.finish(second, OpenAttachment::Failed);
        assert!(panel.current.is_none());
    }
}
