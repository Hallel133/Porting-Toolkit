//! The GUI theme, from the owner's design system ("Design System",
//! tokens.json v1): a calm, neutral palette with one brand dark (#181819),
//! its dark theme only (owner's choice), the system font, generous controls,
//! and a clear look for every state (hover, pressed, focus, disabled).
//!
//! The navy look it replaced is still there as "Classic"
//! (`AppSettings::look`, Settings > Defaults).
//!
//! Views take colors and shape from `pal()`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui::{
    self, Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Visuals,
};

pub const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

const fn hex(v: u32) -> Color32 {
    rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// Design tokens for one theme. Names follow the design system where it has
/// one; `track`, `control` and the chart hues are this app's own.
pub struct Palette {
    /// `bg`: the page.
    pub page: Color32,
    /// `surface`: the header, status bar and cards.
    pub header: Color32,
    pub card: Color32,
    /// Fill of secondary buttons and inputs (`surface`).
    pub control: Color32,
    /// `surface-muted`: hover fill, tracks, neutral badges.
    pub hover: Color32,
    pub track: Color32,
    /// `surface-pressed`.
    pub pressed: Color32,
    /// `border`: decoration only. `border_strong`: edges of controls.
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    /// Least important text (`disabled-text`, still readable).
    pub text_faint: Color32,
    pub primary: Color32,
    pub primary_hover: Color32,
    pub primary_active: Color32,
    pub on_primary: Color32,
    /// `accent`: focus ring, links and informational text.
    pub accent: Color32,
    pub selection: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub disabled_bg: Color32,
    pub disabled_text: Color32,
    pub shadow: Color32,
    /// Chart and category hues (the design system has none; tuned to read
    /// on this theme's surface).
    pub teal: Color32,
    pub yellow: Color32,
    pub orange: Color32,
    pub purple: Color32,
    /// Text on a selection and the color of the header mark differ in the
    /// classic look; shape does too.
    pub classic: bool,
    pub button_radius: u8,
    pub card_radius: u8,
    pub card_padding: i8,
    pub control_height: f32,
}

pub const DARK: Palette = Palette {
    page: hex(0x0f0f10),
    header: hex(0x181819),
    card: hex(0x181819),
    control: hex(0x181819),
    hover: hex(0x252528),
    track: hex(0x252528),
    pressed: hex(0x303034),
    border: hex(0x323237),
    border_strong: hex(0x76767f),
    text: hex(0xf4f4f5),
    text_muted: hex(0xb4b4bc),
    text_faint: hex(0x8a8a93),
    primary: hex(0xf4f4f5),
    primary_hover: hex(0xdcdce0),
    primary_active: hex(0xc6c6cc),
    on_primary: hex(0x181819),
    accent: hex(0x8db6ff),
    selection: hex(0x1a2742),
    success: hex(0x5fd6b6),
    warning: hex(0xf2bd5c),
    danger: hex(0xff9a90),
    disabled_bg: hex(0x27272a),
    disabled_text: hex(0x8a8a93),
    shadow: Color32::from_black_alpha(128),
    teal: hex(0x4ec9b0),
    yellow: hex(0xe3d27a),
    orange: hex(0xe8a07c),
    purple: hex(0xc99ae8),
    classic: false,
    button_radius: 13,
    card_radius: 18,
    card_padding: 24,
    control_height: 34.0,
};

/// The look before the design system: deep navy with editor accents.
pub const CLASSIC: Palette = Palette {
    page: rgb(14, 26, 46),
    header: rgb(10, 19, 35),
    card: rgb(21, 38, 64),
    control: rgb(28, 49, 80),
    hover: rgb(34, 58, 94),
    track: rgb(11, 21, 38),
    pressed: rgb(38, 79, 120),
    border: rgb(36, 58, 92),
    border_strong: rgb(44, 70, 108),
    text: rgb(212, 219, 230),
    text_muted: rgb(139, 155, 180),
    text_faint: rgb(92, 110, 138),
    primary: rgb(0, 122, 204),
    primary_hover: rgb(20, 136, 216),
    primary_active: rgb(0, 100, 170),
    on_primary: rgb(255, 255, 255),
    accent: rgb(55, 148, 255),
    selection: rgb(38, 79, 120),
    success: rgb(137, 209, 133),
    warning: rgb(204, 167, 0),
    danger: rgb(244, 135, 113),
    disabled_bg: rgb(28, 49, 80),
    disabled_text: rgb(139, 155, 180),
    shadow: Color32::from_black_alpha(170),
    teal: rgb(78, 201, 176),
    yellow: rgb(220, 220, 170),
    orange: rgb(206, 145, 120),
    purple: rgb(197, 134, 192),
    classic: true,
    button_radius: 6,
    card_radius: 12,
    card_padding: 18,
    control_height: 28.0,
};

static CLASSIC_ON: AtomicBool = AtomicBool::new(false);

/// The palette on screen: the design system's dark theme, or Classic.
pub fn pal() -> &'static Palette {
    if CLASSIC_ON.load(Ordering::Relaxed) {
        &CLASSIC
    } else {
        &DARK
    }
}

/// Switches the look when the setting changed ("classic", or anything else
/// for the design system). Cheap enough to call every frame.
pub fn set_look(ctx: &egui::Context, look: Option<&str>) {
    let classic = look == Some("classic");
    if CLASSIC_ON.swap(classic, Ordering::Relaxed) != classic {
        ctx.style_mut_of(egui::Theme::Dark, |s| apply(s, pal()));
        ctx.request_repaint();
    }
}

// Type scale (design system: display 32, title 24, heading 18, body 16,
// body-sm 14; a desktop app sits a step denser).
pub const DISPLAY: f32 = 28.0;
pub const TITLE: f32 = 21.0;
pub const HEADING: f32 = 16.0;
pub const BODY: f32 = 14.0;
pub const BODY_SM: f32 = 12.5;

// radius-sm; the other radii and paddings differ per look (`Palette`).
pub const RADIUS_SM: u8 = 8;

/// Loads the system UI font on macOS when present (never bundled), falling
/// back to egui's built-in fonts. `PTK_GUI_FONTS=builtin` skips it.
fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    if std::env::var("PTK_GUI_FONTS").as_deref() == Ok("builtin") {
        return fonts;
    }
    // Hebrew letters, which the fonts above do not have (last fallback).
    for path in [
        "/System/Library/Fonts/SFHebrew.ttf",
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansHebrew-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            let data = Arc::new(FontData::from_owned(bytes));
            fonts.font_data.insert("hebrew".into(), data);
            for family in fonts.families.values_mut() {
                family.push("hebrew".into());
            }
            break;
        }
    }
    let candidates: [(&str, &str, FontFamily); 2] = [
        (
            "system-ui",
            "/System/Library/Fonts/SFNS.ttf",
            FontFamily::Proportional,
        ),
        (
            "system-mono",
            "/System/Library/Fonts/SFNSMono.ttf",
            FontFamily::Monospace,
        ),
    ];
    for (name, path, family) in candidates {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        fonts
            .font_data
            .insert(name.into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(family)
            .or_default()
            .insert(0, name.into());
    }
    fonts
}

/// Fonts and the dark theme.
pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |s| apply(s, pal()));
}

pub fn apply(style: &mut egui::Style, p: &Palette) {
    style.text_styles = [
        (TextStyle::Heading, FontId::proportional(TITLE)),
        (TextStyle::Body, FontId::proportional(BODY)),
        (TextStyle::Button, FontId::proportional(BODY)),
        (TextStyle::Small, FontId::proportional(BODY_SM)),
        (TextStyle::Monospace, FontId::monospace(13.0)),
    ]
    .into();
    // At least space-3 (12) between buttons; space-2 (8) between rows.
    style.spacing.item_spacing = egui::vec2(12., 8.);
    style.spacing.button_padding = egui::vec2(16., 6.);
    style.spacing.interact_size.y = p.control_height;
    style.spacing.combo_width = 160.;
    style.spacing.text_edit_width = 360.;
    style.spacing.menu_margin = egui::Margin::same(8);
    style.spacing.window_margin = egui::Margin::same(p.card_padding);

    let mut v = Visuals::dark();
    v.override_text_color = Some(p.text);
    v.panel_fill = p.page;
    v.window_fill = p.card;
    v.window_stroke = Stroke::new(1.0_f32, p.border);
    v.window_corner_radius = p.card_radius.into();
    v.menu_corner_radius = RADIUS_SM.into();
    // Shadows only on dialogs, menus and toasts (shadow-raised: 0 12 32).
    v.window_shadow = egui::Shadow {
        offset: [0, 12],
        blur: 32,
        spread: 0,
        color: p.shadow,
    };
    v.popup_shadow = v.window_shadow;
    v.extreme_bg_color = p.control;
    v.faint_bg_color = p.hover;
    v.code_bg_color = p.track;
    v.hyperlink_color = p.accent;
    v.warn_fg_color = p.warning;
    v.error_fg_color = p.danger;
    v.selection.bg_fill = p.selection;
    v.selection.stroke = Stroke::new(1.0_f32, p.accent);
    v.text_cursor.stroke = Stroke::new(2.0_f32, p.accent);
    v.disabled_alpha = 0.55;
    // Secondary look by default: surface fill, border-strong edge; hover
    // tints the fill and darkens the edge to `text`; pressed gets the
    // pressed fill; open (menus) keeps the hover fill.
    for (w, fill, stroke) in [
        (&mut v.widgets.noninteractive, p.card, p.border),
        (&mut v.widgets.inactive, p.control, p.border_strong),
        (&mut v.widgets.hovered, p.hover, p.text),
        (&mut v.widgets.active, p.pressed, p.text),
        (&mut v.widgets.open, p.hover, p.border_strong),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::new(1.0_f32, stroke);
        w.corner_radius = p.button_radius.into();
        w.expansion = 0.;
        w.fg_stroke = Stroke::new(1.5_f32, p.text);
    }
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text);
    v.widgets.noninteractive.corner_radius = RADIUS_SM.into();
    style.visuals = v;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG contrast ratio.
    fn contrast(a: Color32, b: Color32) -> f32 {
        let l = |c: Color32| {
            let ch = |v: u8| {
                let s = v as f32 / 255.0;
                if s <= 0.03928 {
                    s / 12.92
                } else {
                    ((s + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
        };
        let (x, y) = (l(a), l(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn text_and_controls_meet_contrast() {
        for p in [&DARK] {
            for bg in [p.page, p.card, p.hover] {
                for fg in [
                    p.text,
                    p.text_muted,
                    p.accent,
                    p.success,
                    p.warning,
                    p.danger,
                ] {
                    assert!(contrast(fg, bg) >= 4.5, "{fg:?} on {bg:?}");
                }
                assert!(contrast(p.text_faint, bg) >= 4.0, "faint on {bg:?}");
                assert!(
                    contrast(p.border_strong, bg) >= 3.0,
                    "control edge on {bg:?}"
                );
            }
            assert!(contrast(p.on_primary, p.primary) >= 4.5);
            for hue in [p.teal, p.yellow, p.orange, p.purple] {
                assert!(contrast(hue, p.card) >= 3.0, "{hue:?}");
            }
        }
    }
}
