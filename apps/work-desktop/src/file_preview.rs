//! Project file previews and explicit handoff to the operating system.

use std::{
    io::Write,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use gpui::{
    AnyElement, ClipboardItem, Context, Corner, ObjectFit, RenderImage, SharedString, Task, div,
    img, prelude::*, px,
};
use gpui_component::{
    Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
};
use image::ImageFormat;
#[cfg(test)]
use work_viewmodel::conversation::markdown;

use super::{Contents, Route, Shell, split_source_path};
use crate::shell::{
    document_preview::{Document, Format as TextPreview},
    message_attachments::{PreviewLink, image_viewer::ImageEntry, original_raster},
};

#[path = "project_stylesheets.rs"]
mod stylesheets;

fn extension(path: &str) -> Option<String> {
    Some(Path::new(path).extension()?.to_str()?.to_ascii_lowercase())
}

pub(super) fn image_format(path: &str) -> Option<ImageFormat> {
    match extension(path)?.as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "gif" => Some(ImageFormat::Gif),
        "webp" => Some(ImageFormat::WebP),
        "bmp" => Some(ImageFormat::Bmp),
        _ => None,
    }
}

// Paths in answers belong to the executing node, even when they are absolute.
// Keep them intact for checkout validation and never resolve them on the viewer.
pub(in crate::shell) fn answer_image_path(source: &str) -> Option<String> {
    let path = percent_encoding::percent_decode_str(source.split(['?', '#']).next()?)
        .decode_utf8()
        .ok()?;
    let file = super::FileReference::parse(&path)?;
    if file.line.is_some() || file.path.starts_with("//") {
        return None;
    }
    image_format(&file.path)?;
    Some(file.path)
}

fn document_image_path(document: &str, source: &str) -> Option<String> {
    let path = document_asset_path(document, source)?;
    image_format(&path)?;
    Some(path)
}

fn document_asset_path(document: &str, source: &str) -> Option<String> {
    let path = source.split(['?', '#']).next()?;
    let decoded = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .ok()?;
    if decoded.is_empty()
        || decoded.starts_with('/')
        || decoded.contains([':', '\\'])
        || decoded.chars().any(char::is_control)
    {
        return None;
    }
    let mut parts = document.split('/').collect::<Vec<_>>();
    parts.pop();
    for part in decoded.split('/') {
        match part {
            "" | "." => (),
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    Some(parts.join("/"))
}

pub(crate) struct ImagePreview {
    pub(super) bytes: Arc<Vec<u8>>,
    raster: Option<Arc<RenderImage>>,
}

impl ImagePreview {
    pub(in crate::shell) fn into_parts(self) -> Option<(Arc<RenderImage>, Arc<Vec<u8>>)> {
        Some((self.raster?, self.bytes))
    }

    pub(super) fn decode(mut bytes: Vec<u8>) -> Self {
        bytes.shrink_to_fit();
        let raster = image::guess_format(&bytes)
            .ok()
            .and_then(|format| crate::shell::message_attachments::preview_raster(&bytes, format));
        Self {
            bytes: Arc::new(bytes),
            raster,
        }
    }
}

pub(super) struct Preview {
    source: SharedString,
    view: Option<Document>,
    _load: Task<()>,
}

impl Shell {
    fn current_file_text(&self, file: &work_client::FileContent) -> SharedString {
        self.source_editor_text()
            .unwrap_or_else(|| file.content.clone().into())
    }

    pub(in crate::shell) fn sync_file_preview(&mut self, cx: &mut Context<Self>) {
        let Some(Ok(Contents::Source(file))) = self.files.result.as_ref() else {
            return;
        };
        let Some(format) = self.text_preview_mode(&file.path) else {
            return;
        };
        let source = self.current_file_text(file);
        if self
            .files
            .preview
            .as_ref()
            .is_some_and(|preview| preview.source == source)
        {
            return;
        }
        let sequence = self.files.sequence;
        let text = source.clone();
        let path = file.path.clone();
        #[cfg(target_os = "linux")]
        if matches!(format, TextPreview::Html | TextPreview::Svg) {
            self.ensure_gtk_events(cx);
        }
        let Some(id) = self.active_document_id().filter(|id| id.path == path) else {
            return;
        };
        let node = self.node.clone();
        let work = cx.background_executor().spawn(async move {
            let mut view = format.present(&text, |source| document_image_path(&path, source));
            let links = if format == TextPreview::Html
                && let Some(html) = view.html_mut()
            {
                stylesheets::links(&path, html)
            } else {
                Vec::new()
            };
            (view, links)
        });
        self.files.preview = Some(Preview {
            source,
            view: None,
            _load: cx.spawn(async move |this, cx| {
                let (mut view, links) = work.await;
                let current = |shell: &Shell| {
                    shell.files.sequence == sequence
                        && shell.active_document_id().as_ref() == Some(&id)
                        && match (&node, &shell.node) {
                            (Some(before), Some(now)) => before.same_connection(now),
                            (None, None) => true,
                            _ => false,
                        }
                };
                if let Some(node) = &node
                    && !links.is_empty()
                {
                    let mut sheets = Vec::new();
                    let mut remaining = work_core::api::PROJECT_TEXT_MAX_BYTES;
                    for link in links {
                        if remaining == 0 {
                            break;
                        }
                        if !this
                            .read_with(cx, |shell, _| current(shell))
                            .unwrap_or(false)
                        {
                            return;
                        }
                        let read =
                            node.read_project(id.project.clone(), Route::Source(link.path.clone()));
                        let _abort = crate::data::AbortRead(read.abort_handle());
                        if let Ok(Ok(Contents::Source(css))) = read.await
                            && css.content.len() <= remaining
                        {
                            remaining -= css.content.len();
                            sheets.push((link, css.content));
                        }
                    }
                    view = cx
                        .background_executor()
                        .spawn(async move {
                            if let Some(html) = view.html_mut() {
                                stylesheets::inline(html, sheets);
                            }
                            view
                        })
                        .await;
                }
                let _ = this.update(cx, |shell, cx| {
                    if current(shell)
                        && let Some(preview) = shell.files.preview.as_mut()
                    {
                        preview.view = Some(view);
                        cx.notify();
                    }
                });
            }),
        });
    }

    pub(super) fn text_preview_mode(&self, path: &str) -> Option<TextPreview> {
        let format = TextPreview::for_path(path)?;
        let id = self.active_document_id()?;
        (!self.files.show_source.contains(&id)).then_some(format)
    }

    pub(super) fn preview_switch(&self, path: &str, cx: &Context<Self>) -> Option<AnyElement> {
        TextPreview::for_path(path)?;
        let id = self.active_document_id()?;
        let shows_source = self.files.show_source.contains(&id);
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .children(
                    [
                        (false, self.tr("预览", "Preview")),
                        (true, self.tr("源码", "Source")),
                    ]
                    .into_iter()
                    .map(|(source, label)| {
                        let id = id.clone();
                        self.navigation_control(
                            self.button(("file-mode", usize::from(source)), label),
                            self.project_keyboard_enabled(),
                        )
                        .h(px(24.0))
                        .px(px(5.0))
                        .when(shows_source == source, |button| {
                            button.bg(self.palette.hover)
                        })
                        .on_click(cx.listener(
                            move |shell, _, window, cx| {
                                if source {
                                    shell.files.show_source.insert(id.clone());
                                    shell.request_source_focus(window);
                                } else {
                                    shell.files.show_source.remove(&id);
                                }
                                cx.notify();
                            },
                        ))
                    }),
                )
                .into_any_element(),
        )
    }

    pub(super) fn text_preview(&self) -> AnyElement {
        let Some(view) = self
            .files
            .preview
            .as_ref()
            .and_then(|preview| preview.view.as_ref())
        else {
            return self.file_loading_panel();
        };
        self.document_preview("project-text-preview", view)
    }

    pub(in crate::shell) fn preview_image_source(&self, path: &str) -> Option<(String, u64)> {
        image_format(path)?;
        let id = self.active_document_id()?;
        matches!(
            self.text_preview_mode(&id.path),
            Some(TextPreview::Markdown)
        )
        .then_some((id.project, self.files.sequence))
    }

    pub(super) fn image_preview(&self, image: &ImagePreview) -> AnyElement {
        let Some(raster) = &image.raster else {
            return self.project_note(
                self.tr("无法预览此图片。", "This image could not be previewed."),
                true,
            );
        };
        let raster = raster.clone();
        let bytes = image.bytes.clone();
        let label = self
            .active_document_id()
            .map(|id| id.path)
            .unwrap_or_else(|| self.tr("图片", "Image").into());
        PreviewLink {
            button: self.navigation_tooltip(
                div()
                    .id("enlarge-project-image")
                    .debug_selector(|| "enlarge-project-image".into())
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .p_3()
                    .cursor_pointer()
                    .child(
                        img(raster.clone())
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    ),
                self.tr("放大图片", "Enlarge Image"),
            ),
            keyboard: self.project_keyboard_enabled(),
            open: move |shell: &mut Shell, window, cx| {
                let bytes = bytes.clone();
                let entries = Arc::from([ImageEntry::new(label.clone(), move || {
                    original_raster(&bytes)
                })]);
                shell.open_image_viewer(entries, 0, raster.clone(), false, window, cx);
            },
        }
        .into_any_element()
    }

    pub(super) fn file_open_menu(&self, path: &str, cx: &Context<Self>) -> impl IntoElement {
        let relative = path.to_owned();
        let root = self
            .node
            .as_ref()
            .filter(|node| node.is_local())
            .and_then(|_| {
                self.project
                    .and_then(|index| self.snapshot.projects.get(index))
                    .map(|project| PathBuf::from(&project.path))
            });
        let labels = [
            self.tr("用默认应用打开", "Open in Default App"),
            self.tr("在文件管理器中显示", "Reveal in File Manager"),
            self.tr("保存副本…", "Save a Copy…"),
            self.tr("复制相对路径", "Copy Relative Path"),
            self.tr("复制源码", "Copy Source"),
        ];
        let can_copy_source = matches!(&self.files.result, Some(Ok(Contents::Source(_))));
        let can_export = root.is_none()
            && matches!(
                &self.files.result,
                Some(Ok(Contents::Source(_) | Contents::Image(_)))
            );
        let shell = cx.entity().downgrade();
        Button::new(("project-file-open-menu", self.files.sequence))
            .label(self.tr("打开方式", "Open With"))
            .tab_stop(self.project_keyboard_enabled())
            .ghost()
            .xsmall()
            .compact()
            .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
                let mut menu = menu;
                if let Some(root) = &root {
                    for (label, reveal) in [(labels[0], false), (labels[1], true)] {
                        let root = root.clone();
                        let relative = relative.clone();
                        let shell = shell.clone();
                        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                            match local_file(&root, &relative) {
                                Some(path) if reveal => cx.reveal_path(&path),
                                Some(path) => cx.open_with_system(&path),
                                None => {
                                    let _ = shell.update(cx, |shell, cx| {
                                        shell.files.open_error = Some(shell.tr("无法在本机找到此文件。", "This file could not be found on this computer.").to_owned());
                                        cx.notify();
                                    });
                                }
                            }
                        }));
                    }
                }
                if can_export {
                    let relative = relative.clone();
                    let shell = shell.clone();
                    menu = menu.item(PopupMenuItem::new(labels[2]).on_click(move |_, _, cx| {
                        let _ = shell.update(cx, |shell, cx| shell.export_file_copy(&relative, cx));
                    }));
                }
                if can_copy_source {
                    let shell = shell.clone();
                    menu = menu.item(PopupMenuItem::new(labels[4]).on_click(move |_, _, cx| {
                        let _ = shell.update(cx, |shell, cx| {
                            if let Some(Ok(Contents::Source(file))) = &shell.files.result {
                                let text = shell.current_file_text(file);
                                cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                            }
                        });
                    }));
                }
                let path = relative.clone();
                menu.item(PopupMenuItem::new(labels[3]).on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                }))
            })
    }

    fn export_file_copy(&mut self, path: &str, cx: &mut Context<Self>) {
        if !matches!(self.files.route.as_ref(), Some(Route::Source(open)) if open == path) {
            return;
        }
        let bytes: Arc<Vec<u8>> = match self.files.result.as_ref() {
            Some(Ok(Contents::Image(image))) => image.bytes.clone(),
            Some(Ok(Contents::Source(file))) => {
                Arc::new(self.current_file_text(file).as_bytes().to_vec())
            }
            _ => return,
        };
        let directory = std::env::current_dir().unwrap_or_default();
        let prompt = cx.prompt_for_new_path(&directory, Some(split_source_path(path).1));
        let sequence = self.files.sequence;
        self.files.open_error = None;
        cx.spawn(async move |this, cx| {
            let result = match prompt.await {
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move {
                            let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
                            let mut stage = tempfile::NamedTempFile::new_in(parent)?;
                            stage.write_all(&bytes)?;
                            stage
                                .persist(&path)
                                .map(|_| ())
                                .map_err(|error| error.error)
                        })
                        .await
                }
                Ok(Ok(None)) => return,
                _ => Err(std::io::Error::other("file picker failed")),
            };
            if let Err(error) = result {
                let _ = this.update(cx, |shell, cx| {
                    if shell.files.sequence == sequence {
                        shell.files.open_error = Some(format!(
                            "{} {error}",
                            shell.tr("无法保存副本。", "Could not save a copy.")
                        ));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
}

pub(in crate::shell) fn local_file(root: &Path, relative: &str) -> Option<PathBuf> {
    project_entry(root, relative).filter(|path| path.is_file())
}

pub(super) fn local_directory(root: &Path, relative: &str) -> Option<PathBuf> {
    project_entry(root, relative).filter(|path| path.is_dir())
}

fn project_entry(root: &Path, relative: &str) -> Option<PathBuf> {
    let path = Path::new(relative);
    if relative.contains(['\\', ':'])
        || !path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return None;
    }
    let root = root.canonicalize().ok()?;
    let entry = root.join(path).canonicalize().ok()?;
    entry.starts_with(&root).then_some(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use work_viewmodel::conversation::markdown::Node;

    #[test]
    fn answer_images_keep_checkout_paths_and_reject_non_images_and_unsafe_targets() {
        assert_eq!(
            answer_image_path("/repo/图.png").as_deref(),
            Some("/repo/图.png")
        );
        assert_eq!(
            answer_image_path(r"C:\repo\plot.jpg").as_deref(),
            Some("C:/repo/plot.jpg")
        );
        for source in [
            "../private.png",
            "a/%2e%2e/b.png",
            "bad%00.png",
            "file:///a.png",
            "//other/x.png",
            r"\\server\share\x.png",
            "https://user@host/x.png",
            "data:image/png,xx.png",
            "a/.rpi/secret.png",
            "a/.env/file.png",
            "target/x.png",
            "notes.txt",
            "a.png:3",
        ] {
            assert_eq!(answer_image_path(source), None, "{source}");
        }
    }

    #[test]
    fn document_images_stay_in_the_project() {
        let resolve = |source| document_image_path("docs/intro.md", source);
        assert_eq!(resolve("./demo.png").as_deref(), Some("docs/demo.png"));
        assert_eq!(
            resolve("../assets/界面%20示例.JPG?rev=4#preview").as_deref(),
            Some("assets/界面 示例.JPG")
        );
        for source in [
            "../../other.png",
            "..%2f..%2fsecret.png",
            "/root.png",
            "//host/image.png",
            "C:\\a.png",
            "file:///a.png",
            "data:image/png;base64,abc",
            "https://user@host/a.png",
            "bad%00.png",
            "folder%5Csecret.png",
            "note.md",
        ] {
            assert_eq!(resolve(source), None, "{source}");
        }
    }

    #[test]
    fn default_markdown_leaves_project_images_unresolved() {
        let text =
            "![ParaPi 深色界面](../assets/screen.png)\n\n![变更面板](https://example.org/diff.png)";
        let view =
            markdown::present_document(text, |source| document_image_path("docs/guide.md", source));
        let Node::Element { children, .. } = &view.nodes[0] else {
            panic!()
        };
        assert!(
            matches!(&children[0], Node::Image { href: None, project_path: Some(path), .. } if path == "assets/screen.png")
        );
        let Node::Element { children, .. } = &view.nodes[1] else {
            panic!()
        };
        assert!(
            matches!(&children[0], Node::Image { href: Some(url), project_path: None, .. } if url == "https://example.org/diff.png")
        );
        let serialized = serde_json::to_string(&view).unwrap();
        assert!(!serialized.contains("screen.png") && !serialized.contains("diff.png"));
        for message in [markdown::present(text), markdown::present_streaming(text)] {
            let Node::Element { children, .. } = &message.nodes[0] else {
                panic!()
            };
            assert!(matches!(
                children[0],
                Node::Image {
                    href: None,
                    project_path: None,
                    ..
                }
            ));
        }
    }

    #[test]
    fn image_preview_shares_the_read_buffer_with_copy_and_export() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(12, 8)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        // The preview compacts unused capacity. Start with an exact-length
        // allocation so the test measures sharing independently of realloc.
        let original = png.into_inner().into_boxed_slice().into_vec();
        assert_eq!(original.len(), original.capacity());
        let allocation = original.as_ptr();
        let preview = ImagePreview::decode(original);
        let for_export = Arc::clone(&preview.bytes);
        let (_, for_copy) = preview.into_parts().unwrap();
        assert!(Arc::ptr_eq(&for_copy, &for_export));
        assert_eq!(for_copy.as_ptr(), allocation);
    }

    #[test]
    fn relative_image_uses_the_project_reader_and_decodes_a_raster() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("project");
        std::fs::create_dir_all(folder.join("assets")).unwrap();
        image::RgbaImage::new(12, 8)
            .save(folder.join("assets/demo.png"))
            .unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let client = work_client::WorkspaceClient::local_rpc(
                    root.path().join("unused"),
                    root.path().join("node"),
                )
                .unwrap();
                let project = client
                    .create_project("fixture", folder.to_str(), false)
                    .await
                    .unwrap();
                let path = document_image_path("doc/intro.md", "../assets/demo.png").unwrap();
                let Contents::Image(preview) = Route::Source(path)
                    .read(&client, &project.id)
                    .await
                    .unwrap()
                else {
                    panic!()
                };
                let (image, original) = preview.into_parts().unwrap();
                assert_eq!((image.size(0).width.0, image.size(0).height.0), (12, 8));
                assert_eq!(
                    original.as_slice(),
                    std::fs::read(folder.join("assets/demo.png")).unwrap()
                );
            });
    }
}
