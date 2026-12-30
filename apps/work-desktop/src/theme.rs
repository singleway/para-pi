//! Portable theme definitions and their native GPUI palette.

use std::sync::OnceLock;

use gpui::{Hsla, Pixels, px, rgb, rgba};
use serde_json::Value;
use work_viewmodel::theme::theme_contract::{self, MAX_CUSTOM_THEMES, Theme};

pub fn presets() -> &'static [Theme] {
    static PRESETS: OnceLock<Vec<Theme>> = OnceLock::new();
    PRESETS.get_or_init(theme_contract::presets)
}

pub fn preset(id: &str) -> Option<&'static Theme> {
    presets().iter().find(|theme| theme.id == id)
}

#[derive(Clone, Default)]
pub struct CustomThemes(Vec<Theme>);

impl CustomThemes {
    pub fn parse(value: Option<&Value>) -> Result<Self, String> {
        let mut catalog = Self::default();
        if let Some(value) = value {
            let themes = value
                .as_array()
                .ok_or("customThemes 必须是主题定义数组。")?;
            for definition in themes {
                let theme = theme_contract::parse_theme(definition)?;
                if preset(&theme.id).is_some() || catalog.get(&theme.id).is_some() {
                    return Err(format!("customThemes 中的主题 ID {} 已被使用。", theme.id));
                }
                catalog.insert(theme)?;
            }
        }
        Ok(catalog)
    }

    pub fn insert(&mut self, theme: Theme) -> Result<(), String> {
        if let Some(existing) = preset(&theme.id).or_else(|| self.get(&theme.id)) {
            return if *existing == theme {
                Ok(())
            } else {
                Err(format!(
                    "主题 ID {} 已被使用。请修改 JSON 中的 theme.id 再导入。",
                    theme.id
                ))
            };
        }
        if self.0.len() >= MAX_CUSTOM_THEMES {
            return Err(format!("最多可保存 {MAX_CUSTOM_THEMES} 个自定义主题。"));
        }
        self.0.push(theme);
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&Theme> {
        self.iter().find(|theme| theme.id == id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Theme> {
        self.0.iter()
    }

    pub fn value(&self) -> Value {
        Value::Array(self.iter().map(theme_contract::theme_value).collect())
    }
}

// Desktop surface sizes do not change the hit areas or the column geometry.
const MENU_RADIUS: Pixels = px(10.);
const DIALOG_RADIUS: Pixels = px(14.);
pub const EDITOR_RADIUS: Pixels = px(19.);
const MIN_TEXT_CONTRAST: f64 = 4.5;

fn contrast(a: Hsla, b: Hsla) -> f64 {
    let hex = |color: Hsla| format!("#{:06x}", u32::from(color.to_rgb()) >> 8);
    theme_contract::contrast(&hex(a), &hex(b))
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Hsla,
    pub side: Hsla,
    pub titlebar: Hsla,
    pub subtle: Hsla,
    pub hover: Hsla,
    pub selected_bg: Hsla,
    pub selected_text: Hsla,
    pub focus: Hsla,
    pub tool_surface: Hsla,
    pub divider: Hsla,
    pub strong_line: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub line: Hsla,
    pub success: Hsla,
    pub danger: Hsla,
    pub info: Hsla,
    pub warning: Hsla,
    pub warning_bg: Hsla,
    pub diff_add_bg: Hsla,
    pub diff_remove_bg: Hsla,
    /// Code token colors, mapped from the same token contract.
    pub keyword: Hsla,
    pub markdown_keyword: Hsla,
    pub string: Hsla,
    pub comment: Hsla,
    pub number: Hsla,
    pub function: Hsla,
    pub plain: Hsla,
}

impl Palette {
    // Keep input handling, anchoring and scroll/focus scopes at the call site.
    fn surface<E: gpui::Styled>(&self, panel: E) -> E {
        panel.bg(self.bg).border_1().border_color(self.line)
    }

    pub(crate) fn menu_surface<E: gpui::Styled>(&self, panel: E) -> E {
        self.surface(panel).rounded(MENU_RADIUS).shadow_md()
    }

    pub(crate) fn dialog_surface<E: gpui::Styled>(&self, panel: E) -> E {
        self.surface(panel).rounded(DIALOG_RADIUS).shadow_lg()
    }

    pub fn from_theme(theme: &Theme, dark: bool, compact: bool) -> Self {
        let tokens = theme_contract::build_tokens(theme, dark, compact);
        let color = |key: &str, fallback: u32| {
            tokens
                .get(key)
                .and_then(|value| parse_hex(value))
                .unwrap_or_else(|| rgb(fallback).into())
        };
        let chrome = |key, light, dark_value| {
            if theme.id == "codex" {
                rgb(if dark { dark_value } else { light }).into()
            } else {
                color(key, light)
            }
        };
        let info = color("info", 0x285f90);
        let bg = color("bg", 0xffffff);
        let text = color("text", 0x202020);
        let line = chrome("line", 0xe3e3e3, 0x373737);
        let subtle = chrome("code", 0xf2f2f2, 0x2c2c2c);
        let accent = color("accent", 0x202020);
        let focus = if contrast(accent, bg) >= MIN_TEXT_CONTRAST {
            accent
        } else {
            text
        };
        let tint = bg.blend(focus.opacity(if dark { 0.17 } else { 0.11 }));
        let selected_bg = if contrast(text, tint) >= MIN_TEXT_CONTRAST {
            tint
        } else {
            bg
        };
        let selected_text = if contrast(focus, selected_bg) >= MIN_TEXT_CONTRAST {
            focus
        } else {
            text
        };
        Self {
            bg,
            selected_bg,
            selected_text,
            focus,
            tool_surface: bg.blend(subtle.opacity(0.65)),
            divider: bg.blend(line.opacity(0.65)),
            side: chrome("side", 0xfafafa, 0x1b1b1b),
            titlebar: chrome("accent-bg", 0xf0f0f0, 0x191919),
            subtle,
            hover: color("selected-bg", 0xeaeaea),
            strong_line: color("line-strong", 0xd8d8d8),
            text,
            muted: color("muted", 0x6b6b6b),
            line,
            success: color("success", 0x2d694d),
            danger: color("danger", 0xa03c35),
            info,
            warning: color("warning", 0x855b17),
            warning_bg: color("warning-bg", 0xfcf4df),
            diff_add_bg: chrome("diff-add-bg", 0xedf8ef, 0x263c2d),
            diff_remove_bg: chrome("diff-del-bg", 0xfff0f0, 0x412c2c),
            keyword: accent,
            markdown_keyword: if preset(&theme.id).is_some() {
                rgb(if dark { 0xc7b2f5 } else { 0x684a9e }).into()
            } else {
                color("code-keyword", 0x202020)
            },
            string: color("success", 0x2d694d),
            comment: color("muted", 0x6b6b6b),
            number: info,
            function: color("text", 0x202020),
            plain: color("body-text", 0x2b2b2b),
        }
    }

    /// Token color for a lexer class name from `conversation::code_tokens`.
    pub fn code_token(&self, class: &str) -> Hsla {
        match class {
            "code-token-keyword" => self.keyword,
            "code-token-string" | "code-token-string-special" => self.string,
            "code-token-comment" => self.comment,
            "code-token-number" | "code-token-literal" => self.number,
            "code-token-function" | "code-token-type" => self.function,
            _ => self.plain,
        }
    }
}

fn parse_hex(value: &str) -> Option<Hsla> {
    let hex = value.trim().strip_prefix('#')?;
    let byte = |range: std::ops::Range<usize>| {
        hex.get(range)
            .and_then(|part| u8::from_str_radix(part, 16).ok())
            .unwrap_or(0)
    };
    match hex.len() {
        // `rgb` takes 0xRRGGBB; `rgba` takes 0xRRGGBBAA. Feeding an RGB triple to
        // `rgba` reads it as 0x00RRGGBB, which turns white into cyan.
        6 => Some(
            rgb((u32::from(byte(0..2)) << 16)
                | (u32::from(byte(2..4)) << 8)
                | u32::from(byte(4..6)))
            .into(),
        ),
        8 => Some(
            rgba(u32::from_be_bytes([
                byte(0..2),
                byte(2..4),
                byte(4..6),
                byte(6..8),
            ]))
            .into(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_tokens_keep_their_channels() {
        // #ffffff must stay white; a stray alpha read made the whole window cyan.
        assert_eq!(parse_hex("#ffffff"), Some(rgb(0xffffff).into()));
        assert_eq!(parse_hex("#202020"), Some(rgb(0x202020).into()));
        assert_eq!(
            parse_hex("  #e5e5e5 "),
            Some(rgb(0xe5e5e5).into()),
            "surrounding whitespace is tolerated"
        );
        assert_eq!(
            parse_hex("#17252f55"),
            Some(rgba(0x17252f55).into()),
            "8-digit tokens keep their alpha"
        );
    }

    #[test]
    fn floating_surfaces_share_the_theme_but_keep_distinct_radii_and_shadows() {
        use gpui::{Styled, div};
        for theme in presets() {
            for dark in [false, true] {
                let palette = Palette::from_theme(theme, dark, false);
                let mut menu = palette.menu_surface(div());
                let mut dialog = palette.dialog_surface(div());
                for (panel, radius) in [(&mut menu, 10.), (&mut dialog, 14.)] {
                    let style = panel.style();
                    assert_eq!(style.background, Some(palette.bg.into()));
                    assert_eq!(style.border_color, Some(palette.line));
                    assert_eq!(style.border_widths.top, Some(px(1.).into()));
                    assert_eq!(style.corner_radii.top_left, Some(px(radius).into()));
                    assert_eq!(style.corner_radii.bottom_right, Some(px(radius).into()));
                }
                assert_eq!(
                    menu.style().box_shadow,
                    div().shadow_md().style().box_shadow
                );
                assert_eq!(
                    dialog.style().box_shadow,
                    div().shadow_lg().style().box_shadow
                );
            }
        }
    }

    #[test]
    fn selection_and_focus_keep_text_readable_in_both_modes() {
        for theme in presets() {
            for dark in [false, true] {
                let palette = Palette::from_theme(theme, dark, false);
                assert!(
                    contrast(palette.selected_text, palette.selected_bg) >= MIN_TEXT_CONTRAST,
                    "{} {dark}",
                    theme.id
                );
                assert!(
                    contrast(palette.focus, palette.bg) >= MIN_TEXT_CONTRAST,
                    "{} {dark}",
                    theme.id
                );
                assert_ne!(palette.selected_bg, palette.hover);
                assert_ne!(palette.tool_surface, palette.bg);
            }
        }
        let mut custom = preset("codex").unwrap().clone();
        custom.id = "custom".into();
        custom.light.accent = "#85412b".into();
        assert_eq!(
            Palette::from_theme(&custom, false, true).focus,
            rgb(0x85412b).into()
        );
        custom.light.accent = "#ffffff".into();
        let fallback = Palette::from_theme(&custom, false, false);
        assert_eq!(fallback.focus, fallback.text);
    }

    #[test]
    fn codex_selection_and_focus_stay_monochrome() {
        let theme = preset("codex").unwrap();
        for (dark, colors) in [(false, &theme.light), (true, &theme.dark)] {
            let palette = Palette::from_theme(theme, dark, false);
            assert_eq!(Some(palette.focus), parse_hex(&colors.accent));
            assert_ne!(palette.focus, palette.info);
            for color in [palette.focus, palette.selected_bg, palette.selected_text] {
                assert_eq!(color.s, 0.0);
            }
        }
    }

    #[test]
    fn codex_light_palette_is_not_cyan() {
        let palette = Palette::from_theme(preset("codex").unwrap(), false, false);
        assert_eq!(palette.bg, rgb(0xffffff).into());
        assert_eq!(palette.text, rgb(0x1f1f1f).into());
    }
}
