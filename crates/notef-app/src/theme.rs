//! Design tokens, typography, spacing, and dark-mode `egui` theme for NoteF.
//!
//! All hex colors, radii, and layout proportions match `docs/design/DESIGN.md`.

use std::path::Path;
use std::sync::Arc;

use egui::epaint::Shadow;
use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke,
    Style, TextStyle, Visuals,
};

/// Main editor canvas & graph background (`#0B0D12`).
pub const BG_CANVAS: Color32 = Color32::from_rgb(0x0B, 0x0D, 0x12);
/// Left vault explorer & right backlinks/outline panels (`#11141B`).
pub const BG_PANEL: Color32 = Color32::from_rgb(0x11, 0x14, 0x1B);
/// Command palette, hover cards, active tab pill, menus (`#181C26`).
pub const BG_ELEVATED: Color32 = Color32::from_rgb(0x18, 0x1C, 0x26);
/// Tree row hover, toolbar icon hover (`#1F2533`).
pub const BG_HOVER: Color32 = Color32::from_rgb(0x1F, 0x25, 0x33);

/// 1px pane dividers, card borders, input outlines (`#242A38`).
pub const BORDER_HAIRLINE: Color32 = Color32::from_rgb(0x24, 0x2A, 0x38);
/// Active pane/input focus ring (`#6366F1`).
pub const BORDER_FOCUS: Color32 = Color32::from_rgb(0x63, 0x66, 0xF1);

/// Primary prose, headings, active file names (`#E6EAF2`).
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xE6, 0xEA, 0xF2);
/// Folder names, secondary metadata, outline items (`#94A3B8`).
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0x94, 0xA3, 0xB8);
/// Line numbers, timestamps, subtle shortcut hints (`#64748B`).
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x64, 0x74, 0x8B);

/// Primary CTA, active tab indicator, selected graph node (`#6366F1`).
pub const ACCENT_PRIMARY: Color32 = Color32::from_rgb(0x63, 0x66, 0xF1);
/// `[[Wikilink]]` highlights, clickable backlinks (`#38BDF8`).
pub const ACCENT_LINK: Color32 = Color32::from_rgb(0x38, 0xBD, 0xF8);
/// `#tag` pills and indexed status dot (`#34D399`).
pub const ACCENT_TAG: Color32 = Color32::from_rgb(0x34, 0xD3, 0x99);
/// Unresolved `[[broken-link]]` or unsaved indicator (`#F59E0B`).
pub const ACCENT_WARN: Color32 = Color32::from_rgb(0xF5, 0x9E, 0x0B);
/// Validation errors, destructive actions (`#F87171`).
pub const ACCENT_ERROR: Color32 = Color32::from_rgb(0xF8, 0x71, 0x71);

/// Corner radius for buttons, tree rows, and badges (`4px`).
pub const RADIUS_FOUR: CornerRadius = CornerRadius::same(4);
/// Corner radius for command palette modal and preview cards (`8px`).
pub const RADIUS_EIGHT: CornerRadius = CornerRadius::same(8);
/// Pill corner radius (`255px`).
pub const RADIUS_PILL: CornerRadius = CornerRadius::same(255);

/// Extra-small spacing (`4px`).
pub const SPACE_XS: f32 = 4.0;
/// Small spacing (`8px`).
pub const SPACE_SM: f32 = 8.0;
/// Medium spacing (`12px`).
pub const SPACE_MD: f32 = 12.0;
/// Large spacing (`16px`).
pub const SPACE_LG: f32 = 16.0;
/// Extra-large spacing (`24px`).
pub const SPACE_XL: f32 = 24.0;

/// Left activity/icon rail width (`44px`).
pub const ICON_RAIL_WIDTH: f32 = 44.0;
/// Left vault explorer default width (`260px`).
pub const SIDEBAR_WIDTH: f32 = 260.0;
/// Right outline & backlinks panel default width (`280px`).
pub const INSPECTOR_WIDTH: f32 = 280.0;
/// Top tab strip height (`36px`).
pub const TAB_BAR_HEIGHT: f32 = 36.0;
/// Bottom telemetry status bar height (`24px`).
pub const STATUS_BAR_HEIGHT: f32 = 24.0;
/// File tree row height (`26px`).
pub const TREE_ROW_HEIGHT: f32 = 26.0;
/// Quick Switcher modal width (`640px`).
pub const MODAL_WIDTH: f32 = 640.0;

/// Note H1 size (`28px`).
pub const FONT_H1_SIZE: f32 = 28.0;
/// Note H2 size (`20px`).
pub const FONT_H2_SIZE: f32 = 20.0;
/// Note body prose size (`15px`).
pub const FONT_BODY_SIZE: f32 = 15.0;
/// Sidebar / chrome UI size (`13px`).
pub const FONT_CHROME_SIZE: f32 = 13.0;
/// Monospace / code / telemetry size (`12px`).
pub const FONT_MONO_SIZE: f32 = 12.0;

/// Builds the precision dark-mode [`Visuals`] matching `DESIGN.md`.
#[must_use]
pub fn build_visuals() -> Visuals {
    let mut v = Visuals::dark();
    v.dark_mode = true;
    v.override_text_color = Some(TEXT_PRIMARY);
    v.panel_fill = BG_PANEL;
    v.window_fill = BG_ELEVATED;
    v.extreme_bg_color = BG_CANVAS;
    v.faint_bg_color = BG_ELEVATED;
    v.hyperlink_color = ACCENT_LINK;
    v.warn_fg_color = ACCENT_WARN;
    v.error_fg_color = ACCENT_ERROR;

    v.window_corner_radius = RADIUS_EIGHT;
    v.window_stroke = Stroke::new(1.0, BORDER_HAIRLINE);
    v.window_shadow = Shadow::NONE;
    v.popup_shadow = Shadow::NONE;
    v.resize_corner_size = 8.0;

    v.selection.bg_fill = Color32::from_rgba_unmultiplied(0x63, 0x66, 0xF1, 68);
    v.selection.stroke = Stroke::new(1.0, BORDER_FOCUS);

    v.widgets.noninteractive.bg_fill = BG_PANEL;
    v.widgets.noninteractive.weak_bg_fill = BG_PANEL;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_HAIRLINE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_SECONDARY);
    v.widgets.noninteractive.corner_radius = RADIUS_FOUR;

    v.widgets.inactive.bg_fill = BG_ELEVATED;
    v.widgets.inactive.weak_bg_fill = BG_ELEVATED;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_HAIRLINE);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    v.widgets.inactive.corner_radius = RADIUS_FOUR;

    v.widgets.hovered.bg_fill = BG_HOVER;
    v.widgets.hovered.weak_bg_fill = BG_HOVER;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER_FOCUS);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    v.widgets.hovered.corner_radius = RADIUS_FOUR;

    v.widgets.active.bg_fill = Color32::from_rgba_unmultiplied(0x63, 0x66, 0xF1, 48);
    v.widgets.active.weak_bg_fill = Color32::from_rgba_unmultiplied(0x63, 0x66, 0xF1, 48);
    v.widgets.active.bg_stroke = Stroke::new(1.0, BORDER_FOCUS);
    v.widgets.active.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    v.widgets.active.corner_radius = RADIUS_FOUR;

    v.widgets.open.bg_fill = BG_ELEVATED;
    v.widgets.open.weak_bg_fill = BG_ELEVATED;
    v.widgets.open.bg_stroke = Stroke::new(1.0, BORDER_FOCUS);
    v.widgets.open.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    v.widgets.open.corner_radius = RADIUS_FOUR;

    v
}

/// Builds the NoteF [`Style`] with exact `DESIGN.md` typography and spacing.
#[must_use]
pub fn build_style() -> Style {
    let mut style = Style {
        visuals: build_visuals(),
        ..Style::default()
    };

    style.spacing.item_spacing = egui::vec2(SPACE_SM, SPACE_XS);
    style.spacing.window_margin = Margin::same(SPACE_MD as i8);
    style.spacing.button_padding = egui::vec2(SPACE_SM, SPACE_XS);
    style.spacing.indent = 16.0;
    style.spacing.scroll.bar_width = 6.0;

    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(FONT_H2_SIZE, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Body,
        FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(FONT_MONO_SIZE, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(FONT_MONO_SIZE, FontFamily::Monospace),
    );

    style
}

/// Applies NoteF fonts, visuals, and spacing to the `egui::Context`.
pub fn apply_theme(ctx: &Context) {
    ctx.set_fonts(build_font_definitions());
    ctx.set_theme(egui::Theme::Dark);
    ctx.set_style_of(egui::Theme::Dark, build_style());
}

/// Builds font definitions preferring `Inter`/`Segoe UI` and `JetBrains Mono`/`Cascadia Mono`
/// when present on the system, while retaining `egui` default fonts as fallbacks.
#[must_use]
pub fn build_font_definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();

    let proportional_candidates = [
        r"C:\Windows\Fonts\Inter-Regular.ttf",
        r"C:\Windows\Fonts\segoeui.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
    ];
    if let Some((name, data)) = load_first_available_font("notef_ui", &proportional_candidates) {
        fonts.font_data.insert(name.clone(), Arc::new(data));
        if let Some(list) = fonts.families.get_mut(&FontFamily::Proportional) {
            list.insert(0, name);
        }
    }

    let mono_candidates = [
        r"C:\Windows\Fonts\JetBrainsMono-Regular.ttf",
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
        "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf",
    ];
    if let Some((name, data)) = load_first_available_font("notef_mono", &mono_candidates) {
        fonts.font_data.insert(name.clone(), Arc::new(data));
        if let Some(list) = fonts.families.get_mut(&FontFamily::Monospace) {
            list.insert(0, name);
        }
    }

    fonts
}

fn load_first_available_font(name: &str, candidates: &[&str]) -> Option<(String, FontData)> {
    for raw in candidates {
        let path = Path::new(raw);
        if let Ok(bytes) = std::fs::read(path) {
            if !bytes.is_empty() {
                return Some((name.to_string(), FontData::from_owned(bytes)));
            }
        }
    }
    None
}

/// Helper for a crisp 1px hairline border stroke.
#[must_use]
pub fn hairline_stroke() -> Stroke {
    Stroke::new(1.0, BORDER_HAIRLINE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_tokens_match_design_spec() {
        assert_eq!(BG_CANVAS.to_srgba_unmultiplied(), [0x0B, 0x0D, 0x12, 0xFF]);
        assert_eq!(BG_PANEL.to_srgba_unmultiplied(), [0x11, 0x14, 0x1B, 0xFF]);
        assert_eq!(
            BG_ELEVATED.to_srgba_unmultiplied(),
            [0x18, 0x1C, 0x26, 0xFF]
        );
        assert_eq!(BG_HOVER.to_srgba_unmultiplied(), [0x1F, 0x25, 0x33, 0xFF]);
        assert_eq!(
            BORDER_HAIRLINE.to_srgba_unmultiplied(),
            [0x24, 0x2A, 0x38, 0xFF]
        );
        assert_eq!(
            BORDER_FOCUS.to_srgba_unmultiplied(),
            [0x63, 0x66, 0xF1, 0xFF]
        );
        assert_eq!(
            TEXT_PRIMARY.to_srgba_unmultiplied(),
            [0xE6, 0xEA, 0xF2, 0xFF]
        );
        assert_eq!(
            TEXT_SECONDARY.to_srgba_unmultiplied(),
            [0x94, 0xA3, 0xB8, 0xFF]
        );
        assert_eq!(TEXT_MUTED.to_srgba_unmultiplied(), [0x64, 0x74, 0x8B, 0xFF]);
        assert_eq!(
            ACCENT_LINK.to_srgba_unmultiplied(),
            [0x38, 0xBD, 0xF8, 0xFF]
        );
        assert_eq!(ACCENT_TAG.to_srgba_unmultiplied(), [0x34, 0xD3, 0x99, 0xFF]);
        assert_eq!(
            ACCENT_WARN.to_srgba_unmultiplied(),
            [0xF5, 0x9E, 0x0B, 0xFF]
        );
        assert_eq!(
            ACCENT_ERROR.to_srgba_unmultiplied(),
            [0xF8, 0x71, 0x71, 0xFF]
        );
    }

    #[test]
    fn visuals_and_style_enforce_dark_precision_chrome() {
        let visuals = build_visuals();
        assert!(visuals.dark_mode);
        assert_eq!(visuals.panel_fill, BG_PANEL);
        assert_eq!(visuals.window_fill, BG_ELEVATED);
        assert_eq!(visuals.extreme_bg_color, BG_CANVAS);
        assert_eq!(visuals.window_corner_radius, RADIUS_EIGHT);
        assert_eq!(visuals.window_shadow, Shadow::NONE);
        assert_eq!(visuals.popup_shadow, Shadow::NONE);

        let style = build_style();
        assert_eq!(
            style.text_styles.get(&TextStyle::Monospace),
            Some(&FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
        );
    }
}
