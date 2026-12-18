//! Visual Markdown Table Builder & Editor modal (`Ctrl` / toolbar / contextual bar).
//!
//! Supports creating blank 3x3 tables, editing existing [`MarkdownTable`] blocks,
//! `Tab`/`Shift+Tab` grid cell navigation with auto-row append, row/column editing,
//! per-column alignment cycling, and RFC-4180 CSV / TSV paste import.

use std::ops::Range;

use egui::{
    Align, Color32, FontFamily, FontId, Frame, Grid, Id, Key, Layout, Margin, Modal, Modifiers,
    RichText, ScrollArea, Stroke, TextEdit, Ui,
};
use notef_core::{format_table, parse_delimited_to_table, ColumnAlign, MarkdownTable, NoteId};

use crate::theme::{
    ACCENT_ERROR, ACCENT_LINK, ACCENT_PRIMARY, BG_CANVAS, BG_ELEVATED, BG_PANEL, BORDER_FOCUS,
    BORDER_HAIRLINE, FONT_CHROME_SIZE, FONT_H2_SIZE, FONT_MONO_SIZE, RADIUS_EIGHT, RADIUS_FOUR,
    SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use crate::views::UiAction;

/// State for the Visual Table Builder / Editor modal.
#[derive(Debug, Clone)]
pub struct TableEditorState {
    /// Whether the modal is currently open.
    pub is_open: bool,
    /// Target note ID whose buffer will receive the table.
    pub note_id: Option<NoteId>,
    /// Editable table model.
    pub table: MarkdownTable,
    /// Whether editing an existing table in-place (`true`) or inserting a new one (`false`).
    pub editing_existing: bool,
    /// UTF-8 byte range to replace when `editing_existing` is `true`.
    pub replace_byte_range: Option<Range<usize>>,
    /// UTF-8 byte offset where a newly created table should be inserted.
    pub insert_byte_offset: usize,
    /// Currently focused cell `(row_idx, col_idx)` where `row_idx == 0` is header.
    pub focused_cell: Option<(usize, usize)>,
    /// Cell `(row_idx, col_idx)` requested to receive keyboard focus on the next frame.
    pub request_focus_cell: Option<(usize, usize)>,
    /// Whether the CSV/TSV paste import panel is expanded.
    pub show_import: bool,
    /// Raw CSV or TSV text pasted by the user.
    pub import_buffer: String,
    /// Validation error from the last CSV/TSV import attempt.
    pub import_error: Option<String>,
}

impl Default for TableEditorState {
    fn default() -> Self {
        Self {
            is_open: false,
            note_id: None,
            table: blank_table_3x3(),
            editing_existing: false,
            replace_byte_range: None,
            insert_byte_offset: 0,
            focused_cell: Some((0, 0)),
            request_focus_cell: None,
            show_import: false,
            import_buffer: String::new(),
            import_error: None,
        }
    }
}

impl TableEditorState {
    /// Opens the modal with a blank 3x3 table ready for insertion at `insert_byte_offset`.
    pub fn open_new(&mut self, note_id: NoteId, insert_byte_offset: usize) {
        self.is_open = true;
        self.note_id = Some(note_id);
        self.table = blank_table_3x3();
        self.editing_existing = false;
        self.replace_byte_range = None;
        self.insert_byte_offset = insert_byte_offset;
        self.focused_cell = Some((0, 0));
        self.request_focus_cell = Some((0, 0));
        self.show_import = false;
        self.import_buffer.clear();
        self.import_error = None;
    }

    /// Opens the modal pre-populated with an existing [`MarkdownTable`] for in-place editing.
    pub fn open_existing(&mut self, note_id: NoteId, table: MarkdownTable) {
        let byte_range = table.byte_range.clone();
        let start = byte_range.start;
        self.is_open = true;
        self.note_id = Some(note_id);
        self.table = table;
        if self.table.headers.is_empty() {
            self.table = blank_table_3x3();
        }
        self.editing_existing = true;
        self.replace_byte_range = Some(byte_range);
        self.insert_byte_offset = start;
        self.focused_cell = Some((0, 0));
        self.request_focus_cell = Some((0, 0));
        self.show_import = false;
        self.import_buffer.clear();
        self.import_error = None;
    }

    /// Appends an empty body row matching the current column count.
    pub fn add_row(&mut self) {
        let cols = self.table.headers.len().max(1);
        self.table.rows.push(vec![String::new(); cols]);
        let new_row_idx = self.table.rows.len();
        self.focused_cell = Some((new_row_idx, 0));
        self.request_focus_cell = Some((new_row_idx, 0));
    }

    /// Inserts a blank body row below the currently focused body row (or at index 0).
    pub fn insert_row(&mut self) {
        let cols = self.table.headers.len().max(1);
        let insert_at = match self.focused_cell {
            Some((r, _)) if r >= 1 => r.min(self.table.rows.len()),
            _ => 0,
        };
        self.table.rows.insert(insert_at, vec![String::new(); cols]);
        let new_row_idx = insert_at + 1;
        self.focused_cell = Some((new_row_idx, 0));
        self.request_focus_cell = Some((new_row_idx, 0));
    }

    /// Deletes the currently focused body row (or the last body row if header is focused).
    pub fn delete_focused_row(&mut self) {
        if self.table.rows.is_empty() {
            return;
        }
        let del_idx = match self.focused_cell {
            Some((r, _)) if r >= 1 && r <= self.table.rows.len() => r - 1,
            _ => self.table.rows.len() - 1,
        };
        self.table.rows.remove(del_idx);
        let next_row = (del_idx + 1).min(self.table.rows.len());
        let col = self.focused_cell.map_or(0, |(_, c)| c);
        self.focused_cell = Some((
            next_row,
            col.min(self.table.headers.len().saturating_sub(1)),
        ));
        self.request_focus_cell = self.focused_cell;
    }

    /// Appends a new column to headers, alignments, and all body rows.
    pub fn add_column(&mut self) {
        let next_num = self.table.headers.len() + 1;
        self.table.headers.push(format!("Column {next_num}"));
        self.table.alignments.push(ColumnAlign::None);
        for row in &mut self.table.rows {
            row.push(String::new());
        }
    }

    /// Deletes the currently focused column (retaining at least 1 column).
    pub fn delete_focused_column(&mut self) {
        let cols = self.table.headers.len();
        if cols <= 1 {
            return;
        }
        let del_col = self.focused_cell.map_or(cols - 1, |(_, c)| c.min(cols - 1));
        self.table.headers.remove(del_col);
        if del_col < self.table.alignments.len() {
            self.table.alignments.remove(del_col);
        }
        for row in &mut self.table.rows {
            if del_col < row.len() {
                row.remove(del_col);
            }
        }
        let next_col = del_col.min(self.table.headers.len() - 1);
        let row = self.focused_cell.map_or(0, |(r, _)| r);
        self.focused_cell = Some((row, next_col));
        self.request_focus_cell = self.focused_cell;
    }

    /// Cycles alignment on column `col_idx`: `None -> Left -> Center -> Right -> None`.
    pub fn cycle_alignment(&mut self, col_idx: usize) {
        if col_idx >= self.table.headers.len() {
            return;
        }
        if self.table.alignments.len() < self.table.headers.len() {
            self.table
                .alignments
                .resize(self.table.headers.len(), ColumnAlign::None);
        }
        let next = match self.table.alignments[col_idx] {
            ColumnAlign::None => ColumnAlign::Left,
            ColumnAlign::Left => ColumnAlign::Center,
            ColumnAlign::Center => ColumnAlign::Right,
            ColumnAlign::Right => ColumnAlign::None,
        };
        self.table.alignments[col_idx] = next;
    }

    /// Advances grid cell focus on `Tab` (`forward == true`) or `Shift+Tab` (`forward == false`).
    ///
    /// Pressing `Tab` on the final cell appends a blank body row and focuses its column 0.
    pub fn step_focus(&mut self, forward: bool) {
        let cols = self.table.headers.len();
        if cols == 0 {
            return;
        }
        let total_rows = 1 + self.table.rows.len();
        let (cur_r, cur_c) = self.focused_cell.unwrap_or((0, 0));
        let cur_r = cur_r.min(total_rows - 1);
        let cur_c = cur_c.min(cols - 1);
        let flat = cur_r * cols + cur_c;
        let total_cells = total_rows * cols;

        let target = if forward {
            if flat + 1 < total_cells {
                let next = flat + 1;
                (next / cols, next % cols)
            } else {
                self.table.rows.push(vec![String::new(); cols]);
                (self.table.rows.len(), 0)
            }
        } else if flat == 0 {
            (0, 0)
        } else {
            let prev = flat - 1;
            (prev / cols, prev % cols)
        };

        self.focused_cell = Some(target);
        self.request_focus_cell = Some(target);
    }

    /// Imports CSV or TSV text from `self.import_buffer` into `self.table`.
    pub fn apply_delimited_import(&mut self) {
        match parse_delimited_to_table(&self.import_buffer) {
            Some(mut imported) => {
                if let Some(range) = &self.replace_byte_range {
                    imported.byte_range = range.clone();
                }
                self.table = imported;
                self.focused_cell = Some((0, 0));
                self.request_focus_cell = Some((0, 0));
                self.import_error = None;
                self.show_import = false;
            }
            None => {
                self.import_error =
                    Some("Paste at least one non-empty CSV or TSV header row.".to_string());
            }
        }
    }
}

/// Returns a clean 3x3 blank Markdown table (1 header row + 2 body rows).
#[must_use]
pub fn blank_table_3x3() -> MarkdownTable {
    MarkdownTable {
        headers: vec![
            "Column 1".to_string(),
            "Column 2".to_string(),
            "Column 3".to_string(),
        ],
        alignments: vec![ColumnAlign::None; 3],
        rows: vec![vec![String::new(); 3], vec![String::new(); 3]],
        start_line: 1,
        end_line: 4,
        byte_range: 0..0,
    }
}

/// Renders the Visual Table Builder & Editor modal dialog.
pub fn render_table_editor_modal(
    ctx: &egui::Context,
    state: &mut TableEditorState,
    actions: &mut Vec<UiAction>,
) {
    if !state.is_open {
        return;
    }
    let Some(note_id) = state.note_id else {
        state.is_open = false;
        return;
    };

    let cancel = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    if cancel {
        state.is_open = false;
        return;
    }

    if !state.show_import {
        let (tab_pressed, shift_held) = ctx.input_mut(|i| {
            let shift = i.modifiers.shift;
            let tab = i.consume_key(Modifiers::NONE, Key::Tab)
                || i.consume_key(Modifiers::SHIFT, Key::Tab);
            (tab, shift)
        });
        if tab_pressed {
            state.step_focus(!shift_held);
        }
    }

    let modal = Modal::new(Id::unique("notef_table_editor_modal"))
        .backdrop_color(Color32::from_rgba_unmultiplied(0x0B, 0x0D, 0x12, 185))
        .frame(
            Frame::new()
                .fill(BG_ELEVATED)
                .stroke(Stroke::new(1.0, BORDER_FOCUS))
                .corner_radius(RADIUS_EIGHT)
                .inner_margin(Margin::same(SPACE_LG as i8)),
        )
        .show(ctx, |ui| {
            ui.set_min_width(560.0);
            ui.set_max_width(760.0);

            // Header
            ui.horizontal(|ui| {
                let heading = if state.editing_existing {
                    "Edit Markdown Table"
                } else {
                    "Insert Markdown Table"
                };
                ui.label(
                    RichText::new(heading)
                        .font(FontId::new(FONT_H2_SIZE, FontFamily::Proportional))
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let cols = state.table.headers.len();
                    let rows = state.table.rows.len();
                    ui.label(
                        RichText::new(format!("{cols} cols × {rows} rows  ·  Tab / Shift+Tab"))
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(TEXT_MUTED),
                    );
                });
            });

            ui.add_space(SPACE_SM);

            // Action toolbar
            ui.horizontal_wrapped(|ui| {
                if toolbar_btn(ui, "+ Row", false).clicked() {
                    state.add_row();
                }
                if toolbar_btn(ui, "Insert Row", false).clicked() {
                    state.insert_row();
                }
                if toolbar_btn(ui, "Delete Row", false).clicked() {
                    state.delete_focused_row();
                }
                ui.separator();
                if toolbar_btn(ui, "+ Column", false).clicked() {
                    state.add_column();
                }
                if toolbar_btn(ui, "Delete Column", false).clicked() {
                    state.delete_focused_column();
                }
                ui.separator();
                if toolbar_btn(ui, "Import CSV/TSV", state.show_import).clicked() {
                    state.show_import = !state.show_import;
                    state.import_error = None;
                }
            });

            // Optional CSV/TSV Import Drawer
            if state.show_import {
                ui.add_space(SPACE_SM);
                Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                    .corner_radius(RADIUS_FOUR)
                    .inner_margin(Margin::same(SPACE_SM as i8))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Paste CSV (comma) or TSV (tab) data:")
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(TEXT_SECONDARY),
                        );
                        ui.add_space(SPACE_XS);
                        ui.add(
                            TextEdit::multiline(&mut state.import_buffer)
                                .desired_width(ui.available_width())
                                .desired_rows(4)
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .hint_text("Name,Role,Status\nAlice,Engineer,Active"),
                        );
                        if let Some(err) = &state.import_error {
                            ui.add_space(SPACE_XS);
                            ui.label(
                                RichText::new(err)
                                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                    .color(ACCENT_ERROR),
                            );
                        }
                        ui.add_space(SPACE_XS);
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new("Load into Grid")
                                        .fill(ACCENT_PRIMARY)
                                        .stroke(Stroke::new(1.0, BORDER_FOCUS))
                                        .corner_radius(RADIUS_FOUR),
                                )
                                .clicked()
                            {
                                state.apply_delimited_import();
                            }
                            if toolbar_btn(ui, "Close", false).clicked() {
                                state.show_import = false;
                            }
                        });
                    });
            }

            ui.add_space(SPACE_MD);

            // Interactive Editable Grid
            let col_count = state.table.headers.len().max(1);
            let cell_w = ((680.0 / col_count as f32) - 10.0).clamp(110.0, 220.0);

            ScrollArea::both()
                .id_salt("notef_table_builder_grid_scroll")
                .max_height(300.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    Grid::new("notef_table_builder_grid")
                        .num_columns(col_count + 1)
                        .spacing([6.0, 6.0])
                        .show(ui, |ui| {
                            // Alignment row
                            ui.label(
                                RichText::new("Align")
                                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                    .color(TEXT_MUTED),
                            );
                            for c in 0..col_count {
                                let align = state
                                    .table
                                    .alignments
                                    .get(c)
                                    .copied()
                                    .unwrap_or(ColumnAlign::None);
                                let align_label = match align {
                                    ColumnAlign::None => "---  Default",
                                    ColumnAlign::Left => ":--- Left",
                                    ColumnAlign::Center => ":--: Center",
                                    ColumnAlign::Right => "---: Right",
                                };
                                let resp = ui.add_sized(
                                    [cell_w, 24.0],
                                    egui::Button::new(
                                        RichText::new(align_label)
                                            .font(FontId::new(
                                                FONT_MONO_SIZE,
                                                FontFamily::Monospace,
                                            ))
                                            .color(ACCENT_LINK),
                                    )
                                    .fill(BG_PANEL)
                                    .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                                    .corner_radius(RADIUS_FOUR),
                                );
                                if resp.clicked() {
                                    state.cycle_alignment(c);
                                }
                            }
                            ui.end_row();

                            // Header row (row_idx = 0)
                            ui.label(
                                RichText::new("Hdr")
                                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                    .strong()
                                    .color(ACCENT_PRIMARY),
                            );
                            for c in 0..col_count {
                                if let Some(cell) = state.table.headers.get_mut(c) {
                                    render_grid_cell(
                                        ui,
                                        cell,
                                        0,
                                        c,
                                        cell_w,
                                        true,
                                        &mut state.focused_cell,
                                        &mut state.request_focus_cell,
                                    );
                                }
                            }
                            ui.end_row();

                            // Body rows (row_idx = r + 1)
                            let row_count = state.table.rows.len();
                            for r in 0..row_count {
                                ui.label(
                                    RichText::new(format!("{}", r + 1))
                                        .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                        .color(TEXT_MUTED),
                                );
                                for c in 0..col_count {
                                    if let Some(row) = state.table.rows.get_mut(r) {
                                        if row.len() <= c {
                                            row.resize(col_count, String::new());
                                        }
                                        if let Some(cell) = row.get_mut(c) {
                                            render_grid_cell(
                                                ui,
                                                cell,
                                                r + 1,
                                                c,
                                                cell_w,
                                                false,
                                                &mut state.focused_cell,
                                                &mut state.request_focus_cell,
                                            );
                                        }
                                    }
                                }
                                ui.end_row();
                            }
                        });
                });

            ui.add_space(SPACE_MD);

            // Compact Markdown preview
            let preview_md = format_table(&state.table);
            Frame::new()
                .fill(BG_CANVAS)
                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                .corner_radius(RADIUS_FOUR)
                .inner_margin(Margin::same(SPACE_SM as i8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let preview_lines: String =
                        preview_md.lines().take(5).collect::<Vec<_>>().join("\n");
                    ui.label(
                        RichText::new(preview_lines)
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(TEXT_SECONDARY),
                    );
                });

            ui.add_space(SPACE_MD);

            // Footer CTA buttons
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let apply_label = if state.editing_existing {
                        "Apply Table"
                    } else {
                        "Insert Table"
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(apply_label)
                                    .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            )
                            .fill(ACCENT_PRIMARY)
                            .stroke(Stroke::new(1.0, BORDER_FOCUS))
                            .corner_radius(RADIUS_FOUR),
                        )
                        .clicked()
                    {
                        actions.push(UiAction::ApplyTableEdit {
                            note_id,
                            formatted_markdown: format_table(&state.table),
                            replace_byte_range: state.replace_byte_range.clone(),
                            insert_byte_offset: state.insert_byte_offset,
                        });
                        state.is_open = false;
                    }

                    if ui
                        .add(
                            egui::Button::new("Cancel")
                                .fill(BG_PANEL)
                                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                                .corner_radius(RADIUS_FOUR),
                        )
                        .clicked()
                    {
                        state.is_open = false;
                    }
                });
            });
        });

    if modal.backdrop_response.clicked() {
        state.is_open = false;
    }
}

#[allow(clippy::too_many_arguments)]
fn render_grid_cell(
    ui: &mut Ui,
    value: &mut String,
    row_idx: usize,
    col_idx: usize,
    width: f32,
    is_header: bool,
    focused_cell: &mut Option<(usize, usize)>,
    request_focus_cell: &mut Option<(usize, usize)>,
) {
    let cell_id = Id::unique(("notef_table_cell", row_idx, col_idx));
    let font = if is_header {
        FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional)
    } else {
        FontId::new(FONT_MONO_SIZE, FontFamily::Monospace)
    };
    let resp = ui.add_sized(
        [width, 26.0],
        TextEdit::singleline(value)
            .id(cell_id)
            .font(font)
            .text_color(if is_header {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
            }),
    );

    if *request_focus_cell == Some((row_idx, col_idx)) {
        resp.request_focus();
        *request_focus_cell = None;
    }
    if resp.gained_focus() || resp.has_focus() {
        *focused_cell = Some((row_idx, col_idx));
    }
}

fn toolbar_btn(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
    ui.add(
        egui::Button::new(
            RichText::new(label)
                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                .color(if active { ACCENT_LINK } else { TEXT_PRIMARY }),
        )
        .fill(if active { BG_CANVAS } else { BG_PANEL })
        .stroke(Stroke::new(
            1.0,
            if active {
                BORDER_FOCUS
            } else {
                BORDER_HAIRLINE
            },
        ))
        .corner_radius(RADIUS_FOUR),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use notef_core::{NoteIndex, UpsertOutcome};

    fn test_note_id(name: &str) -> NoteId {
        let mut idx = NoteIndex::new();
        match idx.upsert_note(name, "# Test", 0) {
            UpsertOutcome::Inserted { id }
            | UpsertOutcome::Updated { id }
            | UpsertOutcome::Unchanged { id } => id,
        }
    }

    #[test]
    fn table_editor_state_navigates_appends_and_cycles_alignments() {
        let mut state = TableEditorState::default();
        state.open_new(test_note_id("a.md"), 42);
        assert!(state.is_open);
        assert_eq!(state.table.headers.len(), 3);
        assert_eq!(state.table.rows.len(), 2);

        // Tab from last cell (row 2, col 2) appends row 3 col 0
        state.focused_cell = Some((2, 2));
        state.step_focus(true);
        assert_eq!(state.table.rows.len(), 3);
        assert_eq!(state.focused_cell, Some((3, 0)));

        // Shift+Tab from (3, 0) returns to (2, 2)
        state.step_focus(false);
        assert_eq!(state.focused_cell, Some((2, 2)));

        // Shift+Tab at (0, 0) clamps at (0, 0)
        state.focused_cell = Some((0, 0));
        state.step_focus(false);
        assert_eq!(state.focused_cell, Some((0, 0)));

        // Alignment cycle
        state.cycle_alignment(1);
        assert_eq!(state.table.alignments[1], ColumnAlign::Left);
        state.cycle_alignment(1);
        assert_eq!(state.table.alignments[1], ColumnAlign::Center);
        state.cycle_alignment(1);
        assert_eq!(state.table.alignments[1], ColumnAlign::Right);
        state.cycle_alignment(1);
        assert_eq!(state.table.alignments[1], ColumnAlign::None);
    }

    #[test]
    fn table_editor_imports_csv_and_guards_last_column_delete() {
        let mut state = TableEditorState::default();
        state.open_new(test_note_id("b.md"), 0);
        state.import_buffer = "Key\tValue\nAlpha\t100\n".to_string();
        state.apply_delimited_import();
        assert!(state.import_error.is_none());
        assert_eq!(state.table.headers, vec!["Key", "Value"]);
        assert_eq!(state.table.rows, vec![vec!["Alpha", "100"]]);

        // Deleting one column leaves 1; deleting again is a no-op
        state.delete_focused_column();
        assert_eq!(state.table.headers.len(), 1);
        state.delete_focused_column();
        assert_eq!(state.table.headers.len(), 1);
    }
}
