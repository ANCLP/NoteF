//! Markdown editor, collapsible frontmatter property strip, and Reading view.

use std::ops::Range;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Frame, Grid, Layout, Margin,
    RichText, ScrollArea, Stroke, TextEdit, Ui,
};
use notef_core::index::fnv1a_64;
use notef_core::{
    extract_notef_query_blocks, format_table, parse_markdown, parse_tables, table_at_line,
    table_cell_navigation, ColumnAlign, MarkdownTable, QueryView,
};

use crate::theme::{
    ACCENT_ERROR, ACCENT_LINK, ACCENT_PRIMARY, ACCENT_TAG, ACCENT_WARN, BG_CANVAS, BG_ELEVATED,
    BG_HOVER, BG_PANEL, BORDER_FOCUS, BORDER_HAIRLINE, FONT_BODY_SIZE, FONT_CHROME_SIZE,
    FONT_H1_SIZE, FONT_H2_SIZE, FONT_MONO_SIZE, RADIUS_EIGHT, RADIUS_FOUR, RADIUS_PILL, SPACE_LG,
    SPACE_MD, SPACE_SM, SPACE_XL, SPACE_XS, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use crate::views::{CenterMode, EditorLayoutCache, OpenTab, UiAction};
use crate::worker::{EvaluatedQueryBlock, VaultSnapshot};

const MAX_READABLE_WIDTH: f32 = 760.0;

#[derive(Debug, Clone)]
struct StyledSpan {
    range: Range<usize>,
    kind: SpanKind,
}

#[derive(Debug, Clone)]
enum SpanKind {
    Frontmatter,
    HeadingMarker,
    HeadingText(u8),
    CodeBlock,
    InlineCode,
    WikiLink { resolved: bool },
    Tag,
}

/// Renders the center Markdown editor/reader pane for `tab`.
pub fn render_editor_pane(
    ui: &mut Ui,
    tab: &mut OpenTab,
    vault: &VaultSnapshot,
    actions: &mut Vec<UiAction>,
) {
    let available = ui.available_rect_before_wrap();
    ui.painter().rect_filled(available, 0.0, BG_CANVAS);

    ScrollArea::vertical()
        .id_salt(("editor_scroll", tab.note_id.as_u32()))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(SPACE_LG);
            let outer_width = ui.available_width();
            let content_width = (outer_width - SPACE_XL * 2.0).clamp(320.0, MAX_READABLE_WIDTH);
            let side_pad = ((outer_width - content_width) * 0.5).max(SPACE_MD);

            ui.horizontal(|ui| {
                ui.add_space(side_pad);
                ui.allocate_ui_with_layout(
                    egui::vec2(content_width, ui.available_height()),
                    Layout::top_down(Align::Min),
                    |ui| {
                        render_frontmatter_strip(ui, tab);
                        render_editor_mode_toolbar(ui, tab, actions);
                        if !tab.reading_mode {
                            render_contextual_table_bar(ui, tab, actions);
                        }
                        ui.add_space(SPACE_MD);

                        if tab.reading_mode {
                            render_reading_view(ui, tab, vault, actions);
                        } else {
                            render_live_editor(ui, tab, vault, content_width, actions);
                        }
                        ui.add_space(SPACE_XL * 2.0);
                    },
                );
            });
        });
}

fn render_frontmatter_strip(ui: &mut Ui, tab: &mut OpenTab) {
    if tab.frontmatter_entries.is_empty() && tab.tags.is_empty() {
        return;
    }

    let updated_val = tab
        .frontmatter_entries
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("updated"))
        .and_then(|(_, v)| v.first())
        .cloned();

    Frame::new()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
        .corner_radius(RADIUS_FOUR)
        .inner_margin(Margin::symmetric(SPACE_MD as i8, SPACE_SM as i8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let arrow = if tab.frontmatter_expanded { "v" } else { ">" };
                let toggle_resp = ui.add(
                    egui::Button::new(
                        RichText::new(format!("{arrow}  Properties"))
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(TEXT_SECONDARY),
                    )
                    .fill(Color32::TRANSPARENT)
                    .stroke(Stroke::NONE),
                );
                if toggle_resp.clicked() {
                    tab.frontmatter_expanded = !tab.frontmatter_expanded;
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(updated) = &updated_val {
                        ui.label(
                            RichText::new(format!("updated: {updated}"))
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(TEXT_MUTED),
                        );
                    }
                });
            });

            if tab.frontmatter_expanded {
                ui.add_space(SPACE_XS);
                ui.separator();
                ui.add_space(SPACE_XS);

                ui.horizontal_wrapped(|ui| {
                    if !tab.tags.is_empty() {
                        ui.label(
                            RichText::new("tags:")
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(TEXT_MUTED),
                        );
                        for tag in &tab.tags {
                            Frame::new()
                                .fill(Color32::from_rgba_unmultiplied(0x34, 0xD3, 0x99, 24))
                                .stroke(Stroke::new(
                                    1.0,
                                    Color32::from_rgba_unmultiplied(0x34, 0xD3, 0x99, 70),
                                ))
                                .corner_radius(RADIUS_PILL)
                                .inner_margin(Margin::symmetric(8, 2))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(format!("#{tag}"))
                                            .font(FontId::new(
                                                FONT_MONO_SIZE,
                                                FontFamily::Monospace,
                                            ))
                                            .color(ACCENT_TAG),
                                    );
                                });
                        }
                    }

                    for (key, vals) in &tab.frontmatter_entries {
                        if key.eq_ignore_ascii_case("tags")
                            || key.eq_ignore_ascii_case("tag")
                            || key.eq_ignore_ascii_case("updated")
                        {
                            continue;
                        }
                        let joined = vals.join(", ");
                        Frame::new()
                            .fill(BG_ELEVATED)
                            .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                            .corner_radius(RADIUS_FOUR)
                            .inner_margin(Margin::symmetric(6, 2))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(format!("{key}: {joined}"))
                                        .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                        .color(TEXT_SECONDARY),
                                );
                            });
                    }
                });
            }
        });
}

fn render_live_editor(
    ui: &mut Ui,
    tab: &mut OpenTab,
    vault: &VaultSnapshot,
    content_width: f32,
    actions: &mut Vec<UiAction>,
) {
    let editor_id = ui.make_persistent_id(("note_editor", tab.note_id.as_u32()));
    let mut pending_tab_selection: Option<Range<usize>> = None;

    if ui.ctx().memory(|m| m.has_focus(editor_id)) {
        let loaded_char_idx = TextEdit::load_state(ui.ctx(), editor_id)
            .and_then(|s| s.cursor.char_range())
            .map_or(tab.cursor_char_idx, |r| r.primary.index.into());
        let (tab_pressed, shift_held) = ui
            .ctx()
            .input(|i| (i.key_pressed(egui::Key::Tab), i.modifiers.shift));
        if tab_pressed {
            if let Some(nav) = table_cell_navigation(&tab.buffer, loaded_char_idx, !shift_held) {
                ui.ctx().input_mut(|i| {
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
                    i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab);
                });
                if let Some(updated) = nav.updated_markdown {
                    tab.buffer = updated;
                    tab.layout_cache = None;
                    tab.dirty = fnv1a_64(tab.buffer.as_bytes()) != tab.saved_hash;
                    refresh_tab_headings(tab);
                }
                pending_tab_selection = Some(nav.select_char_range);
            }
        }
    }

    let vault_note_count = vault.notes.len();
    let hovered_link: Option<String> = None;

    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
        let text = buf.as_str();
        let hash = fnv1a_64(text.as_bytes());
        let bucket = (wrap_width / 8.0).round() as i32;

        let cache_hit = tab.layout_cache.as_ref().is_some_and(|c| {
            c.content_hash == hash
                && c.wrap_width_bucket == bucket
                && c.hovered_link == hovered_link
                && c.vault_note_count == vault_note_count
        });

        if !cache_hit {
            let mut job = build_markdown_layout_job(text, vault);
            job.wrap.max_width = wrap_width;
            tab.layout_cache = Some(EditorLayoutCache {
                content_hash: hash,
                wrap_width_bucket: bucket,
                hovered_link: hovered_link.clone(),
                vault_note_count,
                job,
            });
        }

        let job = tab
            .layout_cache
            .as_ref()
            .map(|c| c.job.clone())
            .unwrap_or_default();
        ui.fonts_mut(|f| f.layout_job(job))
    };

    let output = TextEdit::multiline(&mut tab.buffer)
        .id(editor_id)
        .frame(Frame::NONE)
        .desired_width(content_width)
        .desired_rows(28)
        .lock_focus(true)
        .layouter(&mut layouter)
        .show(ui);

    if let Some(sel_range) = pending_tab_selection {
        let c_start = egui::text::CCursor::new(sel_range.start);
        let c_end = egui::text::CCursor::new(sel_range.end);
        let mut state = output.state.clone();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(c_start, c_end)));
        state.store(ui.ctx(), output.response.id);
        tab.cursor_char_idx = sel_range.end;
    } else if let Some(target_line) = tab.scroll_to_line.take() {
        let byte_idx = line_to_byte_offset(&tab.buffer, target_line);
        let char_idx = tab.buffer[..byte_idx].chars().count();
        let ccursor = egui::text::CCursor::new(char_idx);
        let mut state = output.state.clone();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(ccursor)));
        state.store(ui.ctx(), output.response.id);
        tab.cursor_char_idx = char_idx;
    } else if let Some(range) = output.state.cursor.char_range() {
        tab.cursor_char_idx = range.primary.index.into();
    }

    let current_hash = fnv1a_64(tab.buffer.as_bytes());
    tab.dirty = current_hash != tab.saved_hash;
    if output.response.changed() {
        refresh_tab_headings(tab);
    }

    // Ctrl+Click (or primary click with Cmd/Ctrl) on a [[wikilink]] navigates immediately.
    if let Some(pointer) = ui.ctx().pointer_latest_pos() {
        if output.galley_pos.x <= pointer.x && output.galley_pos.y <= pointer.y {
            let rel = pointer - output.galley_pos;
            let cursor = output.galley.cursor_from_pos(rel);
            let char_idx: usize = cursor.index.into();
            if let Some(target) = wikilink_target_at_char(&tab.buffer, char_idx) {
                let ctrl_held = ui.input(|i| i.modifiers.command);
                if ctrl_held {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    if ui.input(|i| i.pointer.primary_clicked()) {
                        actions.push(UiAction::OpenOrCreateTarget {
                            raw_target: target,
                            new_tab: ui.input(|i| i.modifiers.shift),
                            open_in_split: false,
                        });
                    }
                }
            }
        }
    }

    // Subtle clickable wikilink chips footer beneath the editor when the note has links.
    let parsed_links = parse_markdown(&tab.buffer);
    if !parsed_links.wikilinks.is_empty() {
        ui.add_space(SPACE_MD);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Links (Ctrl+Click in editor or click chip):")
                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                    .color(TEXT_MUTED),
            );
            let mut seen = Vec::new();
            for wl in &parsed_links.wikilinks {
                if wl.target.is_empty() || seen.contains(&wl.target) {
                    continue;
                }
                seen.push(wl.target);
                let resolved = vault.resolve_target(wl.target).is_some();
                let color = if resolved { ACCENT_LINK } else { ACCENT_WARN };
                let label = format!("[[{}]]", wl.target);
                let resp = ui.add(
                    egui::Button::new(
                        RichText::new(label)
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(color),
                    )
                    .fill(BG_ELEVATED)
                    .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                    .corner_radius(RADIUS_FOUR),
                );
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    actions.push(UiAction::OpenOrCreateTarget {
                        raw_target: wl.target.to_string(),
                        new_tab: ui.input(|i| i.modifiers.command),
                        open_in_split: false,
                    });
                }
            }
        });
    }
}

fn refresh_tab_headings(tab: &mut OpenTab) {
    let parsed = parse_markdown(&tab.buffer);
    tab.headings = parsed
        .headings
        .iter()
        .map(|h| notef_core::OwnedHeading {
            level: h.level,
            text: h.text.to_string(),
            line: h.line,
        })
        .collect();
}

fn char_idx_to_byte_offset(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map_or(text.len(), |(b, _)| b)
}

fn byte_offset_to_line_1_based(text: &str, byte_offset: usize) -> u32 {
    let mut end = byte_offset.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let newlines = text.as_bytes()[..end]
        .iter()
        .filter(|&&b| b == b'\n')
        .count();
    (newlines as u32).saturating_add(1)
}

fn render_editor_mode_toolbar(ui: &mut Ui, tab: &OpenTab, actions: &mut Vec<UiAction>) {
    let has_query_blocks =
        tab.buffer.contains("notef-query") && !extract_notef_query_blocks(&tab.buffer).is_empty();

    ui.add_space(SPACE_XS);
    ui.horizontal_wrapped(|ui| {
        if !tab.reading_mode {
            let table_btn = ui.add(
                egui::Button::new(
                    RichText::new("+ Table")
                        .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                        .color(TEXT_PRIMARY),
                )
                .fill(BG_ELEVATED)
                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                .corner_radius(RADIUS_FOUR),
            );
            if table_btn.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if table_btn.clicked() {
                let insert_byte = char_idx_to_byte_offset(&tab.buffer, tab.cursor_char_idx);
                actions.push(UiAction::OpenTableBuilder {
                    note_id: tab.note_id,
                    existing_table: None,
                    insert_byte_offset: insert_byte,
                });
            }
        }

        let label = if tab.reading_mode {
            "Switch to Edit (Ctrl+Shift+R)"
        } else {
            "Read (Ctrl+Shift+R)"
        };
        let btn = ui.add(
            egui::Button::new(
                RichText::new(label)
                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                    .color(if tab.reading_mode {
                        ACCENT_LINK
                    } else {
                        TEXT_PRIMARY
                    }),
            )
            .fill(BG_ELEVATED)
            .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
            .corner_radius(RADIUS_FOUR),
        );
        if btn.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if btn.clicked() {
            actions.push(UiAction::ToggleReadingMode);
        }

        let mcp_btn = ui
            .add(
                egui::Button::new(
                    RichText::new("MCP")
                        .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                        .color(ACCENT_TAG),
                )
                .fill(BG_ELEVATED)
                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                .corner_radius(RADIUS_FOUR),
            )
            .on_hover_text("Configure MCP Server for AI Agents");
        if mcp_btn.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if mcp_btn.clicked() {
            actions.push(UiAction::OpenMcpConfig);
        }

        if !tab.reading_mode && has_query_blocks {
            ui.label(
                RichText::new("Switch to Read (Ctrl+Shift+R) to preview live notef-query blocks")
                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                    .color(TEXT_MUTED),
            );
        }
    });
}

fn render_contextual_table_bar(ui: &mut Ui, tab: &OpenTab, actions: &mut Vec<UiAction>) {
    let cursor_byte = char_idx_to_byte_offset(&tab.buffer, tab.cursor_char_idx);
    let cursor_line = byte_offset_to_line_1_based(&tab.buffer, cursor_byte);
    let Some(table) = table_at_line(&tab.buffer, cursor_line) else {
        return;
    };

    ui.add_space(SPACE_XS);
    Frame::new()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
        .corner_radius(RADIUS_FOUR)
        .inner_margin(Margin::symmetric(SPACE_SM as i8, 4))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Table ({}×{})",
                        table.headers.len(),
                        table.rows.len()
                    ))
                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                    .color(ACCENT_PRIMARY),
                );

                if ctx_bar_button(ui, "Edit Visually").clicked() {
                    actions.push(UiAction::OpenTableBuilder {
                        note_id: tab.note_id,
                        existing_table: Some(table.clone()),
                        insert_byte_offset: table.byte_range.start,
                    });
                }

                if ctx_bar_button(ui, "Format Table").clicked() {
                    actions.push(UiAction::ApplyTableEdit {
                        note_id: tab.note_id,
                        formatted_markdown: format_table(&table),
                        replace_byte_range: Some(table.byte_range.clone()),
                        insert_byte_offset: table.byte_range.start,
                    });
                }

                if ctx_bar_button(ui, "+ Row").clicked() {
                    let mut next = table.clone();
                    next.rows.push(vec![String::new(); next.headers.len()]);
                    actions.push(UiAction::ApplyTableEdit {
                        note_id: tab.note_id,
                        formatted_markdown: format_table(&next),
                        replace_byte_range: Some(table.byte_range.clone()),
                        insert_byte_offset: table.byte_range.start,
                    });
                }

                if ctx_bar_button(ui, "+ Col").clicked() {
                    let mut next = table.clone();
                    next.headers.push(format!("Col {}", next.headers.len() + 1));
                    next.alignments.push(ColumnAlign::None);
                    for row in &mut next.rows {
                        row.push(String::new());
                    }
                    actions.push(UiAction::ApplyTableEdit {
                        note_id: tab.note_id,
                        formatted_markdown: format_table(&next),
                        replace_byte_range: Some(table.byte_range.clone()),
                        insert_byte_offset: table.byte_range.start,
                    });
                }
            });
        });
}

fn ctx_bar_button(ui: &mut Ui, label: &str) -> egui::Response {
    let resp = ui.add(
        egui::Button::new(
            RichText::new(label)
                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                .color(TEXT_PRIMARY),
        )
        .fill(BG_ELEVATED)
        .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
        .corner_radius(RADIUS_FOUR),
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp
}

fn render_reading_view(
    ui: &mut Ui,
    tab: &mut OpenTab,
    vault: &VaultSnapshot,
    actions: &mut Vec<UiAction>,
) {
    let text = tab.buffer.as_str();
    let parsed = parse_markdown(text);
    let body_start = parsed.frontmatter.as_ref().map_or(0, |fm| fm.span.end);
    let body = text.get(body_start..).unwrap_or(text);

    let mut query_block_idx = 0usize;
    let mut checkbox_toggles = Vec::new();
    render_reading_blocks(
        ui,
        body,
        Some(body_start),
        &tab.query_blocks,
        &mut query_block_idx,
        &mut checkbox_toggles,
        vault,
        actions,
    );

    if !checkbox_toggles.is_empty() {
        let mut changed = false;
        for offset in checkbox_toggles {
            if toggle_checkbox_at_offset(&mut tab.buffer, offset) {
                changed = true;
            }
        }
        if changed {
            tab.dirty = fnv1a_64(tab.buffer.as_bytes()) != tab.saved_hash;
            tab.layout_cache = None;
        }
    }
}

struct BodyLine<'a> {
    clean: &'a str,
    abs_start: usize,
    line_1_based: u32,
}

fn split_body_lines(body: &str) -> Vec<BodyLine<'_>> {
    let mut lines = Vec::new();
    let mut pos = 0usize;
    let mut line_1_based = 1u32;
    while pos < body.len() {
        let rest = &body[pos..];
        let (raw_end, next_pos) = match rest.find('\n') {
            Some(rel) => (pos + rel, pos + rel + 1),
            None => (body.len(), body.len()),
        };
        let clean_end = if raw_end > pos && body.as_bytes()[raw_end - 1] == b'\r' {
            raw_end - 1
        } else {
            raw_end
        };
        lines.push(BodyLine {
            clean: &body[pos..clean_end],
            abs_start: pos,
            line_1_based,
        });
        pos = next_pos;
        line_1_based = line_1_based.saturating_add(1);
    }
    lines
}

#[allow(clippy::too_many_arguments)]
fn render_reading_blocks(
    ui: &mut Ui,
    body: &str,
    checkbox_base_offset: Option<usize>,
    query_blocks: &[EvaluatedQueryBlock],
    query_block_idx: &mut usize,
    checkbox_toggles: &mut Vec<usize>,
    vault: &VaultSnapshot,
    actions: &mut Vec<UiAction>,
) {
    let lines = split_body_lines(body);
    let tables = parse_tables(body);
    let mut table_idx = 0usize;
    let mut i = 0usize;

    while i < lines.len() {
        let line = &lines[i];
        let leading_spaces = line.clean.bytes().take_while(|&b| b == b' ').count();
        let trimmed = if leading_spaces <= 3 {
            &line.clean[leading_spaces..]
        } else {
            line.clean.trim_start()
        };

        // 1. Fenced code block
        if leading_spaces <= 3 {
            if let Some((fc, flen, info)) = parse_fence_open_line(trimmed) {
                let code_lang = info.to_string();
                let mut code_buf = String::new();
                i += 1;
                while i < lines.len() {
                    let cur = &lines[i];
                    let cur_lead = cur.clean.bytes().take_while(|&b| b == b' ').count();
                    let cur_trim = if cur_lead <= 3 {
                        &cur.clean[cur_lead..]
                    } else {
                        cur.clean.trim_start()
                    };
                    if cur_lead <= 3 && is_closing_fence_line(cur_trim, fc, flen) {
                        i += 1;
                        break;
                    }
                    if !code_buf.is_empty() {
                        code_buf.push('\n');
                    }
                    code_buf.push_str(cur.clean);
                    i += 1;
                }
                if code_lang == "notef-query" {
                    if let Some(block) = query_blocks.get(*query_block_idx) {
                        render_query_card(ui, block, actions);
                    } else {
                        render_pending_query_card(ui, code_buf.trim());
                    }
                    *query_block_idx += 1;
                } else {
                    render_code_card(ui, &code_lang, &code_buf);
                }
                ui.add_space(SPACE_SM);
                continue;
            }
        }

        // 2. Blank line
        if line.clean.trim().is_empty() {
            ui.add_space(SPACE_SM);
            i += 1;
            continue;
        }

        // 3. GFM Table
        while table_idx < tables.len() && tables[table_idx].end_line < line.line_1_based {
            table_idx += 1;
        }
        if let Some(table) = tables
            .get(table_idx)
            .filter(|t| t.start_line == line.line_1_based)
        {
            render_reading_table(ui, table, table_idx, vault, actions);
            ui.add_space(SPACE_SM);
            i = (table.end_line as usize).max(i + 1);
            table_idx += 1;
            continue;
        }

        // 4. Horizontal rule
        if leading_spaces <= 3 && is_reading_hr(trimmed) {
            ui.add_space(SPACE_SM);
            let rect = ui.available_rect_before_wrap();
            let y = rect.top() + 2.0;
            ui.painter()
                .hline(rect.x_range(), y, Stroke::new(1.0, BORDER_HAIRLINE));
            ui.add_space(SPACE_SM + 4.0);
            i += 1;
            continue;
        }

        // 5. ATX Heading
        if leading_spaces <= 3 {
            if let Some((level, heading_text)) = parse_heading_line(trimmed) {
                ui.add_space(SPACE_SM);
                let size = reading_heading_font_size(level);
                render_inline_segments_flow(ui, heading_text, size, true, false, vault, actions);
                if level == 1 {
                    ui.add_space(2.0);
                    let rect = ui.available_rect_before_wrap();
                    ui.painter().hline(
                        rect.x_range(),
                        rect.top(),
                        Stroke::new(1.0, BORDER_HAIRLINE),
                    );
                    ui.add_space(SPACE_XS);
                }
                ui.add_space(SPACE_XS);
                i += 1;
                continue;
            }
        }

        // 6. Blockquote
        if leading_spaces <= 3 && trimmed.starts_with('>') {
            let mut quote_lines = Vec::new();
            while i < lines.len() {
                let t = lines[i].clean.trim_start();
                if let Some(rest) = t.strip_prefix('>') {
                    quote_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
                    i += 1;
                } else {
                    break;
                }
            }
            let inner_text = quote_lines.join("\n");
            let card_resp = Frame::new()
                .fill(BG_PANEL)
                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                .corner_radius(RADIUS_FOUR)
                .inner_margin(Margin {
                    left: (SPACE_MD as i8) + 4,
                    right: SPACE_MD as i8,
                    top: SPACE_SM as i8,
                    bottom: SPACE_SM as i8,
                })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    render_reading_blocks(
                        ui,
                        &inner_text,
                        None,
                        query_blocks,
                        query_block_idx,
                        checkbox_toggles,
                        vault,
                        actions,
                    );
                });
            let r = card_resp.response.rect;
            let bar = egui::Rect::from_min_max(r.min, egui::pos2(r.left() + 3.0, r.bottom()));
            ui.painter().rect_filled(bar, 0.0, ACCENT_PRIMARY);
            ui.add_space(SPACE_SM);
            continue;
        }

        // 7. Lists & Interactive Task Checkboxes
        if parse_reading_list_item(line.clean).is_some() {
            while i < lines.len() {
                let cur = &lines[i];
                let Some(item) = parse_reading_list_item(cur.clean) else {
                    break;
                };
                let indent_px = (item.depth as f32) * 18.0;
                ui.horizontal_top(|ui| {
                    if indent_px > 0.0 {
                        ui.add_space(indent_px);
                    }
                    if let Some((checked, bracket_rel)) = item.task {
                        let mut is_checked = checked;
                        let resp = ui.add(egui::Checkbox::without_text(&mut is_checked));
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if resp.changed() {
                            if let Some(base) = checkbox_base_offset {
                                checkbox_toggles.push(base + cur.abs_start + bracket_rel);
                            }
                        }
                        render_inline_segments_flow(
                            ui,
                            item.text,
                            FONT_BODY_SIZE,
                            false,
                            checked,
                            vault,
                            actions,
                        );
                    } else {
                        let marker = match item.ordered_marker {
                            Some(num) => format!("{num}."),
                            None => match item.depth % 3 {
                                0 => "\u{2022}".to_string(),
                                1 => "\u{25e6}".to_string(),
                                _ => "\u{25aa}".to_string(),
                            },
                        };
                        ui.label(
                            RichText::new(marker)
                                .font(FontId::new(FONT_BODY_SIZE, FontFamily::Monospace))
                                .color(TEXT_SECONDARY),
                        );
                        render_inline_segments_flow(
                            ui,
                            item.text,
                            FONT_BODY_SIZE,
                            false,
                            false,
                            vault,
                            actions,
                        );
                    }
                });
                i += 1;
            }
            ui.add_space(SPACE_XS);
            continue;
        }

        // 8. Paragraph accumulation
        let mut para = Vec::new();
        while i < lines.len() {
            let cur = &lines[i];
            let lead = cur.clean.bytes().take_while(|&b| b == b' ').count();
            let t = if lead <= 3 {
                &cur.clean[lead..]
            } else {
                cur.clean.trim_start()
            };
            let table_starts_here = tables[table_idx..]
                .iter()
                .find(|tbl| tbl.end_line >= cur.line_1_based)
                .is_some_and(|tbl| tbl.start_line == cur.line_1_based);

            if cur.clean.trim().is_empty()
                || (lead <= 3 && parse_fence_open_line(t).is_some())
                || table_starts_here
                || (lead <= 3 && is_reading_hr(t))
                || (lead <= 3 && parse_heading_line(t).is_some())
                || (lead <= 3 && t.starts_with('>'))
                || parse_reading_list_item(cur.clean).is_some()
            {
                break;
            }
            para.push(cur.clean.trim());
            i += 1;
        }
        if !para.is_empty() {
            let joined = para.join(" ");
            render_inline_segments_flow(ui, &joined, FONT_BODY_SIZE, false, false, vault, actions);
            ui.add_space(SPACE_XS);
        }
    }
}

fn render_reading_table(
    ui: &mut Ui,
    table: &MarkdownTable,
    table_idx: usize,
    vault: &VaultSnapshot,
    actions: &mut Vec<UiAction>,
) {
    let col_count = table.headers.len();
    if col_count == 0 {
        return;
    }

    Frame::new()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
        .corner_radius(RADIUS_FOUR)
        .inner_margin(Margin::same(SPACE_SM as i8))
        .show(ui, |ui| {
            Grid::new(("reading_gfm_table", table.start_line, table_idx))
                .num_columns(col_count)
                .striped(true)
                .spacing([SPACE_LG, SPACE_SM])
                .show(ui, |ui| {
                    for (c, header) in table.headers.iter().enumerate() {
                        let align = table
                            .alignments
                            .get(c)
                            .copied()
                            .unwrap_or(ColumnAlign::None);
                        render_aligned_table_cell(
                            ui,
                            header,
                            align,
                            FONT_CHROME_SIZE,
                            true,
                            vault,
                            actions,
                        );
                    }
                    ui.end_row();

                    for row in &table.rows {
                        for (c, cell) in row.iter().enumerate() {
                            let align = table
                                .alignments
                                .get(c)
                                .copied()
                                .unwrap_or(ColumnAlign::None);
                            render_aligned_table_cell(
                                ui,
                                cell,
                                align,
                                FONT_CHROME_SIZE,
                                false,
                                vault,
                                actions,
                            );
                        }
                        ui.end_row();
                    }
                });
        });
}

fn render_aligned_table_cell(
    ui: &mut Ui,
    cell: &str,
    align: ColumnAlign,
    font_size: f32,
    bold: bool,
    vault: &VaultSnapshot,
    actions: &mut Vec<UiAction>,
) {
    let layout = match align {
        ColumnAlign::Center => Layout::left_to_right(Align::Center).with_main_align(Align::Center),
        ColumnAlign::Right => Layout::right_to_left(Align::Center),
        ColumnAlign::Left | ColumnAlign::None => Layout::left_to_right(Align::Center),
    };
    ui.with_layout(layout, |ui| {
        if align == ColumnAlign::Right {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                render_inline_segments_flow(ui, cell, font_size, bold, false, vault, actions);
            });
        } else {
            render_inline_segments_flow(ui, cell, font_size, bold, false, vault, actions);
        }
    });
}

struct ParsedListItem<'a> {
    depth: usize,
    ordered_marker: Option<&'a str>,
    task: Option<(bool, usize)>,
    text: &'a str,
}

fn parse_reading_list_item(line: &str) -> Option<ParsedListItem<'_>> {
    let lead_spaces = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let depth = (lead_spaces / 2).min(4);
    let after = &line[lead_spaces..];

    let (ordered_marker, rest, rest_start) = if let Some(r) = after
        .strip_prefix("- ")
        .or_else(|| after.strip_prefix("* "))
        .or_else(|| after.strip_prefix("+ "))
    {
        (None, r, lead_spaces + 2)
    } else {
        let digits = after.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 || digits > 9 {
            return None;
        }
        let tail = &after[digits..];
        let r = tail
            .strip_prefix(". ")
            .or_else(|| tail.strip_prefix(") "))?;
        (Some(&after[..digits]), r, lead_spaces + digits + 2)
    };

    if let Some(after_task) = rest.strip_prefix("[ ] ") {
        return Some(ParsedListItem {
            depth,
            ordered_marker,
            task: Some((false, rest_start)),
            text: after_task,
        });
    }
    if let Some(after_task) = rest
        .strip_prefix("[x] ")
        .or_else(|| rest.strip_prefix("[X] "))
    {
        return Some(ParsedListItem {
            depth,
            ordered_marker,
            task: Some((true, rest_start)),
            text: after_task,
        });
    }

    Some(ParsedListItem {
        depth,
        ordered_marker,
        task: None,
        text: rest,
    })
}

/// Toggles a GFM task checkbox (`[ ]` <-> `[x]` / `[X]`) at `bracket_byte_offset` in `markdown`.
///
/// Validates UTF-8 char boundaries and bracket contents before mutating; returns `true` if toggled.
pub fn toggle_checkbox_at_offset(markdown: &mut String, bracket_byte_offset: usize) -> bool {
    let Some(end) = bracket_byte_offset.checked_add(3) else {
        return false;
    };
    if end > markdown.len()
        || !markdown.is_char_boundary(bracket_byte_offset)
        || !markdown.is_char_boundary(end)
    {
        return false;
    }
    match &markdown[bracket_byte_offset..end] {
        "[ ]" => {
            markdown.replace_range(bracket_byte_offset..end, "[x]");
            true
        }
        "[x]" | "[X]" => {
            markdown.replace_range(bracket_byte_offset..end, "[ ]");
            true
        }
        _ => false,
    }
}

fn is_reading_hr(trimmed: &str) -> bool {
    let mut marker: Option<u8> = None;
    let mut count = 0usize;
    for &b in trimmed.as_bytes() {
        if b == b' ' || b == b'\t' {
            continue;
        }
        if !matches!(b, b'-' | b'*' | b'_') {
            return false;
        }
        match marker {
            Some(m) if m != b => return false,
            None => marker = Some(b),
            _ => {}
        }
        count += 1;
    }
    count >= 3
}

fn reading_heading_font_size(level: u8) -> f32 {
    match level {
        1 => FONT_H1_SIZE,
        2 => FONT_H2_SIZE,
        3 => 17.5,
        4 => 16.0,
        5 => 15.0,
        _ => 14.0,
    }
}

fn parse_fence_open_line(trimmed: &str) -> Option<(u8, usize, &str)> {
    let ch = *trimmed.as_bytes().first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = trimmed.bytes().take_while(|&b| b == ch).count();
    if len < 3 {
        return None;
    }
    let info = trimmed[len..].trim();
    if ch == b'`' && info.contains('`') {
        return None;
    }
    Some((ch, len, info))
}

fn is_closing_fence_line(trimmed: &str, ch: u8, min_len: usize) -> bool {
    let count = trimmed.bytes().take_while(|&b| b == ch).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

fn render_pending_query_card(ui: &mut Ui, query_text: &str) {
    Frame::new()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
        .corner_radius(RADIUS_EIGHT)
        .show(ui, |ui| {
            Frame::new()
                .fill(BG_ELEVATED)
                .inner_margin(Margin::symmetric(SPACE_MD as i8, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("notef-query")
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .strong()
                                .color(ACCENT_PRIMARY),
                        );
                        ui.label(
                            RichText::new(query_text)
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(TEXT_MUTED),
                        );
                    });
                });
            Frame::new()
                .inner_margin(Margin::same(SPACE_MD as i8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("Evaluating query...")
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(TEXT_MUTED),
                    );
                });
        });
}

fn render_query_card(ui: &mut Ui, block: &EvaluatedQueryBlock, actions: &mut Vec<UiAction>) {
    Frame::new()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
        .corner_radius(RADIUS_EIGHT)
        .show(ui, |ui| {
            // Card header
            Frame::new()
                .fill(BG_ELEVATED)
                .inner_margin(Margin::symmetric(SPACE_MD as i8, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("notef-query")
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .strong()
                                .color(ACCENT_PRIMARY),
                        );
                        let summary = truncate_query_summary(&block.query_text, 56);
                        ui.label(
                            RichText::new(summary)
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(TEXT_SECONDARY),
                        )
                        .on_hover_text(&block.query_text);

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            match &block.result {
                                Ok(res) => {
                                    let ms = (res.elapsed_us as f64) / 1000.0;
                                    let count_text = if res.rows.len() < res.total_matched {
                                        format!("{}/{} notes", res.rows.len(), res.total_matched)
                                    } else {
                                        format!("{} notes", res.total_matched)
                                    };
                                    let badge = format!("{ms:.2}ms · {count_text}");
                                    Frame::new()
                                        .fill(Color32::from_rgba_unmultiplied(0x34, 0xD3, 0x99, 20))
                                        .stroke(Stroke::new(
                                            1.0,
                                            Color32::from_rgba_unmultiplied(0x34, 0xD3, 0x99, 70),
                                        ))
                                        .corner_radius(RADIUS_PILL)
                                        .inner_margin(Margin::symmetric(8, 2))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(badge)
                                                    .font(FontId::new(
                                                        FONT_MONO_SIZE,
                                                        FontFamily::Monospace,
                                                    ))
                                                    .color(ACCENT_TAG),
                                            );
                                        });
                                }
                                Err(_) => {
                                    Frame::new()
                                        .fill(Color32::from_rgba_unmultiplied(0xF8, 0x71, 0x71, 20))
                                        .stroke(Stroke::new(
                                            1.0,
                                            Color32::from_rgba_unmultiplied(0xF8, 0x71, 0x71, 70),
                                        ))
                                        .corner_radius(RADIUS_PILL)
                                        .inner_margin(Margin::symmetric(8, 2))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new("syntax error")
                                                    .font(FontId::new(
                                                        FONT_MONO_SIZE,
                                                        FontFamily::Monospace,
                                                    ))
                                                    .color(ACCENT_ERROR),
                                            );
                                        });
                                }
                            }
                        });
                    });
                });

            // Card body
            Frame::new()
                .inner_margin(Margin::same(SPACE_MD as i8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    match &block.result {
                        Err(err) => {
                            Frame::new()
                                .fill(Color32::from_rgba_unmultiplied(0xF8, 0x71, 0x71, 20))
                                .stroke(Stroke::new(1.0, ACCENT_ERROR))
                                .corner_radius(RADIUS_FOUR)
                                .inner_margin(Margin::same(SPACE_SM as i8))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        RichText::new(format!("Query error: {err}"))
                                            .font(FontId::new(
                                                FONT_MONO_SIZE,
                                                FontFamily::Monospace,
                                            ))
                                            .color(ACCENT_ERROR),
                                    );
                                });
                        }
                        Ok(res) if res.rows.is_empty() => {
                            ui.label(
                                RichText::new("No notes matched this query.")
                                    .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                                    .color(TEXT_MUTED),
                            );
                        }
                        Ok(res) => match res.view {
                            QueryView::Table => {
                                Grid::new(("notef_query_grid", block.block_index))
                                    .num_columns(4)
                                    .striped(true)
                                    .spacing([SPACE_MD, 6.0])
                                    .show(ui, |ui| {
                                        for col in ["Note", "Folder", "Tags", "Backlinks"] {
                                            ui.label(
                                                RichText::new(col)
                                                    .font(FontId::new(
                                                        FONT_MONO_SIZE,
                                                        FontFamily::Monospace,
                                                    ))
                                                    .color(TEXT_MUTED),
                                            );
                                        }
                                        ui.end_row();

                                        for row in &res.rows {
                                            render_query_title_link(
                                                ui,
                                                row.note_id,
                                                &row.title,
                                                &row.rel_path,
                                                actions,
                                            );
                                            let folder_label = if row.folder.is_empty() {
                                                "/"
                                            } else {
                                                row.folder.as_str()
                                            };
                                            ui.label(
                                                RichText::new(folder_label)
                                                    .font(FontId::new(
                                                        FONT_MONO_SIZE,
                                                        FontFamily::Monospace,
                                                    ))
                                                    .color(TEXT_SECONDARY),
                                            );
                                            render_query_tag_pills(ui, &row.tags);
                                            ui.label(
                                                RichText::new(format!("{}", row.backlink_count))
                                                    .font(FontId::new(
                                                        FONT_MONO_SIZE,
                                                        FontFamily::Monospace,
                                                    ))
                                                    .color(TEXT_MUTED),
                                            );
                                            ui.end_row();
                                        }
                                    });
                            }
                            QueryView::List => {
                                for row in &res.rows {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new("•")
                                                .font(FontId::new(
                                                    FONT_BODY_SIZE,
                                                    FontFamily::Monospace,
                                                ))
                                                .color(TEXT_MUTED),
                                        );
                                        render_query_title_link(
                                            ui,
                                            row.note_id,
                                            &row.title,
                                            &row.rel_path,
                                            actions,
                                        );
                                        if !row.folder.is_empty() {
                                            ui.label(
                                                RichText::new(&row.folder)
                                                    .font(FontId::new(
                                                        FONT_MONO_SIZE,
                                                        FontFamily::Monospace,
                                                    ))
                                                    .color(TEXT_SECONDARY),
                                            );
                                        }
                                        render_query_tag_pills(ui, &row.tags);
                                        ui.label(
                                            RichText::new(format!(
                                                "{} backlinks",
                                                row.backlink_count
                                            ))
                                            .font(FontId::new(
                                                FONT_MONO_SIZE,
                                                FontFamily::Monospace,
                                            ))
                                            .color(TEXT_MUTED),
                                        );
                                    });
                                }
                            }
                        },
                    }
                });
        });
}

fn render_query_title_link(
    ui: &mut Ui,
    note_id: notef_core::NoteId,
    title: &str,
    rel_path: &str,
    actions: &mut Vec<UiAction>,
) {
    let resp = ui
        .add(
            egui::Button::new(
                RichText::new(title)
                    .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                    .color(ACCENT_LINK)
                    .underline(),
            )
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .frame(false),
        )
        .on_hover_text(rel_path);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if resp.clicked() {
        actions.push(UiAction::OpenNote {
            note_id,
            new_tab: ui.input(|i| i.modifiers.command),
            open_in_split: false,
            line: None,
        });
        actions.push(UiAction::SetCenterMode(CenterMode::Editor));
    }
}

fn render_query_tag_pills(ui: &mut Ui, tags: &[String]) {
    if tags.is_empty() {
        ui.label(
            RichText::new("—")
                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                .color(TEXT_MUTED),
        );
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for tag in tags.iter().take(4) {
            Frame::new()
                .fill(Color32::from_rgba_unmultiplied(0x34, 0xD3, 0x99, 24))
                .stroke(Stroke::new(
                    1.0,
                    Color32::from_rgba_unmultiplied(0x34, 0xD3, 0x99, 70),
                ))
                .corner_radius(RADIUS_PILL)
                .inner_margin(Margin::symmetric(6, 1))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!("#{tag}"))
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(ACCENT_TAG),
                    );
                });
        }
        if tags.len() > 4 {
            ui.label(
                RichText::new(format!("+{}", tags.len() - 4))
                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                    .color(TEXT_MUTED),
            );
        }
    });
}

fn truncate_query_summary(query: &str, max_chars: usize) -> String {
    let single_line = query.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.chars().count() <= max_chars {
        single_line
    } else {
        let clipped: String = single_line
            .chars()
            .take(max_chars.saturating_sub(3))
            .collect();
        format!("{clipped}...")
    }
}

fn render_code_card(ui: &mut Ui, lang: &str, code: &str) {
    Frame::new()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
        .corner_radius(RADIUS_FOUR)
        .show(ui, |ui| {
            Frame::new()
                .fill(BG_ELEVATED)
                .inner_margin(Margin::symmetric(SPACE_MD as i8, 4))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let lang_label = if lang.is_empty() { "code" } else { lang };
                        ui.label(
                            RichText::new(lang_label)
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(TEXT_MUTED),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let copy_btn = ui.add(
                                egui::Button::new(
                                    RichText::new("Copy")
                                        .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                        .color(TEXT_SECONDARY),
                                )
                                .fill(BG_PANEL)
                                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                                .corner_radius(RADIUS_FOUR),
                            );
                            if copy_btn.hovered() {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            }
                            if copy_btn.clicked() {
                                ui.ctx().copy_text(code.to_string());
                            }
                        });
                    });
                });
            Frame::new()
                .inner_margin(Margin::same(SPACE_MD as i8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(code)
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(TEXT_PRIMARY),
                    );
                });
        });
}

/// Parsed inline Markdown segment for Reading View and unit-testable inline formatting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineSegment<'a> {
    /// Plain text slice.
    Text(&'a str),
    /// Bold (`**...**` or `__...__`) inner text.
    Bold(&'a str),
    /// Italic (`*...*` or `_..._`) inner text.
    Italic(&'a str),
    /// Bold + Italic (`***...***` or `___...___`) inner text.
    BoldItalic(&'a str),
    /// Strikethrough (`~~...~~`) inner text.
    Strikethrough(&'a str),
    /// Inline code span (`` `...` ``) inner text.
    Code(&'a str),
    /// Standard Markdown link `[label](url)`.
    Link {
        /// Display label.
        label: &'a str,
        /// Target URL.
        url: &'a str,
    },
    /// Wikilink `[[target#heading|alias]]` or embed `![[...]]`.
    WikiLink {
        /// Target note path/stem.
        target: &'a str,
        /// Display text.
        display: String,
        /// Whether this is an embed (`![[...]]`).
        is_embed: bool,
    },
    /// Inline `#tag` without leading `#`.
    Tag(&'a str),
}

fn push_text_slice<'a>(out: &mut Vec<InlineSegment<'a>>, input: &'a str, start: usize, end: usize) {
    if end > start {
        out.push(InlineSegment::Text(&input[start..end]));
    }
}

/// Parses inline Markdown formatting, links, wikilinks, tags, code spans, and backslash escapes
/// into pure-Rust [`InlineSegment`] values without UI dependencies.
#[must_use]
pub fn parse_inline_segments(input: &str) -> Vec<InlineSegment<'_>> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;
    let mut text_start = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b >= 0x80 {
            i += input[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        }

        // Backslash escape
        if b == b'\\' && i + 1 < bytes.len() {
            if input[i..].starts_with("\\![[") {
                push_text_slice(&mut out, input, text_start, i);
                out.push(InlineSegment::Text(&input[i + 1..i + 4]));
                i += 4;
                text_start = i;
                continue;
            }
            if input[i..].starts_with("\\[[") {
                push_text_slice(&mut out, input, text_start, i);
                out.push(InlineSegment::Text(&input[i + 1..i + 3]));
                i += 3;
                text_start = i;
                continue;
            }
            if let Some(ch) = input[i + 1..].chars().next() {
                if !ch.is_ascii_alphanumeric() {
                    push_text_slice(&mut out, input, text_start, i);
                    let end = i + 1 + ch.len_utf8();
                    out.push(InlineSegment::Text(&input[i + 1..end]));
                    i = end;
                    text_start = i;
                    continue;
                }
            }
        }

        // Inline code span
        if b == b'`' {
            let tick_len = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if let Some(close_end) = find_inline_close(bytes, i + tick_len, tick_len) {
                push_text_slice(&mut out, input, text_start, i);
                let inner = input[i + tick_len..close_end - tick_len].trim();
                out.push(InlineSegment::Code(inner));
                i = close_end;
                text_start = i;
                continue;
            }
            i += tick_len;
            continue;
        }

        // Wikilink or Embed: ![[...]] or [[...]]
        let is_embed = input[i..].starts_with("![[");
        if is_embed || input[i..].starts_with("[[") {
            let prefix_len = if is_embed { 3 } else { 2 };
            if let Some(close_rel) = input[i + prefix_len..].find("]]") {
                let inner = &input[i + prefix_len..i + prefix_len + close_rel];
                if !inner.contains('\n') && !inner.contains("[[") {
                    if let Some((target, display)) = parse_wikilink_display(inner) {
                        push_text_slice(&mut out, input, text_start, i);
                        out.push(InlineSegment::WikiLink {
                            target,
                            display,
                            is_embed,
                        });
                        i = i + prefix_len + close_rel + 2;
                        text_start = i;
                        continue;
                    }
                }
            }
        }

        // Standard Markdown link: [label](url)
        if b == b'[' {
            if let Some((label, url, end_rel)) = parse_inline_md_link(&input[i + 1..]) {
                push_text_slice(&mut out, input, text_start, i);
                out.push(InlineSegment::Link { label, url });
                i += 1 + end_rel;
                text_start = i;
                continue;
            }
        }

        // Bold + Italic ***...*** or ___...___
        if input[i..].starts_with("***") || input[i..].starts_with("___") {
            let delim = &input[i..i + 3];
            if let Some(end_rel) = find_inline_delim(&input[i + 3..], delim) {
                push_text_slice(&mut out, input, text_start, i);
                out.push(InlineSegment::BoldItalic(&input[i + 3..i + 3 + end_rel]));
                i = i + 3 + end_rel + 3;
                text_start = i;
                continue;
            }
        }

        // Bold **...** or __...__
        if input[i..].starts_with("**") || input[i..].starts_with("__") {
            let delim = &input[i..i + 2];
            if let Some(end_rel) = find_inline_delim(&input[i + 2..], delim) {
                push_text_slice(&mut out, input, text_start, i);
                out.push(InlineSegment::Bold(&input[i + 2..i + 2 + end_rel]));
                i = i + 2 + end_rel + 2;
                text_start = i;
                continue;
            }
        }

        // Strikethrough ~~...~~
        if input[i..].starts_with("~~") {
            if let Some(end_rel) = find_inline_delim(&input[i + 2..], "~~") {
                push_text_slice(&mut out, input, text_start, i);
                out.push(InlineSegment::Strikethrough(&input[i + 2..i + 2 + end_rel]));
                i = i + 2 + end_rel + 2;
                text_start = i;
                continue;
            }
        }

        // Italic *...* or _..._
        if b == b'*' || (b == b'_' && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())) {
            let delim_ch = if b == b'*' { '*' } else { '_' };
            if !input[i + 1..].starts_with([' ', '\t', delim_ch]) {
                if let Some(end_rel) = find_inline_single_delim(&input[i + 1..], b) {
                    push_text_slice(&mut out, input, text_start, i);
                    out.push(InlineSegment::Italic(&input[i + 1..i + 1 + end_rel]));
                    i = i + 1 + end_rel + 1;
                    text_start = i;
                    continue;
                }
            }
        }

        // Inline #tag
        if b == b'#'
            && (i == 0
                || bytes[i - 1].is_ascii_whitespace()
                || matches!(bytes[i - 1], b'(' | b'[' | b',' | b';'))
        {
            let body_start = i + 1;
            let body_len = bytes[body_start..]
                .iter()
                .take_while(|&&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'/'))
                .count();
            let body = input[body_start..body_start + body_len].trim_end_matches('/');
            if !body.is_empty()
                && !body.starts_with('/')
                && !body.chars().all(|c| c.is_ascii_digit())
            {
                push_text_slice(&mut out, input, text_start, i);
                out.push(InlineSegment::Tag(body));
                i = body_start + body.len();
                text_start = i;
                continue;
            }
        }

        i += 1;
    }

    push_text_slice(&mut out, input, text_start, input.len());
    out
}

fn parse_wikilink_display(inner: &str) -> Option<(&str, String)> {
    if inner.trim().is_empty() {
        return None;
    }
    let (target_part, alias_part) = match inner.split_once('|') {
        Some((t, a)) => (t.trim(), Some(a.trim())),
        None => (inner.trim(), None),
    };
    let (target, heading) = match target_part.split_once('#') {
        Some((t, h)) => (t.trim(), Some(h.trim())),
        None => (target_part, None),
    };
    if target.is_empty() && heading.is_none_or(str::is_empty) {
        return None;
    }
    let display = if let Some(alias) = alias_part.filter(|a| !a.is_empty()) {
        alias.to_string()
    } else if target.is_empty() {
        heading.unwrap_or("section").to_string()
    } else if let Some(h) = heading.filter(|h| !h.is_empty()) {
        format!("{target}#{h}")
    } else {
        target.to_string()
    };
    Some((target, display))
}

fn parse_inline_md_link(after_open: &str) -> Option<(&str, &str, usize)> {
    let close_bracket = after_open.find("](")?;
    let label = &after_open[..close_bracket];
    if label.contains('\n') {
        return None;
    }
    let url_start = close_bracket + 2;
    let rest = &after_open[url_start..];
    let mut depth = 0usize;
    for (idx, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    let url = rest[..idx].trim();
                    return Some((label, url, url_start + idx + 1));
                }
                depth -= 1;
            }
            '\n' => return None,
            _ => {}
        }
    }
    None
}

fn find_inline_delim(haystack: &str, delim: &str) -> Option<usize> {
    let pos = haystack.find(delim)?;
    if pos == 0 {
        None
    } else {
        Some(pos)
    }
}

fn find_inline_single_delim(haystack: &str, delim: u8) -> Option<usize> {
    let bytes = haystack.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == delim && idx > 0 && !bytes[idx - 1].is_ascii_whitespace() {
            if delim == b'_' && idx + 1 < bytes.len() && bytes[idx + 1].is_ascii_alphanumeric() {
                continue;
            }
            return Some(idx);
        }
    }
    None
}

fn is_safe_external_url(raw: &str) -> bool {
    let compact: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_ascii_control() && !c.is_ascii_whitespace())
        .collect();
    let lower = compact.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
}

fn render_inline_segments_flow(
    ui: &mut Ui,
    line: &str,
    font_size: f32,
    force_bold: bool,
    strike_checked_task: bool,
    vault: &VaultSnapshot,
    actions: &mut Vec<UiAction>,
) {
    let segments = parse_inline_segments(line);
    if segments.is_empty() {
        ui.label("");
        return;
    }

    let base_color = if strike_checked_task {
        TEXT_MUTED
    } else {
        TEXT_PRIMARY
    };

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for seg in segments {
            match seg {
                InlineSegment::Text(t) => {
                    let mut rt = RichText::new(t)
                        .font(FontId::new(font_size, FontFamily::Proportional))
                        .color(base_color);
                    if force_bold {
                        rt = rt.strong();
                    }
                    if strike_checked_task {
                        rt = rt.strikethrough();
                    }
                    ui.label(rt);
                }
                InlineSegment::Bold(t) => {
                    let mut rt = RichText::new(t)
                        .font(FontId::new(font_size, FontFamily::Proportional))
                        .strong()
                        .color(base_color);
                    if strike_checked_task {
                        rt = rt.strikethrough();
                    }
                    ui.label(rt);
                }
                InlineSegment::Italic(t) => {
                    let mut rt = RichText::new(t)
                        .font(FontId::new(font_size, FontFamily::Proportional))
                        .italics()
                        .color(base_color);
                    if force_bold {
                        rt = rt.strong();
                    }
                    if strike_checked_task {
                        rt = rt.strikethrough();
                    }
                    ui.label(rt);
                }
                InlineSegment::BoldItalic(t) => {
                    let mut rt = RichText::new(t)
                        .font(FontId::new(font_size, FontFamily::Proportional))
                        .strong()
                        .italics()
                        .color(base_color);
                    if strike_checked_task {
                        rt = rt.strikethrough();
                    }
                    ui.label(rt);
                }
                InlineSegment::Strikethrough(t) => {
                    ui.label(
                        RichText::new(t)
                            .font(FontId::new(font_size, FontFamily::Proportional))
                            .strikethrough()
                            .color(TEXT_MUTED),
                    );
                }
                InlineSegment::Code(t) => {
                    Frame::new()
                        .fill(BG_ELEVATED)
                        .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                        .corner_radius(RADIUS_FOUR)
                        .inner_margin(Margin::symmetric(4, 1))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(t)
                                    .font(FontId::new(
                                        (font_size - 2.0).max(FONT_MONO_SIZE),
                                        FontFamily::Monospace,
                                    ))
                                    .color(Color32::from_rgb(0xC0, 0xC1, 0xFF)),
                            );
                        });
                }
                InlineSegment::Link { label, url } => {
                    let resp = ui
                        .add(
                            egui::Button::new(
                                RichText::new(label)
                                    .font(FontId::new(font_size, FontFamily::Proportional))
                                    .color(ACCENT_LINK)
                                    .underline(),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .frame(false),
                        )
                        .on_hover_text(url);
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if resp.clicked() && is_safe_external_url(url) {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                    }
                }
                InlineSegment::WikiLink {
                    target,
                    display,
                    is_embed: _,
                } => {
                    let resolved = target.is_empty() || vault.resolve_target(target).is_some();
                    let color = if resolved { ACCENT_LINK } else { ACCENT_WARN };
                    let resp = ui.add(
                        egui::Button::new(
                            RichText::new(display)
                                .font(FontId::new(font_size, FontFamily::Proportional))
                                .color(color)
                                .underline(),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .frame(false),
                    );
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if resp.clicked() && !target.is_empty() {
                        actions.push(UiAction::OpenOrCreateTarget {
                            raw_target: target.to_string(),
                            new_tab: ui.input(|i| i.modifiers.command),
                            open_in_split: false,
                        });
                    }
                }
                InlineSegment::Tag(name) => {
                    Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(0x34, 0xD3, 0x99, 24))
                        .corner_radius(RADIUS_PILL)
                        .inner_margin(Margin::symmetric(5, 1))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!("#{name}"))
                                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                    .color(ACCENT_TAG),
                            );
                        });
                }
            }
        }
    });
}

/// Builds a syntax-highlighted [`LayoutJob`] in a single linear pass with strict UTF-8 bounds.
#[must_use]
pub fn build_markdown_layout_job(text: &str, vault: &VaultSnapshot) -> LayoutJob {
    let mut job = LayoutJob::default();
    if text.is_empty() {
        return job;
    }

    let parsed = parse_markdown(text);
    let mut spans: Vec<StyledSpan> = Vec::new();

    let body_start = if let Some(fm) = &parsed.frontmatter {
        if is_valid_utf8_range(text, &fm.span) {
            spans.push(StyledSpan {
                range: fm.span.clone(),
                kind: SpanKind::Frontmatter,
            });
            fm.span.end
        } else {
            0
        }
    } else {
        0
    };

    for h in &parsed.headings {
        if !is_valid_utf8_range(text, &h.span) {
            continue;
        }
        if let Some(line_slice) = text.get(h.span.clone()) {
            let hash_bytes = line_slice.bytes().take_while(|&b| b == b'#').count();
            let ws_bytes = line_slice[hash_bytes..]
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            let marker_end = h.span.start + hash_bytes + ws_bytes;
            if is_valid_utf8_range(text, &(h.span.start..marker_end)) {
                spans.push(StyledSpan {
                    range: h.span.start..marker_end,
                    kind: SpanKind::HeadingMarker,
                });
            }
            if marker_end < h.span.end && is_valid_utf8_range(text, &(marker_end..h.span.end)) {
                spans.push(StyledSpan {
                    range: marker_end..h.span.end,
                    kind: SpanKind::HeadingText(h.level),
                });
            }
        }
    }

    for wl in &parsed.wikilinks {
        if is_valid_utf8_range(text, &wl.span) {
            let resolved = wl.target.is_empty() || vault.resolve_target(wl.target).is_some();
            spans.push(StyledSpan {
                range: wl.span.clone(),
                kind: SpanKind::WikiLink { resolved },
            });
        }
    }

    for tag in &parsed.tags {
        if is_valid_utf8_range(text, &tag.span) {
            spans.push(StyledSpan {
                range: tag.span.clone(),
                kind: SpanKind::Tag,
            });
        }
    }

    collect_code_spans(text, body_start, &mut spans);

    // Sort by start offset; earlier/wider containers (e.g. Frontmatter, CodeBlock) win on overlap.
    spans.sort_by(|a, b| {
        a.range
            .start
            .cmp(&b.range.start)
            .then_with(|| b.range.end.cmp(&a.range.end))
    });

    let base_fmt = body_format();
    let mut cursor = 0usize;

    for span in spans {
        if span.range.start < cursor || span.range.end > text.len() {
            continue;
        }
        if !text.is_char_boundary(span.range.start) || !text.is_char_boundary(span.range.end) {
            continue;
        }
        if span.range.start > cursor {
            if let Some(plain) = text.get(cursor..span.range.start) {
                job.append(plain, 0.0, base_fmt.clone());
            }
        }
        if let Some(slice) = text.get(span.range.clone()) {
            let fmt = format_for_span(&span.kind);
            job.append(slice, 0.0, fmt);
        }
        cursor = span.range.end;
    }

    if cursor < text.len() {
        if let Some(tail) = text.get(cursor..) {
            job.append(tail, 0.0, base_fmt);
        }
    }

    job
}

fn collect_code_spans(text: &str, start_offset: usize, out: &mut Vec<StyledSpan>) {
    let mut pos = start_offset;
    let mut fence: Option<(u8, usize, usize)> = None;

    while pos < text.len() {
        let rest = &text[pos..];
        let (line_len, next_pos) = match rest.find('\n') {
            Some(nl) => (nl, pos + nl + 1),
            None => (rest.len(), text.len()),
        };
        let line = &text[pos..pos + line_len];
        let trimmed = line.trim_start_matches(' ');

        if let Some((fc, flen, block_start)) = fence {
            let count = trimmed.bytes().take_while(|&b| b == fc).count();
            if count >= flen && trimmed[count..].trim().is_empty() {
                if is_valid_utf8_range(text, &(block_start..next_pos)) {
                    out.push(StyledSpan {
                        range: block_start..next_pos,
                        kind: SpanKind::CodeBlock,
                    });
                }
                fence = None;
            }
            pos = next_pos;
            continue;
        }

        if let Some((fc, flen)) = detect_fence_open(trimmed) {
            fence = Some((fc, flen, pos));
            pos = next_pos;
            continue;
        }

        // Inline backtick spans on non-fenced lines.
        let bytes = line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'`' {
                let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                if let Some(close_end) = find_inline_close(bytes, i + run, run) {
                    let span = (pos + i)..(pos + close_end);
                    if is_valid_utf8_range(text, &span) {
                        out.push(StyledSpan {
                            range: span,
                            kind: SpanKind::InlineCode,
                        });
                    }
                    i = close_end;
                    continue;
                }
                i += run;
                continue;
            }
            i += 1;
        }

        pos = next_pos;
    }

    if let Some((_, _, block_start)) = fence {
        if is_valid_utf8_range(text, &(block_start..text.len())) {
            out.push(StyledSpan {
                range: block_start..text.len(),
                kind: SpanKind::CodeBlock,
            });
        }
    }
}

fn detect_fence_open(trimmed: &str) -> Option<(u8, usize)> {
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count >= 3 {
        Some((first, count))
    } else {
        None
    }
}

fn find_inline_close(bytes: &[u8], mut pos: usize, target_len: usize) -> Option<usize> {
    while pos < bytes.len() {
        if bytes[pos] == b'`' {
            let run = bytes[pos..].iter().take_while(|&&b| b == b'`').count();
            pos += run;
            if run == target_len {
                return Some(pos);
            }
        } else {
            pos += 1;
        }
    }
    None
}

fn body_format() -> TextFormat {
    TextFormat {
        font_id: FontId::new(FONT_BODY_SIZE, FontFamily::Proportional),
        color: TEXT_PRIMARY,
        line_height: Some(24.0),
        ..Default::default()
    }
}

fn heading_font_size(level: u8) -> f32 {
    match level {
        1 => FONT_H1_SIZE,
        2 => FONT_H2_SIZE,
        3 => 17.5,
        _ => 16.0,
    }
}

fn format_for_span(kind: &SpanKind) -> TextFormat {
    match kind {
        SpanKind::Frontmatter => TextFormat {
            font_id: FontId::new(FONT_MONO_SIZE, FontFamily::Monospace),
            color: TEXT_MUTED,
            line_height: Some(18.0),
            ..Default::default()
        },
        SpanKind::HeadingMarker => TextFormat {
            font_id: FontId::new(FONT_H2_SIZE, FontFamily::Monospace),
            color: TEXT_MUTED,
            ..Default::default()
        },
        SpanKind::HeadingText(level) => TextFormat {
            font_id: FontId::new(heading_font_size(*level), FontFamily::Proportional),
            color: TEXT_PRIMARY,
            ..Default::default()
        },
        SpanKind::CodeBlock => TextFormat {
            font_id: FontId::new(FONT_MONO_SIZE, FontFamily::Monospace),
            color: TEXT_SECONDARY,
            background: BG_PANEL,
            line_height: Some(19.0),
            ..Default::default()
        },
        SpanKind::InlineCode => TextFormat {
            font_id: FontId::new(FONT_MONO_SIZE, FontFamily::Monospace),
            color: Color32::from_rgb(0xC0, 0xC1, 0xFF),
            background: BG_ELEVATED,
            background_corner_radius: CornerRadius::same(3),
            background_stroke: Stroke::new(1.0, BORDER_HAIRLINE),
            ..Default::default()
        },
        SpanKind::WikiLink { resolved } => {
            let color = if *resolved { ACCENT_LINK } else { ACCENT_WARN };
            TextFormat {
                font_id: FontId::new(FONT_BODY_SIZE, FontFamily::Proportional),
                color,
                underline: Stroke::new(1.0, color),
                background: BG_HOVER,
                background_corner_radius: CornerRadius::same(3),
                ..Default::default()
            }
        }
        SpanKind::Tag => TextFormat {
            font_id: FontId::new(FONT_MONO_SIZE, FontFamily::Monospace),
            color: ACCENT_TAG,
            background: Color32::from_rgba_unmultiplied(0x34, 0xD3, 0x99, 20),
            background_corner_radius: CornerRadius::same(4),
            ..Default::default()
        },
    }
}

fn wikilink_target_at_char(text: &str, char_idx: usize) -> Option<String> {
    let byte_idx = text
        .char_indices()
        .nth(char_idx)
        .map_or(text.len(), |(b, _)| b);
    let parsed = parse_markdown(text);
    for wl in parsed.wikilinks {
        if byte_idx >= wl.span.start && byte_idx <= wl.span.end && !wl.target.is_empty() {
            return Some(wl.target.to_string());
        }
    }
    None
}

fn parse_heading_line(trimmed: &str) -> Option<(u8, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = trimmed.get(hashes..)?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    Some((hashes as u8, rest.trim()))
}

fn line_to_byte_offset(text: &str, target_line: u32) -> usize {
    if target_line <= 1 {
        return 0;
    }
    let mut line = 1u32;
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            line += 1;
            if line >= target_line {
                return (idx + 1).min(text.len());
            }
        }
    }
    0
}

fn is_valid_utf8_range(s: &str, range: &Range<usize>) -> bool {
    range.start <= range.end
        && range.end <= s.len()
        && s.is_char_boundary(range.start)
        && s.is_char_boundary(range.end)
}

/// Checks if a link target exists in the vault (helper used in tests).
#[must_use]
pub fn is_link_resolved(vault: &VaultSnapshot, target: &str) -> bool {
    target.is_empty() || vault.resolve_target(target).is_some()
}

/// Returns `ACCENT_PRIMARY` when `tab` is active.
#[must_use]
pub fn active_tab_accent() -> Color32 {
    ACCENT_PRIMARY
}

/// Returns `BORDER_FOCUS` for focused editor borders.
#[must_use]
pub fn focus_border_color() -> Color32 {
    BORDER_FOCUS
}

#[cfg(test)]
mod tests {
    use super::*;
    use notef_core::NoteIndex;
    use std::path::Path;

    #[test]
    fn layout_job_handles_multibyte_utf8_and_all_token_kinds_without_panic() {
        let mut idx = NoteIndex::new();
        idx.upsert_note("existing.md", "# Existing", 1);
        let snap = VaultSnapshot::from_index(Path::new("/vault"), &idx, 10, 0);

        let src = "---\ntags: [rust]\n---\n# H1 日本語\nSee [[existing]] and [[missing-note]] with #tag_one and `inline`.\n```rust\nlet x = 1;\n```\n";
        let job = build_markdown_layout_job(src, &snap);
        assert_eq!(job.text, src);
        assert!(job.sections.len() >= 6);
    }

    #[test]
    fn parse_inline_segments_parses_all_styles_links_tags_and_escapes() {
        let input = "Hi ***both*** **bold** *ital* ~~del~~ `code` [site](https://ex.com) [[Note|Alias]] #rust \\*lit";
        let segs = parse_inline_segments(input);
        assert!(segs.contains(&InlineSegment::BoldItalic("both")));
        assert!(segs.contains(&InlineSegment::Bold("bold")));
        assert!(segs.contains(&InlineSegment::Italic("ital")));
        assert!(segs.contains(&InlineSegment::Strikethrough("del")));
        assert!(segs.contains(&InlineSegment::Code("code")));
        assert!(segs.contains(&InlineSegment::Link {
            label: "site",
            url: "https://ex.com",
        }));
        assert!(segs.contains(&InlineSegment::WikiLink {
            target: "Note",
            display: "Alias".to_string(),
            is_embed: false,
        }));
        assert!(segs.contains(&InlineSegment::Tag("rust")));
        assert!(segs.contains(&InlineSegment::Text("*")));
    }

    #[test]
    fn toggle_checkbox_at_offset_handles_frontmatter_and_rejects_bad_offsets() {
        let mut doc = "---\ntitle: Tasks\n---\r\n- [ ] First\r\n  - [X] Nested\r\n".to_string();
        let parsed = parse_markdown(&doc);
        let body_start = parsed.frontmatter.as_ref().map_or(0, |fm| fm.span.end);
        let body = &doc[body_start..];
        let lines = split_body_lines(body);

        let first = parse_reading_list_item(lines[0].clean).expect("first task");
        let (checked_1, rel_1) = first.task.expect("task 1");
        assert!(!checked_1);
        let offset_1 = body_start + lines[0].abs_start + rel_1;

        let second = parse_reading_list_item(lines[1].clean).expect("second task");
        let (checked_2, rel_2) = second.task.expect("task 2");
        assert!(checked_2);
        let offset_2 = body_start + lines[1].abs_start + rel_2;

        assert!(toggle_checkbox_at_offset(&mut doc, offset_1));
        assert!(doc.contains("- [x] First"));

        assert!(toggle_checkbox_at_offset(&mut doc, offset_2));
        assert!(doc.contains("  - [ ] Nested"));

        // Invalid offset returns false without mutating
        assert!(!toggle_checkbox_at_offset(&mut doc, 2));
        assert!(!toggle_checkbox_at_offset(&mut doc, 9999));
    }
}
