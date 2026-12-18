//! Zero-copy unlinked prose mention scanner and safe 1-click `[[wikilink]]` converter.

use std::collections::HashSet;
use std::ops::Range;

use crate::index::NoteId;
use crate::parser::{
    find_matching_backticks, find_wikilink_close, has_valid_tag_boundary, is_closing_fence,
    parse_markdown, parse_opening_fence, scan_tag_body_len, try_parse_frontmatter, LineIter,
};

const MAX_EXCERPT_CHARS: usize = 120;

/// An unlinked prose occurrence of another note's title, stem, or alias.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnlinkedMention {
    /// Source note ID containing the unlinked prose mention.
    pub source_id: NoteId,
    /// Source note vault-relative path.
    pub source_rel_path: String,
    /// Source note display title.
    pub source_title: String,
    /// 1-based line number of the mention in the source note.
    pub line: u32,
    /// Exact UTF-8 byte range of the matched text within the source note.
    pub byte_range: Range<usize>,
    /// Exact matched substring from the source note.
    pub matched_text: String,
    /// Bounded UTF-8-safe excerpt centered on the match (at most 120 chars).
    pub excerpt: String,
}

#[derive(Debug, Clone)]
struct CandidateTerm<'a> {
    raw: &'a str,
    is_ascii: bool,
    starts_with_word: bool,
    ends_with_word: bool,
    char_count: usize,
}

/// Scans `source_text` for unlinked prose mentions of `target_title`, `target_stem`, or `target_aliases`.
///
/// Reuses `parser.rs` boundary rules to skip UTF-8 BOM, YAML frontmatter, fenced code blocks,
/// inline code spans, backslash escapes, existing `[[wikilinks]]`/`![[embeds]]`, inline `#tags`,
/// raw `http(s)://` URLs, and Markdown `[text](url)` / `![alt](url)` links/images.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn find_unlinked_mentions(
    source_id: NoteId,
    source_rel_path: &str,
    source_title: &str,
    source_text: &str,
    target_id: NoteId,
    target_title: &str,
    target_stem: &str,
    target_aliases: &[String],
) -> Vec<UnlinkedMention> {
    if source_id == target_id || source_text.is_empty() {
        return Vec::new();
    }

    let terms = build_candidate_terms(target_title, target_stem, target_aliases);
    if terms.is_empty() {
        return Vec::new();
    }

    let start_offset = if source_text.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };

    let (body_start, start_line) = match try_parse_frontmatter(source_text, start_offset) {
        Some((_, next_offset, next_line)) => (next_offset, next_line),
        None => (start_offset, 1),
    };

    let mut mentions = Vec::new();
    let mut fence: Option<(u8, usize)> = None;

    for line in LineIter::new(source_text, body_start, start_line) {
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
        }

        scan_line_for_mentions(
            line.clean,
            line.abs_start,
            line.line_num,
            source_id,
            source_rel_path,
            source_title,
            &terms,
            &mut mentions,
        );
    }

    mentions
}

/// Converts an unlinked mention at `byte_range` into a `[[wikilink]]` without mutating unrelated bytes.
///
/// Validates UTF-8 char boundaries, bounds, non-empty inputs, and enforces the stale-edit guard
/// (`source_text[byte_range] == expected_matched_text`). Returns `None` if validation fails.
#[must_use]
pub fn convert_unlinked_mention(
    source_text: &str,
    byte_range: Range<usize>,
    expected_matched_text: &str,
    target_stem: &str,
) -> Option<String> {
    let clean_stem = target_stem.trim();
    if expected_matched_text.is_empty() || clean_stem.is_empty() {
        return None;
    }
    if byte_range.start > byte_range.end || byte_range.end > source_text.len() {
        return None;
    }
    if !source_text.is_char_boundary(byte_range.start)
        || !source_text.is_char_boundary(byte_range.end)
    {
        return None;
    }

    let actual = source_text.get(byte_range.clone())?;
    if actual != expected_matched_text {
        return None;
    }

    let replacement = if expected_matched_text == clean_stem {
        format!("[[{clean_stem}]]")
    } else {
        format!("[[{clean_stem}|{expected_matched_text}]]")
    };

    let mut out = String::with_capacity(source_text.len() + replacement.len());
    out.push_str(&source_text[..byte_range.start]);
    out.push_str(&replacement);
    out.push_str(&source_text[byte_range.end..]);
    Some(out)
}

/// Rewrites incoming `[[wikilinks]]` and `![[embeds]]` in `src_content` pointing to
/// `old_rel_path`/`old_stem` so they target `new_rel_path`/`new_stem`.
///
/// Uses [`parse_markdown`] so YAML frontmatter, fenced code blocks, inline code spans,
/// and escaped `\[[` are never mutated. Preserves `![[` embeds, `.md` suffixes, `#heading`
/// anchors, and `|alias` text, and validates UTF-8 char boundaries before slicing.
/// Returns `None` when no wikilinks changed.
#[must_use]
pub fn rewrite_wikilinks_for_rename(
    src_content: &str,
    old_rel_path: &str,
    old_stem: &str,
    new_rel_path: &str,
    new_stem: &str,
    new_stem_is_unique: bool,
) -> Option<String> {
    let parsed = parse_markdown(src_content);
    if parsed.wikilinks.is_empty() {
        return None;
    }

    let old_no_ext_lower = strip_md_lower(old_rel_path);
    let old_stem_lower = old_stem.trim().to_lowercase();
    let new_no_ext = strip_md_preserving_case(new_rel_path);

    let mut out = String::with_capacity(src_content.len());
    let mut cursor = 0usize;
    let mut changed = false;

    for wl in &parsed.wikilinks {
        if wl.span.start < cursor
            || wl.span.end > src_content.len()
            || !src_content.is_char_boundary(wl.span.start)
            || !src_content.is_char_boundary(wl.span.end)
        {
            continue;
        }

        let cleaned = wl.target.trim().replace('\\', "/");
        let cleaned = cleaned.trim_start_matches("./");
        if cleaned.is_empty() {
            continue;
        }

        let had_slash = cleaned.contains('/');
        let target_no_ext_lower = strip_md_lower(cleaned);
        let matches = if had_slash {
            target_no_ext_lower == old_no_ext_lower
        } else {
            target_no_ext_lower == old_no_ext_lower || target_no_ext_lower == old_stem_lower
        };
        if !matches {
            continue;
        }

        let ext_suffix = if ends_with_md_ignore_case(cleaned) {
            &cleaned[cleaned.len() - 3..]
        } else {
            ""
        };

        let base_target = if had_slash || !new_stem_is_unique {
            new_no_ext
        } else {
            new_stem
        };

        out.push_str(&src_content[cursor..wl.span.start]);
        out.push_str(if wl.is_embed { "![[" } else { "[[" });
        out.push_str(base_target);
        out.push_str(ext_suffix);
        if let Some(h) = wl.heading {
            out.push('#');
            out.push_str(h);
        }
        if let Some(a) = wl.alias {
            out.push('|');
            out.push_str(a);
        }
        out.push_str("]]");

        cursor = wl.span.end;
        changed = true;
    }

    if !changed {
        return None;
    }
    out.push_str(&src_content[cursor..]);
    Some(out)
}

fn ends_with_md_ignore_case(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3 && bytes[bytes.len() - 3..].eq_ignore_ascii_case(b".md")
}

fn strip_md_preserving_case(s: &str) -> &str {
    if ends_with_md_ignore_case(s) {
        &s[..s.len() - 3]
    } else {
        s
    }
}

fn strip_md_lower(s: &str) -> String {
    let lower = s.trim().to_lowercase();
    lower.strip_suffix(".md").unwrap_or(&lower).to_string()
}

fn build_candidate_terms<'a>(
    target_title: &'a str,
    target_stem: &'a str,
    target_aliases: &'a [String],
) -> Vec<CandidateTerm<'a>> {
    let mut seen_lower = HashSet::new();
    let mut terms = Vec::new();

    for raw in [target_title, target_stem]
        .into_iter()
        .chain(target_aliases.iter().map(String::as_str))
    {
        let trimmed = raw.trim();
        let char_count = trimmed.chars().count();
        if char_count < 2 {
            continue;
        }
        let lower = trimmed.to_lowercase();
        if !seen_lower.insert(lower) {
            continue;
        }
        let starts_with_word = trimmed.chars().next().is_some_and(is_word_char);
        let ends_with_word = trimmed.chars().next_back().is_some_and(is_word_char);
        terms.push(CandidateTerm {
            raw: trimmed,
            is_ascii: trimmed.is_ascii(),
            starts_with_word,
            ends_with_word,
            char_count,
        });
    }

    terms.sort_by(|a, b| {
        b.char_count
            .cmp(&a.char_count)
            .then_with(|| b.raw.len().cmp(&a.raw.len()))
            .then_with(|| a.raw.cmp(b.raw))
    });
    terms
}

#[allow(clippy::too_many_arguments)]
fn scan_line_for_mentions(
    line: &str,
    base_offset: usize,
    line_num: u32,
    source_id: NoteId,
    source_rel_path: &str,
    source_title: &str,
    terms: &[CandidateTerm<'_>],
    out: &mut Vec<UnlinkedMention>,
) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut prose_start = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b >= 0x80 {
            i += line[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        }

        if let Some(excl_end) = exclusion_end_at(line, bytes, i) {
            if prose_start < i {
                scan_prose_chunk(
                    line,
                    prose_start..i,
                    base_offset,
                    line_num,
                    source_id,
                    source_rel_path,
                    source_title,
                    terms,
                    out,
                );
            }
            i = excl_end;
            prose_start = excl_end;
            continue;
        }

        i += 1;
    }

    if prose_start < line.len() {
        scan_prose_chunk(
            line,
            prose_start..line.len(),
            base_offset,
            line_num,
            source_id,
            source_rel_path,
            source_title,
            terms,
            out,
        );
    }
}

fn exclusion_end_at(line: &str, bytes: &[u8], i: usize) -> Option<usize> {
    let b = bytes[i];

    // Backslash escapes (`\[`, `\[[...]]`, `\![[...]]`, `\#`, etc.)
    if b == b'\\' {
        if line[i..].starts_with("\\![[") {
            if let Some(rel_close_start) = find_wikilink_close(&line[i + 4..]) {
                return Some(i + 4 + rel_close_start + 2);
            }
            return Some(i + 3);
        }
        if line[i..].starts_with("\\[[") {
            if let Some(rel_close_start) = find_wikilink_close(&line[i + 3..]) {
                return Some(i + 3 + rel_close_start + 2);
            }
            return Some(i + 2);
        }
        if i + 1 < bytes.len()
            && matches!(
                bytes[i + 1],
                b'[' | b']' | b'(' | b')' | b'#' | b'`' | b'\\' | b'!'
            )
        {
            return Some(i + 2);
        }
        return None;
    }

    // Inline code spans (`` `...` ``)
    if b == b'`' {
        let tick_len = bytes[i..].iter().take_while(|&&c| c == b'`').count();
        if let Some(close_end) = find_matching_backticks(bytes, i + tick_len, tick_len) {
            return Some(close_end);
        }
        return Some(i + tick_len);
    }

    // Raw URLs (`http://`, `https://`)
    if b == b'h'
        && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
        && (line[i..].starts_with("https://") || line[i..].starts_with("http://"))
    {
        let mut end = i;
        while end < bytes.len()
            && !bytes[end].is_ascii_whitespace()
            && !matches!(bytes[end], b'<' | b'>' | b'"' | b'\'' | b')' | b']')
        {
            end += 1;
        }
        return Some(end);
    }

    // Existing `[[wikilinks]]` and `![[embeds]]`
    let is_embed = line[i..].starts_with("![[");
    if is_embed || line[i..].starts_with("[[") {
        let prefix_len = if is_embed { 3 } else { 2 };
        if let Some(rel_close_start) = find_wikilink_close(&line[i + prefix_len..]) {
            return Some(i + prefix_len + rel_close_start + 2);
        }
        return Some(i + prefix_len);
    }

    // Markdown links/images (`[text](url)` / `![alt](url)`)
    if b == b'[' || line[i..].starts_with("![") {
        if let Some(rel_end) = find_markdown_link_end(&line[i..]) {
            return Some(i + rel_end);
        }
    }

    // Inline `#tags`
    if b == b'#' && has_valid_tag_boundary(line, i) {
        let body_start = i + 1;
        let body_len = scan_tag_body_len(&line[body_start..]);
        let body = line[body_start..body_start + body_len].trim_end_matches('/');
        if !body.is_empty() && !body.starts_with('/') && !body.chars().all(|c| c.is_ascii_digit()) {
            return Some(body_start + body_len);
        }
    }

    None
}

fn find_markdown_link_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let open_bracket = if s.starts_with("![") {
        1
    } else if bytes.first() == Some(&b'[') {
        0
    } else {
        return None;
    };

    let mut i = open_bracket + 1;
    let mut bracket_depth = 1usize;
    let mut close_bracket = None;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'[' {
            bracket_depth += 1;
        } else if b == b']' {
            bracket_depth -= 1;
            if bracket_depth == 0 {
                close_bracket = Some(i);
                break;
            }
        }
        i += 1;
    }

    let close_idx = close_bracket?;
    if bytes.get(close_idx + 1) != Some(&b'(') {
        return None;
    }

    let mut j = close_idx + 2;
    let mut paren_depth = 1usize;
    while j < bytes.len() {
        let b = bytes[j];
        if b == b'\\' {
            j = (j + 2).min(bytes.len());
            continue;
        }
        if b == b'(' {
            paren_depth += 1;
        } else if b == b')' {
            paren_depth -= 1;
            if paren_depth == 0 {
                return Some(j + 1);
            }
        }
        j += 1;
    }

    None
}

#[allow(clippy::too_many_arguments)]
fn scan_prose_chunk(
    line: &str,
    chunk: Range<usize>,
    base_offset: usize,
    line_num: u32,
    source_id: NoteId,
    source_rel_path: &str,
    source_title: &str,
    terms: &[CandidateTerm<'_>],
    out: &mut Vec<UnlinkedMention>,
) {
    let mut i = chunk.start;
    while i < chunk.end {
        let mut matched_end: Option<usize> = None;
        for term in terms {
            if term.starts_with_word && line[..i].chars().next_back().is_some_and(is_word_char) {
                continue;
            }
            let Some(rel_len) = match_term_at(&line[i..chunk.end], term) else {
                continue;
            };
            let end = i + rel_len;
            if term.ends_with_word && line[end..].chars().next().is_some_and(is_word_char) {
                continue;
            }
            matched_end = Some(end);
            break;
        }

        if let Some(end) = matched_end {
            let matched_text = line[i..end].to_string();
            let excerpt = extract_bounded_excerpt(line, i..end);
            out.push(UnlinkedMention {
                source_id,
                source_rel_path: source_rel_path.to_string(),
                source_title: source_title.to_string(),
                line: line_num,
                byte_range: (base_offset + i)..(base_offset + end),
                matched_text,
                excerpt,
            });
            i = end;
        } else {
            i += line[i..chunk.end].chars().next().map_or(1, char::len_utf8);
        }
    }
}

fn match_term_at(haystack: &str, term: &CandidateTerm<'_>) -> Option<usize> {
    if term.is_ascii {
        let len = term.raw.len();
        let slice = haystack.as_bytes().get(..len)?;
        if slice.eq_ignore_ascii_case(term.raw.as_bytes()) {
            return Some(len);
        }
        return None;
    }

    let mut h_chars = haystack.char_indices();
    let mut t_chars = term.raw.chars();
    let mut matched_end = 0usize;

    loop {
        match (t_chars.next(), h_chars.next()) {
            (None, _) => return Some(matched_end),
            (Some(_), None) => return None,
            (Some(t_ch), Some((h_idx, h_ch))) => {
                if !h_ch.to_lowercase().eq(t_ch.to_lowercase()) {
                    return None;
                }
                matched_end = h_idx + h_ch.len_utf8();
            }
        }
    }
}

#[inline]
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn extract_bounded_excerpt(line: &str, match_range: Range<usize>) -> String {
    let trimmed = line.trim();
    if trimmed.chars().count() <= MAX_EXCERPT_CHARS {
        return trimmed.to_string();
    }

    let total_chars = line.chars().count();
    let match_start_char = line[..match_range.start].chars().count();
    let match_char_len = line[match_range].chars().count();
    let match_center = match_start_char + match_char_len / 2;

    let mut win_start = match_center.saturating_sub(MAX_EXCERPT_CHARS / 2);
    let mut win_end = (win_start + MAX_EXCERPT_CHARS).min(total_chars);
    if win_end == total_chars {
        win_start = total_chars.saturating_sub(MAX_EXCERPT_CHARS);
    }

    let has_prefix = win_start > 0;
    let has_suffix = win_end < total_chars;
    let ellipsis_budget = (if has_prefix { 3 } else { 0 }) + (if has_suffix { 3 } else { 0 });
    let available_chars = MAX_EXCERPT_CHARS.saturating_sub(ellipsis_budget);

    if win_end - win_start > available_chars {
        let trim_total = (win_end - win_start) - available_chars;
        let trim_left = if has_prefix {
            trim_total.div_ceil(2)
        } else {
            0
        };
        let trim_right = trim_total - trim_left;
        win_start += trim_left;
        win_end = win_end.saturating_sub(trim_right);
    }

    let byte_start = char_index_to_byte(line, win_start);
    let byte_end = char_index_to_byte(line, win_end);
    let core = line[byte_start..byte_end].trim();

    match (has_prefix, has_suffix) {
        (true, true) => format!("...{core}..."),
        (true, false) => format!("...{core}"),
        (false, true) => format!("{core}..."),
        (false, false) => core.to_string(),
    }
}

fn char_index_to_byte(s: &str, target_char_idx: usize) -> usize {
    if target_char_idx == 0 {
        return 0;
    }
    s.char_indices()
        .nth(target_char_idx)
        .map_or(s.len(), |(byte_idx, _)| byte_idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::NoteIndex;
    use crate::UpsertOutcome;

    fn make_ids() -> (NoteId, NoteId) {
        let mut idx = NoteIndex::new();
        let a = match idx.upsert_note("source.md", "# Source", 0) {
            UpsertOutcome::Inserted { id }
            | UpsertOutcome::Updated { id }
            | UpsertOutcome::Unchanged { id } => id,
        };
        let b = match idx.upsert_note("target.md", "# Target", 0) {
            UpsertOutcome::Inserted { id }
            | UpsertOutcome::Updated { id }
            | UpsertOutcome::Unchanged { id } => id,
        };
        (a, b)
    }

    #[test]
    fn forbids_self_mentions_and_short_terms() {
        let (a, b) = make_ids();
        let self_hits = find_unlinked_mentions(
            a,
            "a.md",
            "Alpha",
            "Alpha is mentioned here.",
            a,
            "Alpha",
            "a",
            &["X".to_string()],
        );
        assert!(self_hits.is_empty());

        let short_hits = find_unlinked_mentions(
            a,
            "a.md",
            "A",
            "X is short and x is too.",
            b,
            "X",
            "x",
            &["Y".to_string()],
        );
        assert!(short_hits.is_empty());
    }

    #[test]
    fn skips_all_markdown_exclusion_zones() {
        let (src_id, tgt_id) = make_ids();
        let src = concat!(
            "\u{feff}---\n",
            "title: Rust Notes\n",
            "aliases: [Rust]\n",
            "---\n",
            "```rust\n",
            "Rust in fenced block\n",
            "```\n",
            "~~~~md\n",
            "Rust in tilde block\n",
            "~~~~\n",
            "Inline `Rust` and ``double Rust`` ticks.\n",
            "Escaped \\[[Rust]] and \\![[Rust]] links.\n",
            "Existing [[Rust]] and ![[Rust]] embeds.\n",
            "Tag #Rust and #dev/Rust should be skipped.\n",
            "Raw URL https://rust-lang.org/Rust/docs and http://Rust.example/path skipped.\n",
            "Markdown [Rust (programming)](https://en.wikipedia.org/wiki/Rust_(programming_language)) and ![Rust](img/Rust.png) skipped.\n",
            "Actual prose mentions Rust here.\n"
        );

        let hits = find_unlinked_mentions(
            src_id,
            "source.md",
            "Source",
            src,
            tgt_id,
            "Rust",
            "rust",
            &[],
        );

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].matched_text, "Rust");
        assert_eq!(hits[0].excerpt, "Actual prose mentions Rust here.");
        assert_eq!(&src[hits[0].byte_range.clone()], "Rust");
    }

    #[test]
    fn longer_title_wins_over_shorter_alias_and_respects_word_boundaries() {
        let (src_id, tgt_id) = make_ids();
        let src = "Rusty Rustaceans love Rust Indexing Engine and Rust.\n";
        let hits = find_unlinked_mentions(
            src_id,
            "source.md",
            "Source",
            src,
            tgt_id,
            "Rust Indexing Engine",
            "rust-indexing-engine",
            &["Rust".to_string()],
        );

        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].matched_text, "Rust Indexing Engine");
        assert_eq!(hits[1].matched_text, "Rust");
    }

    #[test]
    fn unicode_multibyte_case_folding_and_bounded_excerpt() {
        let (src_id, tgt_id) = make_ids();
        let prefix = "α".repeat(80);
        let suffix = "ω".repeat(80);
        let src = format!("{prefix} ÜBER Engine {suffix}\n");

        let hits = find_unlinked_mentions(
            src_id,
            "source.md",
            "Source",
            &src,
            tgt_id,
            "über engine",
            "uber-engine",
            &[],
        );

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].matched_text, "ÜBER Engine");
        assert_eq!(&src[hits[0].byte_range.clone()], "ÜBER Engine");
        assert!(hits[0].excerpt.chars().count() <= MAX_EXCERPT_CHARS);
        assert!(hits[0].excerpt.contains("ÜBER Engine"));
    }

    #[test]
    fn convert_unlinked_mention_preserves_casing_and_guards_stale_offsets() {
        let src = "Exploring Rust Indexing Engine and rust-indexing-engine today.\n";
        let hits = find_unlinked_mentions(
            make_ids().0,
            "source.md",
            "Source",
            src,
            make_ids().1,
            "Rust Indexing Engine",
            "rust-indexing-engine",
            &[],
        );
        assert_eq!(hits.len(), 2);

        // Title casing preserved via alias syntax
        let converted_alias = convert_unlinked_mention(
            src,
            hits[0].byte_range.clone(),
            &hits[0].matched_text,
            "rust-indexing-engine",
        )
        .expect("should convert alias match");
        assert_eq!(
            converted_alias,
            "Exploring [[rust-indexing-engine|Rust Indexing Engine]] and rust-indexing-engine today.\n"
        );

        // Exact stem match omits pipe
        let converted_stem = convert_unlinked_mention(
            src,
            hits[1].byte_range.clone(),
            &hits[1].matched_text,
            "rust-indexing-engine",
        )
        .expect("should convert stem match");
        assert_eq!(
            converted_stem,
            "Exploring Rust Indexing Engine and [[rust-indexing-engine]] today.\n"
        );

        // Stale offset / mismatched text / mid-UTF-8 boundary rejected cleanly
        assert!(convert_unlinked_mention(src, 0..4, "Wrong", "stem").is_none());
        assert!(convert_unlinked_mention("日a", 1..2, "a", "stem").is_none());
        let reversed = Range { start: 10, end: 5 };
        assert!(convert_unlinked_mention(src, reversed, "x", "stem").is_none());
    }

    #[test]
    fn rewrite_wikilinks_for_rename_handles_exclusions_suffixes_disambiguation_and_utf8() {
        let src = "---\nref: \"[[old]]\"\n---\n\
            See [[old]], [[old.MD#Sec|Alias]], [[docs/old]], and ![[old#Clip]].\n\
            Ignore `[[old]]`, \\[[old]], and [[#Local]].\n\
            ```md\n[[old]]\n```\n";

        let rewritten =
            rewrite_wikilinks_for_rename(src, "docs/old.md", "old", "archive/new.md", "new", true)
                .expect("should rewrite");

        assert!(rewritten.contains("ref: \"[[old]]\""));
        assert!(rewritten
            .contains("See [[new]], [[new.MD#Sec|Alias]], [[archive/new]], and ![[new#Clip]]."));
        assert!(rewritten.contains("Ignore `[[old]]`, \\[[old]], and [[#Local]]."));
        assert!(rewritten.contains("```md\n[[old]]\n```"));

        let disambiguated = rewrite_wikilinks_for_rename(
            "Link [[old]]",
            "docs/old.md",
            "old",
            "archive/new.md",
            "new",
            false,
        )
        .expect("should disambiguate");
        assert_eq!(disambiguated, "Link [[archive/new]]");

        let utf8 = rewrite_wikilinks_for_rename(
            "See [[éab]] and [[日a#H1|Alias]].",
            "éab.md",
            "éab",
            "folder/新a.md",
            "新a",
            true,
        )
        .expect("should rewrite multibyte stem");
        assert_eq!(utf8, "See [[新a]] and [[日a#H1|Alias]].");

        assert!(rewrite_wikilinks_for_rename(
            "No matching [[other]] link",
            "old.md",
            "old",
            "new.md",
            "new",
            true
        )
        .is_none());
    }
}
