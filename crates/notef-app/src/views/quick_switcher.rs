//! Centered `Ctrl+K` Quick Switcher & Full-Text Search modal.

use std::ops::Range;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, Context, FontFamily, FontId, Frame, Id, Key, Layout, Margin, Modal, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui,
};
use notef_core::{SearchHit, SearchHitKind, SearchMode};

use crate::theme::{
    ACCENT_LINK, ACCENT_PRIMARY, ACCENT_TAG, BG_CANVAS, BG_ELEVATED, BG_HOVER, BG_PANEL,
    BORDER_FOCUS, BORDER_HAIRLINE, FONT_BODY_SIZE, FONT_CHROME_SIZE, FONT_MONO_SIZE, MODAL_WIDTH,
    RADIUS_EIGHT, RADIUS_FOUR, RADIUS_PILL, SPACE_LG, SPACE_SM, SPACE_XS, TEXT_MUTED, TEXT_PRIMARY,
    TEXT_SECONDARY,
};
use crate::views::{QuickSwitcherState, UiAction};

/// Renders the Quick Switcher modal when `state.is_open` is true and consumes modal keys first.
pub fn render_quick_switcher(
    ctx: &Context,
    state: &mut QuickSwitcherState,
    actions: &mut Vec<UiAction>,
) {
    if !state.is_open {
        return;
    }

    // Consume navigation/confirm/dismiss keys before any editor/global handler sees them.
    let (move_delta, confirm_open, new_tab, close_modal) = ctx.input_mut(|i| {
        let down = i.consume_key(egui::Modifiers::NONE, Key::ArrowDown);
        let up = i.consume_key(egui::Modifiers::NONE, Key::ArrowUp);
        let ctrl_enter = i.consume_key(egui::Modifiers::COMMAND, Key::Enter);
        let plain_enter = i.consume_key(egui::Modifiers::NONE, Key::Enter);
        let esc = i.consume_key(egui::Modifiers::NONE, Key::Escape);
        let delta = if down {
            1isize
        } else if up {
            -1isize
        } else {
            0isize
        };
        (delta, ctrl_enter || plain_enter, ctrl_enter, esc)
    });

    if close_modal {
        actions.push(UiAction::CloseQuickSwitcher);
        return;
    }

    let hit_count = state.response.hits.len();
    if hit_count > 0 && move_delta != 0 {
        let len = hit_count as isize;
        let next = (state.selected_idx as isize + move_delta).rem_euclid(len);
        state.selected_idx = next as usize;
    } else if hit_count == 0 {
        state.selected_idx = 0;
    } else if state.selected_idx >= hit_count {
        state.selected_idx = hit_count - 1;
    }

    if confirm_open {
        if let Some(hit) = state.response.hits.get(state.selected_idx) {
            actions.push(action_for_hit(hit, new_tab));
            actions.push(UiAction::CloseQuickSwitcher);
            return;
        }
    }

    let modal_frame = Frame::new()
        .fill(BG_ELEVATED)
        .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
        .corner_radius(RADIUS_EIGHT)
        .inner_margin(Margin::ZERO);

    let area = Modal::default_area(Id::unique("notef_quick_switcher"))
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 96.0));

    let resp = Modal::new(Id::unique("notef_quick_switcher"))
        .area(area)
        .backdrop_color(Color32::from_rgba_unmultiplied(0x0B, 0x0D, 0x12, 192))
        .frame(modal_frame)
        .show(ctx, |ui| {
            ui.set_width(MODAL_WIDTH.min(ctx.content_rect().width() - 32.0));

            // 2px #6366F1 top focus bar matching Stitch spec.
            let top_bar =
                egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), 2.0));
            ui.painter().rect_filled(top_bar, 0.0, BORDER_FOCUS);
            ui.add_space(2.0);

            render_top_input_bar(ui, state, actions);
            render_mode_pills(ui, state, actions);
            render_results_list(ui, state, move_delta != 0, actions);
            render_modal_footer(ui);
        });

    if resp.backdrop_response.clicked() {
        actions.push(UiAction::CloseQuickSwitcher);
    }
}

fn render_top_input_bar(ui: &mut Ui, state: &mut QuickSwitcherState, actions: &mut Vec<UiAction>) {
    Frame::new()
        .fill(BG_ELEVATED)
        .inner_margin(Margin::symmetric(SPACE_LG as i8, SPACE_SM as i8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(">_")
                        .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                        .color(ACCENT_PRIMARY),
                );
                ui.add_space(SPACE_XS);

                let latency_ms = (state.response.elapsed_us as f64) / 1000.0;
                let badge_text = format!(
                    "{latency_ms:.1}ms · {} matches",
                    state.response.total_matches
                );

                let input_width = (ui.available_width() - 165.0).max(120.0);
                let input_resp = ui.add_sized(
                    [input_width, 28.0],
                    TextEdit::singleline(&mut state.query)
                        .id_source("quick_switcher_input")
                        .frame(Frame::NONE)
                        .font(FontId::new(FONT_BODY_SIZE, FontFamily::Proportional))
                        .hint_text("Jump to note, heading, or #tag..."),
                );

                if state.focus_input {
                    input_resp.request_focus();
                    state.focus_input = false;
                }

                if input_resp.changed() {
                    state.selected_idx = 0;
                    actions.push(UiAction::TriggerSearch);
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    Frame::new()
                        .fill(BG_PANEL)
                        .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                        .corner_radius(RADIUS_PILL)
                        .inner_margin(Margin::symmetric(8, 2))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(badge_text)
                                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                    .color(ACCENT_TAG),
                            );
                        });
                });
            });
        });
}

fn render_mode_pills(ui: &mut Ui, state: &mut QuickSwitcherState, actions: &mut Vec<UiAction>) {
    let modes = [
        (SearchMode::All, "All"),
        (SearchMode::Notes, "Notes"),
        (SearchMode::Headings, "Headings"),
        (SearchMode::Tags, "#Tags"),
    ];

    let sep_rect = ui.available_rect_before_wrap();
    ui.painter().hline(
        sep_rect.x_range(),
        sep_rect.top(),
        Stroke::new(1.0, BORDER_HAIRLINE),
    );

    Frame::new()
        .fill(BG_ELEVATED)
        .inner_margin(Margin::symmetric(SPACE_LG as i8, SPACE_SM as i8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = SPACE_XS;
                for (mode, label) in modes {
                    let active = state.mode == mode;
                    let fill = if active {
                        Color32::from_rgba_unmultiplied(0x63, 0x66, 0xF1, 48)
                    } else {
                        Color32::TRANSPARENT
                    };
                    let stroke = if active {
                        Stroke::new(1.0, BORDER_FOCUS)
                    } else {
                        Stroke::new(1.0, Color32::TRANSPARENT)
                    };
                    let text_color = if active {
                        Color32::from_rgb(0xC0, 0xC1, 0xFF)
                    } else {
                        TEXT_SECONDARY
                    };
                    let resp = ui.add(
                        egui::Button::new(
                            RichText::new(label)
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(text_color),
                        )
                        .fill(fill)
                        .stroke(stroke)
                        .corner_radius(RADIUS_PILL),
                    );
                    if resp.clicked() && !active {
                        state.mode = mode;
                        state.selected_idx = 0;
                        actions.push(UiAction::TriggerSearch);
                    }
                }
            });
        });

    let bottom_sep = ui.available_rect_before_wrap();
    ui.painter().hline(
        bottom_sep.x_range(),
        bottom_sep.top(),
        Stroke::new(1.0, BORDER_HAIRLINE),
    );
}

fn render_results_list(
    ui: &mut Ui,
    state: &mut QuickSwitcherState,
    scroll_to_selected: bool,
    actions: &mut Vec<UiAction>,
) {
    if state.response.hits.is_empty() {
        Frame::new()
            .inner_margin(Margin::same(SPACE_LG as i8))
            .show(ui, |ui| {
                ui.label(
                    RichText::new("No matching notes, headings, or tags.")
                        .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                        .color(TEXT_MUTED),
                );
            });
        return;
    }

    ScrollArea::vertical()
        .id_salt("quick_switcher_results")
        .max_height(360.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for (idx, hit) in state.response.hits.iter().enumerate() {
                let selected = idx == state.selected_idx;
                let (row_rect, clicked) = render_hit_row(ui, hit, selected);
                if let Some(new_tab) = clicked {
                    actions.push(action_for_hit(hit, new_tab));
                    actions.push(UiAction::CloseQuickSwitcher);
                    return;
                }
                if selected && scroll_to_selected {
                    // Only scroll on keyboard navigation so mouse-wheel scrolling stays free.
                    ui.scroll_to_rect(row_rect, Some(Align::Center));
                }
            }
        });
}

fn render_hit_row(ui: &mut Ui, hit: &SearchHit, selected: bool) -> (egui::Rect, Option<bool>) {
    let width = ui.available_width();
    let has_snippet = hit.snippet.is_some();
    let row_height = if has_snippet { 48.0 } else { 32.0 };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, row_height), Sense::click());

    let bg = if selected || resp.hovered() {
        BG_HOVER
    } else {
        BG_ELEVATED
    };
    ui.painter().rect_filled(rect, 0.0, bg);
    if selected {
        let bar = egui::Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height()));
        ui.painter().rect_filled(bar, 0.0, BORDER_FOCUS);
    }
    ui.painter().hline(
        rect.x_range(),
        rect.bottom(),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(0x24, 0x2A, 0x38, 140)),
    );

    let (badge, badge_color) = match &hit.kind {
        SearchHitKind::Note => ("MD", if selected { ACCENT_PRIMARY } else { TEXT_MUTED }),
        SearchHitKind::Heading { level, .. } => {
            let tag = match level {
                1 => "H1",
                2 => "H2",
                3 => "H3",
                _ => "H#",
            };
            (tag, ACCENT_LINK)
        }
        SearchHitKind::Tag { .. } => ("#", ACCENT_TAG),
    };

    let pad_x = SPACE_LG;
    let top_y = rect.top() + if has_snippet { 7.0 } else { 8.0 };

    // Left kind badge
    let badge_galley = ui.painter().layout_no_wrap(
        badge.to_string(),
        FontId::new(FONT_MONO_SIZE, FontFamily::Monospace),
        badge_color,
    );
    ui.painter().galley(
        egui::pos2(rect.left() + pad_x, top_y + 1.0),
        badge_galley,
        badge_color,
    );

    // Right-aligned path
    let path_job = build_highlighted_job(
        &hit.rel_path,
        &hit.path_matches,
        FontId::new(FONT_MONO_SIZE, FontFamily::Monospace),
        TEXT_MUTED,
        ACCENT_LINK,
    );
    let path_galley = ui.fonts_mut(|f| f.layout_job(path_job));
    let path_x = (rect.right() - pad_x - path_galley.size().x).max(rect.left() + 180.0);
    ui.painter()
        .galley(egui::pos2(path_x, top_y + 1.0), path_galley, TEXT_MUTED);

    // Primary text
    let primary_max_w = (path_x - (rect.left() + pad_x + 28.0) - 12.0).max(80.0);
    let mut primary_job = build_highlighted_job(
        &hit.primary_text,
        &hit.primary_matches,
        FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional),
        TEXT_PRIMARY,
        ACCENT_LINK,
    );
    primary_job.wrap.max_width = primary_max_w;
    primary_job.wrap.max_rows = 1;
    let primary_galley = ui.fonts_mut(|f| f.layout_job(primary_job));
    ui.painter().galley(
        egui::pos2(rect.left() + pad_x + 28.0, top_y),
        primary_galley,
        TEXT_PRIMARY,
    );

    if let Some(snippet) = &hit.snippet {
        let mut snip_job = build_highlighted_job(
            snippet,
            &hit.snippet_matches,
            FontId::new(FONT_MONO_SIZE, FontFamily::Monospace),
            TEXT_SECONDARY,
            ACCENT_LINK,
        );
        snip_job.wrap.max_width = (rect.width() - pad_x * 2.0 - 28.0).max(80.0);
        snip_job.wrap.max_rows = 1;
        let snip_galley = ui.fonts_mut(|f| f.layout_job(snip_job));
        ui.painter().galley(
            egui::pos2(rect.left() + pad_x + 28.0, top_y + 19.0),
            snip_galley,
            TEXT_SECONDARY,
        );
    }

    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let clicked = if resp.clicked() {
        Some(ui.input(|i| i.modifiers.command))
    } else {
        None
    };
    (rect, clicked)
}

fn render_modal_footer(ui: &mut Ui) {
    let sep_rect = ui.available_rect_before_wrap();
    ui.painter().hline(
        sep_rect.x_range(),
        sep_rect.top(),
        Stroke::new(1.0, BORDER_HAIRLINE),
    );
    Frame::new()
        .fill(BG_PANEL)
        .inner_margin(Margin::symmetric(SPACE_LG as i8, SPACE_SM as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let items = [
                    ("Up/Down", "Navigate"),
                    ("Enter", "Open"),
                    ("Ctrl+Enter", "Open in Split"),
                    ("Esc", "Close"),
                ];
                for (i, (key, desc)) in items.iter().enumerate() {
                    if i > 0 {
                        ui.label(
                            RichText::new("·")
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(TEXT_MUTED),
                        );
                    }
                    ui.label(
                        RichText::new(*key)
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(TEXT_SECONDARY),
                    );
                    ui.label(
                        RichText::new(*desc)
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(TEXT_MUTED),
                    );
                }
            });
        });

    let outer = ui.min_rect();
    ui.painter()
        .rect_stroke(outer, RADIUS_FOUR, Stroke::NONE, StrokeKind::Inside);
}

fn action_for_hit(hit: &SearchHit, open_in_split: bool) -> UiAction {
    let line = match &hit.kind {
        SearchHitKind::Heading { line, .. } => Some(*line),
        SearchHitKind::Note | SearchHitKind::Tag { .. } => None,
    };
    UiAction::OpenNote {
        note_id: hit.note_id,
        new_tab: open_in_split,
        open_in_split,
        line,
    }
}

/// Builds a [`LayoutJob`] highlighting `matches` inside `text` with UTF-8 boundary guards.
#[must_use]
pub fn build_highlighted_job(
    text: &str,
    matches: &[Range<usize>],
    font_id: FontId,
    base_color: Color32,
    highlight_color: Color32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    if text.is_empty() {
        return job;
    }

    let base_fmt = TextFormat {
        font_id: font_id.clone(),
        color: base_color,
        ..Default::default()
    };
    let hi_fmt = TextFormat {
        font_id,
        color: highlight_color,
        background: Color32::from_rgba_unmultiplied(0x38, 0xBD, 0xF8, 28),
        ..Default::default()
    };

    let mut cursor = 0usize;
    for r in matches {
        if r.start < cursor
            || r.start >= r.end
            || r.end > text.len()
            || !text.is_char_boundary(r.start)
            || !text.is_char_boundary(r.end)
        {
            continue;
        }
        if r.start > cursor {
            if let Some(plain) = text.get(cursor..r.start) {
                job.append(plain, 0.0, base_fmt.clone());
            }
        }
        if let Some(hi) = text.get(r.clone()) {
            job.append(hi, 0.0, hi_fmt.clone());
        }
        cursor = r.end;
    }

    if cursor < text.len() {
        if let Some(tail) = text.get(cursor..) {
            job.append(tail, 0.0, base_fmt);
        }
    }
    job
}

/// Helper keeping `BG_CANVAS` referenced consistently across views.
#[must_use]
pub fn modal_backdrop_color() -> Color32 {
    BG_CANVAS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlighted_job_ignores_invalid_or_out_of_bounds_utf8_ranges() {
        let s = "hello 世界 world";
        // Byte index 7 is mid-UTF-8 character '世' (starts at 6, 3 bytes long).
        let bad_ranges = vec![7..9, 100..200, 6..9, 13..18];
        let job = build_highlighted_job(
            s,
            &bad_ranges,
            FontId::new(13.0, FontFamily::Proportional),
            TEXT_PRIMARY,
            ACCENT_LINK,
        );
        assert_eq!(job.text, s);
        assert!(job.sections.len() >= 3);
    }
}
