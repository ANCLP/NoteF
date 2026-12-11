//! Sub-millisecond incremental full-text and fuzzy search index for NoteF.
//!
//! Designed to power the Quick Switcher (`All`, `Notes`, `Headings`, `#Tags`)
//! with zero disk I/O during keystroke queries, Unicode-safe highlight spans,
//! and microsecond latency telemetry.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::time::Instant;

use crate::index::{NoteId, NoteIndex, NoteRecord, OwnedHeading};

/// Bounded fallback scan limit when inverted postings yield zero candidates
/// (e.g. mid-word body substrings).
const MAX_FALLBACK_BODY_DOCS: usize = 2048;

/// Approximate character count before an anchor match in a snippet window.
const SNIPPET_CHARS_BEFORE: usize = 48;

/// Approximate character count after an anchor match in a snippet window.
const SNIPPET_CHARS_AFTER: usize = 72;

/// Filter mode selecting which structured NoteF entities a query searches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchMode {
    /// Search across notes, titles, paths, headings, tags, and body content.
    #[default]
    All,
    /// Search note titles, filenames, and vault-relative paths only.
    Notes,
    /// Search Markdown ATX headings across all indexed notes.
    Headings,
    /// Search frontmatter and inline `#tags` across all indexed notes.
    Tags,
}

/// Parameters for a [`SearchIndex::search`] query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchQuery<'a> {
    /// Raw query string entered by the user.
    pub text: &'a str,
    /// Active Quick Switcher filter mode.
    pub mode: SearchMode,
    /// Maximum number of [`SearchHit`] items to return.
    pub limit: usize,
}

impl<'a> SearchQuery<'a> {
    /// Creates a [`SearchQuery`] in [`SearchMode::All`] with a default limit of `50`.
    #[must_use]
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            mode: SearchMode::All,
            limit: 50,
        }
    }
}

/// Discriminator describing what matched for a [`SearchHit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchHitKind {
    /// A note-level hit (title, filename, path, or body content).
    Note,
    /// A specific Markdown heading inside a note.
    Heading {
        /// Heading level (`1..=6`).
        level: u8,
        /// 1-based line number of the heading.
        line: u32,
        /// Heading text.
        text: String,
    },
    /// A `#tag` associated with a note.
    Tag {
        /// Tag name (without leading `#`).
        tag: String,
    },
}

/// A single ranked result returned by [`SearchIndex::search`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// Dense ID of the matching note.
    pub note_id: NoteId,
    /// Forward-slash-normalized vault-relative path (e.g. `"Rust-Core/note.md"`).
    pub rel_path: String,
    /// Folder prefix with trailing slash (e.g. `"Rust-Core/"`), or empty for root notes.
    pub folder: String,
    /// Terminal filename component (e.g. `"note.md"`).
    pub file_name: String,
    /// Display title of the note.
    pub title: String,
    /// Specific entity kind represented by this hit.
    pub kind: SearchHitKind,
    /// Composite relevance score (higher is better).
    pub score: i64,
    /// Primary display text for the row (note title, heading text, or `#tag`).
    pub primary_text: String,
    /// Valid UTF-8 byte ranges within `primary_text` to highlight.
    pub primary_matches: Vec<Range<usize>>,
    /// Valid UTF-8 byte ranges within `rel_path` to highlight.
    pub path_matches: Vec<Range<usize>>,
    /// Optional normalized content excerpt containing query matches.
    pub snippet: Option<String>,
    /// Valid UTF-8 byte ranges within `snippet` to highlight.
    pub snippet_matches: Vec<Range<usize>>,
}

/// Response returned by [`SearchIndex::search`], including latency telemetry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchResponse {
    /// Top ranked hits (truncated to `query.limit`).
    pub hits: Vec<SearchHit>,
    /// Total number of matching items prior to `query.limit` truncation.
    pub total_matches: usize,
    /// Query execution time in microseconds.
    pub elapsed_us: u64,
}

#[derive(Debug, Clone)]
struct SearchDoc {
    id: NoteId,
    rel_path: String,
    folder: String,
    file_name: String,
    title: String,
    modified_ns: u64,
    headings: Vec<OwnedHeading>,
    tags: Vec<String>,
    norm_tags: Vec<String>,
    tokens: Vec<String>,
    content: String,
}

/// Incremental in-memory inverted + fuzzy search index aligned with [`NoteIndex`].
#[derive(Debug, Default)]
pub struct SearchIndex {
    docs: Vec<Option<SearchDoc>>,
    active_ids: Vec<NoteId>,
    postings: BTreeMap<String, Vec<NoteId>>,
    tag_postings: BTreeMap<String, Vec<NoteId>>,
}

impl SearchIndex {
    /// Creates an empty [`SearchIndex`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of indexed active notes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.active_ids.len()
    }

    /// Returns `true` if no notes are currently indexed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.active_ids.is_empty()
    }

    /// Removes all documents and postings from the index.
    pub fn clear(&mut self) {
        self.docs.clear();
        self.active_ids.clear();
        self.postings.clear();
        self.tag_postings.clear();
    }

    /// Bootstraps a [`SearchIndex`] from an existing [`NoteIndex`] using a content lookup closure.
    ///
    /// Notes for which `content_for` returns `None` are skipped.
    pub fn rebuild_from_note_index<'a, F>(&mut self, note_index: &NoteIndex, mut content_for: F)
    where
        F: FnMut(&NoteRecord) -> Option<&'a str>,
    {
        self.clear();
        for record in note_index.iter_notes() {
            if let Some(content) = content_for(record) {
                self.upsert_note(record, content);
            }
        }
    }

    /// Hydrates a [`SearchIndex`] with metadata only (`title`, `rel_path`, `headings`, `tags`)
    /// from [`NoteIndex`] without reading note bodies from disk.
    ///
    /// Immediately powers `Notes`, `Headings`, `Tags`, and metadata `All` queries; bodies can
    /// later be filled incrementally via [`SearchIndex::upsert_note`].
    pub fn hydrate_metadata(&mut self, note_index: &NoteIndex) {
        self.clear();
        let count = note_index.len();
        self.docs.reserve(count);
        self.active_ids.reserve(count);
        for record in note_index.iter_notes() {
            self.upsert_note(record, "");
        }
    }

    /// Incrementally inserts or updates `record` and `content` in `O(doc_tokens * log V)` time.
    pub fn upsert_note(&mut self, record: &NoteRecord, content: &str) {
        let id = record.id;
        let idx = id.as_u32() as usize;

        if idx < self.docs.len() {
            if let Some(old_doc) = self.docs[idx].take() {
                self.detach_doc_postings(&old_doc);
            }
        } else {
            self.docs.resize_with(idx + 1, || None);
        }

        if let Err(pos) = self.active_ids.binary_search(&id) {
            self.active_ids.insert(pos, id);
        }

        let (folder, file_name) = split_folder_and_file(&record.rel_path);
        let norm_tags = normalize_sorted_tags(&record.tags);
        let tokens = extract_doc_tokens(record, content);

        let doc = SearchDoc {
            id,
            rel_path: record.rel_path.clone(),
            folder,
            file_name,
            title: record.title.clone(),
            modified_ns: record.modified_ns,
            headings: record.headings.clone(),
            tags: record.tags.clone(),
            norm_tags,
            tokens,
            content: content.to_string(),
        };

        self.attach_doc_postings(&doc);
        self.docs[idx] = Some(doc);
    }

    /// Incrementally removes `id` and purges all of its tokens and tags from postings.
    pub fn remove_note(&mut self, id: NoteId) -> bool {
        let idx = id.as_u32() as usize;
        let Some(slot) = self.docs.get_mut(idx) else {
            return false;
        };
        let Some(old_doc) = slot.take() else {
            return false;
        };

        self.detach_doc_postings(&old_doc);
        if let Ok(pos) = self.active_ids.binary_search(&id) {
            self.active_ids.remove(pos);
        }
        true
    }

    /// Executes `query` against the index without disk I/O and returns ranked results + timing.
    #[must_use]
    pub fn search(&self, query: SearchQuery<'_>) -> SearchResponse {
        let started = Instant::now();
        let terms: Vec<&str> = query.text.split_whitespace().collect();

        let mut hits = if terms.is_empty() {
            self.search_empty(query.mode)
        } else {
            match query.mode {
                SearchMode::All => self.search_all(&terms),
                SearchMode::Notes => self.search_notes(&terms),
                SearchMode::Headings => self.search_headings(&terms),
                SearchMode::Tags => self.search_tags(&terms),
            }
        };

        let total_matches = hits.len();
        if query.limit == 0 {
            hits.clear();
        } else if hits.len() > query.limit {
            hits.truncate(query.limit);
        }

        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        SearchResponse {
            hits,
            total_matches,
            elapsed_us,
        }
    }

    fn doc_ref(&self, id: NoteId) -> Option<&SearchDoc> {
        self.docs
            .get(id.as_u32() as usize)
            .and_then(|slot| slot.as_ref())
    }

    fn attach_doc_postings(&mut self, doc: &SearchDoc) {
        for token in &doc.tokens {
            insert_sorted_id(&mut self.postings, token, doc.id);
        }
        for tag in &doc.norm_tags {
            insert_sorted_id(&mut self.tag_postings, tag, doc.id);
        }
    }

    fn detach_doc_postings(&mut self, doc: &SearchDoc) {
        for token in &doc.tokens {
            remove_sorted_id(&mut self.postings, token, doc.id);
        }
        for tag in &doc.norm_tags {
            remove_sorted_id(&mut self.tag_postings, tag, doc.id);
        }
    }

    fn search_empty(&self, mode: SearchMode) -> Vec<SearchHit> {
        let mut docs: Vec<&SearchDoc> = self
            .active_ids
            .iter()
            .filter_map(|&id| self.doc_ref(id))
            .collect();
        docs.sort_by(|a, b| {
            b.modified_ns
                .cmp(&a.modified_ns)
                .then_with(|| a.rel_path.cmp(&b.rel_path))
        });

        let mut hits = Vec::new();
        match mode {
            SearchMode::All | SearchMode::Notes => {
                for doc in docs {
                    hits.push(build_note_hit(
                        doc,
                        0,
                        Vec::new(),
                        Vec::new(),
                        None,
                        Vec::new(),
                    ));
                }
            }
            SearchMode::Headings => {
                for doc in docs {
                    for h in &doc.headings {
                        hits.push(build_heading_hit(doc, h, 0, Vec::new(), Vec::new()));
                    }
                }
            }
            SearchMode::Tags => {
                for doc in docs {
                    let mut tags = doc.tags.clone();
                    tags.sort_by_key(|t| t.to_lowercase());
                    for tag in tags {
                        hits.push(build_tag_hit(doc, &tag, 0, Vec::new(), Vec::new()));
                    }
                }
            }
        }
        hits
    }

    fn search_all(&self, terms: &[&str]) -> Vec<SearchHit> {
        let posting_candidates = self.collect_posting_candidates(terms);
        let posting_set: HashSet<NoteId> = posting_candidates.iter().copied().collect();

        let mut hits = Vec::new();
        for &id in &posting_candidates {
            if let Some(doc) = self.doc_ref(id) {
                if let Some(hit) = score_doc_all(doc, terms, true) {
                    hits.push(hit);
                }
            }
        }

        // Metadata fuzzy/exact scan across active notes catches queries like acronyms
        // or mid-word substrings in title/path/headings/tags that prefix postings skip.
        for &id in &self.active_ids {
            if posting_set.contains(&id) {
                continue;
            }
            if let Some(doc) = self.doc_ref(id) {
                if let Some(hit) = score_doc_all(doc, terms, false) {
                    hits.push(hit);
                }
            }
        }

        // Bounded fallback scan for mid-word body substrings when postings + metadata found nothing.
        if hits.is_empty() {
            for &id in self.active_ids.iter().take(MAX_FALLBACK_BODY_DOCS) {
                if posting_set.contains(&id) {
                    continue;
                }
                if let Some(doc) = self.doc_ref(id) {
                    if let Some(hit) = score_doc_all(doc, terms, true) {
                        hits.push(hit);
                    }
                }
            }
        }

        sort_hits(&mut hits, self);
        hits
    }

    fn search_notes(&self, terms: &[&str]) -> Vec<SearchHit> {
        let mut hits = Vec::new();
        for &id in &self.active_ids {
            let Some(doc) = self.doc_ref(id) else {
                continue;
            };
            if let Some(hit) = score_doc_notes(doc, terms) {
                hits.push(hit);
            }
        }
        sort_hits(&mut hits, self);
        hits
    }

    fn search_headings(&self, terms: &[&str]) -> Vec<SearchHit> {
        let mut hits = Vec::new();
        for &id in &self.active_ids {
            let Some(doc) = self.doc_ref(id) else {
                continue;
            };
            for h in &doc.headings {
                if let Some(hit) = score_heading(doc, h, terms) {
                    hits.push(hit);
                }
            }
        }
        sort_hits(&mut hits, self);
        hits
    }

    fn search_tags(&self, terms: &[&str]) -> Vec<SearchHit> {
        let paired_terms: Vec<(&str, String)> = terms
            .iter()
            .filter_map(|&raw| {
                let clean = raw.trim_start_matches('#').to_string();
                if clean.is_empty() {
                    None
                } else {
                    Some((raw, clean))
                }
            })
            .collect();

        if paired_terms.is_empty() {
            return self.search_empty(SearchMode::Tags);
        }

        let mut candidate_ids: Option<Vec<NoteId>> = None;
        for (_, clean) in &paired_terms {
            let lower = clean.to_lowercase();
            let ids = collect_prefix_ids(&self.tag_postings, &lower);
            candidate_ids = Some(match candidate_ids {
                None => ids,
                Some(acc) => intersect_sorted_ids(&acc, &ids),
            });
        }

        let mut seen_notes: HashSet<NoteId> = HashSet::new();
        let mut hits = Vec::new();

        if let Some(ids) = candidate_ids {
            for id in ids {
                if let Some(doc) = self.doc_ref(id) {
                    seen_notes.insert(id);
                    collect_matching_tag_hits(doc, &paired_terms, &mut hits);
                }
            }
        }

        // Fallback across tag_postings keys for mid-tag substrings or fuzzy tag queries.
        if hits.is_empty() {
            let mut fallback_notes: Vec<NoteId> = Vec::new();
            for (tag_key, ids) in &self.tag_postings {
                let matches_any = paired_terms
                    .iter()
                    .any(|(_, clean)| score_term(tag_key, clean).is_some());
                if matches_any {
                    for &id in ids {
                        if seen_notes.insert(id) {
                            fallback_notes.push(id);
                        }
                    }
                }
            }
            for id in fallback_notes {
                if let Some(doc) = self.doc_ref(id) {
                    collect_matching_tag_hits(doc, &paired_terms, &mut hits);
                }
            }
        }

        sort_hits(&mut hits, self);
        hits
    }

    fn collect_posting_candidates(&self, terms: &[&str]) -> Vec<NoteId> {
        let mut intersection: Option<Vec<NoteId>> = None;

        for &term in terms {
            let clean = term.trim_start_matches('#');
            let sub_tokens = tokenize_str(clean);
            if sub_tokens.is_empty() {
                return Vec::new();
            }

            let mut term_ids: Option<Vec<NoteId>> = None;
            for sub in &sub_tokens {
                let mut sub_ids = collect_prefix_ids(&self.postings, sub);
                if term.starts_with('#') {
                    let tag_ids = collect_prefix_ids(&self.tag_postings, sub);
                    sub_ids = union_sorted_ids(&sub_ids, &tag_ids);
                }
                term_ids = Some(match term_ids {
                    None => sub_ids,
                    Some(acc) => intersect_sorted_ids(&acc, &sub_ids),
                });
            }

            let ids = term_ids.unwrap_or_default();
            intersection = Some(match intersection {
                None => ids,
                Some(acc) => intersect_sorted_ids(&acc, &ids),
            });

            if intersection.as_ref().is_some_and(Vec::is_empty) {
                return Vec::new();
            }
        }

        intersection.unwrap_or_default()
    }
}

fn collect_matching_tag_hits(
    doc: &SearchDoc,
    paired_terms: &[(&str, String)],
    out: &mut Vec<SearchHit>,
) {
    let clean_terms: Vec<&str> = paired_terms
        .iter()
        .map(|(_, clean)| clean.as_str())
        .collect();

    for raw_tag in &doc.tags {
        let display_tag = format!("#{raw_tag}");
        let mut total_score = 0i64;
        let mut spans = Vec::new();
        let mut all_matched = true;

        for (raw_term, clean_term) in paired_terms {
            if raw_term.starts_with('#') {
                if let Some(m) = score_term(&display_tag, raw_term) {
                    total_score += m.score * 4;
                    spans.extend(m.spans);
                    continue;
                }
            }
            if let Some(m) = score_term(raw_tag, clean_term) {
                total_score += m.score * 4;
                for r in m.spans {
                    spans.push((r.start + 1)..(r.end + 1));
                }
            } else {
                all_matched = false;
                break;
            }
        }

        if all_matched {
            let merged_primary = merge_ranges(spans);
            let path_matches = collect_field_matches(&doc.rel_path, &clean_terms);
            out.push(build_tag_hit(
                doc,
                raw_tag,
                total_score,
                merged_primary,
                path_matches,
            ));
        }
    }
}

fn score_doc_notes(doc: &SearchDoc, terms: &[&str]) -> Option<SearchHit> {
    let mut total_score = 0i64;
    let mut primary_spans = Vec::new();
    let mut path_spans = Vec::new();

    for &term in terms {
        let title_m = score_term(&doc.title, term);
        let file_m = score_term(&doc.file_name, term);
        let path_m = score_term(&doc.rel_path, term);

        let mut best_term_score: Option<i64> = None;

        if let Some(m) = title_m {
            let weighted = m.score * 10;
            best_term_score = Some(best_term_score.map_or(weighted, |b| b.max(weighted)));
            primary_spans.extend(m.spans);
        }
        if let Some(m) = file_m {
            let weighted = m.score * 10;
            best_term_score = Some(best_term_score.map_or(weighted, |b| b.max(weighted)));
            // Map filename match directly into `rel_path` coordinates.
            let offset = doc.rel_path.len().saturating_sub(doc.file_name.len());
            for r in m.spans {
                path_spans.push((r.start + offset)..(r.end + offset));
            }
        }
        if let Some(m) = path_m {
            let weighted = m.score * 7;
            best_term_score = Some(best_term_score.map_or(weighted, |b| b.max(weighted)));
            path_spans.extend(m.spans);
        }

        total_score += best_term_score?;
    }

    Some(build_note_hit(
        doc,
        total_score,
        merge_ranges(primary_spans),
        merge_ranges(path_spans),
        None,
        Vec::new(),
    ))
}

fn score_heading(doc: &SearchDoc, heading: &OwnedHeading, terms: &[&str]) -> Option<SearchHit> {
    let mut total_score = 0i64;
    let mut primary_spans = Vec::new();

    for &term in terms {
        let m = score_term(&heading.text, term)?;
        total_score += m.score * 5;
        primary_spans.extend(m.spans);
    }

    // Prefer shallower headings (`H1` > `H2` > ...) slightly when scores tie.
    total_score += i64::from(7u8.saturating_sub(heading.level)) * 25;
    let path_matches = collect_field_matches(&doc.rel_path, terms);

    Some(build_heading_hit(
        doc,
        heading,
        total_score,
        merge_ranges(primary_spans),
        path_matches,
    ))
}

fn score_doc_all(doc: &SearchDoc, terms: &[&str], check_body: bool) -> Option<SearchHit> {
    let mut total_score = 0i64;
    let mut primary_spans = Vec::new();
    let mut path_spans = Vec::new();
    let mut any_body_hit = false;

    for &term in terms {
        let clean_tag_term = term.trim_start_matches('#');
        let mut best_term_score: Option<i64> = None;
        let mut secondary_bonus = 0i64;

        if let Some(m) = score_term(&doc.title, term) {
            let weighted = m.score * 10;
            best_term_score = Some(weighted);
            primary_spans.extend(m.spans);
        }

        if let Some(m) = score_term(&doc.file_name, term) {
            let weighted = m.score * 10;
            if best_term_score.is_some() {
                secondary_bonus += 500;
            }
            best_term_score = Some(best_term_score.map_or(weighted, |b| b.max(weighted)));
            let offset = doc.rel_path.len().saturating_sub(doc.file_name.len());
            for r in m.spans {
                path_spans.push((r.start + offset)..(r.end + offset));
            }
        }

        if let Some(m) = score_term(&doc.rel_path, term) {
            let weighted = m.score * 7;
            if best_term_score.is_some() {
                secondary_bonus += 250;
            }
            best_term_score = Some(best_term_score.map_or(weighted, |b| b.max(weighted)));
            path_spans.extend(m.spans);
        }

        if let Some(best_h) = doc
            .headings
            .iter()
            .filter_map(|h| score_term(&h.text, term))
            .max_by_key(|m| m.score)
        {
            let weighted = best_h.score * 5;
            if best_term_score.is_some() {
                secondary_bonus += 200;
            }
            best_term_score = Some(best_term_score.map_or(weighted, |b| b.max(weighted)));
        }

        if !clean_tag_term.is_empty() {
            if let Some(best_t) = doc
                .tags
                .iter()
                .filter_map(|t| score_term(t, clean_tag_term))
                .max_by_key(|m| m.score)
            {
                let weighted = best_t.score * 4;
                if best_term_score.is_some() {
                    secondary_bonus += 150;
                }
                best_term_score = Some(best_term_score.map_or(weighted, |b| b.max(weighted)));
            }
        }

        if check_body {
            if let Some(m) = find_first_exact_substring(&doc.content, term) {
                any_body_hit = true;
                let weighted = m.score;
                if best_term_score.is_some() {
                    secondary_bonus += 100;
                }
                best_term_score = Some(best_term_score.map_or(weighted, |b| b.max(weighted)));
            }
        }

        total_score += best_term_score? + secondary_bonus;
    }

    let (snippet, snippet_matches) = if any_body_hit || check_body {
        extract_snippet(&doc.content, terms)
    } else {
        (None, Vec::new())
    };

    Some(build_note_hit(
        doc,
        total_score,
        merge_ranges(primary_spans),
        merge_ranges(path_spans),
        snippet,
        snippet_matches,
    ))
}

fn build_note_hit(
    doc: &SearchDoc,
    score: i64,
    primary_matches: Vec<Range<usize>>,
    path_matches: Vec<Range<usize>>,
    snippet: Option<String>,
    snippet_matches: Vec<Range<usize>>,
) -> SearchHit {
    SearchHit {
        note_id: doc.id,
        rel_path: doc.rel_path.clone(),
        folder: doc.folder.clone(),
        file_name: doc.file_name.clone(),
        title: doc.title.clone(),
        kind: SearchHitKind::Note,
        score,
        primary_text: doc.title.clone(),
        primary_matches,
        path_matches,
        snippet,
        snippet_matches,
    }
}

fn build_heading_hit(
    doc: &SearchDoc,
    heading: &OwnedHeading,
    score: i64,
    primary_matches: Vec<Range<usize>>,
    path_matches: Vec<Range<usize>>,
) -> SearchHit {
    SearchHit {
        note_id: doc.id,
        rel_path: doc.rel_path.clone(),
        folder: doc.folder.clone(),
        file_name: doc.file_name.clone(),
        title: doc.title.clone(),
        kind: SearchHitKind::Heading {
            level: heading.level,
            line: heading.line,
            text: heading.text.clone(),
        },
        score,
        primary_text: heading.text.clone(),
        primary_matches,
        path_matches,
        snippet: None,
        snippet_matches: Vec::new(),
    }
}

fn build_tag_hit(
    doc: &SearchDoc,
    tag: &str,
    score: i64,
    primary_matches: Vec<Range<usize>>,
    path_matches: Vec<Range<usize>>,
) -> SearchHit {
    SearchHit {
        note_id: doc.id,
        rel_path: doc.rel_path.clone(),
        folder: doc.folder.clone(),
        file_name: doc.file_name.clone(),
        title: doc.title.clone(),
        kind: SearchHitKind::Tag {
            tag: tag.to_string(),
        },
        score,
        primary_text: format!("#{tag}"),
        primary_matches,
        path_matches,
        snippet: None,
        snippet_matches: Vec::new(),
    }
}

fn sort_hits(hits: &mut [SearchHit], index: &SearchIndex) {
    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| {
                let a_mod = index.doc_ref(a.note_id).map_or(0, |d| d.modified_ns);
                let b_mod = index.doc_ref(b.note_id).map_or(0, |d| d.modified_ns);
                b_mod.cmp(&a_mod)
            })
            .then_with(|| a.rel_path.cmp(&b.rel_path))
            .then_with(|| a.primary_text.cmp(&b.primary_text))
    });
}

fn collect_field_matches<S: AsRef<str>>(field: &str, terms: &[S]) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    for term in terms {
        if let Some(m) = score_term(field, term.as_ref()) {
            spans.extend(m.spans);
        }
    }
    merge_ranges(spans)
}

#[derive(Debug, Clone)]
struct MatchScore {
    score: i64,
    spans: Vec<Range<usize>>,
}

/// Scores `term` against `haystack`, strictly preferring exact case-insensitive
/// substring matches over scattered subsequence fuzzy matches.
fn score_term(haystack: &str, term: &str) -> Option<MatchScore> {
    if term.is_empty() || haystack.is_empty() {
        return None;
    }

    if let Some(exact) = find_best_exact_substring(haystack, term) {
        return Some(exact);
    }

    find_fuzzy_subsequence(haystack, term)
}

fn find_first_exact_substring(haystack: &str, term: &str) -> Option<MatchScore> {
    find_exact_substring(haystack, term, false)
}

fn find_best_exact_substring(haystack: &str, term: &str) -> Option<MatchScore> {
    find_exact_substring(haystack, term, true)
}

fn single_span(span: Range<usize>) -> Vec<Range<usize>> {
    std::iter::once(span).collect()
}

fn find_exact_substring(haystack: &str, term: &str, pick_best: bool) -> Option<MatchScore> {
    if haystack.is_empty() || term.is_empty() {
        return None;
    }

    if haystack.is_ascii() && term.is_ascii() {
        let h_bytes = haystack.as_bytes();
        let n_bytes = term.as_bytes();
        if n_bytes.len() > h_bytes.len() {
            return None;
        }
        let mut best: Option<MatchScore> = None;
        for i in 0..=(h_bytes.len() - n_bytes.len()) {
            if h_bytes[i..i + n_bytes.len()].eq_ignore_ascii_case(n_bytes) {
                let end = i + n_bytes.len();
                let score = score_exact_span(haystack, i, end, term.len());
                let cand = MatchScore {
                    score,
                    spans: single_span(i..end),
                };
                if !pick_best {
                    return Some(cand);
                }
                if best.as_ref().is_none_or(|b| cand.score > b.score) {
                    best = Some(cand);
                }
            }
        }
        return best;
    }

    let lowered = LowercaseMap::from_str(haystack);
    let needle = fold_term_chars(term);
    if needle.is_empty() || needle.len() > lowered.chars.len() {
        return None;
    }

    let mut best: Option<MatchScore> = None;
    for i in 0..=(lowered.chars.len() - needle.len()) {
        if lowered.chars[i..i + needle.len()] == needle[..] {
            let span = lowered.merged_byte_span(i, i + needle.len());
            let score = score_exact_span(haystack, span.start, span.end, needle.len());
            let cand = MatchScore {
                score,
                spans: single_span(span),
            };
            if !pick_best {
                return Some(cand);
            }
            if best.as_ref().is_none_or(|b| cand.score > b.score) {
                best = Some(cand);
            }
        }
    }
    best
}

fn score_exact_span(haystack: &str, start: usize, end: usize, matched_units: usize) -> i64 {
    let mut score = 100_000i64;
    if start == 0 && end == haystack.len() {
        score += 50_000;
    }
    if start == 0 {
        score += 20_000;
    } else if is_word_boundary(haystack, start) {
        score += 10_000;
    }
    score += (matched_units as i64).min(64) * 250;
    score -= (haystack.chars().count() as i64).min(500) * 5;
    score
}

fn find_fuzzy_subsequence(haystack: &str, term: &str) -> Option<MatchScore> {
    if haystack.is_ascii() && term.is_ascii() {
        let h = haystack.as_bytes();
        let n = term.as_bytes();
        if n.len() > h.len() {
            return None;
        }
        let mut positions = Vec::with_capacity(n.len());
        let mut h_idx = 0usize;
        for &nb in n {
            let target = nb.to_ascii_lowercase();
            let mut found = None;
            while h_idx < h.len() {
                if h[h_idx].to_ascii_lowercase() == target {
                    found = Some(h_idx);
                    h_idx += 1;
                    break;
                }
                h_idx += 1;
            }
            positions.push(found?);
        }

        let mut score = 1_000i64;
        let mut prev: Option<usize> = None;
        let mut spans = Vec::with_capacity(positions.len());
        for pos in positions {
            if pos == 0 {
                score += 400;
            } else if is_word_boundary(haystack, pos) {
                score += 250;
            }
            if let Some(p) = prev {
                if pos == p + 1 {
                    score += 200;
                } else {
                    let gap = (pos - p - 1) as i64;
                    score -= gap.min(40) * 15;
                }
            }
            prev = Some(pos);
            spans.push(pos..(pos + 1));
        }
        score -= (h.len() as i64).min(500) * 3;
        return Some(MatchScore {
            score: score.clamp(100, 50_000),
            spans: merge_ranges(spans),
        });
    }

    let lowered = LowercaseMap::from_str(haystack);
    let needle = fold_term_chars(term);
    if needle.is_empty() || needle.len() > lowered.chars.len() {
        return None;
    }

    let mut positions = Vec::with_capacity(needle.len());
    let mut h_idx = 0usize;
    for &nc in &needle {
        let mut found = None;
        while h_idx < lowered.chars.len() {
            if lowered.chars[h_idx] == nc {
                found = Some(h_idx);
                h_idx += 1;
                break;
            }
            h_idx += 1;
        }
        positions.push(found?);
    }

    let mut score = 1_000i64;
    let mut prev: Option<usize> = None;
    let mut spans = Vec::with_capacity(positions.len());
    for pos in positions {
        let (orig_start, orig_end) = lowered.byte_spans[pos];
        if orig_start == 0 {
            score += 400;
        } else if is_word_boundary(haystack, orig_start) {
            score += 250;
        }
        if let Some(p) = prev {
            if pos == p + 1 {
                score += 200;
            } else {
                let gap = (pos - p - 1) as i64;
                score -= gap.min(40) * 15;
            }
        }
        prev = Some(pos);
        spans.push(orig_start..orig_end);
    }
    score -= (haystack.chars().count() as i64).min(500) * 3;
    Some(MatchScore {
        score: score.clamp(100, 50_000),
        spans: merge_ranges(spans),
    })
}

fn is_word_boundary(s: &str, byte_idx: usize) -> bool {
    let Some(before) = s.get(..byte_idx).and_then(|head| head.chars().next_back()) else {
        return true;
    };
    let Some(curr) = s.get(byte_idx..).and_then(|tail| tail.chars().next()) else {
        return false;
    };
    matches!(before, '/' | '-' | '_' | ' ' | '\t' | '\n' | '.')
        || (before.is_lowercase() && curr.is_uppercase())
}

fn fold_char_into(ch: char, mut emit: impl FnMut(char)) {
    if matches!(ch, '\u{00df}' | '\u{1e9e}') {
        emit('s');
        emit('s');
    } else {
        for lc in ch.to_lowercase() {
            emit(lc);
        }
    }
}

fn fold_term_chars(term: &str) -> Vec<char> {
    let mut out = Vec::with_capacity(term.len());
    for ch in term.chars() {
        fold_char_into(ch, |lc| out.push(lc));
    }
    out
}

struct LowercaseMap {
    chars: Vec<char>,
    byte_spans: Vec<(usize, usize)>,
}

impl LowercaseMap {
    fn from_str(input: &str) -> Self {
        let mut chars = Vec::with_capacity(input.len());
        let mut byte_spans = Vec::with_capacity(input.len());
        for (start, ch) in input.char_indices() {
            let end = start + ch.len_utf8();
            fold_char_into(ch, |lc| {
                chars.push(lc);
                byte_spans.push((start, end));
            });
        }
        Self { chars, byte_spans }
    }

    fn merged_byte_span(&self, char_start: usize, char_end: usize) -> Range<usize> {
        let start = self
            .byte_spans
            .get(char_start)
            .map_or(0, |&(orig_start, _)| orig_start);
        let end = self
            .byte_spans
            .get(char_end.saturating_sub(1))
            .map_or(start, |&(_, orig_end)| orig_end);
        start..end
    }
}

fn find_all_exact_occurrences(haystack: &str, term: &str) -> Vec<Range<usize>> {
    if haystack.is_empty() || term.is_empty() {
        return Vec::new();
    }

    if haystack.is_ascii() && term.is_ascii() {
        let h_bytes = haystack.as_bytes();
        let n_bytes = term.as_bytes();
        if n_bytes.len() > h_bytes.len() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut i = 0usize;
        while i + n_bytes.len() <= h_bytes.len() {
            if h_bytes[i..i + n_bytes.len()].eq_ignore_ascii_case(n_bytes) {
                out.push(i..(i + n_bytes.len()));
                i += n_bytes.len();
            } else {
                i += 1;
            }
        }
        return out;
    }

    let lowered = LowercaseMap::from_str(haystack);
    let needle = fold_term_chars(term);
    if needle.is_empty() || needle.len() > lowered.chars.len() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut i = 0usize;
    while i + needle.len() <= lowered.chars.len() {
        if lowered.chars[i..i + needle.len()] == needle[..] {
            out.push(lowered.merged_byte_span(i, i + needle.len()));
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

fn extract_snippet(content: &str, terms: &[&str]) -> (Option<String>, Vec<Range<usize>>) {
    if content.is_empty() || terms.is_empty() {
        return (None, Vec::new());
    }

    let mut all_hits: Vec<(usize, usize, usize)> = Vec::new();
    for (term_idx, &term) in terms.iter().enumerate() {
        for span in find_all_exact_occurrences(content, term) {
            all_hits.push((span.start, span.end, term_idx));
        }
    }

    if all_hits.is_empty() {
        return (None, Vec::new());
    }
    all_hits.sort_by_key(|&(start, end, _)| (start, end));

    // Select the densest window (~120 bytes around a match) maximizing distinct terms covered.
    let mut best_idx = 0usize;
    let mut best_score = (0usize, 0usize);
    let max_window_bytes = SNIPPET_CHARS_BEFORE + SNIPPET_CHARS_AFTER;

    for i in 0..all_hits.len() {
        let win_limit = all_hits[i].0.saturating_add(max_window_bytes);
        let mut distinct_terms = vec![false; terms.len()];
        let mut distinct_count = 0usize;
        let mut total_count = 0usize;
        for &(start, _, t_idx) in &all_hits[i..] {
            if start > win_limit {
                break;
            }
            if !distinct_terms[t_idx] {
                distinct_terms[t_idx] = true;
                distinct_count += 1;
            }
            total_count += 1;
        }
        let candidate_score = (distinct_count, total_count);
        if candidate_score > best_score {
            best_score = candidate_score;
            best_idx = i;
        }
    }

    let (anchor_start, anchor_end, _) = all_hits[best_idx];
    let win_start = char_boundary_before(content, anchor_start, SNIPPET_CHARS_BEFORE);
    let win_end = char_boundary_after(content, anchor_end, SNIPPET_CHARS_AFTER);

    let has_prefix = win_start > 0;
    let has_suffix = win_end < content.len();
    let inner = normalize_snippet_whitespace(&content[win_start..win_end]);

    let mut inner_spans = Vec::new();
    for &term in terms {
        inner_spans.extend(find_all_exact_occurrences(&inner, term));
    }
    let mut merged = merge_ranges(inner_spans);

    let mut out = String::with_capacity(inner.len() + 6);
    if has_prefix {
        out.push_str("...");
        for r in &mut merged {
            r.start += 3;
            r.end += 3;
        }
    }
    out.push_str(&inner);
    if has_suffix {
        out.push_str("...");
    }

    (Some(out), merged)
}

fn char_boundary_before(s: &str, byte_idx: usize, max_chars: usize) -> usize {
    let clamped = byte_idx.min(s.len());
    let Some(head) = s.get(..clamped) else {
        return 0;
    };
    let mut pos = clamped;
    for (count, (idx, _)) in head.char_indices().rev().enumerate() {
        pos = idx;
        if count + 1 >= max_chars {
            break;
        }
    }
    if head.chars().count() <= max_chars {
        0
    } else {
        pos
    }
}

fn char_boundary_after(s: &str, byte_idx: usize, max_chars: usize) -> usize {
    let clamped = byte_idx.min(s.len());
    let Some(tail) = s.get(clamped..) else {
        return s.len();
    };
    for (count, (idx, ch)) in tail.char_indices().enumerate() {
        if count + 1 >= max_chars {
            return clamped + idx + ch.len_utf8();
        }
    }
    s.len()
}

fn normalize_snippet_whitespace(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t' | ' ') {
            if !out.is_empty() && !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn merge_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    if ranges.is_empty() {
        return ranges;
    }
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if r.start >= r.end {
            continue;
        }
        if let Some(last) = merged.last_mut() {
            if r.start <= last.end {
                last.end = last.end.max(r.end);
                continue;
            }
        }
        merged.push(r);
    }
    merged
}

fn split_folder_and_file(rel_path: &str) -> (String, String) {
    match rel_path.rfind('/') {
        Some(pos) => (
            rel_path[..=pos].to_string(),
            rel_path[pos + 1..].to_string(),
        ),
        None => (String::new(), rel_path.to_string()),
    }
}

fn normalize_sorted_tags(tags: &[String]) -> Vec<String> {
    let mut norm: Vec<String> = tags
        .iter()
        .map(|t| t.trim_start_matches('#').to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    norm.sort();
    norm.dedup();
    norm
}

fn extract_doc_tokens(record: &NoteRecord, content: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    collect_tokens_into(&record.rel_path, &mut tokens);
    collect_tokens_into(&record.title, &mut tokens);
    for h in &record.headings {
        collect_tokens_into(&h.text, &mut tokens);
    }
    for t in &record.tags {
        collect_tokens_into(t, &mut tokens);
    }
    collect_tokens_into(content, &mut tokens);
    tokens.sort();
    tokens.dedup();
    tokens
}

fn tokenize_str(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    collect_tokens_into(text, &mut tokens);
    tokens.sort();
    tokens.dedup();
    tokens
}

fn collect_tokens_into(text: &str, out: &mut Vec<String>) {
    let mut run_start: Option<usize> = None;
    for (idx, ch) in text.char_indices() {
        if ch.is_alphanumeric() {
            if run_start.is_none() {
                run_start = Some(idx);
            }
        } else if let Some(start) = run_start.take() {
            push_run_tokens(&text[start..idx], out);
        }
    }
    if let Some(start) = run_start {
        push_run_tokens(&text[start..], out);
    }
}

fn push_run_tokens(run: &str, out: &mut Vec<String>) {
    if run.is_empty() {
        return;
    }
    out.push(run.to_lowercase());

    // Also emit CamelCase sub-segments so `QuickSwitcher` matches `"switcher"`.
    let mut seg_start = 0usize;
    let mut prev_lower = false;
    for (idx, ch) in run.char_indices() {
        if idx > seg_start && prev_lower && ch.is_uppercase() {
            out.push(run[seg_start..idx].to_lowercase());
            seg_start = idx;
        }
        prev_lower = ch.is_lowercase();
    }
    if seg_start > 0 && seg_start < run.len() {
        out.push(run[seg_start..].to_lowercase());
    }
}

fn insert_sorted_id(map: &mut BTreeMap<String, Vec<NoteId>>, key: &str, id: NoteId) {
    if let Some(list) = map.get_mut(key) {
        if let Err(pos) = list.binary_search(&id) {
            list.insert(pos, id);
        }
    } else {
        map.insert(key.to_string(), vec![id]);
    }
}

fn remove_sorted_id(map: &mut BTreeMap<String, Vec<NoteId>>, key: &str, id: NoteId) {
    let should_remove = if let Some(list) = map.get_mut(key) {
        if let Ok(pos) = list.binary_search(&id) {
            list.remove(pos);
        }
        list.is_empty()
    } else {
        false
    };
    if should_remove {
        map.remove(key);
    }
}

fn collect_prefix_ids(map: &BTreeMap<String, Vec<NoteId>>, prefix: &str) -> Vec<NoteId> {
    if prefix.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<NoteId> = Vec::new();
    for (key, ids) in map.range(prefix.to_string()..) {
        if !key.starts_with(prefix) {
            break;
        }
        out.extend_from_slice(ids);
    }
    out.sort();
    out.dedup();
    out
}

fn intersect_sorted_ids(a: &[NoteId], b: &[NoteId]) -> Vec<NoteId> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                out.push(a[i]);
                i += 1;
                j += 1;
            }
        }
    }
    out
}

fn union_sorted_ids(a: &[NoteId], b: &[NoteId]) -> Vec<NoteId> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    out.extend_from_slice(a);
    out.extend_from_slice(b);
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{NoteIndex, UpsertOutcome};

    fn insert_both(
        note_idx: &mut NoteIndex,
        search_idx: &mut SearchIndex,
        rel_path: &str,
        content: &str,
        modified_ns: u64,
    ) -> NoteId {
        let id = match note_idx.upsert_note(rel_path, content, modified_ns) {
            UpsertOutcome::Inserted { id }
            | UpsertOutcome::Updated { id }
            | UpsertOutcome::Unchanged { id } => id,
        };
        let rec = note_idx.get_note(id).expect("record exists");
        search_idx.upsert_note(rec, content);
        id
    }

    #[test]
    fn empty_and_zero_limit_queries_are_deterministic() {
        let mut ni = NoteIndex::new();
        let mut si = SearchIndex::new();
        insert_both(&mut ni, &mut si, "b/beta.md", "# Beta\n## Sub\n#tag1", 100);
        insert_both(
            &mut ni,
            &mut si,
            "a/alpha.md",
            "# Alpha\n## Intro\n#tag2",
            200,
        );
        insert_both(&mut ni, &mut si, "a/tie.md", "# Tie", 200);

        let all = si.search(SearchQuery {
            text: "   ",
            mode: SearchMode::All,
            limit: 10,
        });
        assert_eq!(all.total_matches, 3);
        let paths: Vec<&str> = all.hits.iter().map(|h| h.rel_path.as_str()).collect();
        assert_eq!(paths, vec!["a/alpha.md", "a/tie.md", "b/beta.md"]);
        assert!(all.hits.iter().all(|h| h.primary_matches.is_empty()));

        let zero_limit = si.search(SearchQuery {
            text: "",
            mode: SearchMode::Headings,
            limit: 0,
        });
        assert_eq!(zero_limit.total_matches, 5);
        assert!(zero_limit.hits.is_empty());
    }

    #[test]
    fn exact_substring_outranks_fuzzy_and_title_outranks_body() {
        let mut ni = NoteIndex::new();
        let mut si = SearchIndex::new();
        let body_id = insert_both(
            &mut ni,
            &mut si,
            "notes/other.md",
            "# Other Note\nThis mentions rust-index in the body only.",
            100,
        );
        let fuzzy_id = insert_both(
            &mut ni,
            &mut si,
            "notes/rx.md",
            "# Rapid Unified Storage Tooling\nDetails",
            200,
        );
        let title_id = insert_both(
            &mut ni,
            &mut si,
            "Rust-Core/rust-indexing-engine.md",
            "# Rust Indexing Engine\nFast SIMD inverted index.",
            50,
        );

        let resp = si.search(SearchQuery::new("rust"));
        assert_eq!(resp.hits[0].note_id, title_id);
        assert!(resp.hits[0].score > resp.hits[1].score);
        let ids: Vec<NoteId> = resp.hits.iter().map(|h| h.note_id).collect();
        assert!(ids.contains(&body_id));
        assert!(ids.contains(&fuzzy_id));

        // Exact substring "rust" must outscore fuzzy match in fuzzy_id ("R...u...s...t").
        let body_hit = resp.hits.iter().find(|h| h.note_id == body_id).unwrap();
        let fuzzy_hit = resp.hits.iter().find(|h| h.note_id == fuzzy_id).unwrap();
        assert!(body_hit.score > fuzzy_hit.score);
    }

    #[test]
    fn unicode_multibyte_and_expanding_case_folds_produce_valid_utf8_ranges() {
        let mut ni = NoteIndex::new();
        let mut si = SearchIndex::new();
        let text =
            "# \u{0130}stanbul Café \u{1f980}\n\nLine with \u{0130}stanbul and résumé and 日本語.";
        insert_both(&mut ni, &mut si, "unicode/\u{0130}stanbul.md", text, 1);

        for q in ["i", "\u{0130}stan", "café", "résumé", "日本語", "\u{1f980}"] {
            let resp = si.search(SearchQuery::new(q));
            assert!(!resp.hits.is_empty(), "expected hit for query {q:?}");
            for hit in &resp.hits {
                for r in &hit.primary_matches {
                    assert!(hit.primary_text.is_char_boundary(r.start));
                    assert!(hit.primary_text.is_char_boundary(r.end));
                    let _ = &hit.primary_text[r.clone()];
                }
                for r in &hit.path_matches {
                    assert!(hit.rel_path.is_char_boundary(r.start));
                    assert!(hit.rel_path.is_char_boundary(r.end));
                    let _ = &hit.rel_path[r.clone()];
                }
                if let Some(snip) = &hit.snippet {
                    for r in &hit.snippet_matches {
                        assert!(snip.is_char_boundary(r.start));
                        assert!(snip.is_char_boundary(r.end));
                        let _ = &snip[r.clone()];
                    }
                }
            }
        }
    }

    #[test]
    fn snippet_handles_boundaries_crlf_tabs_and_ellipsis_offset() {
        let mut ni = NoteIndex::new();
        let mut si = SearchIndex::new();
        let prefix_pad = "alpha ".repeat(20);
        let suffix_pad = " omega".repeat(20);
        let content =
            format!("# Title\r\n{prefix_pad}first\tline\r\nwith\tSIMD\tindex\nhere{suffix_pad}");
        insert_both(&mut ni, &mut si, "doc.md", &content, 1);

        let resp = si.search(SearchQuery::new("simd index"));
        assert_eq!(resp.hits.len(), 1);
        let hit = &resp.hits[0];
        let snip = hit.snippet.as_ref().expect("snippet expected");
        assert!(snip.starts_with("..."));
        assert!(snip.ends_with("..."));
        assert!(!snip.contains('\n'));
        assert!(!snip.contains('\t'));
        assert!(!hit.snippet_matches.is_empty());
        for r in &hit.snippet_matches {
            let matched = &snip[r.clone()];
            assert!(
                matched.eq_ignore_ascii_case("simd") || matched.eq_ignore_ascii_case("index"),
                "unexpected snippet match slice: {matched:?}"
            );
        }

        // Match right at byte 0 has no leading "...".
        insert_both(&mut ni, &mut si, "start.md", "Target right at start", 2);
        let start_resp = si.search(SearchQuery::new("target"));
        let start_hit = start_resp
            .hits
            .iter()
            .find(|h| h.rel_path == "start.md")
            .unwrap();
        let start_snip = start_hit.snippet.as_ref().unwrap();
        assert!(!start_snip.starts_with("..."));
        assert_eq!(&start_snip[start_hit.snippet_matches[0].clone()], "Target");
    }

    #[test]
    fn incremental_update_and_remove_purge_stale_postings() {
        let mut ni = NoteIndex::new();
        let mut si = SearchIndex::new();
        let id = insert_both(
            &mut ni,
            &mut si,
            "note.md",
            "---\ntags: [obsolete]\n---\n# Old Title\nphantomword",
            1,
        );

        assert_eq!(si.search(SearchQuery::new("phantomword")).total_matches, 1);
        assert_eq!(
            si.search(SearchQuery {
                text: "obsolete",
                mode: SearchMode::Tags,
                limit: 10
            })
            .total_matches,
            1
        );

        // Update removes old tokens/tags.
        insert_both(
            &mut ni,
            &mut si,
            "note.md",
            "---\ntags: [fresh]\n---\n# New Title\nnewword",
            2,
        );
        assert_eq!(si.search(SearchQuery::new("phantomword")).total_matches, 0);
        assert_eq!(
            si.search(SearchQuery {
                text: "obsolete",
                mode: SearchMode::Tags,
                limit: 10
            })
            .total_matches,
            0
        );
        assert_eq!(si.search(SearchQuery::new("newword")).total_matches, 1);

        // Remove and recycle slot ID cleanly.
        ni.remove_note("note.md");
        assert!(si.remove_note(id));
        assert_eq!(si.search(SearchQuery::new("newword")).total_matches, 0);

        let recycled = insert_both(&mut ni, &mut si, "recycled.md", "# Recycled\nclean", 3);
        assert_eq!(recycled, id);
        assert_eq!(si.search(SearchQuery::new("newword")).total_matches, 0);
        assert_eq!(si.search(SearchQuery::new("clean")).total_matches, 1);
    }

    #[test]
    fn modes_filter_notes_headings_and_tags_accurately() {
        let mut ni = NoteIndex::new();
        let mut si = SearchIndex::new();
        insert_both(
            &mut ni,
            &mut si,
            "arch/engine.md",
            "---\ntags: [rust-core]\n---\n# Engine Overview\n## Memory Layout\nBody discusses quantum.",
            1,
        );

        // "quantum" is only in body, so SearchMode::Notes must NOT match it.
        assert_eq!(
            si.search(SearchQuery {
                text: "quantum",
                mode: SearchMode::Notes,
                limit: 10
            })
            .total_matches,
            0
        );

        // SearchMode::Headings matches heading metadata.
        let h_resp = si.search(SearchQuery {
            text: "memory",
            mode: SearchMode::Headings,
            limit: 10,
        });
        assert_eq!(h_resp.total_matches, 1);
        assert!(matches!(
            h_resp.hits[0].kind,
            SearchHitKind::Heading {
                level: 2,
                line: 5,
                ..
            }
        ));

        // SearchMode::Tags handles optional leading `#`.
        let t_resp = si.search(SearchQuery {
            text: "#rust-core",
            mode: SearchMode::Tags,
            limit: 10,
        });
        assert_eq!(t_resp.total_matches, 1);
        assert!(matches!(
            t_resp.hits[0].kind,
            SearchHitKind::Tag { ref tag } if tag == "rust-core"
        ));
    }

    #[test]
    fn midword_substring_fallback_works_in_all_mode() {
        let mut ni = NoteIndex::new();
        let mut si = SearchIndex::new();
        insert_both(
            &mut ni,
            &mut si,
            "mem.md",
            "# Memory\nCustom reallocator design.",
            1,
        );

        let resp = si.search(SearchQuery::new("alloc"));
        assert_eq!(resp.total_matches, 1);
        assert_eq!(resp.hits[0].rel_path, "mem.md");
    }

    #[test]
    fn tags_mode_handles_separated_hash_token_without_false_positives() {
        let mut ni = NoteIndex::new();
        let mut si = SearchIndex::new();
        insert_both(
            &mut ni,
            &mut si,
            "multi.md",
            "---\ntags: [rust, systems, graph]\n---\n# Multi Tag",
            1,
        );

        let resp = si.search(SearchQuery {
            text: "# rust",
            mode: SearchMode::Tags,
            limit: 10,
        });
        assert_eq!(resp.total_matches, 1);
        assert!(matches!(
            &resp.hits[0].kind,
            SearchHitKind::Tag { tag } if tag == "rust"
        ));

        let hash_only = si.search(SearchQuery {
            text: "#",
            mode: SearchMode::Tags,
            limit: 10,
        });
        assert_eq!(hash_only.total_matches, 3);
    }

    #[test]
    fn empty_index_and_rebuild_from_note_index_across_all_modes() {
        let empty = SearchIndex::new();
        assert!(empty.is_empty());
        for mode in [
            SearchMode::All,
            SearchMode::Notes,
            SearchMode::Headings,
            SearchMode::Tags,
        ] {
            for q in ["", "rust"] {
                let resp = empty.search(SearchQuery {
                    text: q,
                    mode,
                    limit: 10,
                });
                assert_eq!(resp.total_matches, 0);
                assert!(resp.hits.is_empty());
            }
        }

        let mut ni = NoteIndex::new();
        let c1 = "---\ntags: [alpha]\n---\n# Alpha Title\n## Section One\nBody alpha";
        let c2 = "---\ntags: [beta]\n---\n# Beta Title\nBody beta";
        ni.upsert_note("alpha.md", c1, 10);
        ni.upsert_note("beta.md", c2, 20);

        let mut si = SearchIndex::new();
        si.rebuild_from_note_index(&ni, |rec| match rec.rel_path.as_str() {
            "alpha.md" => Some(c1),
            "beta.md" => Some(c2),
            _ => None,
        });
        assert_eq!(si.len(), 2);
        assert_eq!(
            si.search(SearchQuery {
                text: "section",
                mode: SearchMode::Headings,
                limit: 10,
            })
            .total_matches,
            1
        );
        assert_eq!(
            si.search(SearchQuery {
                text: "beta",
                mode: SearchMode::Tags,
                limit: 10,
            })
            .total_matches,
            1
        );
    }

    #[test]
    fn eszett_expanding_case_fold_highlights_valid_utf8_ranges() {
        let mut ni = NoteIndex::new();
        let mut si = SearchIndex::new();
        insert_both(
            &mut ni,
            &mut si,
            "de/strasse.md",
            "# Gro\u{00df}e Stra\u{00df}e\n\nWalking down Gro\u{00df}e STRASSE today.",
            1,
        );

        for q in ["ss", "\u{00df}", "strasse"] {
            let resp = si.search(SearchQuery::new(q));
            assert_eq!(resp.total_matches, 1, "expected hit for {q:?}");
            let hit = &resp.hits[0];
            assert!(!hit.primary_matches.is_empty());
            for r in &hit.primary_matches {
                assert!(hit.primary_text.is_char_boundary(r.start));
                assert!(hit.primary_text.is_char_boundary(r.end));
                let _ = &hit.primary_text[r.clone()];
            }
            if let Some(snip) = &hit.snippet {
                for r in &hit.snippet_matches {
                    assert!(snip.is_char_boundary(r.start));
                    assert!(snip.is_char_boundary(r.end));
                    let _ = &snip[r.clone()];
                }
            }
        }
    }

    #[test]
    fn hydrate_metadata_powers_queries_and_allows_incremental_body_upsert() {
        let mut ni = NoteIndex::new();
        let body = "---\ntags: [perf, cache]\n---\n# Instant Cold Start\n## Wire Format\nSecret body token: xylophone.";
        let id = match ni.upsert_note("arch/cache.md", body, 42) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };

        let mut si = SearchIndex::new();
        si.hydrate_metadata(&ni);
        assert_eq!(si.len(), 1);

        // Notes, Headings, Tags, and metadata All queries work before body hydration.
        assert_eq!(
            si.search(SearchQuery {
                text: "instant",
                mode: SearchMode::Notes,
                limit: 10
            })
            .total_matches,
            1
        );
        assert_eq!(
            si.search(SearchQuery {
                text: "wire",
                mode: SearchMode::Headings,
                limit: 10
            })
            .total_matches,
            1
        );
        assert_eq!(
            si.search(SearchQuery {
                text: "cache",
                mode: SearchMode::Tags,
                limit: 10
            })
            .total_matches,
            1
        );
        assert_eq!(si.search(SearchQuery::new("instant")).total_matches, 1);
        assert_eq!(si.search(SearchQuery::new("xylophone")).total_matches, 0);

        // Incremental body hydration enables full-text body search cleanly.
        let rec = ni.get_note(id).expect("record exists");
        si.upsert_note(rec, body);
        assert_eq!(si.search(SearchQuery::new("xylophone")).total_matches, 1);
    }
}
