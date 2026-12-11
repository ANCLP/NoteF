//! Single-pass, zero-copy slice-based Markdown, frontmatter, wikilink, and tag parser.

use std::ops::Range;

/// Complete parsed representation of a Markdown note borrowing directly from the input text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedNote<'a> {
    /// Optional YAML frontmatter block found at the top of the document.
    pub frontmatter: Option<Frontmatter<'a>>,
    /// ATX headings (`#` through `######`) outside fenced code blocks.
    pub headings: Vec<Heading<'a>>,
    /// Wikilinks (`[[...]]`) and embeds (`![[...]]`) outside code spans/blocks.
    pub wikilinks: Vec<WikiLink<'a>>,
    /// Inline `#tags` outside headings, links, URLs, and code spans/blocks.
    pub tags: Vec<Tag<'a>>,
}

/// Parsed YAML frontmatter block at byte 0 (after optional UTF-8 BOM).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frontmatter<'a> {
    /// Raw YAML slice inside the opening and closing fences.
    pub raw: &'a str,
    /// Full byte span of the frontmatter block (including fences) within the source text.
    pub span: Range<usize>,
    /// Key-value entries extracted from the frontmatter.
    pub entries: Vec<FrontmatterEntry<'a>>,
    /// Normalized aliases extracted from `alias` / `aliases`.
    pub aliases: Vec<&'a str>,
    /// Normalized tags (without leading `#`) extracted from `tag` / `tags`.
    pub tags: Vec<&'a str>,
}

/// A single key-value entry in YAML frontmatter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontmatterEntry<'a> {
    /// Property key slice.
    pub key: &'a str,
    /// Property value (scalar or list of scalars).
    pub value: FrontmatterValue<'a>,
    /// 1-based starting line number of the entry.
    pub line: u32,
}

/// Value of a [`FrontmatterEntry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrontmatterValue<'a> {
    /// A single scalar value (with optional surrounding quotes stripped).
    Scalar(&'a str),
    /// A list of scalar values from `[a, b]` or `- item` syntax.
    List(Vec<&'a str>),
}

/// An ATX Markdown heading (`#`..`######`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading<'a> {
    /// Heading level in `1..=6`.
    pub level: u8,
    /// Heading text with marker, padding, and optional closing `#`s stripped.
    pub text: &'a str,
    /// Byte span of the heading line within the source text.
    pub span: Range<usize>,
    /// 1-based line number.
    pub line: u32,
}

/// A parsed `[[wikilink]]` or `![[embed]]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WikiLink<'a> {
    /// Full raw `[[...]]` or `![[...]]` slice.
    pub raw: &'a str,
    /// Target note path/stem (empty for local `[[#heading]]` links).
    pub target: &'a str,
    /// Optional `#heading` anchor.
    pub heading: Option<&'a str>,
    /// Optional `|alias` display text.
    pub alias: Option<&'a str>,
    /// Whether the link is an embed (`![[...]]`).
    pub is_embed: bool,
    /// Byte span of the wikilink within the source text.
    pub span: Range<usize>,
    /// 1-based line number.
    pub line: u32,
}

/// A parsed inline `#tag`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag<'a> {
    /// Tag name without the leading `#`.
    pub name: &'a str,
    /// Byte span including the leading `#` within the source text.
    pub span: Range<usize>,
    /// 1-based line number.
    pub line: u32,
}

/// Parses a Markdown document in a single linear pass, returning zero-copy slices into `input`.
pub fn parse_markdown<'a>(input: &'a str) -> ParsedNote<'a> {
    let mut note = ParsedNote::default();
    let start_offset = if input.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };

    let (body_start, start_line) = match try_parse_frontmatter(input, start_offset) {
        Some((fm, next_offset, next_line)) => {
            note.frontmatter = Some(fm);
            (next_offset, next_line)
        }
        None => (start_offset, 1),
    };

    parse_body_lines(input, body_start, start_line, &mut note);
    note
}

pub(crate) struct LineIter<'a> {
    input: &'a str,
    pos: usize,
    line_num: u32,
}

impl<'a> LineIter<'a> {
    pub(crate) fn new(input: &'a str, start_offset: usize, start_line: u32) -> Self {
        Self {
            input,
            pos: start_offset,
            line_num: start_line,
        }
    }
}

pub(crate) struct LineSlice<'a> {
    pub(crate) clean: &'a str,
    pub(crate) abs_start: usize,
    pub(crate) next_pos: usize,
    pub(crate) line_num: u32,
}

impl<'a> Iterator for LineIter<'a> {
    type Item = LineSlice<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.input.len() {
            return None;
        }
        let abs_start = self.pos;
        let rest = &self.input[abs_start..];
        let (raw_end, next_pos) = match rest.find('\n') {
            Some(rel_nl) => (abs_start + rel_nl, abs_start + rel_nl + 1),
            None => (self.input.len(), self.input.len()),
        };
        let clean_end = if raw_end > abs_start && self.input.as_bytes()[raw_end - 1] == b'\r' {
            raw_end - 1
        } else {
            raw_end
        };
        let line_num = self.line_num;
        self.pos = next_pos;
        self.line_num = self.line_num.saturating_add(1);
        Some(LineSlice {
            clean: &self.input[abs_start..clean_end],
            abs_start,
            next_pos,
            line_num,
        })
    }
}

pub(crate) fn try_parse_frontmatter<'a>(
    input: &'a str,
    start_offset: usize,
) -> Option<(Frontmatter<'a>, usize, u32)> {
    let mut lines = LineIter::new(input, start_offset, 1);
    let first = lines.next()?;
    if first.clean.trim_end_matches([' ', '\t']) != "---" {
        return None;
    }

    let body_start = first.next_pos;
    let mut closing_line: Option<LineSlice<'a>> = None;
    for line in lines {
        let trimmed = line.clean.trim_end_matches([' ', '\t']);
        if trimmed == "---" || trimmed == "..." {
            closing_line = Some(line);
            break;
        }
    }

    let close = closing_line?;
    let body_end = close.abs_start;
    let raw = &input[body_start..body_end];
    let span = start_offset..close.next_pos;

    let mut entries = Vec::new();
    let mut aliases = Vec::new();
    let mut tags = Vec::new();
    parse_frontmatter_entries(raw, body_start, 2, &mut entries, &mut aliases, &mut tags);

    let fm = Frontmatter {
        raw,
        span,
        entries,
        aliases,
        tags,
    };

    Some((fm, close.next_pos, close.line_num.saturating_add(1)))
}

fn parse_frontmatter_entries<'a>(
    raw: &'a str,
    _raw_offset: usize,
    start_line: u32,
    entries: &mut Vec<FrontmatterEntry<'a>>,
    aliases: &mut Vec<&'a str>,
    tags: &mut Vec<&'a str>,
) {
    let mut pending_list: Option<(&'a str, u32, Vec<&'a str>)> = None;

    for line in LineIter::new(raw, 0, start_line) {
        let trimmed = line.clean.trim_matches([' ', '\t']);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix('-') {
            let is_list_item = rest.is_empty() || rest.starts_with([' ', '\t']);
            if is_list_item {
                if let Some((_, _, items)) = pending_list.as_mut() {
                    let item = strip_quotes(rest.trim_matches([' ', '\t']));
                    if !item.is_empty() {
                        items.push(item);
                    }
                }
                continue;
            }
        }

        if let Some((key, list_line, items)) = pending_list.take() {
            push_frontmatter_entry(
                key,
                FrontmatterValue::List(items),
                list_line,
                entries,
                aliases,
                tags,
            );
        }

        let Some((raw_key, raw_val)) = trimmed.split_once(':') else {
            continue;
        };
        let key = raw_key.trim_matches([' ', '\t']);
        if key.is_empty() {
            continue;
        }
        let val = raw_val.trim_matches([' ', '\t']);
        if val.is_empty() {
            pending_list = Some((key, line.line_num, Vec::new()));
        } else if val.starts_with('[') && val.ends_with(']') && val.len() >= 2 {
            let items = parse_inline_yaml_list(&val[1..val.len() - 1]);
            push_frontmatter_entry(
                key,
                FrontmatterValue::List(items),
                line.line_num,
                entries,
                aliases,
                tags,
            );
        } else {
            let scalar = strip_quotes(val);
            push_frontmatter_entry(
                key,
                FrontmatterValue::Scalar(scalar),
                line.line_num,
                entries,
                aliases,
                tags,
            );
        }
    }

    if let Some((key, list_line, items)) = pending_list.take() {
        push_frontmatter_entry(
            key,
            FrontmatterValue::List(items),
            list_line,
            entries,
            aliases,
            tags,
        );
    }
}

fn push_frontmatter_entry<'a>(
    key: &'a str,
    value: FrontmatterValue<'a>,
    line: u32,
    entries: &mut Vec<FrontmatterEntry<'a>>,
    aliases: &mut Vec<&'a str>,
    tags: &mut Vec<&'a str>,
) {
    if key.eq_ignore_ascii_case("alias") || key.eq_ignore_ascii_case("aliases") {
        match &value {
            FrontmatterValue::Scalar(v) => {
                if !v.is_empty() {
                    aliases.push(v);
                }
            }
            FrontmatterValue::List(items) => {
                for item in items {
                    if !item.is_empty() {
                        aliases.push(item);
                    }
                }
            }
        }
    } else if key.eq_ignore_ascii_case("tag") || key.eq_ignore_ascii_case("tags") {
        match &value {
            FrontmatterValue::Scalar(v) => {
                for part in v.split([',', ' ', '\t']) {
                    let cleaned = strip_quotes(part.trim()).trim_start_matches('#');
                    if !cleaned.is_empty() {
                        tags.push(cleaned);
                    }
                }
            }
            FrontmatterValue::List(items) => {
                for item in items {
                    let cleaned = item.trim_start_matches('#').trim();
                    if !cleaned.is_empty() {
                        tags.push(cleaned);
                    }
                }
            }
        }
    }

    entries.push(FrontmatterEntry { key, value, line });
}

fn parse_inline_yaml_list(inner: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let bytes = inner.as_bytes();
    let mut start = 0usize;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b',' {
                    let item = strip_quotes(inner[start..i].trim_matches([' ', '\t']));
                    if !item.is_empty() {
                        items.push(item);
                    }
                    start = i + 1;
                }
            }
        }
        i += 1;
    }

    let tail = strip_quotes(inner[start..].trim_matches([' ', '\t']));
    if !tail.is_empty() {
        items.push(tail);
    }
    items
}

fn strip_quotes(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn parse_body_lines<'a>(
    input: &'a str,
    body_start: usize,
    start_line: u32,
    note: &mut ParsedNote<'a>,
) {
    let mut fence: Option<(u8, usize)> = None;

    for line in LineIter::new(input, body_start, start_line) {
        let leading_spaces = line.clean.bytes().take_while(|&b| b == b' ').count();
        let after_indent = &line.clean[leading_spaces..];

        if let Some((fence_char, fence_len)) = fence {
            if leading_spaces <= 3 && is_closing_fence(after_indent, fence_char, fence_len) {
                fence = None;
            }
            continue;
        }

        if leading_spaces <= 3 {
            if let Some((fence_char, fence_len)) = parse_opening_fence(after_indent) {
                fence = Some((fence_char, fence_len));
                continue;
            }

            if let Some((heading, inner_start, inner)) =
                parse_atx_heading(after_indent, line.abs_start + leading_spaces, line.line_num)
            {
                note.headings.push(heading);
                scan_inline_line(
                    inner,
                    inner_start,
                    line.line_num,
                    false,
                    &mut note.wikilinks,
                    &mut note.tags,
                );
                continue;
            }
        }

        scan_inline_line(
            line.clean,
            line.abs_start,
            line.line_num,
            true,
            &mut note.wikilinks,
            &mut note.tags,
        );
    }
}

pub(crate) fn parse_opening_fence(s: &str) -> Option<(u8, usize)> {
    let first = *s.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = s.bytes().take_while(|&b| b == first).count();
    if count < 3 {
        return None;
    }
    let info = &s[count..];
    if first == b'`' && info.as_bytes().contains(&b'`') {
        return None;
    }
    Some((first, count))
}

pub(crate) fn is_closing_fence(s: &str, fence_char: u8, min_len: usize) -> bool {
    let count = s.bytes().take_while(|&b| b == fence_char).count();
    if count < min_len {
        return false;
    }
    s[count..].bytes().all(|b| b == b' ' || b == b'\t')
}

fn parse_atx_heading<'a>(
    s: &'a str,
    abs_start: usize,
    line_num: u32,
) -> Option<(Heading<'a>, usize, &'a str)> {
    let hashes = s.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &s[hashes..];
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }

    let trimmed_start = rest.trim_start_matches([' ', '\t']);
    let start_delta = s.len() - trimmed_start.len();
    let trimmed = trimmed_start.trim_end_matches([' ', '\t']);

    let text = strip_closing_atx_hashes(trimmed);
    let heading = Heading {
        level: hashes as u8,
        text,
        span: abs_start..(abs_start + s.len()),
        line: line_num,
    };
    Some((heading, abs_start + start_delta, text))
}

fn strip_closing_atx_hashes(s: &str) -> &str {
    let without_hashes = s.trim_end_matches('#');
    if without_hashes.len() == s.len() {
        return s;
    }
    if without_hashes.is_empty() {
        return "";
    }
    if without_hashes.ends_with([' ', '\t']) {
        without_hashes.trim_end_matches([' ', '\t'])
    } else {
        s
    }
}

fn scan_inline_line<'a>(
    line: &'a str,
    base_offset: usize,
    line_num: u32,
    allow_tags: bool,
    wikilinks: &mut Vec<WikiLink<'a>>,
    tags: &mut Vec<Tag<'a>>,
) {
    let bytes = line.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b >= 0x80 {
            i += line[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        }

        if b == b'\\' {
            if line[i..].starts_with("\\![[") {
                i += 3;
                continue;
            }
            if i + 1 < bytes.len() && matches!(bytes[i + 1], b'[' | b'#' | b'`' | b'\\' | b'!') {
                i += 2;
                continue;
            }
            i += 1;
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

        if (b == b'h')
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
            && (line[i..].starts_with("https://") || line[i..].starts_with("http://"))
        {
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'<' | b'>' | b'"' | b'\'' | b')' | b']')
            {
                i += 1;
            }
            continue;
        }

        let is_embed = line[i..].starts_with("![[");
        if is_embed || line[i..].starts_with("[[") {
            let prefix_len = if is_embed { 3 } else { 2 };
            if let Some(rel_close_start) = find_wikilink_close(&line[i + prefix_len..]) {
                let content_start = i + prefix_len;
                let close_start = content_start + rel_close_start;
                let close_end = close_start + 2;
                let inner = &line[content_start..close_start];
                if let Some((target, heading, alias)) = parse_wikilink_inner(inner) {
                    wikilinks.push(WikiLink {
                        raw: &line[i..close_end],
                        target,
                        heading,
                        alias,
                        is_embed,
                        span: (base_offset + i)..(base_offset + close_end),
                        line: line_num,
                    });
                }
                i = close_end;
                continue;
            }
            i += prefix_len;
            continue;
        }

        if allow_tags && b == b'#' && has_valid_tag_boundary(line, i) {
            let body_start = i + 1;
            let body_len = scan_tag_body_len(&line[body_start..]);
            let body = line[body_start..body_start + body_len].trim_end_matches('/');
            if !body.is_empty()
                && !body.starts_with('/')
                && !body.chars().all(|c| c.is_ascii_digit())
            {
                let end = body_start + body.len();
                tags.push(Tag {
                    name: body,
                    span: (base_offset + i)..(base_offset + end),
                    line: line_num,
                });
                i = body_start + body_len;
                continue;
            }
        }

        i += 1;
    }
}

pub(crate) fn find_matching_backticks(
    bytes: &[u8],
    mut pos: usize,
    target_len: usize,
) -> Option<usize> {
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

pub(crate) fn find_wikilink_close(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'[' && bytes[i + 1] == b'[' {
            return None;
        }
        if bytes[i] == b']' && bytes[i + 1] == b']' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn parse_wikilink_inner(inner: &str) -> Option<(&str, Option<&str>, Option<&str>)> {
    if inner.trim().is_empty() {
        return None;
    }

    let (target_part, alias) = match split_first_unescaped_pipe(inner) {
        Some((lhs, rhs)) => {
            let alias_trimmed = rhs.trim();
            let alias_opt = if alias_trimmed.is_empty() {
                None
            } else {
                Some(alias_trimmed)
            };
            (lhs, alias_opt)
        }
        None => (inner, None),
    };

    let (target_raw, heading) = match target_part.split_once('#') {
        Some((t, h)) => {
            let h_trimmed = h.trim();
            let h_opt = if h_trimmed.is_empty() {
                None
            } else {
                Some(h_trimmed)
            };
            (t, h_opt)
        }
        None => (target_part, None),
    };

    let target = target_raw.trim();
    if target.is_empty() && heading.is_none() {
        return None;
    }
    Some((target, heading, alias))
}

fn split_first_unescaped_pipe(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'|' {
            return Some((&s[..i], &s[i + 1..]));
        }
        i += 1;
    }
    None
}

pub(crate) fn has_valid_tag_boundary(line: &str, hash_idx: usize) -> bool {
    match line[..hash_idx].chars().next_back() {
        None => true,
        Some(prev) => !prev.is_alphanumeric() && prev != '/' && prev != '&' && prev != '#',
    }
}

pub(crate) fn scan_tag_body_len(s: &str) -> usize {
    let mut len = 0usize;
    for (idx, ch) in s.char_indices() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch == '/' || ch.is_alphabetic() {
            len = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    len
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_with_bom_crlf_and_lists() {
        let src = "\u{feff}---\r\ntitle: \"Hello World\"\r\naliases: [hw, 'Greeting']\r\ntags:\r\n  - #rust\r\n  - dev/notes\r\nmalformed line without colon\r\n---\r\n# Heading 1\r\nBody with #inline_tag\r\n";
        let parsed = parse_markdown(src);
        let fm = parsed.frontmatter.as_ref();
        assert!(fm.is_some());
        if let Some(fm) = fm {
            assert_eq!(fm.aliases, vec!["hw", "Greeting"]);
            assert_eq!(fm.tags, vec!["rust", "dev/notes"]);
            assert_eq!(fm.entries.len(), 3);
        }
        assert_eq!(parsed.headings.len(), 1);
        assert_eq!(parsed.headings[0].level, 1);
        assert_eq!(parsed.headings[0].text, "Heading 1");
        assert_eq!(parsed.headings[0].line, 9);
        assert_eq!(parsed.tags.len(), 1);
        assert_eq!(parsed.tags[0].name, "inline_tag");
        assert_eq!(parsed.tags[0].line, 10);
    }

    #[test]
    fn unclosed_frontmatter_falls_back_cleanly() {
        let src = "---\ntitle: Unclosed\n# Still A Heading\nSee [[Target]] and #valid";
        let parsed = parse_markdown(src);
        assert!(parsed.frontmatter.is_none());
        assert_eq!(parsed.headings.len(), 1);
        assert_eq!(parsed.headings[0].text, "Still A Heading");
        assert_eq!(parsed.wikilinks.len(), 1);
        assert_eq!(parsed.wikilinks[0].target, "Target");
        assert_eq!(parsed.tags.len(), 1);
        assert_eq!(parsed.tags[0].name, "valid");
    }

    #[test]
    fn ignores_fenced_and_inline_code() {
        let src = concat!(
            "```rust\n",
            "# Not Heading\n",
            "[[NotALink]] #not_a_tag\n",
            "```\n",
            "~~~~md\n",
            "```nested```\n",
            "[[StillCode]] #still_code\n",
            "~~~~\n",
            "Inline ``[[code_link]] #code_tag`` and `single #tick` then [[Real]] #real\n"
        );
        let parsed = parse_markdown(src);
        assert!(parsed.headings.is_empty());
        assert_eq!(parsed.wikilinks.len(), 1);
        assert_eq!(parsed.wikilinks[0].target, "Real");
        assert_eq!(parsed.tags.len(), 1);
        assert_eq!(parsed.tags[0].name, "real");
    }

    #[test]
    fn parses_all_wikilink_variants_and_escapes() {
        let src = concat!(
            "[[note]] [[folder/note.md]] [[note|my alias]] ",
            "[[note#sec]] [[note#sec|alias]] [[#local]] ",
            "![[image.png]] \\[[escaped]] \\![[escaped_embed]] ",
            "[[]] [[   ]] [[dangling"
        );
        let parsed = parse_markdown(src);
        assert_eq!(parsed.wikilinks.len(), 7);

        assert_eq!(parsed.wikilinks[0].target, "note");
        assert_eq!(parsed.wikilinks[1].target, "folder/note.md");
        assert_eq!(parsed.wikilinks[2].alias, Some("my alias"));
        assert_eq!(parsed.wikilinks[3].heading, Some("sec"));
        assert_eq!(parsed.wikilinks[4].heading, Some("sec"));
        assert_eq!(parsed.wikilinks[4].alias, Some("alias"));
        assert_eq!(parsed.wikilinks[5].target, "");
        assert_eq!(parsed.wikilinks[5].heading, Some("local"));
        assert!(parsed.wikilinks[6].is_embed);
        assert_eq!(parsed.wikilinks[6].target, "image.png");
    }

    #[test]
    fn tag_boundaries_and_atx_closing_hashes() {
        let src = concat!(
            "## Title Text ###\n",
            "#parent/child_1-2 #123 https://a.b#frag https://a.b/#frag2 ",
            "&#123; [[note#heading]] \\#escaped_tag #café\n"
        );
        let parsed = parse_markdown(src);
        assert_eq!(parsed.headings.len(), 1);
        assert_eq!(parsed.headings[0].level, 2);
        assert_eq!(parsed.headings[0].text, "Title Text");

        let tag_names: Vec<&str> = parsed.tags.iter().map(|t| t.name).collect();
        assert_eq!(tag_names, vec!["parent/child_1-2", "café"]);
    }

    #[test]
    fn empty_and_bom_only_inputs_parse_cleanly() {
        for src in ["", "\u{feff}", "   \r\n\t\n"] {
            let parsed = parse_markdown(src);
            assert!(parsed.frontmatter.is_none());
            assert!(parsed.headings.is_empty());
            assert!(parsed.wikilinks.is_empty());
            assert!(parsed.tags.is_empty());
        }
    }
}
