//! The color themes. They are OpenCode's, from `packages/ui/src/theme` in
//! github.com/anomalyco/opencode, MIT License, Copyright (c) 2025 opencode.
//! `assets/themes.json` has the colors its code gives for each of them.
//! `Kod` is the `OpenCode` theme on a lighter background when it is dark.

use std::sync::OnceLock;

use rune::{Color, Icon, Shadow, TextStyle};
use rune_kit::syntax::{Syntax, SyntaxTheme};
use rune_kit::{Kit, Radius, StateColors};
use serde::{Deserialize, Deserializer, de};

pub const DEFAULT: &str = "Kod";
const THEMES: &str = include_str!("../../../assets/themes.json");

/// A thin cross like the one Windows draws to close a window.
pub static CLOSE: Icon = Icon {
    name: "kod-close",
    view: 16.0,
    body: r#"<path d="M3.5 3.5L12.5 12.5M12.5 3.5L3.5 12.5" stroke="currentColor" stroke-linecap="butt"/>"#,
};
/// The shapes of `assets/icon/kod.svg`, in one color so that they are seen on every theme.
pub static LOGO: Icon = Icon {
    name: "kod-logo",
    view: 104.0,
    body: r#"<path d="M80 12H96L56 52L96 92H80L40 52Z" fill="currentColor"/><path d="M64 12H80L40 52L80 92H64L24 52Z" fill="currentColor" fill-opacity="0.5"/><path d="M48 12H64L24 52L64 92H48L8 52Z" fill="currentColor" fill-opacity="0.25"/>"#,
};
pub static MAXIMIZE: Icon = Icon {
    name: "kod-maximize",
    view: 16.0,
    body: r#"<path d="M3.5 3.5H12.5V12.5H3.5Z" fill="none" stroke="currentColor" stroke-linejoin="miter"/>"#,
};
pub static RESTORE: Icon = Icon {
    name: "kod-restore",
    view: 16.0,
    body: r#"<path d="M3.5 5.5H10.5V12.5H3.5ZM5.5 5.5V3.5H12.5V10.5H10.5" fill="none" stroke="currentColor" stroke-linejoin="miter"/>"#,
};
pub static RUN: Icon = Icon {
    name: "kod-run",
    view: 16.0,
    body: r#"<path d="M4.5 3V13L12.5 8Z" fill="none" stroke="currentColor" stroke-linejoin="miter"/>"#,
};
/// The same with a breakpoint.
pub static DEBUG: Icon = Icon {
    name: "kod-debug",
    view: 16.0,
    body: r#"<path d="M6.5 2V9.5L13.5 6Z" fill="none" stroke="currentColor" stroke-linejoin="miter"/><circle cx="5" cy="12" r="2.5" fill="currentColor"/>"#,
};
pub static MINIMIZE: Icon = Icon {
    name: "kod-minimize",
    view: 16.0,
    body: r#"<path d="M3 8.5H13" stroke="currentColor" stroke-linecap="butt"/>"#,
};

#[derive(Deserialize)]
pub struct Theme {
    id: String,
    pub name: String,
    dark: Colors,
    light: Colors,
}

#[derive(Deserialize)]
struct Colors {
    base: Rgb,
    deep: Rgb,
    layer_01: Rgb,
    layer_02: Rgb,
    layer_03: Rgb,
    layer_04: Rgb,
    inverse: Rgb,
    contrast: Rgb,
    button: Rgb,
    accent: Rgb,
    text: Rgb,
    text_muted: Rgb,
    text_faint: Rgb,
    text_inverse: Rgb,
    text_contrast: Rgb,
    text_accent: Rgb,
    icon: Rgb,
    icon_muted: Rgb,
    icon_faint: Rgb,
    border_muted: Rgb,
    border: Rgb,
    border_strong: Rgb,
    focus: Rgb,
    hover: Rgb,
    pressed: Rgb,
    scrim: Rgb,
    comment: Rgb,
    keyword: Rgb,
    string: Rgb,
    regex: Rgb,
    function: Rgb,
    property: Rgb,
    attribute: Rgb,
    #[serde(rename = "type")]
    type_: Rgb,
    constant: Rgb,
    operator: Rgb,
    punctuation: Rgb,
    link: Rgb,
    /// Background, foreground and border.
    success: [Rgb; 3],
    warning: [Rgb; 3],
    danger: [Rgb; 3],
    info: [Rgb; 3],
}

#[derive(Clone, Copy)]
struct Rgb(Color);

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <&str>::deserialize(deserializer)?;
        rune::hex(text)
            .map(Self)
            .ok_or_else(|| de::Error::custom("not a color"))
    }
}

pub fn all() -> &'static [Theme] {
    static ALL: OnceLock<Vec<Theme>> = OnceLock::new();
    ALL.get_or_init(|| match serde_json::from_str(THEMES) {
        Ok(themes) => themes,
        Err(e) => panic!("built-in themes: {e}"),
    })
}

/// The index in [`all`] of the theme with this name or id.
pub fn find(name: &str) -> Option<usize> {
    let name = name.trim();
    all()
        .iter()
        .position(|theme| theme.name.eq_ignore_ascii_case(name) || theme.id == name)
}

fn state([bg, fg, border]: [Rgb; 3]) -> StateColors {
    StateColors {
        bg: bg.0,
        fg: fg.0,
        border: border.0,
        icon: fg.0,
    }
}

impl Theme {
    fn colors(&self, dark: bool) -> &Colors {
        if dark { &self.dark } else { &self.light }
    }

    /// The window's frame is `bg_deep`, the editor `bg_base`, and what floats over them
    /// `layer_01`. `code` is how code is drawn.
    pub fn kit(&self, dark: bool, code: TextStyle) -> Kit {
        let from = self.colors(dark);
        let mut k = Kit::neutral(dark);
        k.ty.mono = code;
        k.radius = Radius::square();
        k.glyph.close = &CLOSE;
        let c = &mut k.c;

        c.page = from.base.0;
        c.bg_base = from.base.0;
        c.bg_deep = from.deep.0;
        c.layer_01 = from.layer_01.0;
        c.layer_02 = from.layer_02.0;
        c.layer_03 = from.layer_03.0;
        c.layer_04 = from.layer_04.0;
        c.bg_inverse = from.inverse.0;
        c.bg_contrast = from.contrast.0;
        c.bg_button_neutral = from.button.0;
        c.bg_icon_button_contrast = from.icon.0;
        c.bg_accent = from.accent.0;

        c.text_base = from.text.0;
        c.text_muted = from.text_muted.0;
        c.text_faint = from.text_faint.0;
        c.text_inverse = from.text_inverse.0;
        c.text_contrast = from.text_contrast.0;
        c.text_accent = from.text_accent.0;
        c.text_strong = from.text.0;
        c.text_weak = from.text_muted.0;
        c.text_invert_strong = from.text_inverse.0;
        c.std_text = from.text.0;

        c.icon_base = from.icon.0;
        c.icon_muted = from.icon_muted.0;
        c.icon_faint = from.icon_faint.0;
        c.icon_inverse = from.text_inverse.0;
        c.icon_contrast = from.text_contrast.0;
        c.icon_accent = from.text_accent.0;
        c.icon_weaker = from.icon_muted.0;
        c.std_icon = from.icon_muted.0;
        c.std_icon_invert = from.text_inverse.0;
        c.std_icon_strong = from.text.0;

        c.border_muted = from.border_muted.0;
        c.border_base = from.border.0;
        c.border_strong = from.border_strong.0;
        c.border_focus = from.focus.0;
        c.border_weak = from.border_muted.0;
        c.border_hover = from.border_strong.0;
        c.border_active = from.focus.0;
        c.border_disabled = from.border_muted.0;
        c.std_border = from.border_strong.0;

        c.hover = from.hover.0;
        c.pressed = from.pressed.0;
        c.scrim = from.scrim.0;

        c.surface_base = from.layer_01.0;
        c.surface_weak = from.layer_01.0;
        c.surface_hover = from.hover.0;
        c.surface_raised = from.layer_01.0;
        c.surface_raised_base = from.layer_01.0;
        c.surface_raised_hover = from.layer_02.0;
        c.surface_float = from.layer_02.0;
        c.surface_disabled = from.layer_01.0;

        c.success = state(from.success);
        c.warning = state(from.warning);
        c.danger = state(from.danger);
        c.info = state(from.info);

        let ring = Shadow {
            spread: 0.5,
            color: from.border_strong.0,
            ..Shadow::default()
        };
        let depth = if dark { 0.3 } else { 0.08 };
        let raised = |y: f32| {
            let drop = |y: f32| Shadow {
                y,
                blur: y * 2.0,
                color: Color::BLACK.alpha(depth),
                ..Shadow::default()
            };
            vec![drop(y), drop(y * 2.0), ring]
        };
        k.elevation.raised = raised(1.0);
        k.elevation.floating = raised(4.0);
        k.elevation.overlay = raised(8.0);
        k
    }

    pub fn syntax(&self, dark: bool, k: &Kit) -> SyntaxTheme {
        let from = self.colors(dark);
        let colors = [
            (Syntax::Keyword, from.keyword),
            (Syntax::Function, from.function),
            (Syntax::Heading, from.keyword),
            (Syntax::String, from.string),
            (Syntax::Regex, from.regex),
            (Syntax::Type, from.type_),
            (Syntax::Number, from.constant),
            (Syntax::Attribute, from.attribute),
            (Syntax::Link, from.link),
            (Syntax::Property, from.property),
            (Syntax::Variable, from.property),
            (Syntax::Parameter, from.text),
            (Syntax::Comment, from.comment),
            (Syntax::Punctuation, from.punctuation),
            (Syntax::Operator, from.operator),
            (Syntax::Inserted, from.success[1]),
            (Syntax::Deleted, from.danger[1]),
        ];
        colors
            .into_iter()
            .fold(SyntaxTheme::from_kit(k), |theme, (kind, color)| {
                theme.with(kind, color.0)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_themes_by_name_and_id() {
        assert_eq!(find(DEFAULT), Some(0));
        assert_eq!(find("tokyonight"), find("Tokyonight"));
        assert_eq!(find("rosepine"), find("rose pine"));
        assert_eq!(find("no such theme"), None);
        assert!(all().len() > 40);
    }
}
