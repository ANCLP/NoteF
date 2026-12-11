//! Dense-ID in-memory bidirectional backlink graph and incremental note index.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::parser::parse_markdown;

/// Compact generational/slot identifier for an indexed note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NoteId(u32);

impl NoteId {
    /// Returns the underlying `u32` slot index.
    #[must_use]
    pub fn as_u32(self) -> u32 {
        self.0
    }
}

/// Owned heading metadata stored in [`NoteRecord`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedHeading {
    /// Heading level (`1..=6`).
    pub level: u8,
    /// Heading text.
    pub text: String,
    /// 1-based line number.
    pub line: u32,
}

/// Owned wikilink metadata stored in [`NoteRecord`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedWikiLink {
    /// Target note path or stem (empty for local `[[#heading]]` links).
    pub target: String,
    /// Optional `#heading` anchor.
    pub heading: Option<String>,
    /// Optional `|alias` display text.
    pub alias: Option<String>,
    /// Whether this link is an embed (`![[...]]`).
    pub is_embed: bool,
    /// 1-based line number.
    pub line: u32,
}

/// Owned metadata for an indexed note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteRecord {
    /// Dense arena ID assigned to this note.
    pub id: NoteId,
    /// Forward-slash-normalized vault-relative path (e.g. `"folder/note.md"`).
    pub rel_path: String,
    /// File stem without `.md` extension.
    pub stem: String,
    /// Display title (first H1 heading, frontmatter `title`, or stem fallback).
    pub title: String,
    /// 64-bit FNV-1a hash of the note content bytes.
    pub content_hash: u64,
    /// Last modification timestamp in nanoseconds since the Unix epoch.
    pub modified_ns: u64,
    /// Headings extracted from the note.
    pub headings: Vec<OwnedHeading>,
    /// Frontmatter aliases declared by the note.
    pub aliases: Vec<String>,
    /// Combined frontmatter and inline tags (without leading `#`).
    pub tags: Vec<String>,
    /// Outgoing wikilinks and embeds parsed from the note.
    pub outgoing_links: Vec<OwnedWikiLink>,
}

/// An incoming reference from another note to a target [`NoteId`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklinkRef {
    /// ID of the note containing the wikilink.
    pub source: NoteId,
    /// 1-based line number in the source note.
    pub line: u32,
    /// Optional `#heading` anchor referenced by the link.
    pub heading: Option<String>,
    /// Optional `|alias` display text used by the link.
    pub alias: Option<String>,
    /// Whether the reference is an embed (`![[...]]`).
    pub is_embed: bool,
}

/// Result of an incremental [`NoteIndex::upsert_note`] operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpsertOutcome {
    /// A new note was inserted into the index.
    Inserted {
        /// Assigned note ID.
        id: NoteId,
    },
    /// An existing note had changed content and was incrementally re-indexed.
    Updated {
        /// Existing note ID.
        id: NoteId,
    },
    /// Content hash matched the indexed note; only `modified_ns` was updated.
    Unchanged {
        /// Existing note ID.
        id: NoteId,
    },
}

/// Summary returned by [`NoteIndex::remove_note`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedNote {
    /// Recycled ID of the removed note.
    pub id: NoteId,
    /// Vault-relative path of the removed note.
    pub rel_path: String,
    /// Number of incoming backlink edges demoted back to unresolved references.
    pub demoted_backlinks: usize,
}

#[derive(Debug, Clone)]
struct NoteEntry {
    record: NoteRecord,
    resolved_targets: Vec<NoteId>,
    unresolved_targets: Vec<String>,
}

/// In-memory incremental vault index and bidirectional backlink graph.
#[derive(Debug, Default)]
pub struct NoteIndex {
    entries: Vec<Option<NoteEntry>>,
    free_ids: Vec<u32>,
    path_to_id: HashMap<String, NoteId>,
    lower_path_no_ext_to_ids: HashMap<String, Vec<NoteId>>,
    stem_to_ids: HashMap<String, Vec<NoteId>>,
    alias_to_ids: HashMap<String, Vec<NoteId>>,
    tag_to_notes: HashMap<String, HashSet<NoteId>>,
    backlinks: HashMap<NoteId, Vec<BacklinkRef>>,
    unresolved_backlinks: HashMap<String, Vec<NoteId>>,
}

impl NoteIndex {
    /// Creates an empty [`NoteIndex`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of active notes in the index.
    #[must_use]
    pub fn len(&self) -> usize {
        self.path_to_id.len()
    }

    /// Returns `true` if no notes are indexed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.path_to_id.is_empty()
    }

    /// Looks up a [`NoteRecord`] by [`NoteId`] in `O(1)` time.
    #[must_use]
    pub fn get_note(&self, id: NoteId) -> Option<&NoteRecord> {
        self.entries
            .get(id.0 as usize)
            .and_then(|slot| slot.as_ref())
            .map(|entry| &entry.record)
    }

    /// Looks up a [`NoteId`] by vault-relative path.
    #[must_use]
    pub fn id_by_path(&self, rel_path: &str) -> Option<NoteId> {
        let norm = normalize_path_str(rel_path);
        self.path_to_id.get(&norm).copied()
    }

    /// Looks up a [`NoteRecord`] by vault-relative path.
    #[must_use]
    pub fn note_by_path(&self, rel_path: &str) -> Option<&NoteRecord> {
        let id = self.id_by_path(rel_path)?;
        self.get_note(id)
    }

    /// Iterates over all active [`NoteRecord`] entries in the index without touching disk.
    pub fn iter_notes(&self) -> impl Iterator<Item = &NoteRecord> {
        self.entries
            .iter()
            .filter_map(|slot| slot.as_ref().map(|entry| &entry.record))
    }

    /// Returns all indexed note `rel_path`s residing under `dir_rel_path`, sorted deterministically.
    #[must_use]
    pub fn paths_under_dir(&self, dir_rel_path: &str) -> Vec<String> {
        let norm = normalize_path_str(dir_rel_path);
        let trimmed = norm.trim_end_matches('/');
        if trimmed.is_empty() {
            return Vec::new();
        }
        let prefix = format!("{trimmed}/");
        let mut paths: Vec<String> = self
            .path_to_id
            .keys()
            .filter(|path| path.starts_with(&prefix))
            .cloned()
            .collect();
        paths.sort();
        paths
    }

    /// Returns all incoming backlink references pointing to `id` in `O(1)` time.
    #[must_use]
    pub fn backlinks_for(&self, id: NoteId) -> &[BacklinkRef] {
        self.backlinks.get(&id).map_or(&[], Vec::as_slice)
    }

    /// Returns resolved outgoing target [`NoteId`]s for `id`.
    #[must_use]
    pub fn resolved_targets_for(&self, id: NoteId) -> &[NoteId] {
        self.entries
            .get(id.0 as usize)
            .and_then(|slot| slot.as_ref())
            .map_or(&[], |entry| entry.resolved_targets.as_slice())
    }

    /// Returns normalized unresolved target keys referenced by `id`.
    #[must_use]
    pub fn unresolved_targets_for(&self, id: NoteId) -> &[String] {
        self.entries
            .get(id.0 as usize)
            .and_then(|slot| slot.as_ref())
            .map_or(&[], |entry| entry.unresolved_targets.as_slice())
    }

    /// Returns source [`NoteId`]s that have an unresolved wikilink matching `target`.
    #[must_use]
    pub fn unresolved_backlinks_for(&self, target: &str) -> &[NoteId] {
        let key = normalize_target_key(target);
        self.unresolved_backlinks
            .get(&key)
            .map_or(&[], Vec::as_slice)
    }

    /// Returns all note IDs associated with `tag` (case-insensitive, with or without `#`).
    #[must_use]
    pub fn notes_with_tag(&self, tag: &str) -> Option<&HashSet<NoteId>> {
        let key = tag.trim().trim_start_matches('#').to_lowercase();
        self.tag_to_notes.get(&key)
    }

    /// Resolves a raw wikilink target string using exact path -> stem -> alias priority.
    #[must_use]
    pub fn resolve_target(&self, raw_target: &str) -> Option<NoteId> {
        let cleaned = clean_raw_target(raw_target);
        if cleaned.is_empty() {
            return None;
        }

        // 1. Exact path match (with or without `.md`).
        if let Some(&id) = self.path_to_id.get(&cleaned) {
            return Some(id);
        }
        if !ends_with_md_ignore_case(&cleaned) {
            let with_ext = format!("{cleaned}.md");
            if let Some(&id) = self.path_to_id.get(&with_ext) {
                return Some(id);
            }
        }

        // 1b. Case-insensitive path match (without `.md`).
        let path_key = normalize_target_key(&cleaned);
        if let Some(ids) = self.lower_path_no_ext_to_ids.get(&path_key) {
            if let Some(best) = self.pick_deterministic(ids) {
                return Some(best);
            }
        }

        // 2. Stem match (only when target does not specify a folder prefix).
        if !cleaned.contains('/') {
            if let Some(ids) = self.stem_to_ids.get(&path_key) {
                if let Some(best) = self.pick_deterministic(ids) {
                    return Some(best);
                }
            }
        }

        // 3. Alias match.
        let alias_key = cleaned.to_lowercase();
        if let Some(ids) = self.alias_to_ids.get(&alias_key) {
            if let Some(best) = self.pick_deterministic(ids) {
                return Some(best);
            }
        }

        None
    }

    /// Incrementally inserts or updates a note in `O(file_bytes + deg(note))` time.
    pub fn upsert_note(
        &mut self,
        rel_path: &str,
        content: &str,
        modified_ns: u64,
    ) -> UpsertOutcome {
        let norm_path = normalize_path_str(rel_path);
        let content_hash = fnv1a_64(content.as_bytes());

        if let Some(&existing_id) = self.path_to_id.get(&norm_path) {
            if let Some(Some(entry)) = self.entries.get_mut(existing_id.0 as usize) {
                if entry.record.content_hash == content_hash {
                    entry.record.modified_ns = modified_ns;
                    return UpsertOutcome::Unchanged { id: existing_id };
                }
            }

            let old_aliases = self
                .get_note(existing_id)
                .map(|r| r.aliases.clone())
                .unwrap_or_default();

            self.detach_outgoing_edges(existing_id);
            self.detach_lookup_indices(existing_id);

            let record =
                build_note_record(existing_id, norm_path, content, content_hash, modified_ns);
            let aliases_changed = old_aliases != record.aliases;

            if let Some(slot) = self.entries.get_mut(existing_id.0 as usize) {
                *slot = Some(NoteEntry {
                    record,
                    resolved_targets: Vec::new(),
                    unresolved_targets: Vec::new(),
                });
            }

            self.attach_lookup_indices(existing_id);
            self.attach_outgoing_edges(existing_id);

            if aliases_changed {
                let incoming_sources: Vec<NoteId> = self
                    .backlinks
                    .get(&existing_id)
                    .map(|refs| collect_unique_sources(refs, existing_id))
                    .unwrap_or_default();
                for src in incoming_sources {
                    self.re_resolve_note_edges(src);
                }
            }

            self.promote_unresolved_for(existing_id);
            return UpsertOutcome::Updated { id: existing_id };
        }

        let id = self.alloc_id();
        let record = build_note_record(id, norm_path, content, content_hash, modified_ns);
        let entry = NoteEntry {
            record,
            resolved_targets: Vec::new(),
            unresolved_targets: Vec::new(),
        };

        let idx = id.0 as usize;
        if idx < self.entries.len() {
            self.entries[idx] = Some(entry);
        } else {
            self.entries.push(Some(entry));
        }

        self.attach_lookup_indices(id);
        self.attach_outgoing_edges(id);
        self.promote_unresolved_for(id);

        UpsertOutcome::Inserted { id }
    }

    /// Incrementally removes a note, demoting incoming backlinks back to unresolved edges.
    pub fn remove_note(&mut self, rel_path: &str) -> Option<RemovedNote> {
        let norm_path = normalize_path_str(rel_path);
        let id = self.path_to_id.get(&norm_path).copied()?;

        self.detach_outgoing_edges(id);
        self.detach_lookup_indices(id);

        let incoming = self.backlinks.remove(&id).unwrap_or_default();
        let demoted_backlinks = incoming.len();
        let affected_sources = collect_unique_sources(&incoming, id);

        if let Some(slot) = self.entries.get_mut(id.0 as usize) {
            *slot = None;
        }
        self.free_ids.push(id.0);

        for src in affected_sources {
            self.re_resolve_note_edges(src);
        }

        Some(RemovedNote {
            id,
            rel_path: norm_path,
            demoted_backlinks,
        })
    }

    fn alloc_id(&mut self) -> NoteId {
        if let Some(recycled) = self.free_ids.pop() {
            NoteId(recycled)
        } else {
            NoteId(self.entries.len() as u32)
        }
    }

    fn pick_deterministic(&self, ids: &[NoteId]) -> Option<NoteId> {
        let mut best: Option<(usize, &str, NoteId)> = None;
        for &id in ids {
            let Some(rec) = self.get_note(id) else {
                continue;
            };
            let cand = (rec.rel_path.len(), rec.rel_path.as_str(), id);
            match best {
                None => best = Some(cand),
                Some((best_len, best_path, _)) => {
                    if cand.0 < best_len || (cand.0 == best_len && cand.1 < best_path) {
                        best = Some(cand);
                    }
                }
            }
        }
        best.map(|(_, _, id)| id)
    }

    fn attach_lookup_indices(&mut self, id: NoteId) {
        let Some(rec) = self.get_note(id).cloned() else {
            return;
        };

        self.path_to_id.insert(rec.rel_path.clone(), id);

        let lower_path_key = normalize_target_key(&rec.rel_path);
        push_unique_id(&mut self.lower_path_no_ext_to_ids, lower_path_key, id);

        let stem_key = rec.stem.to_lowercase();
        if !stem_key.is_empty() {
            push_unique_id(&mut self.stem_to_ids, stem_key, id);
        }

        for alias in &rec.aliases {
            let alias_key = alias.trim().to_lowercase();
            if !alias_key.is_empty() {
                push_unique_id(&mut self.alias_to_ids, alias_key, id);
            }
        }

        for tag in &rec.tags {
            let tag_key = tag.trim_start_matches('#').to_lowercase();
            if !tag_key.is_empty() {
                self.tag_to_notes.entry(tag_key).or_default().insert(id);
            }
        }
    }

    fn detach_lookup_indices(&mut self, id: NoteId) {
        let Some(rec) = self.get_note(id).cloned() else {
            return;
        };

        self.path_to_id.remove(&rec.rel_path);

        let lower_path_key = normalize_target_key(&rec.rel_path);
        remove_id_from_map(&mut self.lower_path_no_ext_to_ids, &lower_path_key, id);

        let stem_key = rec.stem.to_lowercase();
        remove_id_from_map(&mut self.stem_to_ids, &stem_key, id);

        for alias in &rec.aliases {
            let alias_key = alias.trim().to_lowercase();
            remove_id_from_map(&mut self.alias_to_ids, &alias_key, id);
        }

        for tag in &rec.tags {
            let tag_key = tag.trim_start_matches('#').to_lowercase();
            if let Some(set) = self.tag_to_notes.get_mut(&tag_key) {
                set.remove(&id);
                if set.is_empty() {
                    self.tag_to_notes.remove(&tag_key);
                }
            }
        }
    }

    fn attach_outgoing_edges(&mut self, source_id: NoteId) {
        let Some(links) = self.get_note(source_id).map(|r| r.outgoing_links.clone()) else {
            return;
        };

        let mut resolved_targets = Vec::new();
        let mut unresolved_targets = Vec::new();

        for link in links {
            if link.target.is_empty() {
                continue;
            }

            if let Some(target_id) = self.resolve_target(&link.target) {
                if !resolved_targets.contains(&target_id) {
                    resolved_targets.push(target_id);
                }
                self.backlinks
                    .entry(target_id)
                    .or_default()
                    .push(BacklinkRef {
                        source: source_id,
                        line: link.line,
                        heading: link.heading,
                        alias: link.alias,
                        is_embed: link.is_embed,
                    });
            } else {
                let key = normalize_target_key(&link.target);
                if !key.is_empty() && !unresolved_targets.contains(&key) {
                    unresolved_targets.push(key.clone());
                    push_unique_id(&mut self.unresolved_backlinks, key, source_id);
                }
            }
        }

        if let Some(Some(entry)) = self.entries.get_mut(source_id.0 as usize) {
            entry.resolved_targets = resolved_targets;
            entry.unresolved_targets = unresolved_targets;
        }
    }

    fn detach_outgoing_edges(&mut self, source_id: NoteId) {
        let (resolved, unresolved) = match self.entries.get_mut(source_id.0 as usize) {
            Some(Some(entry)) => (
                std::mem::take(&mut entry.resolved_targets),
                std::mem::take(&mut entry.unresolved_targets),
            ),
            _ => return,
        };

        for target_id in resolved {
            if let Some(refs) = self.backlinks.get_mut(&target_id) {
                refs.retain(|r| r.source != source_id);
                if refs.is_empty() {
                    self.backlinks.remove(&target_id);
                }
            }
        }

        for key in unresolved {
            remove_id_from_map(&mut self.unresolved_backlinks, &key, source_id);
        }
    }

    fn re_resolve_note_edges(&mut self, source_id: NoteId) {
        if self.get_note(source_id).is_none() {
            return;
        }
        self.detach_outgoing_edges(source_id);
        self.attach_outgoing_edges(source_id);
    }

    fn promote_unresolved_for(&mut self, id: NoteId) {
        let Some(rec) = self.get_note(id) else {
            return;
        };

        let mut candidate_keys = Vec::new();
        candidate_keys.push(normalize_target_key(&rec.rel_path));
        if !rec.stem.is_empty() {
            candidate_keys.push(rec.stem.to_lowercase());
        }
        for alias in &rec.aliases {
            let alias_key = alias.trim().to_lowercase();
            if !alias_key.is_empty() {
                candidate_keys.push(alias_key);
            }
        }

        let mut sources_to_refresh: Vec<NoteId> = Vec::new();
        for key in candidate_keys {
            if let Some(sources) = self.unresolved_backlinks.get(&key) {
                for &src in sources {
                    if !sources_to_refresh.contains(&src) {
                        sources_to_refresh.push(src);
                    }
                }
            }
        }

        for src in sources_to_refresh {
            self.re_resolve_note_edges(src);
        }
    }
}

fn build_note_record(
    id: NoteId,
    rel_path: String,
    content: &str,
    content_hash: u64,
    modified_ns: u64,
) -> NoteRecord {
    let parsed = parse_markdown(content);
    let stem = Path::new(&rel_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&rel_path)
        .to_string();

    let headings: Vec<OwnedHeading> = parsed
        .headings
        .iter()
        .map(|h| OwnedHeading {
            level: h.level,
            text: h.text.to_string(),
            line: h.line,
        })
        .collect();

    let mut aliases: Vec<String> = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    let mut seen_tags: HashSet<String> = HashSet::new();
    let mut fm_title: Option<String> = None;

    if let Some(fm) = &parsed.frontmatter {
        for alias in &fm.aliases {
            let trimmed = alias.trim();
            if !trimmed.is_empty() {
                aliases.push(trimmed.to_string());
            }
        }
        for tag in &fm.tags {
            let norm = tag.trim_start_matches('#').to_string();
            if !norm.is_empty() && seen_tags.insert(norm.to_lowercase()) {
                tags.push(norm);
            }
        }
        for entry in &fm.entries {
            if entry.key.eq_ignore_ascii_case("title") {
                if let crate::parser::FrontmatterValue::Scalar(t) = entry.value {
                    if !t.trim().is_empty() {
                        fm_title = Some(t.trim().to_string());
                    }
                }
            }
        }
    }

    for tag in &parsed.tags {
        if seen_tags.insert(tag.name.to_lowercase()) {
            tags.push(tag.name.to_string());
        }
    }

    let title = headings
        .iter()
        .find(|h| h.level == 1 && !h.text.trim().is_empty())
        .map(|h| h.text.clone())
        .or(fm_title)
        .unwrap_or_else(|| stem.clone());

    let outgoing_links = parsed
        .wikilinks
        .iter()
        .map(|wl| OwnedWikiLink {
            target: wl.target.to_string(),
            heading: wl.heading.map(ToString::to_string),
            alias: wl.alias.map(ToString::to_string),
            is_embed: wl.is_embed,
            line: wl.line,
        })
        .collect();

    NoteRecord {
        id,
        rel_path,
        stem,
        title,
        content_hash,
        modified_ns,
        headings,
        aliases,
        tags,
        outgoing_links,
    }
}

fn collect_unique_sources(refs: &[BacklinkRef], exclude: NoteId) -> Vec<NoteId> {
    let mut out = Vec::new();
    for r in refs {
        if r.source != exclude && !out.contains(&r.source) {
            out.push(r.source);
        }
    }
    out
}

fn push_unique_id(map: &mut HashMap<String, Vec<NoteId>>, key: String, id: NoteId) {
    let list = map.entry(key).or_default();
    if !list.contains(&id) {
        list.push(id);
    }
}

fn remove_id_from_map(map: &mut HashMap<String, Vec<NoteId>>, key: &str, id: NoteId) {
    if let Some(list) = map.get_mut(key) {
        list.retain(|&x| x != id);
        if list.is_empty() {
            map.remove(key);
        }
    }
}

fn normalize_path_str(path: &str) -> String {
    let replaced = path.trim().replace('\\', "/");
    let stripped = replaced.trim_start_matches("./");
    stripped.to_string()
}

fn clean_raw_target(raw: &str) -> String {
    let replaced = raw.trim().replace('\\', "/");
    replaced.trim_start_matches("./").to_string()
}

fn ends_with_md_ignore_case(s: &str) -> bool {
    s.len() >= 3 && s[s.len() - 3..].eq_ignore_ascii_case(".md")
}

fn normalize_target_key(raw: &str) -> String {
    let cleaned = clean_raw_target(raw);
    let no_ext = if ends_with_md_ignore_case(&cleaned) {
        &cleaned[..cleaned.len() - 3]
    } else {
        cleaned.as_str()
    };
    no_ext.to_lowercase()
}

/// Computes a fast deterministic 64-bit FNV-1a content hash.
#[must_use]
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idempotent_reupsert_short_circuits_on_hash() {
        let mut idx = NoteIndex::new();
        let first = idx.upsert_note("alpha.md", "# Alpha\nSee [[beta]]", 100);
        let id = match first {
            UpsertOutcome::Inserted { id } => id,
            other => panic!("expected Inserted, got {other:?}"),
        };

        let second = idx.upsert_note("alpha.md", "# Alpha\nSee [[beta]]", 200);
        assert_eq!(second, UpsertOutcome::Unchanged { id });
        assert_eq!(idx.get_note(id).map(|n| n.modified_ns), Some(200));
    }

    #[test]
    fn incremental_edit_updates_backlinks_without_stale_edges() {
        let mut idx = NoteIndex::new();
        idx.upsert_note("a.md", "# A\nLinks to [[b]] and [[c]]", 1);
        let b_id = match idx.upsert_note("b.md", "# B", 1) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };
        let c_id = match idx.upsert_note("c.md", "# C", 1) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };

        assert_eq!(idx.backlinks_for(b_id).len(), 1);
        assert_eq!(idx.backlinks_for(c_id).len(), 1);

        // Edit a.md to drop [[b]] and keep [[c]].
        let outcome = idx.upsert_note("a.md", "# A\nOnly [[c]] now", 2);
        assert!(matches!(outcome, UpsertOutcome::Updated { .. }));
        assert!(idx.backlinks_for(b_id).is_empty());
        assert_eq!(idx.backlinks_for(c_id).len(), 1);
    }

    #[test]
    fn promotes_unresolved_on_insert_and_demotes_on_remove() {
        let mut idx = NoteIndex::new();
        let src_id = match idx.upsert_note("source.md", "See [[target]] and [[Target Alias]]", 1) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };

        assert_eq!(idx.unresolved_backlinks_for("target"), &[src_id]);
        assert_eq!(idx.unresolved_backlinks_for("target alias"), &[src_id]);

        // Inserting target.md promotes both references.
        let target_id = match idx.upsert_note(
            "folder/target.md",
            "---\naliases: [Target Alias]\n---\n# Target",
            2,
        ) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };

        assert!(idx.unresolved_backlinks_for("target").is_empty());
        assert!(idx.unresolved_backlinks_for("target alias").is_empty());
        assert_eq!(idx.backlinks_for(target_id).len(), 2);
        assert_eq!(idx.resolved_targets_for(src_id), &[target_id]);

        // Removing target.md demotes references back to unresolved_backlinks.
        let removed = idx.remove_note("folder/target.md");
        assert!(removed.is_some());
        assert_eq!(removed.as_ref().map(|r| r.demoted_backlinks), Some(2));
        assert!(idx.backlinks_for(target_id).is_empty());
        assert_eq!(idx.unresolved_backlinks_for("target"), &[src_id]);
        assert_eq!(idx.unresolved_backlinks_for("target alias"), &[src_id]);
        assert!(idx.resolved_targets_for(src_id).is_empty());
    }

    #[test]
    fn ambiguous_stems_resolve_deterministically_and_rebind_on_delete() {
        let mut idx = NoteIndex::new();
        let a_id = match idx.upsert_note("a/readme.md", "# A Readme", 1) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };
        let b_id = match idx.upsert_note("b/readme.md", "# B Readme", 1) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };
        let caller_id = match idx.upsert_note("caller.md", "[[readme]] and [[b/readme]]", 1) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };

        // [[readme]] deterministically selects a/readme.md; [[b/readme]] exact path selects b/readme.md.
        assert_eq!(idx.resolve_target("readme"), Some(a_id));
        assert_eq!(idx.resolve_target("b/readme"), Some(b_id));
        assert_eq!(idx.backlinks_for(a_id).len(), 1);
        assert_eq!(idx.backlinks_for(b_id).len(), 1);

        // Removing a/readme.md rebinds [[readme]] cleanly to b/readme.md.
        idx.remove_note("a/readme.md");
        assert_eq!(idx.resolve_target("readme"), Some(b_id));
        assert_eq!(idx.backlinks_for(b_id).len(), 2);
        assert!(idx.unresolved_targets_for(caller_id).is_empty());
    }

    #[test]
    fn tags_aliases_and_id_recycling() {
        let mut idx = NoteIndex::new();
        let id1 = match idx.upsert_note(
            "n1.md",
            "---\ntags: [Rust, #systems]\n---\nBody #inline/tag",
            1,
        ) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };

        assert!(idx.notes_with_tag("rust").is_some_and(|s| s.contains(&id1)));
        assert!(idx
            .notes_with_tag("#inline/tag")
            .is_some_and(|s| s.contains(&id1)));

        idx.remove_note("n1.md");
        assert!(idx.notes_with_tag("rust").is_none());

        let recycled = match idx.upsert_note("n2.md", "# N2", 2) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };
        assert_eq!(recycled, id1);
    }

    #[test]
    fn empty_index_returns_empty_queries_and_none_on_remove() {
        let mut idx = NoteIndex::new();
        assert!(idx.is_empty());
        assert_eq!(idx.len(), 0);
        assert!(idx.note_by_path("missing.md").is_none());
        assert!(idx.resolve_target("missing").is_none());
        assert!(idx.notes_with_tag("rust").is_none());
        assert!(idx.unresolved_backlinks_for("missing").is_empty());
        assert!(idx.remove_note("missing.md").is_none());
    }

    #[test]
    fn mutual_cycle_and_self_link_cleanup_on_remove() {
        let mut idx = NoteIndex::new();
        let a_id = match idx.upsert_note("a.md", "# A\nLinks [[b]] and [[a]]", 1) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };
        let b_id = match idx.upsert_note("b.md", "# B\nLinks [[a]]", 1) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };

        // Mutual cycle a <-> b plus self-link a -> a.
        assert_eq!(idx.backlinks_for(a_id).len(), 2);
        assert_eq!(idx.backlinks_for(b_id).len(), 1);
        assert_eq!(idx.resolved_targets_for(a_id), &[b_id, a_id]);
        assert_eq!(idx.resolved_targets_for(b_id), &[a_id]);

        // Removing a.md clears its self-link and demotes b.md's link to unresolved.
        let removed_a = idx.remove_note("a.md");
        assert!(removed_a.is_some());
        assert_eq!(removed_a.as_ref().map(|r| r.demoted_backlinks), Some(1));
        assert!(idx.backlinks_for(a_id).is_empty());
        assert!(idx.backlinks_for(b_id).is_empty());
        assert!(idx.resolved_targets_for(b_id).is_empty());
        assert_eq!(idx.unresolved_backlinks_for("a"), &[b_id]);
        assert!(idx.unresolved_backlinks_for("b").is_empty());

        // Removing b.md leaves the index completely empty with no dangling unresolved entries.
        assert!(idx.remove_note("b.md").is_some());
        assert!(idx.is_empty());
        assert!(idx.unresolved_backlinks_for("a").is_empty());
    }
}
