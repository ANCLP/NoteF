//! Pure-Rust Markdown note exporter (`HtmlDark`, `HtmlPrintLight`, `PortableMarkdown`).
//!
//! Converts NoteF Markdown notes—including `[[wikilinks]]`, `#tags`, frontmatter,
//! headings, lists, blockquotes, and fenced/inline code—into self-contained HTML5
//! documents or portable CommonMark Markdown without any external dependencies.

use std::collections::HashMap;
use std::fmt::Write as _;

use notef_core::parse_markdown;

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
}

impl ExportFormat {
    /// Returns all supported export formats in display order.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[Self::HtmlDark, Self::HtmlPrintLight, Self::PortableMarkdown]
    }

    /// Returns the default file extension (without leading dot) for this format.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::HtmlDark | Self::HtmlPrintLight => "html",
            Self::PortableMarkdown => "md",
        }
    }

    /// Returns a human-readable UI label for this export format.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::HtmlDark => "HTML (Dark NoteF Theme)",
            Self::HtmlPrintLight => "HTML (Print / Light)",
            Self::PortableMarkdown => "Portable Markdown (.md)",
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
    let mut i = 0usize;
    let mut slug_counts: HashMap<String, usize> = HashMap::new();

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();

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

        // 3. Horizontal rule
        if is_horizontal_rule(trimmed) {
            out.push_str("<hr>\n");
            i += 1;
            continue;
        }

        // 4. ATX Heading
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

        // 5. Blockquote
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

        // 6. List (unordered or ordered)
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

        // 7. Paragraph
        let mut para = Vec::new();
        while i < lines.len() {
            let t = lines[i].trim_start();
            if t.is_empty()
                || parse_fence_start(t).is_some()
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
@media print {
  @page { margin: 1.8cm; }
  body { background: #FFFFFF; padding: 0; font-size: 11pt; }
  .notef-doc { border: none; padding: 0; max-width: none; }
  pre, blockquote, img { break-inside: avoid; }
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
