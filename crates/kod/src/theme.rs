//! The colors, from OpenCode's dark theme: `packages/ui/src/theme/themes/oc-2.json` in
//! github.com/anomalyco/opencode, MIT License, Copyright (c) 2025 opencode.

use rune::{Color, Shadow, TextStyle};
use rune_kit::syntax::{Syntax, SyntaxTheme};
use rune_kit::{Kit, StateColors};

const GREY_50: u32 = 0xffffff;
const GREY_100: u32 = 0xfafafa;
const GREY_400: u32 = 0xdbdbdb;
const GREY_500: u32 = 0xaeaeae;
const GREY_600: u32 = 0x808080;
const GREY_700: u32 = 0x5c5c5c;
const GREY_800: u32 = 0x3a3a3a;
const GREY_900: u32 = 0x2e2e2e;
const GREY_1000: u32 = 0x242424;
const GREY_1100: u32 = 0x161616;
const GREY_1200: u32 = 0x080808;
const BLUE_400: u32 = 0xa2bcff;
const BLUE_600: u32 = 0x3b5cf6;
const RED_600: u32 = 0xf1484f;

fn rgb(hex: u32) -> Color {
    let [_, r, g, b] = hex.to_be_bytes();
    Color::srgb_u8(r, g, b)
}

fn state(bg: u32, fg: u32, border: u32) -> StateColors {
    StateColors {
        bg: rgb(bg),
        fg: rgb(fg),
        border: rgb(border),
        icon: rgb(fg),
    }
}

/// Marks a tab with changes that are not saved.
pub fn unsaved() -> Color {
    rgb(RED_600)
}

/// The window's frame is `bg_deep`, the editor `bg_base`, and what floats over them `layer_01`.
/// `code` is how code is drawn.
pub fn kit(code: TextStyle) -> Kit {
    let mut k = Kit::neutral(true);
    k.ty.mono = code;
    let light = |alpha| Color::WHITE.alpha(alpha);
    let c = &mut k.c;

    c.page = rgb(GREY_1100);
    c.bg_base = rgb(GREY_1100);
    c.bg_deep = rgb(GREY_1200);
    c.layer_01 = rgb(GREY_1000);
    c.layer_02 = rgb(GREY_900);
    c.layer_03 = rgb(GREY_800);
    c.layer_04 = rgb(GREY_700);
    c.bg_inverse = rgb(GREY_50);
    c.bg_contrast = rgb(GREY_700);
    c.bg_button_neutral = light(0.06);
    c.bg_icon_button_contrast = rgb(GREY_400);
    c.bg_accent = rgb(BLUE_600);

    c.text_base = rgb(GREY_100);
    c.text_muted = rgb(GREY_500);
    c.text_faint = rgb(GREY_600);
    c.text_inverse = rgb(GREY_1100);
    c.text_contrast = rgb(GREY_50);
    c.text_accent = rgb(BLUE_400);
    c.text_strong = rgb(GREY_100);
    c.text_weak = rgb(GREY_500);
    c.text_invert_strong = rgb(GREY_1100);
    c.std_text = rgb(GREY_100);

    c.icon_base = rgb(GREY_400);
    c.icon_muted = rgb(GREY_600);
    c.icon_faint = rgb(GREY_700);
    c.icon_inverse = rgb(GREY_1100);
    c.icon_contrast = rgb(GREY_100);
    c.icon_accent = rgb(BLUE_400);
    c.icon_weaker = rgb(GREY_600);
    c.std_icon = rgb(GREY_600);
    c.std_icon_invert = rgb(GREY_1100);
    c.std_icon_strong = rgb(GREY_100);

    c.border_muted = light(0.08);
    c.border_base = light(0.1);
    c.border_strong = light(0.2);
    c.border_focus = rgb(BLUE_400);
    c.border_weak = light(0.08);
    c.border_hover = light(0.2);
    c.border_active = rgb(BLUE_400);
    c.border_disabled = light(0.08);
    c.std_border = light(0.16);

    c.hover = light(0.06);
    c.pressed = light(0.1);
    c.scrim = Color::BLACK.alpha(0.6);

    c.surface_base = rgb(GREY_1000);
    c.surface_weak = rgb(GREY_1000);
    c.surface_hover = light(0.06);
    c.surface_raised = rgb(GREY_1000);
    c.surface_raised_base = rgb(GREY_1000);
    c.surface_raised_hover = rgb(GREY_900);
    c.surface_float = rgb(GREY_900);
    c.surface_disabled = rgb(GREY_1000);

    c.success = state(0x14361d, 0x6bd586, 0x1d783c);
    c.warning = state(0x4b4025, 0xf2cf76, 0xac8833);
    c.danger = state(0x461516, 0xf17471, 0x97252b);
    c.info = state(0x021945, 0x7698fd, 0x2c47c8);

    let ring = Shadow {
        spread: 0.5,
        color: light(0.16),
        ..Shadow::default()
    };
    let raised = |y: f32| {
        let drop = |y: f32| Shadow {
            y,
            blur: y * 2.0,
            color: Color::BLACK.alpha(0.3),
            ..Shadow::default()
        };
        vec![drop(y), drop(y * 2.0), ring]
    };
    k.elevation.raised = raised(1.0);
    k.elevation.floating = raised(4.0);
    k.elevation.overlay = raised(8.0);
    k
}

/// The kinds of token get the colors OpenCode gives them in its `highlight-theme.tsx`.
pub fn syntax(k: &Kit) -> SyntaxTheme {
    let (pink, green, orange) = (rgb(0xf799c6), rgb(0x96e3a6), rgb(0xffc1a4));
    let (purple, cyan, blue) = (rgb(0x9e99f7), rgb(0x93e9f6), rgb(BLUE_400));
    let colors = [
        (Syntax::Keyword, pink),
        (Syntax::Function, pink),
        (Syntax::Heading, pink),
        (Syntax::String, green),
        (Syntax::Regex, green),
        (Syntax::Type, purple),
        (Syntax::Number, cyan),
        (Syntax::Attribute, orange),
        (Syntax::Link, blue),
        (Syntax::Property, k.c.text_base),
        (Syntax::Variable, k.c.text_base),
        (Syntax::Parameter, k.c.text_base),
        (Syntax::Comment, k.c.text_muted),
        (Syntax::Punctuation, k.c.text_muted),
        (Syntax::Operator, k.c.text_muted),
        (Syntax::Inserted, k.c.success.fg),
        (Syntax::Deleted, k.c.danger.fg),
    ];
    colors
        .into_iter()
        .fold(SyntaxTheme::from_kit(k), |theme, (kind, color)| {
            theme.with(kind, color)
        })
}
