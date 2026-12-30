//! Device font preferences are independent of portable theme definitions.
use super::{Locale, Preferences, Shell};
use gpui::{
    Context, Div, Entity, FocusHandle, Font, FontFallbacks, FontWeight, SharedString, Subscription,
    Window, div, font, prelude::*, px,
};
use gpui_component::{
    IndexPath,
    input::{Input, InputEvent, InputState},
    select::{SearchableVec, Select, SelectEvent, SelectState},
};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use work_viewmodel::theme::theme_contract::{FontFamily, Theme};

const SYSTEM: &str = ".SystemUIFont";
const MONO: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(windows) {
    "Consolas"
} else {
    "DejaVu Sans Mono"
};
static INSTALLED: OnceLock<Vec<String>> = OnceLock::new();

pub(super) fn load_installed_fonts(cx: &gpui::App) {
    INSTALLED.get_or_init(|| {
        cx.text_system()
            .all_font_names()
            .into_iter()
            .filter(|s| !s.starts_with('.') && valid_chain(s) && !s.contains(','))
            .collect()
    });
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Overrides {
    body: String,
    heading: String,
    code: String,
    chinese: String,
}

fn valid_chain(value: &str) -> bool {
    value.is_empty()
        || (FontFamily::custom(value).is_some()
            && value.split(',').all(|s| {
                let name = unquote(s);
                !name.is_empty() && !name.contains(['/', '\\', '(', ')', '<', '>'])
            }))
}

fn unquote(s: &str) -> &str {
    let s = s.trim();
    for q in ['"', '\''] {
        if let Some(name) = s.strip_prefix(q).and_then(|v| v.strip_suffix(q)) {
            return name.trim();
        }
    }
    s
}

pub(super) fn invalid_fonts(locale: Locale) -> &'static str {
    locale.text(
        "请填写本机字体名，多个字体用英文逗号分隔。",
        "Enter local font names separated by commas.",
    )
}

pub(super) struct Fonts {
    body: Font,
    heading: Font,
    code: Font,
}
impl Preferences {
    fn fonts(&self) -> &Fonts {
        self.native_fonts.get_or_init(|| {
            self.font_preferences.resolve(
                self.theme_definition(),
                INSTALLED.get().map_or(&[], Vec::as_slice),
            )
        })
    }
    pub(in crate::shell) fn body_font(&self) -> Font {
        self.fonts().body.clone()
    }
    pub(in crate::shell) fn heading_font(&self) -> Font {
        self.fonts().heading.clone()
    }
    pub(in crate::shell) fn code_font(&self) -> Font {
        self.fonts().code.clone()
    }
}

// GPUI's glyph fallback list does not resolve a missing primary family.
fn resolve_font(family: &FontFamily, chinese: &str, installed: &[String], default: &str) -> Font {
    let mut names = Vec::<String>::new();
    let lookup = |s: &str| {
        installed
            .iter()
            .find(|n| n.eq_ignore_ascii_case(s))
            .map(String::as_str)
    };
    if matches!(family, FontFamily::Code) {
        names.push(MONO.into());
    }
    for part in family.stack().split(',') {
        let name = unquote(part);
        let candidate = match name.to_ascii_lowercase().as_str() {
            "system-ui" | "-apple-system" | "sans-serif" | ".systemuifont"
            | ".applesystemuifont" => Some(SYSTEM),
            "monospace" => Some(MONO),
            "serif" => lookup("Georgia"),
            _ => lookup(name),
        };
        if let Some(name) = candidate
            && (name != SYSTEM || names.is_empty())
            && !names.iter().any(|n| n == name)
        {
            names.push(name.into());
        }
    }
    let mut names = names.into_iter();
    let primary = names.next().unwrap_or_else(|| default.to_owned());
    let mut fallbacks = Vec::new();
    for name in chinese
        .split(',')
        .filter_map(|s| lookup(unquote(s)).map(str::to_owned))
        .chain(names)
    {
        if name != primary && !fallbacks.contains(&name) {
            fallbacks.push(name);
        }
    }
    let mut font = font(primary);
    if !fallbacks.is_empty() {
        font.fallbacks = Some(FontFallbacks::from_fonts(fallbacks));
    }
    font
}

impl Overrides {
    fn values(&self) -> [&str; 4] {
        [&self.body, &self.heading, &self.code, &self.chinese]
    }
    pub(super) fn valid(&self) -> bool {
        self.values().into_iter().all(valid_chain)
    }
    fn resolve(&self, theme: &Theme, installed: &[String]) -> Fonts {
        let t = theme.effective_design().typography;
        let resolve = |value: &str, base: FontFamily, default: &str| {
            resolve_font(
                &FontFamily::custom(value).unwrap_or(base),
                &self.chinese,
                installed,
                default,
            )
        };
        let body = resolve(&self.body, t.body_font, SYSTEM);
        let heading = if self.heading.is_empty() && !self.body.is_empty() {
            body.clone()
        } else {
            resolve(&self.heading, t.heading_font, SYSTEM)
        };
        Fonts {
            body,
            heading,
            code: resolve(&self.code, t.code_font, MONO),
        }
    }
}

type Picker = SelectState<SearchableVec<SharedString>>;
enum Field {
    Family(Entity<Picker>),
    Chain(Entity<InputState>),
}
impl Field {
    fn value(&self, cx: &gpui::App) -> String {
        match self {
            Self::Family(picker) => picker
                .read(cx)
                .selected_value()
                .map(ToString::to_string)
                .unwrap_or_default(),
            Self::Chain(input) => input.read(cx).value().trim().to_owned(),
        }
    }
}

pub(super) struct Editor {
    pub(super) focus: FocusHandle,
    original: Overrides,
    fields: [Field; 4],
    advanced: bool,
    error: Option<&'static str>,
    _events: Vec<Subscription>,
}
impl Editor {
    fn draft(&self, cx: &gpui::App) -> Overrides {
        let [body, heading, code, chinese] = self.fields.each_ref().map(|field| field.value(cx));
        Overrides {
            body,
            heading,
            code,
            chinese,
        }
    }
    pub(super) fn inputs(&self) -> impl Iterator<Item = &Entity<InputState>> {
        self.fields.iter().filter_map(|f| {
            if let Field::Chain(input) = f {
                Some(input)
            } else {
                None
            }
        })
    }
}

impl Shell {
    pub(in crate::shell) fn font_editor_open(&self) -> bool {
        self.settings.typography.is_some()
    }

    fn edit_fonts(
        &mut self,
        draft: Overrides,
        advanced: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let original = self
            .settings
            .typography
            .as_ref()
            .map(|m| m.original.clone())
            .unwrap_or_else(|| self.preferences.font_preferences.clone());
        let mut events = vec![];
        let items = INSTALLED
            .get()
            .expect("desktop font catalog")
            .iter()
            .cloned()
            .map(SharedString::from)
            .collect::<Vec<_>>();
        let fields = draft.values().map(|value| {
            if advanced {
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .default_value(value.to_owned())
                        .placeholder(self.tr("留空使用默认值", "Leave blank for default"))
                });
                events.push(cx.subscribe(&input, |shell, _, event, cx| {
                    if matches!(event, InputEvent::Change) {
                        shell.font_input_changed(cx)
                    }
                }));
                Field::Chain(input)
            } else {
                let mut options = items.clone();
                let index = if value.is_empty() {
                    None
                } else {
                    let ix = options
                        .iter()
                        .position(|n| n.as_str() == value)
                        .unwrap_or_else(|| {
                            options.push(value.to_owned().into());
                            options.len() - 1
                        });
                    Some(IndexPath::default().row(ix))
                };
                let picker = cx.new(|cx| {
                    SelectState::new(SearchableVec::new(options), index, window, cx)
                        .searchable(true)
                });
                events.push(cx.subscribe(
                    &picker,
                    |shell, _, _: &SelectEvent<SearchableVec<SharedString>>, cx| {
                        shell.font_input_changed(cx)
                    },
                ));
                Field::Family(picker)
            }
        });
        let focus = cx.focus_handle();
        focus.focus(window);
        self.settings.typography = Some(Editor {
            focus,
            original,
            fields,
            advanced,
            error: None,
            _events: events,
        });
        cx.notify();
    }
    fn font_input_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(e) = &mut self.settings.typography {
            e.error = None;
            cx.notify();
        }
    }
    pub(super) fn close_typography_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.settings.typography.take().is_none() {
            return false;
        }
        self.focus_settings_title(window);
        cx.notify();
        true
    }
    fn save_typography(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = &self.settings.typography else {
            return;
        };
        let draft = e.draft(cx);
        let original = e.original.clone();
        if draft == original {
            self.close_typography_modal(window, cx);
            return;
        }
        self.reload_device_preferences(cx);
        let error = if !draft.valid() {
            invalid_fonts(self.preferences.locale)
        } else if original != self.preferences.font_preferences {
            self.tr(
                "字体已在其他窗口更改，请重新打开。",
                "Fonts changed in another window. Reopen the editor.",
            )
        } else {
            let mut prefs = Preferences::from_value(&self.preferences.value());
            prefs.font_preferences = draft;
            if self.settings.file.save(&mut prefs).is_ok() {
                self.preferences = prefs;
                self.device_preferences_changed();
                self.settings.save_status = super::SaveStatus::Saved;
                self.apply_appearance(window.appearance(), true);
                self.repaint_transcript(cx);
                self.close_typography_modal(window, cx);
                return;
            }
            self.tr(
                "字体保存失败，已保留原设置。",
                "Could not save fonts. Previous settings retained.",
            )
        };
        if let Some(e) = &mut self.settings.typography {
            e.error = Some(error);
        }
        cx.notify();
    }
    pub(super) fn typography_controls(&self, cx: &Context<Self>) -> Div {
        let label = if self.preferences.font_preferences == Overrides::default() {
            self.tr("跟随主题", "Theme default")
        } else {
            self.tr("已自定义", "Customized")
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(self.text(label, 12., self.palette.muted))
            .child(
                self.setting_choice(
                    "settings-custom-typography",
                    self.tr("选择字体…", "Choose fonts…"),
                    false,
                )
                .debug_selector(|| "settings-custom-typography".into())
                .on_click(cx.listener(|s, _, w, cx| {
                    s.edit_fonts(s.preferences.font_preferences.clone(), false, w, cx)
                })),
            )
    }
    pub(super) fn typography_modal(&self, viewport: (f32, f32), cx: &Context<Self>) -> Option<Div> {
        let editor = self.settings.typography.as_ref()?;
        let draft = editor.draft(cx);
        let fonts = draft.resolve(self.preferences.theme_definition(), INSTALLED.get()?);
        let palette = self.palette;
        let default = self.tr("跟随主题", "Theme default");
        let labels = [
            (self.tr("正文", "Body"), default),
            (
                self.tr("标题", "Headings"),
                if draft.body.is_empty() {
                    default
                } else {
                    self.tr("跟随正文", "Same as body")
                },
            ),
            (self.tr("代码", "Code"), default),
            (
                self.tr("中文回退", "CJK fallback"),
                self.tr("自动", "Automatic"),
            ),
        ];
        let mut body = div().flex().flex_col().gap_3();
        const LABEL_WIDTH: f32 = 100.;
        for (index, ((label, placeholder), field)) in
            labels.into_iter().zip(&editor.fields).enumerate()
        {
            let control = match field {
                Field::Family(picker) => Select::new(picker)
                    .cleanable(true)
                    .placeholder(placeholder)
                    .search_placeholder(self.tr("搜索本机字体", "Search installed fonts"))
                    .into_any_element(),
                Field::Chain(input) => Input::new(input).into_any_element(),
            };
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        self.text(label, 13., palette.text)
                            .w(px(LABEL_WIDTH))
                            .flex_none(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(self.settings_choice_height())
                            .debug_selector(|| format!("font-field-{index}"))
                            .child(control),
                    ),
            );
        }
        let advanced = editor.advanced;
        let switch = if advanced {
            self.tr("选择本机字体", "Installed fonts")
        } else {
            self.tr("高级设置", "Advanced")
        };
        let preview = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(palette.line)
            .bg(palette.subtle)
            .child(
                self.text(
                    self.tr("ParaPi 字体预览", "ParaPi preview"),
                    self.preferences.font_size() + 3.,
                    palette.text,
                )
                .font(fonts.heading)
                .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                self.text(
                    self.tr(
                        "中英文混排 · Hello, world! 123",
                        "Hello, world! · 中文示例 123",
                    ),
                    self.preferences.font_size(),
                    palette.text,
                )
                .font(fonts.body)
                .line_height(px(self.preferences.line_height())),
            )
            .child(
                self.text(
                    self.tr("let text = \"你好\";", "let text = \"Hello 你好\";"),
                    self.preferences.code_size(),
                    palette.text,
                )
                .font(fonts.code),
            );
        let body = body
            .when(advanced, |b| {
                b.child(self.text(
                    self.tr(
                        "按优先级输入字体名，用英文逗号分隔。",
                        "Separate font names with commas in priority order.",
                    ),
                    12.,
                    palette.muted,
                ))
            })
            .child(preview)
            .when_some(editor.error, |b, error| {
                b.child(self.text(error, 12., palette.danger))
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .child(
                        self.setting_choice("font-advanced", switch, false)
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.edit_fonts(draft.clone(), !advanced, w, cx)
                            })),
                    )
                    .child(
                        self.setting_choice("font-default", self.tr("恢复默认", "Reset"), false)
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.edit_fonts(Overrides::default(), false, w, cx)
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        self.dialog_button(
                            "typography-cancel",
                            self.tr("取消", "Cancel"),
                            true,
                            false,
                        )
                        .tab_index(0)
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.close_typography_modal(w, cx);
                        })),
                    )
                    .child(
                        self.dialog_button("typography-save", self.tr("保存", "Save"), true, true)
                            .debug_selector(|| "typography-save".into())
                            .tab_index(0)
                            .on_click(cx.listener(|s, _, w, cx| s.save_typography(w, cx))),
                    ),
            );
        Some(self.settings_modal(
            (
                "custom-typography-modal",
                self.tr("自定义字体", "Custom fonts"),
            ),
            &editor.focus,
            viewport,
            body,
            Self::close_typography_modal,
            cx,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::settings::{SettingsFile, file::validate};

    #[test]
    fn missing_primary_and_duplicate_chinese_fallbacks_resolve_in_order() {
        let installed = ["Inter", "苹方", "Noto Sans SC", "Mono"].map(str::to_owned);
        let choices = Overrides {
            body: r#"Missing, "inter", 苹方, Inter"#.into(),
            chinese: "Noto Sans SC, 苹方".into(),
            code: "Mono".into(),
            ..Default::default()
        };
        let fonts = choices.resolve(Preferences::default().theme_definition(), &installed);
        assert_eq!(fonts.body.family.as_str(), "Inter");
        assert_eq!(fonts.heading, fonts.body);
        assert_eq!(
            fonts.body.fallbacks.unwrap().fallback_list(),
            ["Noto Sans SC", "苹方"]
        );
        assert_eq!(fonts.code.family.as_str(), "Mono");
        assert_eq!(
            fonts.code.fallbacks.unwrap().fallback_list(),
            ["Noto Sans SC", "苹方"]
        );
        for bad in ["Inter,,Mono", "url(bad)", "/tmp/font", "a;display:none"] {
            assert!(validate(&serde_json::json!({"fontPreferences":{"body":bad}})).is_err());
        }
    }

    #[test]
    fn font_overrides_preserve_theme_and_reading_metrics_across_reload() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.json");
        let (mut file, mut p) = SettingsFile::load(Some(path.clone()));
        let before = (p.font_size(), p.code_size(), p.line_height());
        let theme = p.theme_definition().clone();
        p.font_preferences.body = "Inter".into();
        file.save(&mut p).unwrap();
        let (_, mut loaded) = SettingsFile::load(Some(path));
        assert_eq!(loaded.font_preferences.body, "Inter");
        assert_eq!(loaded.theme_definition(), &theme);
        assert!(loaded.custom_themes.iter().next().is_none());
        assert_eq!(
            (loaded.font_size(), loaded.code_size(), loaded.line_height()),
            before
        );
        assert!(std::ptr::eq(loaded.fonts(), loaded.fonts()));
        loaded.theme = "paper".into();
        file.save(&mut loaded).unwrap();
        assert_eq!(loaded.font_preferences.body, "Inter");
    }

    #[cfg(feature = "ui-tests")]
    #[gpui::test]
    fn font_editor_saves_cancels_and_resets_without_creating_themes(cx: &mut gpui::TestAppContext) {
        use crate::shell::settings::Section;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.json");
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::updates::Updates::initialize(vec![], cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let mut shell = Shell::new(
                    crate::data::Snapshot::fixture(),
                    None,
                    window.appearance(),
                    cx,
                );
                (shell.settings.file, shell.preferences) = SettingsFile::load(Some(path.clone()));
                shell
            });
            crate::prepare_node_view(&view, window, cx, false);
            crate::Workbench::root(view, window, cx)
        });
        cx.simulate_resize(gpui::size(px(1200.), px(1000.)));
        let view = cx.update(|w, cx| {
            crate::Workbench::from_window(w, cx)
                .unwrap()
                .read(cx)
                .active()
        });
        cx.update(|w, cx| {
            view.update(cx, |s, cx| {
                s.settings.section = Section::Appearance;
                s.open_settings(w, cx);
                s.edit_fonts(Overrides::default(), false, w, cx);
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("typography-save").is_some());
        // Exercise actual popup prepaint. Building a closed Select does not draw its menu.
        for selector in [
            "font-field-0",
            "font-field-1",
            "font-field-2",
            "font-field-3",
        ] {
            let point = cx.debug_bounds(selector).unwrap().center();
            cx.simulate_click(point, Default::default());
            cx.run_until_parked();
            assert!(
                cx.update(|window, _| window
                    .context_stack()
                    .iter()
                    .any(|ctx| ctx.contains("List"))),
                "{selector} did not open"
            );
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            cx.update(|w, cx| {
                assert!(view.read(cx).settings.typography.is_some());
                assert!(!w.context_stack().iter().any(|ctx| ctx.contains("List")));
            });
        }
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|w, cx| {
            view.update(cx, |s, cx| {
                assert!(s.settings.typography.is_none());
                s.edit_fonts(Overrides::default(), false, w, cx);
                // Keep the keyboard selection deterministic on headless test hosts.
                let Field::Family(body) = &s.settings.typography.as_ref().unwrap().fields[0] else {
                    panic!("expected the installed font selector");
                };
                body.update(cx, |picker, cx| {
                    picker.set_items(SearchableVec::new(vec![SharedString::from("Menlo")]), w, cx);
                });
            })
        });
        cx.run_until_parked();
        let field = cx.debug_bounds("font-field-0").unwrap().center();
        cx.simulate_click(field, Default::default());
        cx.run_until_parked();
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        let save = cx.debug_bounds("typography-save").unwrap().center();
        cx.simulate_click(save, Default::default());
        cx.run_until_parked();
        let (_, saved) = SettingsFile::load(Some(path.clone()));
        assert_eq!(saved.font_preferences.body, "Menlo");
        cx.update(|w, cx| {
            view.update(cx, |s, cx| {
                assert!(s.settings.typography.is_none());
                s.edit_fonts(Overrides::default(), true, w, cx);
                let input = s
                    .settings
                    .typography
                    .as_ref()
                    .unwrap()
                    .inputs()
                    .next()
                    .unwrap()
                    .clone();
                input.update(cx, |input, cx| input.set_value("Inter, 苹方", w, cx));
            })
        });
        cx.run_until_parked();
        let point = cx.debug_bounds("typography-save").unwrap().center();
        cx.simulate_click(point, Default::default());
        cx.run_until_parked();
        let (_, p) = SettingsFile::load(Some(path.clone()));
        assert_eq!(p.font_preferences.body, "Inter, 苹方");
        cx.update(|w, cx| {
            view.update(cx, |s, cx| {
                s.edit_fonts(s.preferences.font_preferences.clone(), false, w, cx);
                assert_eq!(
                    s.settings.typography.as_ref().unwrap().draft(cx),
                    p.font_preferences
                );
                s.edit_fonts(Overrides::default(), false, w, cx);
                s.save_typography(w, cx);
            })
        });
        let (_, p) = SettingsFile::load(Some(path));
        assert_eq!(p.font_preferences, Overrides::default());
        assert_eq!(p.theme, "codex");
    }
}
