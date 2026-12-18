//! Single-pass, zero-panic GFM Markdown table parser, formatter, CSV/TSV importer,
//! and live-editor cell navigation engine.

use std::ops::Range;

use crate::parser::{
    find_matching_backticks, find_wikilink_close, is_closing_fence, parse_opening_fence,
    try_parse_frontmatter, LineIter, LineSlice,
};

/// Column alignment parsed from a GFM table delimiter row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColumnAlign {
    /// No explicit alignment (`---`).
    #[default]
    None,
    /// Left-aligned (`:---`).
    Left,
    /// Center-aligned (`:---:`).
    Center,
    /// Right-aligned (`---:`).
    Right,
}

/// Parsed GitHub Flavored Markdown table with 1-based line bounds and UTF-8 byte span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownTable {
    /// Header cell strings (with `\|` unescaped to `|`).
    pub headers: Vec<String>,
    /// Per-column alignments matching `headers.len()`.
    pub alignments: Vec<ColumnAlign>,
    /// Body rows, each normalized to `headers.len()`.
    pub rows: Vec<Vec<String>>,
    /// 1-based line number of the header row.
    pub start_line: u32,
    /// 1-based line number of the final row (delimiter row if 0 body rows).
    pub end_line: u32,
    /// UTF-8 byte range from header `abs_start` to last row `clean` end (excluding trailing `\r\n`/`\n`).
    pub byte_range: Range<usize>,
}

/// Result of pressing `Tab` or `Shift+Tab` inside a Markdown table in the live editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableTabResult {
    /// Character range (in `CCursor` char indices) to select in the editor.
    pub select_char_range: Range<usize>,
    /// Updated full Markdown buffer when `Tab` auto-appended a new row.
    pub updated_markdown: Option<String>,
}

/// Parses all GFM Markdown tables in `markdown` outside frontmatter and fenced code blocks.
#[must_use]
pub fn parse_tables(markdown: &str) -> Vec<MarkdownTable> {
    parse_tables_internal(markdown, None)
}

/// Returns the GFM Markdown table covering 1-based `line_1_based`, if any.
///
/// Early-exits once `start_line > line_1_based`.
#[must_use]
pub fn table_at_line(markdown: &str, line_1_based: u32) -> Option<MarkdownTable> {
    if line_1_based == 0 {
        return None;
    }
    parse_tables_internal(markdown, Some(line_1_based))
        .into_iter()
        .next()
}

/// Formats `table` into canonical aligned GFM Markdown joined by `\n`.
#[must_use]
pub fn format_table(table: &MarkdownTable) -> String {
    let col_count = table.headers.len();
    if col_count == 0 {
        return String::new();
    }

    let headers: Vec<String> = table
        .headers
        .iter()
        .map(|h| sanitize_cell_for_markdown(h))
        .collect();

    let rows: Vec<Vec<String>> = table
        .rows
        .iter()
        .map(|row| {
            (0..col_count)
                .map(|c| {
                    row.get(c)
                        .map_or_else(String::new, |s| sanitize_cell_for_markdown(s))
                })
                .collect()
        })
        .collect();

    let mut widths = vec![3usize; col_count];
    for (c, h) in headers.iter().enumerate() {
        widths[c] = widths[c].max(h.chars().count());
    }
    for row in &rows {
        for (c, cell) in row.iter().enumerate() {
            widths[c] = widths[c].max(cell.chars().count());
        }
    }

    let total_lines = 2 + rows.len();
    let mut out = String::with_capacity(total_lines * (col_count * 8 + 4));

    push_formatted_row(&mut out, &headers, &widths);
    out.push('\n');

    out.push('|');
    for (c, &w) in widths.iter().enumerate() {
        let align = table
            .alignments
            .get(c)
            .copied()
            .unwrap_or(ColumnAlign::None);
        out.push(' ');
        push_delimiter_cell(&mut out, align, w);
        out.push_str(" |");
    }

    for row in &rows {
        out.push('\n');
        push_formatted_row(&mut out, row, &widths);
    }

    out
}

/// Parses raw CSV (RFC-4180) or TSV text into a [`MarkdownTable`].
///
/// Detects TSV when the first non-empty line contains `\t`, otherwise parses RFC-4180 CSV.
#[must_use]
pub fn parse_delimited_to_table(raw_csv_or_tsv: &str) -> Option<MarkdownTable> {
    let trimmed_bom = raw_csv_or_tsv
        .strip_prefix('\u{feff}')
        .unwrap_or(raw_csv_or_tsv);
    let first_non_empty = trimmed_bom
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .find(|l| !l.trim().is_empty())?;

    let mut records = if first_non_empty.contains('\t') {
        parse_tsv_records(trimmed_bom)
    } else {
        parse_csv_records(trimmed_bom)
    };

    while records
        .last()
        .is_some_and(|r| r.iter().all(|c| c.trim().is_empty()))
    {
        records.pop();
    }
    while records
        .first()
        .is_some_and(|r| r.iter().all(|c| c.trim().is_empty()))
    {
        records.remove(0);
    }

    if records.is_empty() {
        return None;
    }

    let headers: Vec<String> = records
        .remove(0)
        .into_iter()
        .map(|s| s.trim().to_string())
        .collect();
    if headers.is_empty() {
        return None;
    }

    let col_count = headers.len();
    let rows: Vec<Vec<String>> = records
        .into_iter()
        .map(|row| {
            normalize_row_owned(
                row.into_iter().map(|s| s.trim().to_string()).collect(),
                col_count,
            )
        })
        .collect();

    let end_line = 1u32.saturating_add(rows.len() as u32);
    Some(MarkdownTable {
        alignments: vec![ColumnAlign::None; col_count],
        headers,
        rows,
        start_line: 1,
        end_line,
        byte_range: 0..0,
    })
}

/// Computes `Tab` / `Shift+Tab` cell navigation inside a Markdown table at `cursor_char_idx`.
///
/// Returns `None` when the cursor is not inside a table, or when `Shift+Tab` (`forward == false`)
/// is pressed on cell 0.
#[must_use]
pub fn table_cell_navigation(
    markdown: &str,
    cursor_char_idx: usize,
    forward: bool,
) -> Option<TableTabResult> {
    let cursor_byte = char_idx_to_byte_offset(markdown, cursor_char_idx);
    let cursor_line = byte_offset_to_line_1_based(markdown, cursor_byte);
    let mut table = table_at_line(markdown, cursor_line)?;

    let cells = collect_editable_cell_spans(markdown, &table);
    if cells.is_empty() {
        return None;
    }

    let header_len = table.headers.len();
    let delim_line = table.start_line.saturating_add(1);

    if cursor_line == delim_line {
        if !forward {
            let target_idx = header_len.saturating_sub(1);
            return Some(TableTabResult {
                select_char_range: cells[target_idx].char_range.clone(),
                updated_markdown: None,
            });
        }
        if cells.len() > header_len {
            return Some(TableTabResult {
                select_char_range: cells[header_len].char_range.clone(),
                updated_markdown: None,
            });
        }
        return append_row_and_navigate(markdown, &mut table);
    }

    let current_idx = find_cell_index_at_byte(&cells, cursor_line, cursor_byte)?;

    if forward {
        if current_idx + 1 < cells.len() {
            return Some(TableTabResult {
                select_char_range: cells[current_idx + 1].char_range.clone(),
                updated_markdown: None,
            });
        }
        return append_row_and_navigate(markdown, &mut table);
    }

    if current_idx == 0 {
        return None;
    }
    Some(TableTabResult {
        select_char_range: cells[current_idx - 1].char_range.clone(),
        updated_markdown: None,
    })
}

fn append_row_and_navigate(markdown: &str, table: &mut MarkdownTable) -> Option<TableTabResult> {
    let col_count = table.headers.len();
    if col_count == 0 || table.byte_range.end > markdown.len() {
        return None;
    }
    if !markdown.is_char_boundary(table.byte_range.start)
        || !markdown.is_char_boundary(table.byte_range.end)
    {
        return None;
    }

    let uses_crlf = markdown[table.byte_range.clone()].contains("\r\n");
    table.rows.push(vec![String::new(); col_count]);

    let mut formatted = format_table(table);
    if uses_crlf {
        formatted = formatted.replace('\n', "\r\n");
    }

    let mut updated = String::with_capacity(
        markdown.len() - (table.byte_range.end - table.byte_range.start) + formatted.len(),
    );
    updated.push_str(&markdown[..table.byte_range.start]);
    updated.push_str(&formatted);
    updated.push_str(&markdown[table.byte_range.end..]);

    let reparsed = table_at_line(&updated, table.start_line)?;
    let new_cells = collect_editable_cell_spans(&updated, &reparsed);
    let new_row_col0_idx = new_cells.len().checked_sub(col_count)?;
    let select_char_range = new_cells.get(new_row_col0_idx)?.char_range.clone();

    Some(TableTabResult {
        select_char_range,
        updated_markdown: Some(updated),
    })
}

#[derive(Debug, Clone)]
struct EditableCellSpan {
    line_num: u32,
    raw_byte_range: Range<usize>,
    char_range: Range<usize>,
}

fn collect_editable_cell_spans(markdown: &str, table: &MarkdownTable) -> Vec<EditableCellSpan> {
    if table.byte_range.end > markdown.len()
        || !markdown.is_char_boundary(table.byte_range.start)
        || !markdown.is_char_boundary(table.byte_range.end)
    {
        return Vec::new();
    }

    let base_char_offset = markdown[..table.byte_range.start].chars().count();
    let table_slice = &markdown[table.byte_range.clone()];
    let delim_line = table.start_line.saturating_add(1);

    let mut spans = Vec::new();
    let mut byte_cursor = table.byte_range.start;
    let mut char_cursor = base_char_offset;

    for line in LineIter::new(table_slice, 0, table.start_line) {
        if line.line_num > table.end_line {
            break;
        }
        let abs_line_start = table.byte_range.start + line.abs_start;
        if line.line_num == delim_line {
            continue;
        }
        let split = split_line_cells_with_ranges(line.clean);
        for cell in split.cells {
            let abs_raw_start = abs_line_start + cell.raw_range.start;
            let abs_raw_end = abs_line_start + cell.raw_range.end;
            let (sel_start, sel_end) =
                trimmed_selection_byte_range(line.clean, abs_line_start, cell.raw_range.clone());

            char_cursor += markdown[byte_cursor..sel_start].chars().count();
            let sel_char_start = char_cursor;
            char_cursor += markdown[sel_start..sel_end].chars().count();
            let sel_char_end = char_cursor;
            byte_cursor = sel_end;

            spans.push(EditableCellSpan {
                line_num: line.line_num,
                raw_byte_range: abs_raw_start..abs_raw_end,
                char_range: sel_char_start..sel_char_end,
            });
        }
    }

    spans
}

fn trimmed_selection_byte_range(
    line_clean: &str,
    abs_line_start: usize,
    raw_range: Range<usize>,
) -> (usize, usize) {
    let raw = &line_clean[raw_range.clone()];
    let trimmed = raw.trim_matches([' ', '\t']);
    if trimmed.is_empty() {
        let pos = if raw.starts_with(' ') && raw.len() >= 2 {
            abs_line_start + raw_range.start + 1
        } else {
            abs_line_start + raw_range.start
        };
        return (pos, pos);
    }
    let lead = raw.len() - raw.trim_start_matches([' ', '\t']).len();
    let start = abs_line_start + raw_range.start + lead;
    let end = start + trimmed.len();
    (start, end)
}

fn find_cell_index_at_byte(
    cells: &[EditableCellSpan],
    cursor_line: u32,
    cursor_byte: usize,
) -> Option<usize> {
    let mut first_on_line: Option<usize> = None;
    let mut last_on_line: Option<usize> = None;
    for (idx, cell) in cells.iter().enumerate() {
        if cell.line_num != cursor_line {
            continue;
        }
        if first_on_line.is_none() {
            first_on_line = Some(idx);
        }
        last_on_line = Some(idx);
        if cursor_byte >= cell.raw_byte_range.start && cursor_byte <= cell.raw_byte_range.end {
            return Some(idx);
        }
    }
    if let (Some(first), Some(last)) = (first_on_line, last_on_line) {
        if cursor_byte < cells[first].raw_byte_range.start {
            return Some(first);
        }
        return Some(last);
    }
    None
}

fn parse_tables_internal(markdown: &str, target_line: Option<u32>) -> Vec<MarkdownTable> {
    let mut tables = Vec::new();
    let start_offset = if markdown.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };

    let (body_start, start_line) = match try_parse_frontmatter(markdown, start_offset) {
        Some((_, next_offset, next_line)) => (next_offset, next_line),
        None => (start_offset, 1),
    };

    let mut iter = LineIter::new(markdown, body_start, start_line);
    let mut lookahead: Option<LineSlice<'_>> = None;
    let mut fence: Option<(u8, usize)> = None;

    while let Some(line_i) = lookahead.take().or_else(|| iter.next()) {
        let leading_spaces_i = line_i.clean.bytes().take_while(|&b| b == b' ').count();
        let after_i = &line_i.clean[leading_spaces_i..];

        if let Some((fc, flen)) = fence {
            if leading_spaces_i <= 3 && is_closing_fence(after_i, fc, flen) {
                fence = None;
            }
            continue;
        }

        if leading_spaces_i <= 3 {
            if let Some((fc, flen)) = parse_opening_fence(after_i) {
                fence = Some((fc, flen));
                continue;
            }
        }

        if let Some(target) = target_line {
            if line_i.line_num > target {
                break;
            }
        }

        if is_non_table_block_line(line_i.clean) {
            continue;
        }

        let Some(line_next) = iter.next() else {
            break;
        };

        let leading_next = line_next.clean.bytes().take_while(|&b| b == b' ').count();
        let after_next = &line_next.clean[leading_next..];
        if leading_next <= 3 && parse_opening_fence(after_next).is_some() {
            lookahead = Some(line_next);
            continue;
        }

        if let Some((headers, alignments)) = try_match_table_header(line_i.clean, line_next.clean) {
            let col_count = headers.len();
            let mut rows = Vec::new();
            let mut end_line = line_next.line_num;
            let mut end_byte = line_next.abs_start + line_next.clean.len();

            for row_line in iter.by_ref() {
                let lead_r = row_line.clean.bytes().take_while(|&b| b == b' ').count();
                let after_r = &row_line.clean[lead_r..];
                if lead_r <= 3 && parse_opening_fence(after_r).is_some() {
                    lookahead = Some(row_line);
                    break;
                }
                if is_table_terminating_line(row_line.clean) {
                    lookahead = Some(row_line);
                    break;
                }

                let split = split_line_cells_with_ranges(row_line.clean);
                if !split.has_unescaped_pipe {
                    lookahead = Some(row_line);
                    break;
                }
                let mut parsed_cells: Vec<String> = split
                    .cells
                    .into_iter()
                    .map(|c| {
                        unescape_pipe_cell(row_line.clean[c.raw_range].trim_matches([' ', '\t']))
                    })
                    .collect();
                normalize_row_in_place(&mut parsed_cells, col_count);
                rows.push(parsed_cells);
                end_line = row_line.line_num;
                end_byte = row_line.abs_start + row_line.clean.len();
            }

            let table = MarkdownTable {
                headers,
                alignments,
                rows,
                start_line: line_i.line_num,
                end_line,
                byte_range: line_i.abs_start..end_byte,
            };

            if let Some(target) = target_line {
                if target >= table.start_line && target <= table.end_line {
                    return vec![table];
                }
            } else {
                tables.push(table);
            }
        } else {
            lookahead = Some(line_next);
        }
    }

    tables
}

fn try_match_table_header(
    header_line: &str,
    delim_line: &str,
) -> Option<(Vec<String>, Vec<ColumnAlign>)> {
    let header_split = split_line_cells_with_ranges(header_line);
    if header_split.cells.is_empty() {
        return None;
    }

    let delim_split = split_line_cells_with_ranges(delim_line);
    if delim_split.cells.len() != header_split.cells.len() {
        return None;
    }

    if !header_split.has_unescaped_pipe && !delim_split.has_unescaped_pipe {
        return None;
    }

    let mut alignments = Vec::with_capacity(delim_split.cells.len());
    for cell in &delim_split.cells {
        let raw = delim_line[cell.raw_range.clone()].trim_matches([' ', '\t']);
        alignments.push(parse_delimiter_cell(raw)?);
    }

    let headers: Vec<String> = header_split
        .cells
        .into_iter()
        .map(|cell| unescape_pipe_cell(header_line[cell.raw_range].trim_matches([' ', '\t'])))
        .collect();

    Some((headers, alignments))
}

fn parse_delimiter_cell(cell: &str) -> Option<ColumnAlign> {
    let bytes = cell.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let left = bytes[0] == b':';
    let start = usize::from(left);
    let right = bytes.len() > start && bytes[bytes.len() - 1] == b':';
    let end = if right { bytes.len() - 1 } else { bytes.len() };
    let middle = &bytes[start..end];
    if middle.is_empty() || !middle.iter().all(|&b| b == b'-') {
        return None;
    }
    Some(match (left, right) {
        (true, true) => ColumnAlign::Center,
        (true, false) => ColumnAlign::Left,
        (false, true) => ColumnAlign::Right,
        (false, false) => ColumnAlign::None,
    })
}

struct CellRange {
    raw_range: Range<usize>,
}

struct LineSplit {
    cells: Vec<CellRange>,
    has_unescaped_pipe: bool,
}

fn split_line_cells_with_ranges(line: &str) -> LineSplit {
    let lead_ws = line.len() - line.trim_start_matches([' ', '\t']).len();
    let trimmed_end_ws = line.trim_end_matches([' ', '\t']).len();
    if lead_ws >= trimmed_end_ws {
        return LineSplit {
            cells: Vec::new(),
            has_unescaped_pipe: false,
        };
    }

    let trimmed = &line[lead_ws..trimmed_end_ws];
    let bytes = trimmed.as_bytes();
    let mut pipes: Vec<usize> = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b >= 0x80 {
            i += trimmed[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        }
        if b == b'\\' {
            let next_len = trimmed[i + 1..].chars().next().map_or(0, char::len_utf8);
            i += 1 + next_len;
            continue;
        }
        if b == b'`' {
            let tick_len = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if let Some(close_end) = find_matching_backticks(bytes, i + tick_len, tick_len) {
                i = close_end;
            } else {
                i += tick_len;
            }
            continue;
        }
        if trimmed[i..].starts_with("[[") {
            if let Some(rel_close) = find_wikilink_close(&trimmed[i + 2..]) {
                i += 2 + rel_close + 2;
                continue;
            }
        }
        if b == b'|' {
            pipes.push(i);
        }
        i += 1;
    }

    let has_unescaped_pipe = !pipes.is_empty();
    let starts_with_pipe = pipes.first().copied() == Some(0);
    let ends_with_pipe = pipes.last().copied() == Some(bytes.len() - 1);

    let mut cells = Vec::with_capacity(pipes.len() + 1);
    let mut seg_start = 0usize;
    for &pipe_pos in &pipes {
        cells.push(CellRange {
            raw_range: (lead_ws + seg_start)..(lead_ws + pipe_pos),
        });
        seg_start = pipe_pos + 1;
    }
    cells.push(CellRange {
        raw_range: (lead_ws + seg_start)..(lead_ws + bytes.len()),
    });

    if starts_with_pipe && !cells.is_empty() {
        cells.remove(0);
    }
    if ends_with_pipe && !cells.is_empty() {
        cells.pop();
    }

    LineSplit {
        cells,
        has_unescaped_pipe,
    }
}

fn unescape_pipe_cell(cell: &str) -> String {
    if !cell.contains("\\|") {
        return cell.to_string();
    }
    let bytes = cell.as_bytes();
    let mut out = String::with_capacity(cell.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'|' {
                out.push('|');
                i += 2;
                continue;
            }
            if bytes[i + 1] == b'\\' {
                out.push_str("\\\\");
                i += 2;
                continue;
            }
        }
        if let Some(ch) = cell[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn sanitize_cell_for_markdown(cell: &str) -> String {
    let flattened = cell.replace("\r\n", " ").replace(['\r', '\n'], " ");
    let trimmed = flattened.trim();
    if !trimmed.contains('|') {
        return trimmed.to_string();
    }

    let bytes = trimmed.as_bytes();
    let mut out = String::with_capacity(trimmed.len() + 4);
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b >= 0x80 {
            if let Some(ch) = trimmed[i..].chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
            continue;
        }
        if b == b'\\' && i + 1 < bytes.len() {
            let next = trimmed[i + 1..].chars().next().map_or(0, char::len_utf8);
            out.push_str(&trimmed[i..i + 1 + next]);
            i += 1 + next;
            continue;
        }
        if b == b'`' {
            let tick_len = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if let Some(close_end) = find_matching_backticks(bytes, i + tick_len, tick_len) {
                out.push_str(&trimmed[i..close_end]);
                i = close_end;
            } else {
                out.push_str(&trimmed[i..i + tick_len]);
                i += tick_len;
            }
            continue;
        }
        if b == b'|' {
            out.push_str("\\|");
            i += 1;
            continue;
        }
        out.push(b as char);
        i += 1;
    }

    out
}

fn push_formatted_row(out: &mut String, cells: &[String], widths: &[usize]) {
    out.push('|');
    for (c, &w) in widths.iter().enumerate() {
        let cell = cells.get(c).map_or("", String::as_str);
        let char_len = cell.chars().count();
        out.push(' ');
        out.push_str(cell);
        for _ in char_len..w {
            out.push(' ');
        }
        out.push_str(" |");
    }
}

fn push_delimiter_cell(out: &mut String, align: ColumnAlign, width: usize) {
    let w = width.max(3);
    match align {
        ColumnAlign::None => {
            for _ in 0..w {
                out.push('-');
            }
        }
        ColumnAlign::Left => {
            out.push(':');
            for _ in 1..w {
                out.push('-');
            }
        }
        ColumnAlign::Center => {
            out.push(':');
            for _ in 2..w {
                out.push('-');
            }
            out.push(':');
        }
        ColumnAlign::Right => {
            for _ in 1..w {
                out.push('-');
            }
            out.push(':');
        }
    }
}

fn normalize_row_in_place(row: &mut Vec<String>, col_count: usize) {
    if row.len() < col_count {
        row.resize(col_count, String::new());
    } else if row.len() > col_count {
        row.truncate(col_count);
    }
}

fn normalize_row_owned(mut row: Vec<String>, col_count: usize) -> Vec<String> {
    normalize_row_in_place(&mut row, col_count);
    row
}

fn is_non_table_block_line(clean: &str) -> bool {
    let trimmed = clean.trim_matches([' ', '\t']);
    if trimmed.is_empty() {
        return true;
    }
    let leading_spaces = clean.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        return false;
    }
    let after = &clean[leading_spaces..];
    is_block_interrupt_prefix(after)
}

fn is_table_terminating_line(clean: &str) -> bool {
    is_non_table_block_line(clean)
}

fn is_block_interrupt_prefix(after_indent: &str) -> bool {
    if after_indent.starts_with('>') {
        return true;
    }
    // ATX heading
    let hashes = after_indent.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let rest = &after_indent[hashes..];
        if rest.is_empty() || rest.starts_with([' ', '\t']) {
            return true;
        }
    }
    // Horizontal rule (`---`, `***`, `___`)
    if is_horizontal_rule(after_indent) {
        return true;
    }
    // Unordered list item
    if after_indent.starts_with("- ")
        || after_indent.starts_with("* ")
        || after_indent.starts_with("+ ")
        || after_indent == "-"
        || after_indent == "*"
        || after_indent == "+"
    {
        return true;
    }
    // Ordered list item
    let digits = after_indent
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if (1..=9).contains(&digits) {
        let rest = &after_indent[digits..];
        if rest.starts_with(". ") || rest.starts_with(") ") {
            return true;
        }
    }
    false
}

fn is_horizontal_rule(trimmed: &str) -> bool {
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

fn parse_tsv_records(input: &str) -> Vec<Vec<String>> {
    input
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.split('\t').map(|c| c.to_string()).collect())
        .collect()
}

fn parse_csv_records(input: &str) -> Vec<Vec<String>> {
    let mut records = Vec::new();
    let mut current_row = Vec::new();
    let mut current_field = String::new();
    let mut in_quotes = false;
    let mut field_started = false;
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;

    while i < chars.len() {
        let ch = chars[i];
        if in_quotes {
            if ch == '"' {
                if i + 1 < chars.len() && chars[i + 1] == '"' {
                    current_field.push('"');
                    i += 2;
                    continue;
                }
                in_quotes = false;
                i += 1;
                continue;
            }
            current_field.push(ch);
            i += 1;
            continue;
        }

        match ch {
            '"' if !field_started => {
                in_quotes = true;
                field_started = true;
            }
            ',' => {
                current_row.push(std::mem::take(&mut current_field));
                field_started = false;
            }
            '\r' => {
                if i + 1 < chars.len() && chars[i + 1] == '\n' {
                    i += 1;
                }
                current_row.push(std::mem::take(&mut current_field));
                records.push(std::mem::take(&mut current_row));
                field_started = false;
            }
            '\n' => {
                current_row.push(std::mem::take(&mut current_field));
                records.push(std::mem::take(&mut current_row));
                field_started = false;
            }
            other => {
                if !field_started && (other == ' ' || other == '\t') {
                    // Preserve whitespace inside unquoted fields if non-empty follows;
                    // trim happens per cell after record completion.
                    current_field.push(other);
                } else {
                    field_started = true;
                    current_field.push(other);
                }
            }
        }
        i += 1;
    }

    if field_started || !current_row.is_empty() || !current_field.is_empty() {
        current_row.push(current_field);
        records.push(current_row);
    }

    records
}

fn char_idx_to_byte_offset(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map_or(text.len(), |(b, _)| b)
}

fn byte_offset_to_line_1_based(text: &str, byte_offset: usize) -> u32 {
    let clamped = byte_offset.min(text.len());
    let mut safe_end = clamped;
    while safe_end > 0 && !text.is_char_boundary(safe_end) {
        safe_end -= 1;
    }
    let newlines = text.as_bytes()[..safe_end]
        .iter()
        .filter(|&&b| b == b'\n')
        .count();
    (newlines as u32).saturating_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tables_with_alignments_escapes_backticks_and_row_normalization() {
        let md = concat!(
            "---\ntitle: Demo\n---\n",
            "```markdown\n| Fake | Table |\n| --- | --- |\n| 1 | 2 |\n```\n\n",
            "| Name | Expr | Score | Notes |\n",
            "| :--- | :---: | ---: | --- |\n",
            "| Alice \\| A | `x|y` | 10 |\n",
            "| Bob | ``a|b`` | 20 | ok | extra |\n",
            "\nAfter table.\n"
        );

        let tables = parse_tables(md);
        assert_eq!(tables.len(), 1);
        let t = &tables[0];
        assert_eq!(t.headers, vec!["Name", "Expr", "Score", "Notes"]);
        assert_eq!(
            t.alignments,
            vec![
                ColumnAlign::Left,
                ColumnAlign::Center,
                ColumnAlign::Right,
                ColumnAlign::None
            ]
        );
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.rows[0], vec!["Alice | A", "`x|y`", "10", ""]);
        assert_eq!(t.rows[1], vec!["Bob", "``a|b``", "20", "ok"]);
        assert_eq!(t.start_line, 10);
        assert_eq!(t.end_line, 13);
        assert!(md[t.byte_range.clone()].starts_with("| Name |"));
        assert!(md[t.byte_range.clone()].ends_with("| extra |"));

        let wl_md = "| Link | Tag |\n| --- | --- |\n| [[NoteA|Alias]] | #rust |\n";
        let wl_tables = parse_tables(wl_md);
        assert_eq!(wl_tables.len(), 1);
        assert_eq!(wl_tables[0].rows[0], vec!["[[NoteA|Alias]]", "#rust"]);
    }

    #[test]
    fn disambiguates_one_col_tables_from_setext_headings_and_rules() {
        let md = concat!(
            "Setext Title\n---\n\n",
            "---\n\n",
            "| Single |\n",
            "| :---: |\n",
            "| Cell |\n"
        );
        let tables = parse_tables(md);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].headers, vec!["Single"]);
        assert_eq!(tables[0].alignments, vec![ColumnAlign::Center]);
        assert_eq!(tables[0].rows, vec![vec!["Cell"]]);
    }

    #[test]
    fn format_table_roundtrips_escapes_backticks_and_newlines() {
        let table = MarkdownTable {
            headers: vec!["Col A".into(), "B".into(), "C".into()],
            alignments: vec![ColumnAlign::Left, ColumnAlign::Center, ColumnAlign::Right],
            rows: vec![vec!["a | b".into(), "`c|d`".into(), "line1\nline2".into()]],
            start_line: 1,
            end_line: 3,
            byte_range: 0..0,
        };
        let formatted = format_table(&table);
        assert!(formatted.contains("a \\| b"));
        assert!(formatted.contains("`c|d`"));
        assert!(formatted.contains("line1 line2"));

        let reparsed = parse_tables(&formatted);
        assert_eq!(reparsed.len(), 1);
        assert_eq!(reparsed[0].alignments, table.alignments);
        assert_eq!(reparsed[0].rows[0][0], "a | b");
        assert_eq!(reparsed[0].rows[0][1], "`c|d`");
        assert_eq!(reparsed[0].rows[0][2], "line1 line2");
    }

    #[test]
    fn parses_csv_and_tsv_into_tables() {
        let csv = "\"Name, Full\",Role,Note\n\"Alice \"\"A\"\"\",Eng,\"line\nbreak\"\nBob,PM\n";
        let t_csv = parse_delimited_to_table(csv).expect("csv table");
        assert_eq!(t_csv.headers, vec!["Name, Full", "Role", "Note"]);
        assert_eq!(t_csv.rows.len(), 2);
        assert_eq!(t_csv.rows[0], vec!["Alice \"A\"", "Eng", "line\nbreak"]);
        assert_eq!(t_csv.rows[1], vec!["Bob", "PM", ""]);

        let tsv = "Col1\tCol2\nval1\tval2\n";
        let t_tsv = parse_delimited_to_table(tsv).expect("tsv table");
        assert_eq!(t_tsv.headers, vec!["Col1", "Col2"]);
        assert_eq!(t_tsv.rows, vec![vec!["val1", "val2"]]);
    }

    #[test]
    fn table_cell_navigation_moves_and_appends_row_preserving_crlf() {
        let md = "\u{feff}---\r\ntitle: T\r\n---\r\n| H1 | H2 |\r\n| --- | --- |\r\n| a | b |\r\nNext line\r\n";
        let h1_byte = md.find("H1").expect("H1");
        let h1_char = md[..h1_byte].chars().count();

        // Shift+Tab at cell 0 returns None
        assert!(table_cell_navigation(md, h1_char, false).is_none());

        // Tab from H1 -> H2
        let res1 = table_cell_navigation(md, h1_char, true).expect("tab to H2");
        assert!(res1.updated_markdown.is_none());
        let h2_char = md[..md.find("H2").expect("H2")].chars().count();
        assert_eq!(res1.select_char_range, h2_char..(h2_char + 2));

        // Tab from last cell 'b' appends a new row and preserves CRLF and Next line
        let b_char = md[..md.rfind("| b |").expect("b") + 2].chars().count();
        let res2 = table_cell_navigation(md, b_char, true).expect("append row");
        let updated = res2.updated_markdown.expect("updated markdown");
        assert!(updated.contains("|     |     |\r\nNext line\r\n"));
        assert!(!updated.contains("\r\n\r\nNext line"));

        // Selected char range is inside the newly appended row's col 0
        let prefix_len = updated
            .chars()
            .take(res2.select_char_range.start)
            .collect::<String>()
            .len();
        assert!(updated[prefix_len..].starts_with("    |"));
    }

    #[test]
    fn table_at_line_handles_bom_and_early_exit() {
        let md = "\u{feff}Intro\n\n| A | B |\n|---|---|\n| 1 | 2 |\n";
        assert!(table_at_line(md, 1).is_none());
        let found = table_at_line(md, 4).expect("delimiter line is in table");
        assert_eq!(found.start_line, 3);
        assert_eq!(found.end_line, 5);
        assert!(table_at_line(md, 6).is_none());
    }
}
