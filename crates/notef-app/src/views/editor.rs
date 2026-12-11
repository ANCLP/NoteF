//! Markdown editor, collapsible frontmatter property strip, and Reading view.

use std::ops::Range;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Frame, Grid, Layout, Margin,
    RichText, ScrollArea, Stroke, TextEdit, Ui,
};
use notef_core::index::fnv1a_64;
use notef_core::{extract_notef_query_blocks, parse_markdown, QueryView};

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
        .id_source(("note_editor", tab.note_id.as_u32()))
        .frame(Frame::NONE)
        .desired_width(content_width)
        .desired_rows(28)
        .lock_focus(true)
        .layouter(&mut layouter)
        .show(ui);

    if let Some(target_line) = tab.scroll_to_line.take() {
        let byte_idx = line_to_byte_offset(&tab.buffer, target_line);
        let char_idx = tab.buffer[..byte_idx].chars().count();
        let ccursor = egui::text::CCursor::new(char_idx);
        let mut state = output.state.clone();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(ccursor)));
        state.store(ui.ctx(), output.response.id);
    }

    let current_hash = fnv1a_64(tab.buffer.as_bytes());
    tab.dirty = current_hash != tab.saved_hash;
    if output.response.changed() {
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

fn render_editor_mode_toolbar(ui: &mut Ui, tab: &OpenTab, actions: &mut Vec<UiAction>) {
    let has_query_blocks =
        tab.buffer.contains("notef-query") && !extract_notef_query_blocks(&tab.buffer).is_empty();
    if !tab.reading_mode && !has_query_blocks {
        return;
    }

    ui.add_space(SPACE_XS);
    ui.horizontal(|ui| {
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

        if !tab.reading_mode && has_query_blocks {
            ui.label(
                RichText::new("Switch to Read (Ctrl+Shift+R) to preview live notef-query blocks")
                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                    .color(TEXT_MUTED),
            );
        }
    });
}

fn render_reading_view(
    ui: &mut Ui,
    tab: &OpenTab,
    vault: &VaultSnapshot,
    actions: &mut Vec<UiAction>,
) {
    let text = tab.buffer.as_str();
    let parsed = parse_markdown(text);
    let body_start = parsed.frontmatter.as_ref().map_or(0, |fm| fm.span.end);
    let body = text.get(body_start..).unwrap_or(text);

    let mut active_fence: Option<(u8, usize, String)> = None;
    let mut code_buf = String::new();
    let mut query_block_idx = 0usize;

    for line in body.lines() {
        let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
        let trimmed = if leading_spaces <= 3 {
            &line[leading_spaces..]
        } else {
            line.trim_start()
        };

        if let Some((fc, flen, ref code_lang)) = active_fence {
            if leading_spaces <= 3 && is_closing_fence_line(trimmed, fc, flen) {
                if code_lang == "notef-query" {
                    if let Some(block) = tab.query_blocks.get(query_block_idx) {
                        render_query_card(ui, block, actions);
                    } else {
                        render_pending_query_card(ui, code_buf.trim());
                    }
                    query_block_idx += 1;
                } else {
                    render_code_card(ui, code_lang, &code_buf);
                }
                ui.add_space(SPACE_SM);
                active_fence = None;
                code_buf.clear();
            } else {
                if !code_buf.is_empty() {
                    code_buf.push('\n');
                }
                code_buf.push_str(line);
            }
            continue;
        }

        if leading_spaces <= 3 {
            if let Some((fc, flen, info)) = parse_fence_open_line(trimmed) {
                active_fence = Some((fc, flen, info.to_string()));
                code_buf.clear();
                continue;
            }
        }

        if let Some((level, heading_text)) = parse_heading_line(trimmed) {
            ui.add_space(SPACE_SM);
            let size = heading_font_size(level);
            ui.horizontal_wrapped(|ui| {
                let hashes = "#".repeat(level as usize);
                ui.label(
                    RichText::new(hashes)
                        .font(FontId::new(size * 0.8, FontFamily::Monospace))
                        .color(TEXT_MUTED),
                );
                ui.label(
                    RichText::new(heading_text)
                        .font(FontId::new(size, FontFamily::Proportional))
                        .strong()
                        .color(TEXT_PRIMARY),
                );
            });
            ui.add_space(SPACE_XS);
            continue;
        }

        if line.trim().is_empty() {
            ui.add_space(SPACE_SM);
            continue;
        }

        render_rich_prose_line(ui, line, vault, actions);
    }

    if let Some((_, _, code_lang)) = active_fence {
        if !code_buf.is_empty() {
            render_code_card(ui, &code_lang, &code_buf);
        }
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
            if !lang.is_empty() {
                Frame::new()
                    .fill(BG_ELEVATED)
                    .inner_margin(Margin::symmetric(SPACE_MD as i8, 4))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(lang)
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(TEXT_MUTED),
                        );
                    });
            }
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

fn render_rich_prose_line(
    ui: &mut Ui,
    line: &str,
    vault: &VaultSnapshot,
    actions: &mut Vec<UiAction>,
) {
    let parsed = parse_markdown(line);
    if parsed.wikilinks.is_empty() && parsed.tags.is_empty() {
        ui.label(
            RichText::new(line)
                .font(FontId::new(FONT_BODY_SIZE, FontFamily::Proportional))
                .color(TEXT_PRIMARY),
        );
        return;
    }

    let mut spans: Vec<(Range<usize>, bool, String)> = Vec::new();
    for wl in &parsed.wikilinks {
        if is_valid_utf8_range(line, &wl.span) {
            spans.push((wl.span.clone(), true, wl.target.to_string()));
        }
    }
    for tag in &parsed.tags {
        if is_valid_utf8_range(line, &tag.span) {
            spans.push((tag.span.clone(), false, tag.name.to_string()));
        }
    }
    spans.sort_by_key(|(r, _, _)| r.start);

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let mut cursor = 0usize;
        for (range, is_link, payload) in spans {
            if range.start < cursor {
                continue;
            }
            if range.start > cursor {
                if let Some(plain) = line.get(cursor..range.start) {
                    ui.label(
                        RichText::new(plain)
                            .font(FontId::new(FONT_BODY_SIZE, FontFamily::Proportional))
                            .color(TEXT_PRIMARY),
                    );
                }
            }
            if let Some(slice) = line.get(range.clone()) {
                if is_link {
                    let resolved = payload.is_empty() || vault.resolve_target(&payload).is_some();
                    let color = if resolved { ACCENT_LINK } else { ACCENT_WARN };
                    let resp = ui.add(
                        egui::Button::new(
                            RichText::new(slice)
                                .font(FontId::new(FONT_BODY_SIZE, FontFamily::Proportional))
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
                    if resp.clicked() && !payload.is_empty() {
                        actions.push(UiAction::OpenOrCreateTarget {
                            raw_target: payload,
                            new_tab: ui.input(|i| i.modifiers.command),
                            open_in_split: false,
                        });
                    }
                } else {
                    Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(0x34, 0xD3, 0x99, 24))
                        .corner_radius(RADIUS_PILL)
                        .inner_margin(Margin::symmetric(5, 1))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(slice)
                                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                    .color(ACCENT_TAG),
                            );
                        });
                }
            }
            cursor = range.end;
        }
        if cursor < line.len() {
            if let Some(tail) = line.get(cursor..) {
                ui.label(
                    RichText::new(tail)
                        .font(FontId::new(FONT_BODY_SIZE, FontFamily::Proportional))
                        .color(TEXT_PRIMARY),
                );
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
}
