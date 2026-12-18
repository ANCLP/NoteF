//! Pure-Rust Markdown note exporter (`HtmlDark`, `HtmlPrintLight`, `PortableMarkdown`, `Pdf`).
//!
//! Converts NoteF Markdown notes—including `[[wikilinks]]`, `#tags`, frontmatter,
//! headings, GFM tables, lists, blockquotes, and fenced/inline code—into self-contained
//! HTML5 documents, portable CommonMark Markdown, or multi-page A4 PDF documents.

use std::collections::HashMap;
use std::fmt::Write as _;

use notef_core::{parse_markdown, parse_tables, ColumnAlign, MarkdownTable};
use pdf_writer::{Content, Finish, Name, Pdf, Rect, Ref, Str};

/// Target export format for a NoteF Markdown note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExportFormat {
    /// Self-contained dark-mode HTML5 styled with NoteF design tokens.
    #[default]
    HtmlDark,
    /// Self-contained print-ready light-mode HTML5 with `@media print` rules.
    HtmlPrintLight,
    /// Portable CommonMark Markdown with `[[wikilinks]]` rewritten to `[display](target.md)`.
    PortableMarkdown,
    /// Multi-page A4 PDF document rendered purely in-memory.
    Pdf,
}

impl ExportFormat {
    /// Returns all supported export formats in display order.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::HtmlDark,
            Self::HtmlPrintLight,
            Self::PortableMarkdown,
            Self::Pdf,
        ]
    }

    /// Returns the default file extension (without leading dot) for this format.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::HtmlDark | Self::HtmlPrintLight => "html",
            Self::PortableMarkdown => "md",
            Self::Pdf => "pdf",
        }
    }

    /// Returns a human-readable UI label for this export format.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::HtmlDark => "HTML (Dark NoteF Theme)",
            Self::HtmlPrintLight => "HTML (Print / Light)",
            Self::PortableMarkdown => "Portable Markdown (.md)",
            Self::Pdf => "PDF Document (.pdf)",
        }
    }

    /// Returns a suggested export filename for `stem` (e.g. `"my-note.html"`).
    #[must_use]
    pub fn default_filename(self, stem: &str) -> String {
        let trimmed = stem.trim();
        let base = if trimmed.is_empty() { "note" } else { trimmed };
        format!("{base}.{}", self.extension())
    }
}

/// Exports `markdown` with display `title` into the requested [`ExportFormat`].
#[must_use]
pub fn export_note(title: &str, markdown: &str, format: ExportFormat) -> String {
    match format {
        ExportFormat::PortableMarkdown => export_portable_markdown(markdown),
        ExportFormat::HtmlDark => export_html(title, markdown, true),
        ExportFormat::HtmlPrintLight => export_html(title, markdown, false),
        ExportFormat::Pdf => String::from_utf8_lossy(&export_pdf(title, markdown)).into_owned(),
    }
}

/// Exports `markdown` with display `title` into raw bytes for the requested [`ExportFormat`].
#[must_use]
pub fn export_note_bytes(title: &str, markdown: &str, format: ExportFormat) -> Vec<u8> {
    match format {
        ExportFormat::Pdf => export_pdf(title, markdown),
        _ => export_note(title, markdown, format).into_bytes(),
    }
}

/// Escapes HTML special characters (`&`, `<`, `>`, `"`, `'`) to prevent XSS injection.
#[must_use]
pub fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Neutralizes dangerous URI schemes (`javascript:`, `data:`, `vbscript:`) while
/// preserving safe `http:`, `https:`, `mailto:`, and relative/anchor links.
#[must_use]
fn sanitize_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "#".to_string();
    }

    // Strip ASCII whitespace and control characters when inspecting the scheme to block
    // obfuscations like `java\tscript:` or `&#x...`.
    let compact: String = trimmed
        .chars()
        .filter(|c| !c.is_ascii_control() && !c.is_ascii_whitespace())
        .collect();

    if let Some(colon_idx) = compact.find(':') {
        let before_colon = &compact[..colon_idx];
        let is_relative_segment =
            before_colon.contains('/') || before_colon.contains('?') || before_colon.contains('#');
        if !is_relative_segment {
            let scheme = before_colon.to_ascii_lowercase();
            if !matches!(scheme.as_str(), "http" | "https" | "mailto") {
                return "#".to_string();
            }
        }
    }

    trimmed.to_string()
}

fn export_portable_markdown(markdown: &str) -> String {
    let parsed = parse_markdown(markdown);
    if parsed.wikilinks.is_empty() {
        return markdown.to_string();
    }

    let mut out = String::with_capacity(markdown.len() + parsed.wikilinks.len() * 8);
    let mut cursor = 0usize;

    for wl in &parsed.wikilinks {
        if wl.span.start < cursor
            || wl.span.end > markdown.len()
            || !markdown.is_char_boundary(wl.span.start)
            || !markdown.is_char_boundary(wl.span.end)
        {
            continue;
        }
        out.push_str(&markdown[cursor..wl.span.start]);
        out.push_str(&format_portable_wikilink(
            wl.target,
            wl.heading,
            wl.alias,
            wl.is_embed,
        ));
        cursor = wl.span.end;
    }

    out.push_str(&markdown[cursor..]);
    out
}

fn format_portable_wikilink(
    target: &str,
    heading: Option<&str>,
    alias: Option<&str>,
    is_embed: bool,
) -> String {
    let clean_target = target.trim().replace('\\', "/");
    let clean_heading = heading.map(str::trim).filter(|h| !h.is_empty());
    let clean_alias = alias.map(str::trim).filter(|a| !a.is_empty());

    let display = if let Some(a) = clean_alias {
        a.to_string()
    } else if clean_target.is_empty() {
        clean_heading.unwrap_or("section").to_string()
    } else if let Some(h) = clean_heading {
        format!("{clean_target}#{h}")
    } else {
        clean_target.clone()
    };

    let mut dest = String::new();
    if !clean_target.is_empty() {
        let mut norm_target = clean_target.trim_start_matches("./").to_string();
        if !ends_with_md_ignore_case(&norm_target) && !has_non_md_asset_extension(&norm_target) {
            norm_target.push_str(".md");
        }
        dest.push_str(&encode_link_destination(&norm_target));
    }
    if let Some(h) = clean_heading {
        dest.push('#');
        dest.push_str(&encode_link_destination(h));
    }
    if dest.is_empty() {
        dest.push('#');
    }

    let prefix = if is_embed { "!" } else { "" };
    format!("{prefix}[{display}]({dest})")
}

fn ends_with_md_ignore_case(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3 && bytes[bytes.len() - 3..].eq_ignore_ascii_case(b".md")
}

fn has_non_md_asset_extension(target: &str) -> bool {
    let file_name = target.rsplit('/').next().unwrap_or(target);
    let Some((_, ext)) = file_name.rsplit_once('.') else {
        return false;
    };
    !ext.is_empty()
        && ext.len() <= 10
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
        && !ext.chars().all(|c| c.is_ascii_digit())
        && !ext.eq_ignore_ascii_case("md")
}

fn encode_link_destination(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch == ' ' {
            out.push_str("%20");
        } else {
            out.push(ch);
        }
    }
    out
}

fn export_html(title: &str, markdown: &str, dark: bool) -> String {
    let parsed = parse_markdown(markdown);
    let body_start = parsed.frontmatter.as_ref().map_or(0, |fm| fm.span.end);
    let body = markdown.get(body_start..).unwrap_or(markdown);

    let effective_title = if title.trim().is_empty() {
        "NoteF Export"
    } else {
        title.trim()
    };

    let body_html = render_markdown_blocks_html(body);
    let mut tags_html = String::new();
    if let Some(fm) = &parsed.frontmatter {
        if !fm.tags.is_empty() {
            tags_html.push_str("<div class=\"fm-tags\">");
            for tag in &fm.tags {
                let clean = tag.trim_start_matches('#');
                if !clean.is_empty() {
                    let _ = write!(
                        tags_html,
                        "<span class=\"tag\">#{}</span>",
                        escape_html(clean)
                    );
                }
            }
            tags_html.push_str("</div>");
        }
    }

    let css = if dark {
        DARK_EXPORT_CSS
    } else {
        PRINT_LIGHT_EXPORT_CSS
    };

    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{}</title>\n<style>\n{css}\n</style>\n</head>\n<body>\n<main class=\"notef-doc\">\n{tags_html}{body_html}</main>\n</body>\n</html>\n",
        escape_html(effective_title)
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListKind {
    Unordered,
    Ordered,
}

fn render_markdown_blocks_html(body: &str) -> String {
    let mut out = String::with_capacity(body.len() + 128);
    let lines: Vec<&str> = body.lines().collect();
    let tables = parse_tables(body);
    let mut table_idx = 0usize;
    let mut i = 0usize;
    let mut slug_counts: HashMap<String, usize> = HashMap::new();

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        let line_1_based = (i + 1) as u32;

        // 1. Fenced code block
        if let Some((fc, flen, lang)) = parse_fence_start(trimmed) {
            i += 1;
            let mut code = String::new();
            while i < lines.len() {
                let candidate = lines[i].trim_start();
                if is_fence_end(candidate, fc, flen) {
                    i += 1;
                    break;
                }
                if !code.is_empty() {
                    code.push('\n');
                }
                code.push_str(lines[i]);
                i += 1;
            }
            let safe_lang: String = lang
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+'))
                .collect();
            if safe_lang.is_empty() {
                let _ = writeln!(out, "<pre><code>{}</code></pre>", escape_html(&code));
            } else {
                let _ = writeln!(
                    out,
                    "<pre><code class=\"language-{}\">{}</code></pre>",
                    escape_html(&safe_lang),
                    escape_html(&code)
                );
            }
            continue;
        }

        // 2. Blank line
        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // 3. GFM Table
        if let Some(table) = matching_table_at_line(&tables, &mut table_idx, line_1_based) {
            render_table_html(&mut out, table);
            i = (table.end_line as usize).max(i + 1);
            table_idx += 1;
            continue;
        }

        // 4. Horizontal rule
        if is_horizontal_rule(trimmed) {
            out.push_str("<hr>\n");
            i += 1;
            continue;
        }

        // 5. ATX Heading
        if let Some((level, heading_text)) = parse_atx_heading(trimmed) {
            let base_slug = heading_slug(heading_text);
            let count = slug_counts.entry(base_slug.clone()).or_insert(0);
            let final_slug = if *count == 0 {
                base_slug
            } else {
                format!("{base_slug}-{}", *count)
            };
            *count += 1;
            let _ = writeln!(
                out,
                "<h{level} id=\"{}\">{}</h{level}>",
                escape_html(&final_slug),
                render_inline_html(heading_text)
            );
            i += 1;
            continue;
        }

        // 6. Blockquote
        if trimmed.starts_with('>') {
            let mut quote_lines = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim_start();
                if let Some(rest) = t.strip_prefix('>') {
                    quote_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
                    i += 1;
                } else {
                    break;
                }
            }
            let inner = render_markdown_blocks_html(&quote_lines.join("\n"));
            let _ = writeln!(out, "<blockquote>{inner}</blockquote>");
            continue;
        }

        // 7. List (unordered or ordered)
        if let Some((kind, _)) = parse_list_item(trimmed) {
            let tag = match kind {
                ListKind::Unordered => "ul",
                ListKind::Ordered => "ol",
            };
            let _ = writeln!(out, "<{tag}>");
            while i < lines.len() {
                let t = lines[i].trim_start();
                let Some((item_kind, item_text)) = parse_list_item(t) else {
                    break;
                };
                if item_kind != kind {
                    break;
                }
                if let Some(rest) = item_text.strip_prefix("[ ] ") {
                    let _ = writeln!(
                        out,
                        "<li class=\"task\"><input type=\"checkbox\" disabled> {}</li>",
                        render_inline_html(rest)
                    );
                } else if let Some(rest) = item_text
                    .strip_prefix("[x] ")
                    .or_else(|| item_text.strip_prefix("[X] "))
                {
                    let _ = writeln!(
                        out,
                        "<li class=\"task\"><input type=\"checkbox\" disabled checked> {}</li>",
                        render_inline_html(rest)
                    );
                } else {
                    let _ = writeln!(out, "<li>{}</li>", render_inline_html(item_text));
                }
                i += 1;
            }
            let _ = writeln!(out, "</{tag}>");
            continue;
        }

        // 8. Paragraph
        let mut para = Vec::new();
        while i < lines.len() {
            let t = lines[i].trim_start();
            let next_line_1_based = (i + 1) as u32;
            if t.is_empty()
                || parse_fence_start(t).is_some()
                || peek_table_at_line(&tables, table_idx, next_line_1_based)
                || is_horizontal_rule(t)
                || parse_atx_heading(t).is_some()
                || t.starts_with('>')
                || parse_list_item(t).is_some()
            {
                break;
            }
            para.push(lines[i].trim());
            i += 1;
        }
        if !para.is_empty() {
            let joined = para.join(" ");
            let _ = writeln!(out, "<p>{}</p>", render_inline_html(&joined));
        }
    }

    out
}

fn matching_table_at_line<'a>(
    tables: &'a [MarkdownTable],
    table_idx: &mut usize,
    line_1_based: u32,
) -> Option<&'a MarkdownTable> {
    while *table_idx < tables.len() && tables[*table_idx].end_line < line_1_based {
        *table_idx += 1;
    }
    tables
        .get(*table_idx)
        .filter(|t| t.start_line == line_1_based)
}

fn peek_table_at_line(tables: &[MarkdownTable], table_idx: usize, line_1_based: u32) -> bool {
    tables[table_idx..]
        .iter()
        .find(|t| t.end_line >= line_1_based)
        .is_some_and(|t| t.start_line == line_1_based)
}

fn html_align_attr(align: ColumnAlign) -> &'static str {
    match align {
        ColumnAlign::None => "",
        ColumnAlign::Left => " style=\"text-align: left\"",
        ColumnAlign::Center => " style=\"text-align: center\"",
        ColumnAlign::Right => " style=\"text-align: right\"",
    }
}

fn render_table_html(out: &mut String, table: &MarkdownTable) {
    out.push_str("<table>\n<thead>\n<tr>\n");
    for (col_idx, header) in table.headers.iter().enumerate() {
        let align = table
            .alignments
            .get(col_idx)
            .copied()
            .unwrap_or(ColumnAlign::None);
        let _ = writeln!(
            out,
            "<th{}>{}</th>",
            html_align_attr(align),
            render_inline_html(header)
        );
    }
    out.push_str("</tr>\n</thead>\n");
    if !table.rows.is_empty() {
        out.push_str("<tbody>\n");
        for row in &table.rows {
            out.push_str("<tr>\n");
            for (col_idx, cell) in row.iter().enumerate() {
                let align = table
                    .alignments
                    .get(col_idx)
                    .copied()
                    .unwrap_or(ColumnAlign::None);
                let _ = writeln!(
                    out,
                    "<td{}>{}</td>",
                    html_align_attr(align),
                    render_inline_html(cell)
                );
            }
            out.push_str("</tr>\n");
        }
        out.push_str("</tbody>\n");
    }
    out.push_str("</table>\n");
}

fn parse_fence_start(trimmed: &str) -> Option<(u8, usize, &str)> {
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count < 3 {
        return None;
    }
    let info = trimmed[count..].trim();
    if first == b'`' && info.contains('`') {
        return None;
    }
    Some((first, count, info))
}

fn is_fence_end(trimmed: &str, fc: u8, min_len: usize) -> bool {
    let count = trimmed.bytes().take_while(|&b| b == fc).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() < 3 {
        return false;
    }
    let mut chars = compact.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    matches!(first, '-' | '*' | '_') && chars.all(|c| c == first)
}

fn parse_atx_heading(trimmed: &str) -> Option<(u8, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = trimmed.get(hashes..)?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let content = rest.trim();
    let stripped = content.trim_end_matches('#');
    let text = if stripped.len() < content.len() && stripped.ends_with([' ', '\t']) {
        stripped.trim()
    } else if stripped.is_empty() {
        ""
    } else {
        content
    };
    Some((hashes as u8, text))
}

fn parse_list_item(trimmed: &str) -> Option<(ListKind, &str)> {
    for prefix in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return Some((ListKind::Unordered, rest));
        }
    }
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && digits <= 9 {
        let rest = &trimmed[digits..];
        if let Some(after) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some((ListKind::Ordered, after));
        }
    }
    None
}

fn heading_slug(text: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if (ch.is_whitespace() || ch == '-' || ch == '_') && !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_end_matches('-');
    if trimmed.is_empty() {
        "section".to_string()
    } else {
        trimmed.to_string()
    }
}

fn render_inline_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let bytes = text.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b >= 0x80 {
            if let Some(ch) = text[i..].chars().next() {
                out.push_str(&escape_html_char(ch));
                i += ch.len_utf8();
            } else {
                i += 1;
            }
            continue;
        }

        // Backslash escape
        if b == b'\\' && i + 1 < bytes.len() {
            if text[i..].starts_with("\\![[") {
                out.push_str("![[");
                i += 4;
                continue;
            }
            if text[i..].starts_with("\\[[") {
                out.push_str("[[");
                i += 3;
                continue;
            }
            let next = text[i + 1..].chars().next();
            if let Some(ch) = next {
                if !ch.is_ascii_alphanumeric() {
                    out.push_str(&escape_html_char(ch));
                    i += 1 + ch.len_utf8();
                    continue;
                }
            }
        }

        // Inline code span
        if b == b'`' {
            let tick_len = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if let Some((content_end, close_end)) =
                find_matching_backtick_span(bytes, i + tick_len, tick_len)
            {
                let inner = text[i + tick_len..content_end].trim();
                let _ = write!(out, "<code>{}</code>", escape_html(inner));
                i = close_end;
                continue;
            }
            out.push_str(&"`".repeat(tick_len));
            i += tick_len;
            continue;
        }

        // Embed or Wikilink: ![[...]] or [[...]]
        let is_embed = text[i..].starts_with("![[");
        if is_embed || text[i..].starts_with("[[") {
            let prefix_len = if is_embed { 3 } else { 2 };
            if let Some(close_rel) = text[i + prefix_len..].find("]]") {
                let inner = &text[i + prefix_len..i + prefix_len + close_rel];
                if !inner.contains('\n') && !inner.contains("[[") {
                    out.push_str(&render_wikilink_html(inner, is_embed));
                    i = i + prefix_len + close_rel + 2;
                    continue;
                }
            }
        }

        // Markdown image: ![alt](url)
        if text[i..].starts_with("![") {
            if let Some((alt, url, end_idx)) = parse_md_link(&text[i + 2..]) {
                let safe_url = sanitize_url(url);
                let _ = write!(
                    out,
                    "<img src=\"{}\" alt=\"{}\">",
                    escape_html(&safe_url),
                    escape_html(alt)
                );
                i += 2 + end_idx;
                continue;
            }
        }

        // Markdown link: [label](url)
        if b == b'[' {
            if let Some((label, url, end_idx)) = parse_md_link(&text[i + 1..]) {
                let safe_url = sanitize_url(url);
                let _ = write!(
                    out,
                    "<a href=\"{}\">{}</a>",
                    escape_html(&safe_url),
                    render_inline_html(label)
                );
                i += 1 + end_idx;
                continue;
            }
        }

        // Strikethrough ~~...~~
        if text[i..].starts_with("~~") {
            if let Some(end_rel) = find_closing_delim(&text[i + 2..], "~~") {
                let inner = &text[i + 2..i + 2 + end_rel];
                let _ = write!(out, "<del>{}</del>", render_inline_html(inner));
                i = i + 2 + end_rel + 2;
                continue;
            }
        }

        // Bold **...** or __...__
        if text[i..].starts_with("**") || text[i..].starts_with("__") {
            let delim = &text[i..i + 2];
            if let Some(end_rel) = find_closing_delim(&text[i + 2..], delim) {
                let inner = &text[i + 2..i + 2 + end_rel];
                let _ = write!(out, "<strong>{}</strong>", render_inline_html(inner));
                i = i + 2 + end_rel + 2;
                continue;
            }
        }

        // Italic *...* or _..._ (avoid splitting snake_case)
        if b == b'*' || (b == b'_' && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())) {
            let delim = if b == b'*' { "*" } else { "_" };
            if !text[i + 1..].starts_with([' ', '\t', delim.as_bytes()[0] as char]) {
                if let Some(end_rel) = find_closing_single_delim(&text[i + 1..], b) {
                    let inner = &text[i + 1..i + 1 + end_rel];
                    let _ = write!(out, "<em>{}</em>", render_inline_html(inner));
                    i = i + 1 + end_rel + 1;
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
            let body = text[body_start..body_start + body_len].trim_end_matches('/');
            if !body.is_empty()
                && !body.starts_with('/')
                && !body.chars().all(|c| c.is_ascii_digit())
            {
                let _ = write!(out, "<span class=\"tag\">#{}</span>", escape_html(body));
                i = body_start + body.len();
                continue;
            }
        }

        out.push_str(&escape_html_char(b as char));
        i += 1;
    }

    out
}

fn escape_html_char(ch: char) -> String {
    match ch {
        '&' => "&amp;".to_string(),
        '<' => "&lt;".to_string(),
        '>' => "&gt;".to_string(),
        '"' => "&quot;".to_string(),
        '\'' => "&#39;".to_string(),
        other => other.to_string(),
    }
}

fn find_matching_backtick_span(
    bytes: &[u8],
    mut pos: usize,
    target_len: usize,
) -> Option<(usize, usize)> {
    while pos < bytes.len() {
        if bytes[pos] == b'`' {
            let start = pos;
            let run = bytes[pos..].iter().take_while(|&&b| b == b'`').count();
            pos += run;
            if run == target_len {
                return Some((start, pos));
            }
        } else {
            pos += 1;
        }
    }
    None
}

fn parse_md_link(after_open_bracket: &str) -> Option<(&str, &str, usize)> {
    let close_bracket = after_open_bracket.find("](")?;
    let label = &after_open_bracket[..close_bracket];
    if label.contains('\n') {
        return None;
    }
    let url_start = close_bracket + 2;
    let rest = &after_open_bracket[url_start..];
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

fn find_closing_delim(haystack: &str, delim: &str) -> Option<usize> {
    let pos = haystack.find(delim)?;
    if pos == 0 {
        return None;
    }
    Some(pos)
}

fn find_closing_single_delim(haystack: &str, delim: u8) -> Option<usize> {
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

fn render_wikilink_html(inner: &str, is_embed: bool) -> String {
    let (target_part, alias_part) = match inner.split_once('|') {
        Some((t, a)) => (t.trim(), Some(a.trim())),
        None => (inner.trim(), None),
    };
    let (target, heading) = match target_part.split_once('#') {
        Some((t, h)) => (t.trim(), Some(h.trim())),
        None => (target_part, None),
    };

    let display = if let Some(alias) = alias_part.filter(|a| !a.is_empty()) {
        alias.to_string()
    } else if target.is_empty() {
        heading
            .filter(|h| !h.is_empty())
            .unwrap_or("section")
            .to_string()
    } else if let Some(h) = heading.filter(|h| !h.is_empty()) {
        format!("{target}#{h}")
    } else {
        target.to_string()
    };

    if is_embed {
        return format!(
            "<span class=\"wikilink embed\">{}</span>",
            escape_html(&display)
        );
    }

    if target.is_empty() {
        if let Some(h) = heading.filter(|h| !h.is_empty()) {
            let slug = heading_slug(h);
            return format!(
                "<a class=\"wikilink\" href=\"#{}\">{}</a>",
                escape_html(&slug),
                escape_html(&display)
            );
        }
    }

    format!("<span class=\"wikilink\">{}</span>", escape_html(&display))
}

// ---------------------------------------------------------------------------
// Pure-Rust In-Memory A4 PDF Exporter (`pdf-writer 0.16.0`)
// ---------------------------------------------------------------------------

const PDF_PAGE_W: f32 = 595.28;
const PDF_PAGE_H: f32 = 841.89;
const PDF_MARGIN_X: f32 = 50.0;
const PDF_MARGIN_TOP: f32 = 56.0;
const PDF_MARGIN_BOTTOM: f32 = 56.0;
const PDF_CONTENT_W: f32 = PDF_PAGE_W - 2.0 * PDF_MARGIN_X;
const PDF_TOP_Y: f32 = PDF_PAGE_H - PDF_MARGIN_TOP;
const PDF_BOTTOM_Y: f32 = PDF_MARGIN_BOTTOM + 22.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PdfFont {
    Regular,
    Bold,
    Mono,
    Italic,
}

impl PdfFont {
    fn resource_name(self) -> Name<'static> {
        match self {
            Self::Regular => Name(b"F1"),
            Self::Bold => Name(b"F2"),
            Self::Mono => Name(b"F3"),
            Self::Italic => Name(b"F4"),
        }
    }
}

/// Maps UTF-8 text into WinAnsi (Windows-1252) byte encoding for PDF Type1 standard fonts.
///
/// Maps typography such as em-dash, en-dash, smart quotes, bullets, ellipsis, and Latin-1
/// `0xA0..=0xFF`, and falls back to `?` for unsupported Unicode codepoints (e.g. CJK, emoji).
#[must_use]
pub fn sanitize_pdf_text(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\u{200B}' | '\u{FEFF}' => {}
            '\t' | '\r' | '\n' => out.push(b' '),
            ' '..='~' => out.push(ch as u8),
            '\u{00A0}'..='\u{00FF}' => out.push(ch as u8),
            '\u{20AC}' => out.push(0x80), // €
            '\u{201A}' => out.push(0x82), // ‚
            '\u{0192}' => out.push(0x83), // ƒ
            '\u{201E}' => out.push(0x84), // „
            '\u{2026}' => out.push(0x85), // …
            '\u{2020}' => out.push(0x86), // †
            '\u{2021}' => out.push(0x87), // ‡
            '\u{02C6}' => out.push(0x88), // ˆ
            '\u{2030}' => out.push(0x89), // ‰
            '\u{0160}' => out.push(0x8A), // Š
            '\u{2039}' => out.push(0x8B), // ‹
            '\u{0152}' => out.push(0x8C), // Œ
            '\u{017D}' => out.push(0x8E), // Ž
            '\u{2018}' => out.push(0x91), // ‘
            '\u{2019}' => out.push(0x92), // ’
            '\u{201C}' => out.push(0x93), // “
            '\u{201D}' => out.push(0x94), // ”
            '\u{2022}' => out.push(0x95), // •
            '\u{2013}' => out.push(0x96), // –
            '\u{2014}' => out.push(0x97), // —
            '\u{02DC}' => out.push(0x98), // ˜
            '\u{2122}' => out.push(0x99), // ™
            '\u{0161}' => out.push(0x9A), // š
            '\u{203A}' => out.push(0x9B), // ›
            '\u{0153}' => out.push(0x9C), // œ
            '\u{017E}' => out.push(0x9E), // ž
            '\u{0178}' => out.push(0x9F), // Ÿ
            '\u{2212}' => out.push(b'-'), // −
            _ => out.push(b'?'),
        }
    }
    out
}

/// Standard AFM character widths (in 1/1000 em) for Helvetica (`0x20..=0x7E`).
const HELVETICA_ASCII_WIDTHS: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667,
    611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500,
    222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

/// Standard AFM character widths (in 1/1000 em) for Helvetica-Bold (`0x20..=0x7E`).
const HELVETICA_BOLD_ASCII_WIDTHS: [u16; 95] = [
    278, 333, 474, 556, 556, 889, 722, 238, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 333, 333, 584, 584, 584, 611, 975, 722, 722, 722, 722, 667,
    611, 778, 722, 278, 556, 722, 611, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 333, 278, 333, 584, 556, 333, 556, 611, 556, 611, 556, 333, 611, 611, 278, 278, 556,
    278, 889, 611, 611, 611, 611, 389, 556, 333, 611, 556, 778, 556, 556, 500, 389, 280, 389, 584,
];

fn winansi_glyph_width_1000(b: u8, font: PdfFont) -> f32 {
    match font {
        PdfFont::Mono => 600.0,
        PdfFont::Bold => {
            if (0x20..=0x7E).contains(&b) {
                f32::from(HELVETICA_BOLD_ASCII_WIDTHS[(b - 0x20) as usize])
            } else {
                match b {
                    0x85 | 0x97 => 1000.0,
                    0x95 => 350.0,
                    _ => 556.0,
                }
            }
        }
        PdfFont::Regular | PdfFont::Italic => {
            if (0x20..=0x7E).contains(&b) {
                f32::from(HELVETICA_ASCII_WIDTHS[(b - 0x20) as usize])
            } else {
                match b {
                    0x85 | 0x97 => 1000.0,
                    0x95 => 350.0,
                    _ => 556.0,
                }
            }
        }
    }
}

fn pdf_bytes_width(bytes: &[u8], font: PdfFont, size: f32) -> f32 {
    let units: f32 = bytes
        .iter()
        .map(|&b| winansi_glyph_width_1000(b, font))
        .sum();
    units * size / 1000.0
}

fn pdf_str_width(text: &str, font: PdfFont, size: f32) -> f32 {
    let bytes = sanitize_pdf_text(text);
    pdf_bytes_width(&bytes, font, size)
}

fn wrap_plain_text(text: &str, font: PdfFont, size: f32, max_width: f32) -> Vec<String> {
    let safe_max = max_width.max(24.0);
    let mut lines = Vec::new();
    for raw_line in text.split('\n') {
        let trimmed = raw_line.trim_end_matches('\r');
        if trimmed.trim().is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        for word in trimmed.split_whitespace() {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current} {word}")
            };
            if pdf_str_width(&candidate, font, size) <= safe_max {
                current = candidate;
                continue;
            }
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
            }
            if pdf_str_width(word, font, size) <= safe_max {
                current = word.to_string();
            } else {
                let mut chunk = String::new();
                for ch in word.chars() {
                    let mut next = chunk.clone();
                    next.push(ch);
                    if !chunk.is_empty() && pdf_str_width(&next, font, size) > safe_max {
                        lines.push(std::mem::take(&mut chunk));
                    }
                    chunk.push(ch);
                }
                current = chunk;
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn wrap_monospace_preserve_indent(line: &str, size: f32, max_width: f32) -> Vec<String> {
    let safe_max = max_width.max(24.0);
    if line.is_empty() {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in line.chars() {
        let mut next = cur.clone();
        next.push(ch);
        if !cur.is_empty() && pdf_str_width(&next, PdfFont::Mono, size) > safe_max {
            out.push(std::mem::take(&mut cur));
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[derive(Debug, Clone)]
struct PdfInlineRun {
    text: String,
    font: PdfFont,
    color: [f32; 3],
}

const PDF_TEXT_PRIMARY: [f32; 3] = [0.059, 0.090, 0.165]; // #0F172A
const PDF_TEXT_SECONDARY: [f32; 3] = [0.278, 0.333, 0.412]; // #475569
const PDF_TEXT_MUTED: [f32; 3] = [0.392, 0.455, 0.545]; // #64748B
const PDF_ACCENT_PRIMARY: [f32; 3] = [0.388, 0.400, 0.945]; // #6366F1
const PDF_ACCENT_LINK: [f32; 3] = [0.008, 0.518, 0.780]; // #0284C7
const PDF_ACCENT_TAG: [f32; 3] = [0.020, 0.588, 0.412]; // #059669
const PDF_BORDER: [f32; 3] = [0.796, 0.835, 0.882]; // #CBD5E1
const PDF_SURFACE: [f32; 3] = [0.945, 0.961, 0.976]; // #F1F5F9
const PDF_HEADER_BG: [f32; 3] = [0.933, 0.949, 1.000]; // #EEF2FF
const PDF_QUOTE_BG: [f32; 3] = [0.973, 0.980, 0.988]; // #F8FAFC

fn parse_pdf_inline_runs(
    text: &str,
    base_font: PdfFont,
    base_color: [f32; 3],
) -> Vec<PdfInlineRun> {
    let mut runs = Vec::new();
    collect_pdf_inline_runs(text, base_font, base_color, &mut runs);
    runs
}

fn push_pdf_run(runs: &mut Vec<PdfInlineRun>, text: &str, font: PdfFont, color: [f32; 3]) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = runs.last_mut() {
        if last.font == font && last.color == color {
            last.text.push_str(text);
            return;
        }
    }
    runs.push(PdfInlineRun {
        text: text.to_string(),
        font,
        color,
    });
}

fn collect_pdf_inline_runs(
    text: &str,
    base_font: PdfFont,
    base_color: [f32; 3],
    out: &mut Vec<PdfInlineRun>,
) {
    let bytes = text.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b >= 0x80 {
            if let Some(ch) = text[i..].chars().next() {
                push_pdf_run(out, &text[i..i + ch.len_utf8()], base_font, base_color);
                i += ch.len_utf8();
            } else {
                i += 1;
            }
            continue;
        }

        if b == b'\\' && i + 1 < bytes.len() {
            if text[i..].starts_with("\\![[") {
                push_pdf_run(out, "![[", base_font, base_color);
                i += 4;
                continue;
            }
            if text[i..].starts_with("\\[[") {
                push_pdf_run(out, "[[", base_font, base_color);
                i += 3;
                continue;
            }
            if let Some(ch) = text[i + 1..].chars().next() {
                if !ch.is_ascii_alphanumeric() {
                    push_pdf_run(
                        out,
                        &text[i + 1..i + 1 + ch.len_utf8()],
                        base_font,
                        base_color,
                    );
                    i += 1 + ch.len_utf8();
                    continue;
                }
            }
        }

        if b == b'`' {
            let tick_len = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if let Some((content_end, close_end)) =
                find_matching_backtick_span(bytes, i + tick_len, tick_len)
            {
                let inner = text[i + tick_len..content_end].trim();
                push_pdf_run(out, inner, PdfFont::Mono, PDF_TEXT_PRIMARY);
                i = close_end;
                continue;
            }
            push_pdf_run(out, &text[i..i + tick_len], base_font, base_color);
            i += tick_len;
            continue;
        }

        let is_embed = text[i..].starts_with("![[");
        if is_embed || text[i..].starts_with("[[") {
            let prefix_len = if is_embed { 3 } else { 2 };
            if let Some(close_rel) = text[i + prefix_len..].find("]]") {
                let inner = &text[i + prefix_len..i + prefix_len + close_rel];
                if !inner.contains('\n') && !inner.contains("[[") {
                    let display = wikilink_display_text(inner);
                    push_pdf_run(out, &display, base_font, PDF_ACCENT_LINK);
                    i = i + prefix_len + close_rel + 2;
                    continue;
                }
            }
        }

        if text[i..].starts_with("![") {
            if let Some((alt, _, end_idx)) = parse_md_link(&text[i + 2..]) {
                push_pdf_run(out, alt, PdfFont::Italic, PDF_TEXT_SECONDARY);
                i += 2 + end_idx;
                continue;
            }
        }

        if b == b'[' {
            if let Some((label, _, end_idx)) = parse_md_link(&text[i + 1..]) {
                collect_pdf_inline_runs(label, base_font, PDF_ACCENT_LINK, out);
                i += 1 + end_idx;
                continue;
            }
        }

        if text[i..].starts_with("~~") {
            if let Some(end_rel) = find_closing_delim(&text[i + 2..], "~~") {
                collect_pdf_inline_runs(&text[i + 2..i + 2 + end_rel], base_font, base_color, out);
                i += 2 + end_rel + 2;
                continue;
            }
        }

        if text[i..].starts_with("**") || text[i..].starts_with("__") {
            let delim = &text[i..i + 2];
            if let Some(end_rel) = find_closing_delim(&text[i + 2..], delim) {
                collect_pdf_inline_runs(
                    &text[i + 2..i + 2 + end_rel],
                    PdfFont::Bold,
                    base_color,
                    out,
                );
                i += 2 + end_rel + 2;
                continue;
            }
        }

        if b == b'*' || (b == b'_' && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())) {
            let delim_ch = if b == b'*' { '*' } else { '_' };
            if !text[i + 1..].starts_with([' ', '\t', delim_ch]) {
                if let Some(end_rel) = find_closing_single_delim(&text[i + 1..], b) {
                    let next_font = if base_font == PdfFont::Bold {
                        PdfFont::Bold
                    } else {
                        PdfFont::Italic
                    };
                    collect_pdf_inline_runs(
                        &text[i + 1..i + 1 + end_rel],
                        next_font,
                        base_color,
                        out,
                    );
                    i += 1 + end_rel + 1;
                    continue;
                }
            }
        }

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
            let body = text[body_start..body_start + body_len].trim_end_matches('/');
            if !body.is_empty()
                && !body.starts_with('/')
                && !body.chars().all(|c| c.is_ascii_digit())
            {
                let tag_str = format!("#{body}");
                push_pdf_run(out, &tag_str, PdfFont::Mono, PDF_ACCENT_TAG);
                i = body_start + body.len();
                continue;
            }
        }

        push_pdf_run(out, &text[i..i + 1], base_font, base_color);
        i += 1;
    }
}

fn wikilink_display_text(inner: &str) -> String {
    let (target_part, alias_part) = match inner.split_once('|') {
        Some((t, a)) => (t.trim(), Some(a.trim())),
        None => (inner.trim(), None),
    };
    if let Some(alias) = alias_part.filter(|a| !a.is_empty()) {
        return alias.to_string();
    }
    let (target, heading) = match target_part.split_once('#') {
        Some((t, h)) => (t.trim(), Some(h.trim())),
        None => (target_part, None),
    };
    if target.is_empty() {
        heading
            .filter(|h| !h.is_empty())
            .unwrap_or("section")
            .to_string()
    } else if let Some(h) = heading.filter(|h| !h.is_empty()) {
        format!("{target}#{h}")
    } else {
        target.to_string()
    }
}

fn inline_runs_to_plain_text(runs: &[PdfInlineRun]) -> String {
    let mut out = String::new();
    for r in runs {
        out.push_str(&r.text);
    }
    out
}

fn wrap_inline_runs(runs: &[PdfInlineRun], size: f32, max_width: f32) -> Vec<Vec<PdfInlineRun>> {
    let safe_max = max_width.max(24.0);
    let mut tokens: Vec<(String, PdfFont, [f32; 3], bool)> = Vec::new();

    for run in runs {
        let mut chars = run.text.char_indices().peekable();
        while let Some(&(start, ch)) = chars.peek() {
            if ch.is_whitespace() {
                while let Some(&(_, c)) = chars.peek() {
                    if !c.is_whitespace() {
                        break;
                    }
                    chars.next();
                }
                tokens.push((" ".to_string(), run.font, run.color, true));
            } else {
                let mut end = start + ch.len_utf8();
                chars.next();
                while let Some(&(idx, c)) = chars.peek() {
                    if c.is_whitespace() {
                        break;
                    }
                    end = idx + c.len_utf8();
                    chars.next();
                }
                tokens.push((run.text[start..end].to_string(), run.font, run.color, false));
            }
        }
    }

    let mut lines: Vec<Vec<PdfInlineRun>> = Vec::new();
    let mut cur_line: Vec<PdfInlineRun> = Vec::new();
    let mut cur_w = 0.0f32;

    for (tok, font, color, is_ws) in tokens {
        if is_ws && cur_line.is_empty() {
            continue;
        }
        let tok_w = pdf_str_width(&tok, font, size);
        if !cur_line.is_empty() && cur_w + tok_w > safe_max {
            if is_ws {
                lines.push(std::mem::take(&mut cur_line));
                cur_w = 0.0;
                continue;
            }
            while cur_line.last().is_some_and(|r| r.text.trim().is_empty()) {
                cur_line.pop();
            }
            lines.push(std::mem::take(&mut cur_line));
            cur_w = 0.0;
        }

        if !is_ws && tok_w > safe_max {
            let mut piece = String::new();
            for ch in tok.chars() {
                let mut next = piece.clone();
                next.push(ch);
                if !piece.is_empty() && pdf_str_width(&next, font, size) > safe_max {
                    push_pdf_run(&mut cur_line, &piece, font, color);
                    lines.push(std::mem::take(&mut cur_line));
                    cur_w = 0.0;
                    piece.clear();
                }
                piece.push(ch);
            }
            if !piece.is_empty() {
                cur_w += pdf_str_width(&piece, font, size);
                push_pdf_run(&mut cur_line, &piece, font, color);
            }
            continue;
        }

        cur_w += tok_w;
        push_pdf_run(&mut cur_line, &tok, font, color);
    }

    while cur_line.last().is_some_and(|r| r.text.trim().is_empty()) {
        cur_line.pop();
    }
    if !cur_line.is_empty() || lines.is_empty() {
        lines.push(cur_line);
    }
    lines
}

struct PdfBuilder {
    pages: Vec<Content>,
    current: Content,
    cursor_y: f32,
}

impl PdfBuilder {
    fn new() -> Self {
        Self {
            pages: Vec::new(),
            current: Content::new(),
            cursor_y: PDF_TOP_Y,
        }
    }

    fn new_page(&mut self) {
        let finished = std::mem::replace(&mut self.current, Content::new());
        self.pages.push(finished);
        self.cursor_y = PDF_TOP_Y;
    }

    fn ensure_space(&mut self, needed: f32) {
        if self.cursor_y - needed < PDF_BOTTOM_Y && self.cursor_y < PDF_TOP_Y - 1.0 {
            self.new_page();
        }
    }

    fn draw_text_at(
        &mut self,
        x: f32,
        y: f32,
        text: &str,
        font: PdfFont,
        size: f32,
        color: [f32; 3],
    ) {
        let bytes = sanitize_pdf_text(text);
        self.current.save_state();
        self.current.set_fill_rgb(color[0], color[1], color[2]);
        self.current.begin_text();
        self.current.set_font(font.resource_name(), size);
        self.current.next_line(x, y);
        self.current.show(Str(&bytes));
        self.current.end_text();
        self.current.restore_state();
    }

    fn draw_inline_line(&mut self, x: f32, y: f32, runs: &[PdfInlineRun], size: f32) {
        if runs.is_empty() {
            return;
        }
        let mut cur_x = x;
        for run in runs {
            let bytes = sanitize_pdf_text(&run.text);
            let w = pdf_bytes_width(&bytes, run.font, size);
            self.current.save_state();
            self.current
                .set_fill_rgb(run.color[0], run.color[1], run.color[2]);
            self.current.begin_text();
            self.current.set_font(run.font.resource_name(), size);
            self.current.next_line(cur_x, y);
            self.current.show(Str(&bytes));
            self.current.end_text();
            self.current.restore_state();
            cur_x += w;
        }
    }

    fn draw_hline(&mut self, x1: f32, x2: f32, y: f32, width: f32, color: [f32; 3]) {
        self.current.save_state();
        self.current.set_stroke_rgb(color[0], color[1], color[2]);
        self.current.set_line_width(width);
        self.current.move_to(x1, y);
        self.current.line_to(x2, y);
        self.current.stroke();
        self.current.restore_state();
    }

    fn draw_filled_rect(&mut self, x: f32, y: f32, w: f32, h: f32, fill: [f32; 3]) {
        self.current.save_state();
        self.current.set_fill_rgb(fill[0], fill[1], fill[2]);
        self.current.rect(x, y, w, h);
        self.current.fill_nonzero();
        self.current.restore_state();
    }

    fn draw_stroked_rect(&mut self, x: f32, y: f32, w: f32, h: f32, line_w: f32, stroke: [f32; 3]) {
        self.current.save_state();
        self.current.set_stroke_rgb(stroke[0], stroke[1], stroke[2]);
        self.current.set_line_width(line_w);
        self.current.rect(x, y, w, h);
        self.current.stroke();
        self.current.restore_state();
    }

    fn render_heading(&mut self, level: u8, text: &str) {
        let (size, leading, space_before, space_after) = match level {
            1 => (20.0, 25.0, 8.0, 10.0),
            2 => (15.5, 20.0, 10.0, 6.0),
            3 => (13.0, 17.5, 8.0, 4.0),
            4 => (11.5, 16.0, 6.0, 3.0),
            5 => (10.5, 15.0, 5.0, 3.0),
            _ => (10.0, 14.0, 4.0, 3.0),
        };
        if self.cursor_y < PDF_TOP_Y - 1.0 {
            self.cursor_y -= space_before;
        }
        let runs = parse_pdf_inline_runs(text, PdfFont::Bold, PDF_TEXT_PRIMARY);
        let plain = inline_runs_to_plain_text(&runs);
        let wrapped = wrap_plain_text(&plain, PdfFont::Bold, size, PDF_CONTENT_W);
        let needed = (wrapped.len() as f32) * leading + space_after + 16.0;
        self.ensure_space(needed);

        for line in wrapped {
            let baseline = self.cursor_y - size;
            self.draw_text_at(
                PDF_MARGIN_X,
                baseline,
                &line,
                PdfFont::Bold,
                size,
                PDF_TEXT_PRIMARY,
            );
            self.cursor_y -= leading;
        }
        if level == 1 {
            let rule_y = self.cursor_y - 2.0;
            self.draw_hline(
                PDF_MARGIN_X,
                PDF_MARGIN_X + PDF_CONTENT_W,
                rule_y,
                0.75,
                PDF_BORDER,
            );
            self.cursor_y -= 6.0;
        }
        self.cursor_y -= space_after;
    }

    fn render_paragraph(&mut self, text: &str) {
        let size = 10.5;
        let leading = 15.0;
        let runs = parse_pdf_inline_runs(text, PdfFont::Regular, PDF_TEXT_PRIMARY);
        let wrapped = wrap_inline_runs(&runs, size, PDF_CONTENT_W);
        for line in wrapped {
            self.ensure_space(leading);
            let baseline = self.cursor_y - size;
            self.draw_inline_line(PDF_MARGIN_X, baseline, &line, size);
            self.cursor_y -= leading;
        }
        self.cursor_y -= 6.0;
    }

    fn render_blockquote(&mut self, quote_lines: &[&str]) {
        let size = 10.0;
        let leading = 14.5;
        let pad_x = 12.0;
        let pad_y = 6.0;
        let text_w = PDF_CONTENT_W - pad_x - 8.0;

        let mut all_wrapped: Vec<Vec<PdfInlineRun>> = Vec::new();
        for qline in quote_lines {
            if qline.trim().is_empty() {
                all_wrapped.push(Vec::new());
                continue;
            }
            let runs = parse_pdf_inline_runs(qline, PdfFont::Italic, PDF_TEXT_SECONDARY);
            all_wrapped.extend(wrap_inline_runs(&runs, size, text_w));
        }
        if all_wrapped.is_empty() {
            return;
        }

        let total_h = (all_wrapped.len() as f32) * leading + pad_y * 2.0;
        if total_h <= PDF_TOP_Y - PDF_BOTTOM_Y {
            self.ensure_space(total_h);
        }

        let mut idx = 0usize;
        while idx < all_wrapped.len() {
            let avail_lines = ((self.cursor_y - PDF_BOTTOM_Y - pad_y * 2.0) / leading)
                .floor()
                .max(0.0) as usize;
            if avail_lines == 0 {
                self.new_page();
                continue;
            }
            let end = (idx + avail_lines).min(all_wrapped.len());
            let chunk = &all_wrapped[idx..end];
            let box_h = (chunk.len() as f32) * leading + pad_y * 2.0;
            let box_bottom = self.cursor_y - box_h;

            self.draw_filled_rect(PDF_MARGIN_X, box_bottom, PDF_CONTENT_W, box_h, PDF_QUOTE_BG);
            self.draw_filled_rect(PDF_MARGIN_X, box_bottom, 3.0, box_h, PDF_ACCENT_PRIMARY);

            let mut line_top = self.cursor_y - pad_y;
            for line in chunk {
                let baseline = line_top - size;
                self.draw_inline_line(PDF_MARGIN_X + pad_x, baseline, line, size);
                line_top -= leading;
            }
            self.cursor_y = box_bottom - 4.0;
            idx = end;
            if idx < all_wrapped.len() {
                self.new_page();
            }
        }
        self.cursor_y -= 4.0;
    }

    fn render_code_block(&mut self, code: &str) {
        let size = 8.5;
        let leading = 12.0;
        let pad_x = 10.0;
        let pad_y = 7.0;
        let inner_w = PDF_CONTENT_W - 2.0 * pad_x;

        let mut wrapped_lines = Vec::new();
        for raw_line in code.split('\n') {
            wrapped_lines.extend(wrap_monospace_preserve_indent(
                raw_line.trim_end_matches('\r'),
                size,
                inner_w,
            ));
        }
        if wrapped_lines.is_empty() {
            wrapped_lines.push(String::new());
        }

        let total_h = (wrapped_lines.len() as f32) * leading + pad_y * 2.0;
        if total_h <= PDF_TOP_Y - PDF_BOTTOM_Y {
            self.ensure_space(total_h);
        }

        let mut idx = 0usize;
        while idx < wrapped_lines.len() {
            let avail_lines = ((self.cursor_y - PDF_BOTTOM_Y - pad_y * 2.0) / leading)
                .floor()
                .max(0.0) as usize;
            if avail_lines == 0 {
                self.new_page();
                continue;
            }
            let end = (idx + avail_lines).min(wrapped_lines.len());
            let chunk = &wrapped_lines[idx..end];
            let box_h = (chunk.len() as f32) * leading + pad_y * 2.0;
            let box_bottom = self.cursor_y - box_h;

            self.draw_filled_rect(PDF_MARGIN_X, box_bottom, PDF_CONTENT_W, box_h, PDF_SURFACE);
            self.draw_stroked_rect(
                PDF_MARGIN_X,
                box_bottom,
                PDF_CONTENT_W,
                box_h,
                0.5,
                PDF_BORDER,
            );

            let mut line_top = self.cursor_y - pad_y;
            for line in chunk {
                let baseline = line_top - size;
                self.draw_text_at(
                    PDF_MARGIN_X + pad_x,
                    baseline,
                    line,
                    PdfFont::Mono,
                    size,
                    PDF_TEXT_PRIMARY,
                );
                line_top -= leading;
            }
            self.cursor_y = box_bottom - 4.0;
            idx = end;
            if idx < wrapped_lines.len() {
                self.new_page();
            }
        }
        self.cursor_y -= 4.0;
    }

    fn render_list_item(&mut self, marker: &str, checkbox: Option<bool>, text: &str) {
        let size = 10.5;
        let leading = 14.5;
        let indent = 16.0;
        let runs = parse_pdf_inline_runs(text, PdfFont::Regular, PDF_TEXT_PRIMARY);
        let wrapped = wrap_inline_runs(&runs, size, PDF_CONTENT_W - indent);

        for (idx, line) in wrapped.iter().enumerate() {
            self.ensure_space(leading);
            let baseline = self.cursor_y - size;
            if idx == 0 {
                if let Some(checked) = checkbox {
                    let box_x = PDF_MARGIN_X + 2.0;
                    let box_y = baseline + 0.5;
                    let box_sz = 8.0;
                    self.draw_stroked_rect(box_x, box_y, box_sz, box_sz, 0.75, PDF_ACCENT_PRIMARY);
                    if checked {
                        self.current.save_state();
                        self.current.set_stroke_rgb(
                            PDF_ACCENT_PRIMARY[0],
                            PDF_ACCENT_PRIMARY[1],
                            PDF_ACCENT_PRIMARY[2],
                        );
                        self.current.set_line_width(1.1);
                        self.current.move_to(box_x + 1.5, box_y + 4.0);
                        self.current.line_to(box_x + 3.5, box_y + 1.8);
                        self.current.line_to(box_x + 6.5, box_y + 6.5);
                        self.current.stroke();
                        self.current.restore_state();
                    }
                } else {
                    self.draw_text_at(
                        PDF_MARGIN_X + 2.0,
                        baseline,
                        marker,
                        PdfFont::Bold,
                        size,
                        PDF_TEXT_SECONDARY,
                    );
                }
            }
            self.draw_inline_line(PDF_MARGIN_X + indent, baseline, line, size);
            self.cursor_y -= leading;
        }
        self.cursor_y -= 2.0;
    }

    fn render_table(&mut self, table: &MarkdownTable) {
        let col_count = table.headers.len();
        if col_count == 0 {
            return;
        }
        let font_size = 9.0;
        let line_h = 12.5;
        let pad_x = 6.0;
        let pad_y = 5.0;

        let col_widths = compute_pdf_table_widths(table, font_size, pad_x, PDF_CONTENT_W);

        let header_wrapped: Vec<Vec<String>> = table
            .headers
            .iter()
            .enumerate()
            .map(|(c, h)| {
                let runs = parse_pdf_inline_runs(h, PdfFont::Bold, PDF_TEXT_PRIMARY);
                let plain = inline_runs_to_plain_text(&runs);
                wrap_plain_text(
                    &plain,
                    PdfFont::Bold,
                    font_size,
                    (col_widths[c] - 2.0 * pad_x).max(16.0),
                )
            })
            .collect();
        let header_lines = header_wrapped
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or(1)
            .max(1);
        let header_h = (header_lines as f32) * line_h + 2.0 * pad_y;

        let row_wrapped: Vec<(Vec<Vec<String>>, f32)> = table
            .rows
            .iter()
            .map(|row| {
                let cells: Vec<Vec<String>> = (0..col_count)
                    .map(|c| {
                        let cell_text = row.get(c).map_or("", String::as_str);
                        let runs =
                            parse_pdf_inline_runs(cell_text, PdfFont::Regular, PDF_TEXT_PRIMARY);
                        let plain = inline_runs_to_plain_text(&runs);
                        wrap_plain_text(
                            &plain,
                            PdfFont::Regular,
                            font_size,
                            (col_widths[c] - 2.0 * pad_x).max(16.0),
                        )
                    })
                    .collect();
                let max_lines = cells.iter().map(Vec::len).max().unwrap_or(1).max(1);
                let row_h = (max_lines as f32) * line_h + 2.0 * pad_y;
                (cells, row_h)
            })
            .collect();

        let first_row_h = row_wrapped.first().map_or(0.0, |(_, h)| *h);
        self.ensure_space(header_h + first_row_h);
        self.draw_table_row(
            &header_wrapped,
            &col_widths,
            &table.alignments,
            header_h,
            font_size,
            line_h,
            pad_x,
            pad_y,
            PdfFont::Bold,
            Some(PDF_HEADER_BG),
        );

        for (r_idx, (cells, row_h)) in row_wrapped.iter().enumerate() {
            if self.cursor_y - *row_h < PDF_BOTTOM_Y && self.cursor_y < PDF_TOP_Y - 1.0 {
                self.new_page();
                self.draw_table_row(
                    &header_wrapped,
                    &col_widths,
                    &table.alignments,
                    header_h,
                    font_size,
                    line_h,
                    pad_x,
                    pad_y,
                    PdfFont::Bold,
                    Some(PDF_HEADER_BG),
                );
            }
            let bg = if r_idx % 2 == 1 {
                Some(PDF_QUOTE_BG)
            } else {
                None
            };
            self.draw_table_row(
                cells,
                &col_widths,
                &table.alignments,
                *row_h,
                font_size,
                line_h,
                pad_x,
                pad_y,
                PdfFont::Regular,
                bg,
            );
        }
        self.cursor_y -= 8.0;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_table_row(
        &mut self,
        cells: &[Vec<String>],
        col_widths: &[f32],
        alignments: &[ColumnAlign],
        row_h: f32,
        font_size: f32,
        line_h: f32,
        pad_x: f32,
        pad_y: f32,
        font: PdfFont,
        bg: Option<[f32; 3]>,
    ) {
        let row_bottom = self.cursor_y - row_h;
        if let Some(fill) = bg {
            self.draw_filled_rect(PDF_MARGIN_X, row_bottom, PDF_CONTENT_W, row_h, fill);
        }

        let mut x = PDF_MARGIN_X;
        for (c, &w) in col_widths.iter().enumerate() {
            self.draw_stroked_rect(x, row_bottom, w, row_h, 0.5, PDF_BORDER);
            let align = alignments.get(c).copied().unwrap_or(ColumnAlign::None);
            if let Some(lines) = cells.get(c) {
                let mut line_top = self.cursor_y - pad_y;
                for line in lines {
                    let baseline = line_top - font_size;
                    let text_w = pdf_str_width(line, font, font_size);
                    let inner_w = (w - 2.0 * pad_x).max(0.0);
                    let text_x = match align {
                        ColumnAlign::Center => x + pad_x + ((inner_w - text_w) * 0.5).max(0.0),
                        ColumnAlign::Right => x + pad_x + (inner_w - text_w).max(0.0),
                        ColumnAlign::Left | ColumnAlign::None => x + pad_x,
                    };
                    self.draw_text_at(text_x, baseline, line, font, font_size, PDF_TEXT_PRIMARY);
                    line_top -= line_h;
                }
            }
            x += w;
        }
        self.cursor_y = row_bottom;
    }

    fn finish(mut self, title: &str) -> Vec<u8> {
        self.pages.push(self.current);
        let total_pages = self.pages.len().max(1);

        let footer_size = 8.5;
        let max_title_w = PDF_CONTENT_W - 110.0;
        let clipped_title =
            truncate_pdf_to_width(title, PdfFont::Regular, footer_size, max_title_w);

        for (idx, page) in self.pages.iter_mut().enumerate() {
            let page_num = idx + 1;
            let footer_label = format!("Page {page_num} of {total_pages}");
            let label_w = pdf_str_width(&footer_label, PdfFont::Regular, footer_size);

            page.save_state();
            page.set_stroke_rgb(PDF_BORDER[0], PDF_BORDER[1], PDF_BORDER[2]);
            page.set_line_width(0.5);
            page.move_to(PDF_MARGIN_X, 46.0);
            page.line_to(PDF_MARGIN_X + PDF_CONTENT_W, 46.0);
            page.stroke();

            page.set_fill_rgb(PDF_TEXT_MUTED[0], PDF_TEXT_MUTED[1], PDF_TEXT_MUTED[2]);
            let title_bytes = sanitize_pdf_text(&clipped_title);
            page.begin_text();
            page.set_font(PdfFont::Regular.resource_name(), footer_size);
            page.next_line(PDF_MARGIN_X, 32.0);
            page.show(Str(&title_bytes));
            page.end_text();

            let label_bytes = sanitize_pdf_text(&footer_label);
            page.begin_text();
            page.set_font(PdfFont::Regular.resource_name(), footer_size);
            page.next_line(PDF_PAGE_W - PDF_MARGIN_X - label_w, 32.0);
            page.show(Str(&label_bytes));
            page.end_text();
            page.restore_state();
        }

        let catalog_id = Ref::new(1);
        let page_tree_id = Ref::new(2);
        let font1_id = Ref::new(3);
        let font2_id = Ref::new(4);
        let font3_id = Ref::new(5);
        let font4_id = Ref::new(6);

        let mut next_ref = 7i32;
        let mut page_ids = Vec::with_capacity(self.pages.len());
        let mut content_ids = Vec::with_capacity(self.pages.len());
        for _ in &self.pages {
            page_ids.push(Ref::new(next_ref));
            next_ref += 1;
            content_ids.push(Ref::new(next_ref));
            next_ref += 1;
        }

        let mut pdf = Pdf::new();
        pdf.catalog(catalog_id).pages(page_tree_id);
        pdf.pages(page_tree_id)
            .kids(page_ids.iter().copied())
            .count(page_ids.len() as i32);

        pdf.type1_font(font1_id)
            .base_font(Name(b"Helvetica"))
            .encoding_predefined(Name(b"WinAnsiEncoding"));
        pdf.type1_font(font2_id)
            .base_font(Name(b"Helvetica-Bold"))
            .encoding_predefined(Name(b"WinAnsiEncoding"));
        pdf.type1_font(font3_id)
            .base_font(Name(b"Courier"))
            .encoding_predefined(Name(b"WinAnsiEncoding"));
        pdf.type1_font(font4_id)
            .base_font(Name(b"Helvetica-Oblique"))
            .encoding_predefined(Name(b"WinAnsiEncoding"));

        for (idx, content) in self.pages.into_iter().enumerate() {
            let page_id = page_ids[idx];
            let content_id = content_ids[idx];
            let mut page = pdf.page(page_id);
            page.parent(page_tree_id);
            page.media_box(Rect::new(0.0, 0.0, PDF_PAGE_W, PDF_PAGE_H));
            page.contents(content_id);
            let mut resources = page.resources();
            let mut fonts = resources.fonts();
            fonts.pair(Name(b"F1"), font1_id);
            fonts.pair(Name(b"F2"), font2_id);
            fonts.pair(Name(b"F3"), font3_id);
            fonts.pair(Name(b"F4"), font4_id);
            fonts.finish();
            resources.finish();
            page.finish();

            let stream_buf = content.finish();
            pdf.stream(content_id, stream_buf.as_slice());
        }

        pdf.finish()
    }
}

fn truncate_pdf_to_width(text: &str, font: PdfFont, size: f32, max_w: f32) -> String {
    if pdf_str_width(text, font, size) <= max_w {
        return text.to_string();
    }
    let ellipsis = "...";
    let ellipsis_w = pdf_str_width(ellipsis, font, size);
    let mut out = String::new();
    for ch in text.chars() {
        let mut next = out.clone();
        next.push(ch);
        if pdf_str_width(&next, font, size) + ellipsis_w > max_w {
            break;
        }
        out.push(ch);
    }
    out.push_str(ellipsis);
    out
}

fn compute_pdf_table_widths(
    table: &MarkdownTable,
    font_size: f32,
    pad_x: f32,
    total_w: f32,
) -> Vec<f32> {
    let cols = table.headers.len().max(1);
    let min_col_w = (total_w / cols as f32).min(42.0);
    let mut desired = vec![min_col_w; cols];

    for (c, h) in table.headers.iter().enumerate() {
        let runs = parse_pdf_inline_runs(h, PdfFont::Bold, PDF_TEXT_PRIMARY);
        let plain = inline_runs_to_plain_text(&runs);
        let w = pdf_str_width(&plain, PdfFont::Bold, font_size) + 2.0 * pad_x + 4.0;
        desired[c] = desired[c].max(w);
    }
    for row in &table.rows {
        for (c, cell) in row.iter().enumerate() {
            if c < cols {
                let runs = parse_pdf_inline_runs(cell, PdfFont::Regular, PDF_TEXT_PRIMARY);
                let plain = inline_runs_to_plain_text(&runs);
                let w = pdf_str_width(&plain, PdfFont::Regular, font_size) + 2.0 * pad_x + 4.0;
                desired[c] = desired[c].max(w.min(total_w * 0.55));
            }
        }
    }

    let sum: f32 = desired.iter().sum();
    if sum <= total_w {
        let extra = (total_w - sum) / cols as f32;
        return desired.into_iter().map(|w| w + extra).collect();
    }

    let scale = total_w / sum;
    desired
        .into_iter()
        .map(|w| (w * scale).max(min_col_w * 0.8))
        .collect()
}

fn export_pdf(title: &str, markdown: &str) -> Vec<u8> {
    let parsed = parse_markdown(markdown);
    let body_start = parsed.frontmatter.as_ref().map_or(0, |fm| fm.span.end);
    let body = markdown.get(body_start..).unwrap_or(markdown);

    let effective_title = if title.trim().is_empty() {
        "NoteF Export"
    } else {
        title.trim()
    };

    let mut builder = PdfBuilder::new();

    if let Some(fm) = &parsed.frontmatter {
        if !fm.tags.is_empty() {
            let tag_line: String = fm
                .tags
                .iter()
                .map(|t| format!("#{}", t.trim_start_matches('#')))
                .collect::<Vec<_>>()
                .join("  ");
            builder.render_paragraph(&tag_line);
        }
    }

    let lines: Vec<&str> = body.lines().collect();
    let tables = parse_tables(body);
    let mut table_idx = 0usize;
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        let line_1_based = (i + 1) as u32;

        if let Some((fc, flen, _lang)) = parse_fence_start(trimmed) {
            i += 1;
            let mut code = String::new();
            while i < lines.len() {
                let candidate = lines[i].trim_start();
                if is_fence_end(candidate, fc, flen) {
                    i += 1;
                    break;
                }
                if !code.is_empty() {
                    code.push('\n');
                }
                code.push_str(lines[i]);
                i += 1;
            }
            builder.render_code_block(&code);
            continue;
        }

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        if let Some(table) = matching_table_at_line(&tables, &mut table_idx, line_1_based) {
            builder.render_table(table);
            i = (table.end_line as usize).max(i + 1);
            table_idx += 1;
            continue;
        }

        if is_horizontal_rule(trimmed) {
            builder.ensure_space(12.0);
            let y = builder.cursor_y - 5.0;
            builder.draw_hline(
                PDF_MARGIN_X,
                PDF_MARGIN_X + PDF_CONTENT_W,
                y,
                0.75,
                PDF_BORDER,
            );
            builder.cursor_y -= 12.0;
            i += 1;
            continue;
        }

        if let Some((level, heading_text)) = parse_atx_heading(trimmed) {
            builder.render_heading(level, heading_text);
            i += 1;
            continue;
        }

        if trimmed.starts_with('>') {
            let mut quote_lines = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim_start();
                if let Some(rest) = t.strip_prefix('>') {
                    quote_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
                    i += 1;
                } else {
                    break;
                }
            }
            builder.render_blockquote(&quote_lines);
            continue;
        }

        if let Some((kind, _)) = parse_list_item(trimmed) {
            let mut ord_num = 1usize;
            while i < lines.len() {
                let t = lines[i].trim_start();
                let Some((item_kind, item_text)) = parse_list_item(t) else {
                    break;
                };
                if item_kind != kind {
                    break;
                }
                if let Some(rest) = item_text.strip_prefix("[ ] ") {
                    builder.render_list_item("", Some(false), rest);
                } else if let Some(rest) = item_text
                    .strip_prefix("[x] ")
                    .or_else(|| item_text.strip_prefix("[X] "))
                {
                    builder.render_list_item("", Some(true), rest);
                } else {
                    let marker = match kind {
                        ListKind::Unordered => "\u{2022}".to_string(),
                        ListKind::Ordered => format!("{ord_num}."),
                    };
                    builder.render_list_item(&marker, None, item_text);
                }
                ord_num += 1;
                i += 1;
            }
            builder.cursor_y -= 4.0;
            continue;
        }

        let mut para = Vec::new();
        while i < lines.len() {
            let t = lines[i].trim_start();
            let next_line_1_based = (i + 1) as u32;
            if t.is_empty()
                || parse_fence_start(t).is_some()
                || peek_table_at_line(&tables, table_idx, next_line_1_based)
                || is_horizontal_rule(t)
                || parse_atx_heading(t).is_some()
                || t.starts_with('>')
                || parse_list_item(t).is_some()
            {
                break;
            }
            para.push(lines[i].trim());
            i += 1;
        }
        if !para.is_empty() {
            let joined = para.join(" ");
            builder.render_paragraph(&joined);
        }
    }

    builder.finish(effective_title)
}

const DARK_EXPORT_CSS: &str = r#"
:root {
  color-scheme: dark;
  --bg-canvas: #0B0D12;
  --bg-panel: #11141B;
  --bg-elevated: #181C26;
  --border-hairline: #242A38;
  --text-primary: #E6EAF2;
  --text-secondary: #94A3B8;
  --accent-primary: #6366F1;
  --accent-link: #38BDF8;
  --accent-tag: #34D399;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  padding: 40px 20px;
  background: var(--bg-canvas);
  color: var(--text-primary);
  font-family: Inter, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
  font-size: 15px;
  line-height: 1.65;
}
.notef-doc {
  max-width: 760px;
  margin: 0 auto;
  background: var(--bg-panel);
  border: 1px solid var(--border-hairline);
  border-radius: 8px;
  padding: 36px 42px;
}
h1, h2, h3, h4, h5, h6 {
  color: var(--text-primary);
  line-height: 1.3;
  margin-top: 1.5em;
  margin-bottom: 0.5em;
}
h1 { font-size: 28px; border-bottom: 1px solid var(--border-hairline); padding-bottom: 8px; margin-top: 0; }
h2 { font-size: 20px; }
a, .wikilink {
  color: var(--accent-link);
  text-decoration: underline;
  text-underline-offset: 3px;
}
.tag {
  display: inline-block;
  font-family: "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
  font-size: 12px;
  color: var(--accent-tag);
  background: rgba(52, 211, 153, 0.12);
  border: 1px solid rgba(52, 211, 153, 0.28);
  border-radius: 999px;
  padding: 1px 8px;
  margin-right: 6px;
}
.fm-tags { margin-bottom: 18px; }
code {
  font-family: "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
  font-size: 13px;
  background: var(--bg-elevated);
  border: 1px solid var(--border-hairline);
  border-radius: 4px;
  padding: 1px 5px;
}
pre {
  background: var(--bg-canvas);
  border: 1px solid var(--border-hairline);
  border-radius: 6px;
  padding: 14px 16px;
  overflow-x: auto;
}
pre code {
  background: transparent;
  border: none;
  padding: 0;
}
blockquote {
  margin: 1em 0;
  padding: 6px 16px;
  border-left: 3px solid var(--accent-primary);
  background: var(--bg-elevated);
  color: var(--text-secondary);
  border-radius: 0 4px 4px 0;
}
hr {
  border: none;
  border-top: 1px solid var(--border-hairline);
  margin: 24px 0;
}
ul, ol { padding-left: 24px; }
li.task { list-style: none; margin-left: -18px; }
img { max-width: 100%; border-radius: 6px; border: 1px solid var(--border-hairline); }
table { width: 100%; border-collapse: collapse; margin: 1.2em 0; font-size: 14px; }
th, td { border: 1px solid var(--border-hairline); padding: 8px 12px; text-align: left; vertical-align: top; }
thead th { background: var(--bg-elevated); font-weight: 600; color: var(--text-primary); }
tbody tr:nth-child(even) { background: rgba(255, 255, 255, 0.02); }
"#;

const PRINT_LIGHT_EXPORT_CSS: &str = r#"
:root {
  color-scheme: light;
  --bg-page: #FFFFFF;
  --bg-surface: #F8FAFC;
  --border-line: #E2E8F0;
  --text-primary: #0F172A;
  --text-secondary: #475569;
  --accent-primary: #4F46E5;
  --accent-link: #0284C7;
  --accent-tag: #059669;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  padding: 36px 20px;
  background: #F1F5F9;
  color: var(--text-primary);
  font-family: Inter, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
  font-size: 15px;
  line-height: 1.65;
}
.notef-doc {
  max-width: 760px;
  margin: 0 auto;
  background: var(--bg-page);
  border: 1px solid var(--border-line);
  border-radius: 6px;
  padding: 40px 48px;
}
h1, h2, h3, h4, h5, h6 {
  color: var(--text-primary);
  line-height: 1.3;
  margin-top: 1.4em;
  margin-bottom: 0.45em;
}
h1 { font-size: 26px; border-bottom: 1px solid var(--border-line); padding-bottom: 8px; margin-top: 0; }
h2 { font-size: 20px; }
a, .wikilink {
  color: var(--accent-link);
  text-decoration: underline;
  text-underline-offset: 3px;
}
.tag {
  display: inline-block;
  font-family: "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
  font-size: 12px;
  color: var(--accent-tag);
  background: #ECFDF5;
  border: 1px solid #A7F3D0;
  border-radius: 999px;
  padding: 1px 8px;
  margin-right: 6px;
}
.fm-tags { margin-bottom: 18px; }
code {
  font-family: "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
  font-size: 13px;
  background: var(--bg-surface);
  border: 1px solid var(--border-line);
  border-radius: 4px;
  padding: 1px 5px;
}
pre {
  background: var(--bg-surface);
  border: 1px solid var(--border-line);
  border-radius: 6px;
  padding: 14px 16px;
  overflow-x: auto;
}
pre code { background: transparent; border: none; padding: 0; }
blockquote {
  margin: 1em 0;
  padding: 6px 16px;
  border-left: 3px solid var(--accent-primary);
  background: var(--bg-surface);
  color: var(--text-secondary);
}
hr { border: none; border-top: 1px solid var(--border-line); margin: 24px 0; }
ul, ol { padding-left: 24px; }
li.task { list-style: none; margin-left: -18px; }
img { max-width: 100%; }
table { width: 100%; border-collapse: collapse; margin: 1.2em 0; font-size: 14px; }
th, td { border: 1px solid var(--border-line); padding: 8px 12px; text-align: left; vertical-align: top; }
thead th { background: var(--bg-surface); font-weight: 600; color: var(--text-primary); }
tbody tr:nth-child(even) { background: rgba(15, 23, 42, 0.02); }
@media print {
  @page { margin: 1.8cm; }
  body { background: #FFFFFF; padding: 0; font-size: 11pt; }
  .notef-doc { border: none; padding: 0; max-width: none; }
  pre, blockquote, img { break-inside: avoid; }
  table { break-inside: auto; }
  tr { break-inside: avoid; }
  thead { display: table-header-group; }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_markdown_rewrites_wikilinks_outside_code_and_frontmatter() {
        let src = "---\ntitle: \"[[ignore-fm]]\"\n---\n# Title\nSee [[My Note#Section One|Custom Alias]], [[already.md]], [[#Local Heading]], and ![[diagram.png]].\nKeep `[[inline-code]]` and \\[[escaped]] intact.\n```\n[[fenced-code]]\n```\n";
        let out = export_note("Title", src, ExportFormat::PortableMarkdown);

        assert!(out.contains("title: \"[[ignore-fm]]\""));
        assert!(out.contains("[Custom Alias](My%20Note.md#Section%20One)"));
        assert!(out.contains("[already.md](already.md)"));
        assert!(!out.contains("already.md.md"));
        assert!(out.contains("[Local Heading](#Local%20Heading)"));
        assert!(out.contains("![diagram.png](diagram.png)"));
        assert!(!out.contains("diagram.png.md"));
        assert!(out.contains("`[[inline-code]]`"));
        assert!(out.contains("\\[[escaped]]"));
        assert!(out.contains("[[fenced-code]]"));
    }

    #[test]
    fn html_export_escapes_xss_and_blocks_dangerous_uri_schemes() {
        let malicious_title = "<script>alert('xss')</script> & \"quotes\"";
        let md = "# Heading <img src=x onerror=alert(1)>\n\n\
            Text with **bold**, *italic*, ~~strike~~, `<code>` and #rust.\n\n\
            [bad js](javascript:alert(1)) [bad data](data:text/html,<script>alert(1)</script>) [bad vb](vbscript:msgbox(1)) [obfuscated](java\tscript:alert(1))\n\n\
            [safe](https://example.com?a=1&b=2) and [[linked-note|Alias <b/>]]\n\n\
            > Quote <script>evil()</script>\n\n\
            - Item 1\n- [x] Done\n\n\
            ```html\n<script>in_code()</script>\n```\n";

        let dark = export_note(malicious_title, md, ExportFormat::HtmlDark);
        assert!(dark.contains("<title>&lt;script&gt;alert(&#39;xss&#39;)&lt;/script&gt; &amp; &quot;quotes&quot;</title>"));
        assert!(!dark.contains("<script>"));
        assert!(!dark.contains("<img src=x onerror="));
        assert!(!dark.contains("javascript:"));
        assert!(!dark.contains("data:text/html"));
        assert!(!dark.contains("vbscript:"));
        assert!(dark.contains("href=\"https://example.com?a=1&amp;b=2\""));
        assert!(dark.contains("<strong>bold</strong>"));
        assert!(dark.contains("<em>italic</em>"));
        assert!(dark.contains("<del>strike</del>"));
        assert!(dark.contains("<code>&lt;code&gt;</code>"));
        assert!(dark.contains("<span class=\"tag\">#rust</span>"));
        assert!(dark.contains("#0B0D12"));
        assert!(dark.contains("#6366F1"));

        let light = export_note("Clean Title", md, ExportFormat::HtmlPrintLight);
        assert!(light.contains("@media print"));
        assert!(!light.contains("<script>"));
    }

    #[test]
    fn export_format_helpers_produce_expected_filenames() {
        assert_eq!(
            ExportFormat::HtmlDark.default_filename("readme"),
            "readme.html"
        );
        assert_eq!(
            ExportFormat::HtmlPrintLight.default_filename(" "),
            "note.html"
        );
        assert_eq!(
            ExportFormat::PortableMarkdown.default_filename("notes"),
            "notes.md"
        );
        assert_eq!(ExportFormat::Pdf.default_filename("report"), "report.pdf");
    }

    #[test]
    fn html_export_renders_gfm_tables_with_alignment_and_xss_protection() {
        let md = concat!(
            "Intro paragraph\n",
            "| Feature | Status | Link |\n",
            "| :--- | :---: | ---: |\n",
            "| **Bold** | `ok` | [xss](javascript:alert(1)) <script>evil()</script> |\n",
            "| [[NoteA|Alias]] | #tag | [safe](https://example.com) |\n"
        );
        let html = export_note("Table Note", md, ExportFormat::HtmlDark);
        assert!(html.contains("<p>Intro paragraph</p>"));
        assert!(html.contains("<table>"));
        assert!(html.contains("<th style=\"text-align: left\">Feature</th>"));
        assert!(html.contains("<th style=\"text-align: center\">Status</th>"));
        assert!(html.contains("<th style=\"text-align: right\">Link</th>"));
        assert!(html.contains("<strong>Bold</strong>"));
        assert!(html.contains("<code>ok</code>"));
        assert!(!html.contains("javascript:"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;evil()&lt;/script&gt;"));
        assert!(html.contains("<span class=\"wikilink\">Alias</span>"));
        assert!(html.contains("<span class=\"tag\">#tag</span>"));
        assert!(html.contains("href=\"https://example.com\""));
    }

    #[test]
    fn pdf_export_builds_valid_multipage_document_with_tables_and_winansi_sanitization() {
        let sanitized = sanitize_pdf_text("Hello — world ‘test’ • … 日本語 🚀 café");
        assert!(sanitized.contains(&0x97)); // em-dash
        assert!(sanitized.contains(&0x91)); // left single quote
        assert!(sanitized.contains(&0x95)); // bullet
        assert!(sanitized.contains(&0x85)); // ellipsis
        assert!(sanitized.contains(&0xE9)); // é in Latin-1
        assert!(sanitized.contains(&b'?')); // unsupported Unicode fallback

        let mut md = String::from(
            "---\ntags: [rust, pdf]\n---\n# Architecture Overview\n\n\
             Paragraph with **bold**, *italic*, `inline`, [[wikilink|display]], and #rust.\n\n\
             > Quote line with — em-dash and [link](https://example.com)\n\n\
             - Bullet one\n- [x] Task done\n- [ ] Task open\n1. Ordered one\n\n\
             ```rust\nfn main() { println!(\"hello\"); }\n```\n\n\
             ---\n\n\
             | Col A | Col B | Col C |\n\
             | :--- | :---: | ---: |\n",
        );
        for row in 0..55 {
            md.push_str(&format!(
                "| Row {row} | Center {row} with enough text to wrap cleanly | {row}.00 |\n"
            ));
        }

        let bytes = export_note_bytes("Architecture — Spec", &md, ExportFormat::Pdf);
        assert!(bytes.starts_with(b"%PDF-1.7"));
        let lossy = String::from_utf8_lossy(&bytes);
        assert!(lossy.contains("%%EOF"));
        assert!(lossy.contains("/BaseFont /Helvetica-Bold"));
        assert!(lossy.contains("/Encoding /WinAnsiEncoding"));
        assert!(lossy.contains("Page 1 of "));
        assert!(lossy.contains("Page 2 of "));
    }

    #[test]
    fn multibyte_utf8_stems_and_escaped_wikilinks_export_cleanly() {
        let md = "Links: [[日a]] and [[éab]] and \\[[escaped]] and \\![[escaped_embed]] and \\\\[[real]].";
        let portable = export_note("日a", md, ExportFormat::PortableMarkdown);
        assert!(portable.contains("[日a](日a.md)"));
        assert!(portable.contains("[éab](éab.md)"));
        assert!(portable.contains("\\[[escaped]]"));

        let html = export_note("日a", md, ExportFormat::HtmlDark);
        assert!(html.contains("<span class=\"wikilink\">日a</span>"));
        assert!(html.contains("<span class=\"wikilink\">éab</span>"));
        assert!(html.contains("and [[escaped]] and ![[escaped_embed]]"));
        assert!(!html.contains(">escaped<"));
        assert!(!html.contains(">escaped_embed<"));
        assert!(html.contains("\\<span class=\"wikilink\">real</span>"));
    }
}
