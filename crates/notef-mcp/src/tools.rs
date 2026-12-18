//! Sandboxed vault engine and MCP tool implementations backed by `notef-core`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use notef_core::cache::CACHE_DIR_NAME;
use notef_core::{
    convert_unlinked_mention, evaluate_query, find_unlinked_mentions, format_table,
    load_single_note, load_vault_cache, normalize_rel_path, parse_tables,
    rewrite_wikilinks_for_rename, save_vault_cache, scan_vault, scan_vault_metadata,
    CachedNoteEntry, NoteId, NoteIndex, NoteRecord, QueryView, ScanConfig, SearchHitKind,
    SearchIndex, SearchMode, SearchQuery, UpsertOutcome, VaultCache,
};
use serde_json::{json, Value};

use crate::protocol::CallToolResult;

static MCP_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Error returned when dispatching an MCP tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolDispatchError {
    /// Invalid JSON-RPC parameters or unknown tool name (`-32602`).
    InvalidParams(String),
    /// Domain/execution error surfaced as an MCP `CallToolResult { isError: true }`.
    ToolFailure(String),
}

/// Error returned when reading an MCP resource (`resources/read`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceReadError {
    /// Invalid URI or sandbox violation (`-32602`).
    InvalidUri(String),
    /// Requested note does not exist (`-32002`).
    NotFound(String),
    /// Internal I/O or indexing error (`-32603`).
    Internal(String),
}

/// Pure-Rust, synchronous vault engine powering all `notef-mcp` tools and resources.
#[derive(Debug)]
pub struct VaultEngine {
    vault_root: PathBuf,
    canon_root: PathBuf,
    read_only: bool,
    scan_config: ScanConfig,
    note_index: NoteIndex,
    search_index: SearchIndex,
    contents: HashMap<NoteId, String>,
    file_sizes: HashMap<String, u64>,
    folders: BTreeSet<String>,
    cache_dirty: bool,
}

impl VaultEngine {
    /// Opens `vault_root`, loading `.notef/index.bin` when valid or performing a cold scan,
    /// then reconciles incremental filesystem metadata changes.
    pub fn open(vault_root: &Path, read_only: bool) -> Result<Self, String> {
        let root_meta = fs::symlink_metadata(vault_root).map_err(|err| {
            format!(
                "failed to inspect vault root `{}`: {err}",
                vault_root.display()
            )
        })?;
        if root_meta.file_type().is_symlink() {
            return Err(format!(
                "vault root `{}` cannot be a symlink",
                vault_root.display()
            ));
        }
        if !root_meta.is_dir() {
            return Err(format!(
                "vault root `{}` is not a directory",
                vault_root.display()
            ));
        }
        let canon_root = fs::canonicalize(vault_root).map_err(|err| {
            format!(
                "failed to canonicalize vault root `{}`: {err}",
                vault_root.display()
            )
        })?;

        let scan_config = ScanConfig::default();
        let mut engine = Self {
            vault_root: vault_root.to_path_buf(),
            canon_root,
            read_only,
            scan_config,
            note_index: NoteIndex::new(),
            search_index: SearchIndex::new(),
            contents: HashMap::new(),
            file_sizes: HashMap::new(),
            folders: BTreeSet::new(),
            cache_dirty: false,
        };

        if let Ok(Some(cache)) = load_vault_cache(vault_root) {
            engine.load_from_cache(cache);
        } else {
            engine.cold_scan()?;
        }

        engine.reconcile_incremental()?;
        Ok(engine)
    }

    /// Returns `true` if the server was launched with `--read-only`.
    #[must_use]
    pub const fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Returns the vault root path.
    #[must_use]
    pub fn vault_root(&self) -> &Path {
        &self.vault_root
    }

    fn load_from_cache(&mut self, cache: VaultCache) {
        self.contents.clear();
        self.file_sizes.clear();
        self.folders.clear();
        self.cache_dirty = false;

        for dir in &cache.dirs {
            insert_folder_prefixes(&mut self.folders, dir);
        }

        let mut cached_sizes = HashMap::with_capacity(cache.entries.len());
        for entry in &cache.entries {
            if let Ok(norm) = normalize_rel_path(Path::new(&entry.rel_path)) {
                cached_sizes.entry(norm).or_insert(entry.file_size);
            }
        }

        self.note_index = NoteIndex::from_cache(cache.entries);
        for rec in self.note_index.iter_notes() {
            if let Some((parent, _)) = rec.rel_path.rsplit_once('/') {
                insert_folder_prefixes(&mut self.folders, parent);
            }
            if let Some(&size) = cached_sizes.get(&rec.rel_path) {
                self.file_sizes.insert(rec.rel_path.clone(), size);
            }
        }
        self.search_index.hydrate_metadata(&self.note_index);
    }

    fn cold_scan(&mut self) -> Result<(), String> {
        let scan = scan_vault(&self.vault_root, &self.scan_config).map_err(|err| {
            format!(
                "failed to scan vault `{}`: {err}",
                self.vault_root.display()
            )
        })?;

        self.note_index = NoteIndex::new();
        self.search_index = SearchIndex::new();
        self.contents.clear();
        self.file_sizes.clear();
        self.folders.clear();
        self.cache_dirty = false;

        for dir in &scan.dirs {
            insert_folder_prefixes(&mut self.folders, dir);
        }

        for scanned in scan.notes {
            if let Some((parent, _)) = scanned.rel_path.rsplit_once('/') {
                insert_folder_prefixes(&mut self.folders, parent);
            }
            let file_size = scanned.content.len() as u64;
            let outcome = self.note_index.upsert_note(
                &scanned.rel_path,
                &scanned.content,
                scanned.modified_ns,
            );
            let id = outcome_id(outcome);
            if let Some(rec) = self.note_index.get_note(id) {
                self.search_index.upsert_note(rec, &scanned.content);
                self.file_sizes.insert(rec.rel_path.clone(), file_size);
            }
            self.contents.insert(id, scanned.content);
        }

        self.cache_dirty = true;
        self.persist_cache_if_allowed();
        Ok(())
    }

    /// Reconciles filesystem metadata (`modified_ns`, `file_size`, additions, deletions) in `O(stat)`.
    pub fn reconcile_incremental(&mut self) -> Result<(), String> {
        let meta_scan = scan_vault_metadata(&self.vault_root, &self.scan_config)
            .map_err(|err| format!("failed to scan vault metadata: {err}"))?;

        let mut disk_notes: HashMap<&str, (u64, u64)> =
            HashMap::with_capacity(meta_scan.notes.len());
        for meta in &meta_scan.notes {
            disk_notes.insert(meta.rel_path.as_str(), (meta.modified_ns, meta.file_size));
        }

        let deleted_paths: Vec<String> = self
            .note_index
            .iter_notes()
            .filter(|rec| !disk_notes.contains_key(rec.rel_path.as_str()))
            .map(|rec| rec.rel_path.clone())
            .collect();

        for rel_path in deleted_paths {
            if let Some(removed) = self.note_index.remove_note(&rel_path) {
                self.search_index.remove_note(removed.id);
                self.contents.remove(&removed.id);
                self.file_sizes.remove(&rel_path);
                self.cache_dirty = true;
            }
        }

        for meta in &meta_scan.notes {
            let existing = self
                .note_index
                .note_by_path(&meta.rel_path)
                .map(|r| (r.id, r.modified_ns));
            if let Some((_id, cached_mtime)) = existing {
                let cached_size = self.file_sizes.get(&meta.rel_path).copied();
                if cached_mtime == meta.modified_ns && cached_size == Some(meta.file_size) {
                    continue;
                }
            }

            match load_single_note(&self.vault_root, &meta.rel_path, &self.scan_config) {
                Ok(Some(scanned)) => {
                    let size = scanned.content.len() as u64;
                    let outcome = self.note_index.upsert_note(
                        &scanned.rel_path,
                        &scanned.content,
                        scanned.modified_ns,
                    );
                    let id = outcome_id(outcome);
                    if let Some(rec) = self.note_index.get_note(id) {
                        self.search_index.upsert_note(rec, &scanned.content);
                    }
                    self.file_sizes.insert(scanned.rel_path, size);
                    self.contents.insert(id, scanned.content);
                    self.cache_dirty = true;
                }
                Ok(None) => {
                    if let Some(removed) = self.note_index.remove_note(&meta.rel_path) {
                        self.search_index.remove_note(removed.id);
                        self.contents.remove(&removed.id);
                        self.file_sizes.remove(&meta.rel_path);
                        self.cache_dirty = true;
                    }
                }
                Err(_) => {}
            }
        }

        let mut reconciled_folders = BTreeSet::new();
        for dir in &meta_scan.dirs {
            insert_folder_prefixes(&mut reconciled_folders, dir);
        }
        for rec in self.note_index.iter_notes() {
            if let Some((parent, _)) = rec.rel_path.rsplit_once('/') {
                insert_folder_prefixes(&mut reconciled_folders, parent);
            }
        }
        if reconciled_folders != self.folders {
            self.folders = reconciled_folders;
            self.cache_dirty = true;
        }

        self.persist_cache_if_allowed();
        Ok(())
    }

    fn hydrate_uncached_bodies(&mut self) {
        let missing: Vec<(NoteId, String)> = self
            .note_index
            .iter_notes()
            .filter(|rec| !self.contents.contains_key(&rec.id))
            .map(|rec| (rec.id, rec.rel_path.clone()))
            .collect();

        for (id, rel_path) in missing {
            if let Ok(Some(scanned)) =
                load_single_note(&self.vault_root, &rel_path, &self.scan_config)
            {
                let size = scanned.content.len() as u64;
                self.file_sizes.insert(rel_path.clone(), size);
                let outcome =
                    self.note_index
                        .upsert_note(&rel_path, &scanned.content, scanned.modified_ns);
                let upserted_id = outcome_id(outcome);
                if upserted_id != id {
                    self.contents.remove(&id);
                }
                if let Some(rec) = self.note_index.get_note(upserted_id) {
                    self.search_index.upsert_note(rec, &scanned.content);
                }
                self.contents.insert(upserted_id, scanned.content);
                if !matches!(outcome, UpsertOutcome::Unchanged { .. }) {
                    self.cache_dirty = true;
                }
            }
        }
        self.persist_cache_if_allowed();
    }

    fn ensure_note_content(&mut self, id: NoteId) -> Option<String> {
        if let Some(cached) = self.contents.get(&id) {
            return Some(cached.clone());
        }
        let rel_path = self.note_index.get_note(id)?.rel_path.clone();
        let scanned = load_single_note(&self.vault_root, &rel_path, &self.scan_config)
            .ok()
            .flatten()?;
        let size = scanned.content.len() as u64;
        self.file_sizes.insert(rel_path.clone(), size);
        let outcome = self
            .note_index
            .upsert_note(&rel_path, &scanned.content, scanned.modified_ns);
        let upserted_id = outcome_id(outcome);
        if let Some(rec) = self.note_index.get_note(upserted_id) {
            self.search_index.upsert_note(rec, &scanned.content);
        }
        self.contents.insert(upserted_id, scanned.content.clone());
        Some(scanned.content)
    }

    fn persist_cache_if_allowed(&mut self) {
        if self.read_only || !self.cache_dirty {
            return;
        }
        let dirs: Vec<String> = self.folders.iter().cloned().collect();
        let mut entries: Vec<CachedNoteEntry> = self
            .note_index
            .iter_notes()
            .map(|rec| {
                let file_size = self
                    .file_sizes
                    .get(&rec.rel_path)
                    .copied()
                    .or_else(|| self.contents.get(&rec.id).map(|c| c.len() as u64))
                    .unwrap_or(0);
                CachedNoteEntry {
                    rel_path: rec.rel_path.clone(),
                    title: rec.title.clone(),
                    content_hash: rec.content_hash,
                    modified_ns: rec.modified_ns,
                    file_size,
                    headings: rec.headings.clone(),
                    aliases: rec.aliases.clone(),
                    tags: rec.tags.clone(),
                    outgoing_links: rec.outgoing_links.clone(),
                    properties: rec.properties.clone(),
                }
            })
            .collect();
        entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        let cache = VaultCache { dirs, entries };
        if save_vault_cache(&self.vault_root, &cache).is_ok() {
            self.cache_dirty = false;
        }
    }

    /// Validates `raw` against vault-root sandboxing rules and resolves the normalized
    /// relative path and physical path inside `self.vault_root`.
    pub fn resolve_vault_note_path(&self, raw: &str) -> Result<(String, PathBuf), String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("note path cannot be empty".to_string());
        }
        if trimmed.starts_with('/') || trimmed.starts_with('\\') {
            return Err("absolute paths are not allowed".to_string());
        }
        if trimmed.contains(':') || trimmed.contains('\0') {
            return Err("path contains forbidden drive or control characters".to_string());
        }

        let raw_path = Path::new(trimmed);
        if raw_path.is_absolute()
            || raw_path.components().any(|c| {
                matches!(
                    c,
                    Component::Prefix(_) | Component::RootDir | Component::ParentDir
                )
            })
        {
            return Err("path escapes vault root".to_string());
        }

        for seg in trimmed.split(['/', '\\']) {
            validate_segment_strict(seg, &self.scan_config)?;
        }

        let mut candidate = trimmed.replace('\\', "/");
        if !ends_with_md_ignore_case(&candidate) {
            candidate.push_str(".md");
        }

        let norm = normalize_rel_path(Path::new(&candidate))
            .map_err(|err| format!("invalid relative path: {err}"))?;
        for seg in norm.split('/') {
            validate_segment_strict(seg, &self.scan_config)?;
        }

        let abs_path = join_rel_path(&self.vault_root, &norm);
        self.verify_no_symlink_escape(&norm, &abs_path)?;

        Ok((norm, abs_path))
    }

    fn verify_no_symlink_escape(&self, norm_rel: &str, abs_path: &Path) -> Result<(), String> {
        let mut cursor = self.vault_root.clone();
        for seg in norm_rel.split('/') {
            cursor.push(seg);
            match fs::symlink_metadata(&cursor) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(format!("symlink path `{norm_rel}` is not allowed"));
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
                Err(err) => {
                    return Err(format!("failed to inspect path `{norm_rel}`: {err}"));
                }
            }
        }

        let mut ancestor = abs_path;
        loop {
            if ancestor.exists() {
                let canon_ancestor = fs::canonicalize(ancestor)
                    .map_err(|err| format!("failed to canonicalize path `{norm_rel}`: {err}"))?;
                if !canon_ancestor.starts_with(&self.canon_root) {
                    return Err(format!("resolved path `{norm_rel}` escapes vault root"));
                }
                break;
            }
            match ancestor.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => ancestor = parent,
                _ => {
                    return Err(format!(
                        "no existing ancestor within vault for `{norm_rel}`"
                    ));
                }
            }
        }

        Ok(())
    }

    /// Returns a JSON summary of the vault for `vault_overview` and `notef://vault/overview`.
    pub fn vault_overview_value(&mut self) -> Result<Value, String> {
        self.reconcile_incremental()?;

        let mut tag_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut total_backlinks = 0usize;
        let mut recent: Vec<&NoteRecord> = Vec::with_capacity(self.note_index.len());

        for rec in self.note_index.iter_notes() {
            total_backlinks += self.note_index.backlinks_for(rec.id).len();
            for tag in &rec.tags {
                *tag_counts.entry(tag.clone()).or_insert(0) += 1;
            }
            recent.push(rec);
        }

        recent.sort_by(|a, b| {
            b.modified_ns
                .cmp(&a.modified_ns)
                .then_with(|| a.rel_path.cmp(&b.rel_path))
        });

        let mut top_tags: Vec<(String, usize)> = tag_counts.into_iter().collect();
        top_tags.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        top_tags.truncate(50);

        let top_tags_json: Vec<Value> = top_tags
            .into_iter()
            .map(|(tag, count)| json!({ "tag": tag, "count": count }))
            .collect();

        let recent_notes_json: Vec<Value> = recent
            .into_iter()
            .take(20)
            .map(|rec| {
                json!({
                    "rel_path": rec.rel_path,
                    "title": rec.title,
                    "modified_ns": rec.modified_ns,
                    "backlink_count": self.note_index.backlinks_for(rec.id).len(),
                    "tags": rec.tags,
                })
            })
            .collect();

        let folders: Vec<&String> = self.folders.iter().collect();

        Ok(json!({
            "vault_root": self.vault_root.display().to_string(),
            "read_only": self.read_only,
            "note_count": self.note_index.len(),
            "folder_count": self.folders.len(),
            "folders": folders,
            "total_backlinks": total_backlinks,
            "top_tags": top_tags_json,
            "recent_notes": recent_notes_json,
        }))
    }

    /// Returns sorted `(rel_path, title)` pairs for `resources/list`.
    pub fn list_note_resources(&mut self) -> Result<Vec<(String, String)>, String> {
        self.reconcile_incremental()?;
        let mut items: Vec<(String, String)> = self
            .note_index
            .iter_notes()
            .map(|r| (r.rel_path.clone(), r.title.clone()))
            .collect();
        items.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(items)
    }

    /// Reads raw Markdown text for `resources/read` with full path sandboxing.
    pub fn read_note_resource(&mut self, raw_rel_path: &str) -> Result<String, ResourceReadError> {
        self.reconcile_incremental()
            .map_err(ResourceReadError::Internal)?;

        let (norm_rel, abs_path) = self
            .resolve_vault_note_path(raw_rel_path)
            .map_err(ResourceReadError::InvalidUri)?;

        let id = self
            .find_note_id_case_aware(&norm_rel)
            .ok_or_else(|| ResourceReadError::NotFound(format!("note not found: `{norm_rel}`")))?;

        if let Some(text) = self.ensure_note_content(id) {
            return Ok(text);
        }

        fs::read_to_string(&abs_path).map_err(|err| {
            ResourceReadError::NotFound(format!("failed to read `{norm_rel}`: {err}"))
        })
    }

    /// Dispatches an MCP `tools/call` invocation.
    pub fn call_tool(
        &mut self,
        name: &str,
        arguments: Value,
    ) -> Result<CallToolResult, ToolDispatchError> {
        let args = match arguments {
            Value::Null => Value::Object(serde_json::Map::new()),
            Value::Object(_) => arguments,
            _ => {
                return Err(ToolDispatchError::InvalidParams(
                    "tool arguments must be a JSON object".to_string(),
                ));
            }
        };

        let result = match name {
            "vault_overview" => self.tool_vault_overview(),
            "search_notes" => self.tool_search_notes(&args),
            "query_notes" => self.tool_query_notes(&args),
            "read_note" => self.tool_read_note(&args),
            "find_related_notes" => self.tool_find_related_notes(&args),
            "create_note" => self.tool_create_note(&args),
            "update_note" => self.tool_update_note(&args),
            "rename_note" => self.tool_rename_note(&args),
            "link_unlinked_mentions" => self.tool_link_unlinked_mentions(&args),
            other => {
                return Err(ToolDispatchError::InvalidParams(format!(
                    "unknown tool `{other}`"
                )));
            }
        };

        match result {
            Ok(payload) => {
                let text =
                    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
                Ok(CallToolResult::text(text))
            }
            Err(ToolDispatchError::InvalidParams(msg)) => {
                Err(ToolDispatchError::InvalidParams(msg))
            }
            Err(ToolDispatchError::ToolFailure(msg)) => Ok(CallToolResult::error(msg)),
        }
    }

    fn require_writable(&self, tool_name: &str) -> Result<(), ToolDispatchError> {
        if self.read_only {
            return Err(ToolDispatchError::ToolFailure(format!(
                "read-only mode is enabled; mutating tool `{tool_name}` is disabled"
            )));
        }
        Ok(())
    }

    fn tool_vault_overview(&mut self) -> Result<Value, ToolDispatchError> {
        self.vault_overview_value()
            .map_err(ToolDispatchError::ToolFailure)
    }

    fn tool_search_notes(&mut self, args: &Value) -> Result<Value, ToolDispatchError> {
        let query = required_str(args, "query")?;
        let mode = match optional_str(args, "mode")? {
            None => SearchMode::All,
            Some(m) => match m.trim().to_ascii_lowercase().as_str() {
                "all" => SearchMode::All,
                "notes" => SearchMode::Notes,
                "headings" => SearchMode::Headings,
                "tags" => SearchMode::Tags,
                other => {
                    return Err(ToolDispatchError::ToolFailure(format!(
                        "invalid search mode `{other}` (expected: all, notes, headings, tags)"
                    )));
                }
            },
        };
        let limit = match optional_u64(args, "limit")? {
            None => 20usize,
            Some(n) => usize::try_from(n).unwrap_or(200).clamp(1, 200),
        };

        self.reconcile_incremental()
            .map_err(ToolDispatchError::ToolFailure)?;
        self.hydrate_uncached_bodies();

        let response = self.search_index.search(SearchQuery {
            text: query,
            mode,
            limit,
        });

        let hits_json: Vec<Value> = response
            .hits
            .into_iter()
            .map(|hit| {
                let (kind_str, line, tag) = match hit.kind {
                    SearchHitKind::Note => ("note", Value::Null, Value::Null),
                    SearchHitKind::Heading { line, .. } => {
                        ("heading", Value::from(line), Value::Null)
                    }
                    SearchHitKind::Tag { tag } => ("tag", Value::Null, Value::String(tag)),
                };
                json!({
                    "rel_path": hit.rel_path,
                    "title": hit.title,
                    "kind": kind_str,
                    "line": line,
                    "tag": tag,
                    "score": hit.score,
                    "snippet": hit.snippet,
                })
            })
            .collect();

        Ok(json!({
            "total_matches": response.total_matches,
            "elapsed_us": response.elapsed_us,
            "hits": hits_json,
        }))
    }

    fn tool_query_notes(&mut self, args: &Value) -> Result<Value, ToolDispatchError> {
        let query = required_str(args, "query")?;
        self.reconcile_incremental()
            .map_err(ToolDispatchError::ToolFailure)?;

        let result = evaluate_query(&self.note_index, query)
            .map_err(|err| ToolDispatchError::ToolFailure(format!("query error: {err}")))?;

        let view = match result.view {
            QueryView::Table => "table",
            QueryView::List => "list",
        };
        let rows_json: Vec<Value> = result
            .rows
            .into_iter()
            .map(|row| {
                json!({
                    "rel_path": row.rel_path,
                    "folder": row.folder,
                    "title": row.title,
                    "tags": row.tags,
                    "backlink_count": row.backlink_count,
                    "modified_ns": row.modified_ns,
                })
            })
            .collect();

        Ok(json!({
            "view": view,
            "total_matched": result.total_matched,
            "elapsed_us": result.elapsed_us,
            "rows": rows_json,
        }))
    }

    fn tool_read_note(&mut self, args: &Value) -> Result<Value, ToolDispatchError> {
        let raw_path = required_str(args, "path")?;
        self.reconcile_incremental()
            .map_err(ToolDispatchError::ToolFailure)?;

        let (norm_rel, _abs_path) = self
            .resolve_vault_note_path(raw_path)
            .map_err(ToolDispatchError::ToolFailure)?;

        let id = self.find_note_id_case_aware(&norm_rel).ok_or_else(|| {
            ToolDispatchError::ToolFailure(format!("note not found: `{norm_rel}`"))
        })?;
        let content = self.ensure_note_content(id).ok_or_else(|| {
            ToolDispatchError::ToolFailure(format!("failed to read `{norm_rel}` from disk"))
        })?;
        let rec = self
            .note_index
            .get_note(id)
            .cloned()
            .ok_or_else(|| ToolDispatchError::ToolFailure("note record missing".to_string()))?;

        let backlinks_json = self.build_backlinks_json(id);
        let outgoing_json: Vec<Value> = rec
            .outgoing_links
            .iter()
            .map(|wl| {
                json!({
                    "target": wl.target,
                    "heading": wl.heading,
                    "alias": wl.alias,
                    "is_embed": wl.is_embed,
                    "line": wl.line,
                })
            })
            .collect();
        let headings_json: Vec<Value> = rec
            .headings
            .iter()
            .map(|h| json!({ "level": h.level, "text": h.text, "line": h.line }))
            .collect();
        let properties_json: BTreeMap<String, Vec<String>> = rec.properties.into_iter().collect();

        Ok(json!({
            "rel_path": rec.rel_path,
            "title": rec.title,
            "stem": rec.stem,
            "tags": rec.tags,
            "aliases": rec.aliases,
            "headings": headings_json,
            "properties": properties_json,
            "outgoing_links": outgoing_json,
            "backlinks": backlinks_json,
            "content": content,
        }))
    }

    fn tool_find_related_notes(&mut self, args: &Value) -> Result<Value, ToolDispatchError> {
        let raw_path = required_str(args, "path")?;
        let include_unlinked = optional_bool(args, "include_unlinked_mentions")?.unwrap_or(true);

        self.reconcile_incremental()
            .map_err(ToolDispatchError::ToolFailure)?;

        let (norm_rel, _abs_path) = self
            .resolve_vault_note_path(raw_path)
            .map_err(ToolDispatchError::ToolFailure)?;

        let target_id = self.find_note_id_case_aware(&norm_rel).ok_or_else(|| {
            ToolDispatchError::ToolFailure(format!("note not found: `{norm_rel}`"))
        })?;
        let target_rec = self
            .note_index
            .get_note(target_id)
            .cloned()
            .ok_or_else(|| ToolDispatchError::ToolFailure("note record missing".to_string()))?;

        let outgoing_links: Vec<Value> = self
            .note_index
            .resolved_targets_for(target_id)
            .iter()
            .filter_map(|&tid| self.note_index.get_note(tid))
            .map(|r| json!({ "rel_path": r.rel_path, "title": r.title }))
            .collect();
        let unresolved_targets = self.note_index.unresolved_targets_for(target_id).to_vec();
        let backlinks = self.build_backlinks_json(target_id);

        let target_tags: HashSet<String> =
            target_rec.tags.iter().map(|t| t.to_lowercase()).collect();
        let mut shared_tag_neighbors: Vec<(usize, String, String, Vec<String>)> = Vec::new();
        if !target_tags.is_empty() {
            for other in self.note_index.iter_notes() {
                if other.id == target_id {
                    continue;
                }
                let shared: Vec<String> = other
                    .tags
                    .iter()
                    .filter(|t| target_tags.contains(&t.to_lowercase()))
                    .cloned()
                    .collect();
                if !shared.is_empty() {
                    shared_tag_neighbors.push((
                        shared.len(),
                        other.rel_path.clone(),
                        other.title.clone(),
                        shared,
                    ));
                }
            }
            shared_tag_neighbors.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            shared_tag_neighbors.truncate(20);
        }
        let shared_tags_json: Vec<Value> = shared_tag_neighbors
            .into_iter()
            .map(|(_, rel_path, title, shared_tags)| {
                json!({
                    "rel_path": rel_path,
                    "title": title,
                    "shared_tags": shared_tags,
                })
            })
            .collect();

        let mut unlinked_json = Vec::new();
        if include_unlinked {
            self.hydrate_uncached_bodies();
            let mut sources: Vec<(NoteId, String, String)> = self
                .note_index
                .iter_notes()
                .filter(|r| r.id != target_id)
                .map(|r| (r.id, r.rel_path.clone(), r.title.clone()))
                .collect();
            sources.sort_by(|a, b| a.1.cmp(&b.1));

            for (src_id, src_rel, src_title) in sources {
                let Some(src_text) = self.contents.get(&src_id) else {
                    continue;
                };
                for m in find_unlinked_mentions(
                    src_id,
                    &src_rel,
                    &src_title,
                    src_text,
                    target_id,
                    &target_rec.title,
                    &target_rec.stem,
                    &target_rec.aliases,
                ) {
                    unlinked_json.push(json!({
                        "source_rel_path": m.source_rel_path,
                        "source_title": m.source_title,
                        "line": m.line,
                        "byte_start": m.byte_range.start,
                        "byte_end": m.byte_range.end,
                        "matched_text": m.matched_text,
                        "excerpt": m.excerpt,
                    }));
                    if unlinked_json.len() >= 100 {
                        break;
                    }
                }
                if unlinked_json.len() >= 100 {
                    break;
                }
            }
        }

        Ok(json!({
            "rel_path": target_rec.rel_path,
            "title": target_rec.title,
            "outgoing_links": outgoing_links,
            "unresolved_targets": unresolved_targets,
            "backlinks": backlinks,
            "shared_tag_neighbors": shared_tags_json,
            "unlinked_mentions": unlinked_json,
        }))
    }

    fn tool_create_note(&mut self, args: &Value) -> Result<Value, ToolDispatchError> {
        self.require_writable("create_note")?;
        let raw_path = required_str(args, "path")?;
        let raw_content = required_str(args, "content")?;
        let overwrite = optional_bool(args, "overwrite")?.unwrap_or(false);
        let format_tables = optional_bool(args, "format_tables")?.unwrap_or(true);

        self.reconcile_incremental()
            .map_err(ToolDispatchError::ToolFailure)?;

        let (norm_rel, abs_path) = self
            .resolve_vault_note_path(raw_path)
            .map_err(ToolDispatchError::ToolFailure)?;

        if !overwrite && (self.find_note_id_case_aware(&norm_rel).is_some() || abs_path.exists()) {
            return Err(ToolDispatchError::ToolFailure(format!(
                "note already exists at `{norm_rel}` (pass `overwrite: true` to replace)"
            )));
        }

        let final_content = if format_tables {
            auto_format_tables(raw_content)
        } else {
            raw_content.to_string()
        };

        write_note_atomic(&abs_path, final_content.as_bytes())
            .map_err(ToolDispatchError::ToolFailure)?;

        let modified_ns = current_modified_ns(&abs_path);
        let file_size = final_content.len() as u64;
        let outcome = self
            .note_index
            .upsert_note(&norm_rel, &final_content, modified_ns);
        let id = outcome_id(outcome);
        if let Some(rec) = self.note_index.get_note(id) {
            self.search_index.upsert_note(rec, &final_content);
        }
        self.file_sizes.insert(norm_rel.clone(), file_size);
        self.contents.insert(id, final_content);
        if let Some((parent, _)) = norm_rel.rsplit_once('/') {
            insert_folder_prefixes(&mut self.folders, parent);
        }
        self.cache_dirty = true;
        self.persist_cache_if_allowed();

        let title = self
            .note_index
            .get_note(id)
            .map_or_else(|| norm_rel.clone(), |r| r.title.clone());

        Ok(json!({
            "rel_path": norm_rel,
            "title": title,
            "bytes_written": file_size,
            "created": true,
        }))
    }

    fn tool_update_note(&mut self, args: &Value) -> Result<Value, ToolDispatchError> {
        self.require_writable("update_note")?;
        let raw_path = required_str(args, "path")?;
        let content_arg = optional_str(args, "content")?;
        let append_arg = optional_str(args, "append")?;
        let format_tables = optional_bool(args, "format_tables")?.unwrap_or(true);

        if content_arg.is_some() && append_arg.is_some() {
            return Err(ToolDispatchError::ToolFailure(
                "specify either `content` or `append`, not both".to_string(),
            ));
        }
        if content_arg.is_none() && append_arg.is_none() {
            return Err(ToolDispatchError::ToolFailure(
                "must specify either `content` or `append`".to_string(),
            ));
        }

        self.reconcile_incremental()
            .map_err(ToolDispatchError::ToolFailure)?;

        let (norm_rel, _abs_path) = self
            .resolve_vault_note_path(raw_path)
            .map_err(ToolDispatchError::ToolFailure)?;

        let id = self.find_note_id_case_aware(&norm_rel).ok_or_else(|| {
            ToolDispatchError::ToolFailure(format!("note not found: `{norm_rel}`"))
        })?;
        let actual_rel = self
            .note_index
            .get_note(id)
            .map(|r| r.rel_path.clone())
            .unwrap_or(norm_rel);
        let actual_abs = join_rel_path(&self.vault_root, &actual_rel);

        let next_raw = if let Some(new_content) = content_arg {
            new_content.to_string()
        } else {
            let extra = append_arg.unwrap_or_default();
            let mut existing = self.ensure_note_content(id).ok_or_else(|| {
                ToolDispatchError::ToolFailure(format!("failed to read `{actual_rel}`"))
            })?;
            if !existing.is_empty() && !existing.ends_with('\n') && !extra.starts_with('\n') {
                existing.push('\n');
            }
            existing.push_str(extra);
            existing
        };

        let final_content = if format_tables {
            auto_format_tables(&next_raw)
        } else {
            next_raw
        };

        write_note_atomic(&actual_abs, final_content.as_bytes())
            .map_err(ToolDispatchError::ToolFailure)?;

        let modified_ns = current_modified_ns(&actual_abs);
        let file_size = final_content.len() as u64;
        let outcome = self
            .note_index
            .upsert_note(&actual_rel, &final_content, modified_ns);
        let updated_id = outcome_id(outcome);
        if let Some(rec) = self.note_index.get_note(updated_id) {
            self.search_index.upsert_note(rec, &final_content);
        }
        self.file_sizes.insert(actual_rel.clone(), file_size);
        self.contents.insert(updated_id, final_content);
        self.cache_dirty = true;
        self.persist_cache_if_allowed();

        let title = self
            .note_index
            .get_note(updated_id)
            .map_or_else(|| actual_rel.clone(), |r| r.title.clone());

        Ok(json!({
            "rel_path": actual_rel,
            "title": title,
            "bytes_written": file_size,
            "updated": true,
        }))
    }

    fn tool_rename_note(&mut self, args: &Value) -> Result<Value, ToolDispatchError> {
        self.require_writable("rename_note")?;
        let raw_old = required_str(args, "old_path")?;
        let raw_new = required_str(args, "new_path")?;
        let update_backlinks = optional_bool(args, "update_backlinks")?.unwrap_or(true);

        self.reconcile_incremental()
            .map_err(ToolDispatchError::ToolFailure)?;

        let (norm_old_cand, _) = self
            .resolve_vault_note_path(raw_old)
            .map_err(ToolDispatchError::ToolFailure)?;
        let (norm_new, new_abs) = self
            .resolve_vault_note_path(raw_new)
            .map_err(ToolDispatchError::ToolFailure)?;

        let old_id = self
            .find_note_id_case_aware(&norm_old_cand)
            .ok_or_else(|| {
                ToolDispatchError::ToolFailure(format!("source note not found: `{norm_old_cand}`"))
            })?;
        let old_rec = self
            .note_index
            .get_note(old_id)
            .cloned()
            .ok_or_else(|| ToolDispatchError::ToolFailure("source note missing".to_string()))?;

        if norm_new == old_rec.rel_path {
            return Ok(json!({
                "old_path": old_rec.rel_path,
                "new_path": norm_new,
                "renamed": false,
                "rewritten_files": [],
            }));
        }

        // Allow case-only renames (e.g. `old.md` -> `Old.md`) on case-insensitive filesystems,
        // while cleanly rejecting distinct-case collisions (e.g. `a.md` -> `b.md` when `B.md` exists).
        if !old_rec.rel_path.eq_ignore_ascii_case(&norm_new) {
            let collides_in_index = self
                .note_index
                .iter_notes()
                .any(|r| r.id != old_id && r.rel_path.eq_ignore_ascii_case(&norm_new));
            if collides_in_index || new_abs.exists() {
                return Err(ToolDispatchError::ToolFailure(format!(
                    "destination note already exists at `{norm_new}`"
                )));
            }
        }

        let old_abs = join_rel_path(&self.vault_root, &old_rec.rel_path);
        let content = self
            .ensure_note_content(old_id)
            .or_else(|| fs::read_to_string(&old_abs).ok())
            .ok_or_else(|| {
                ToolDispatchError::ToolFailure(format!("failed to read `{}`", old_rec.rel_path))
            })?;

        if let Some(parent) = new_abs.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                ToolDispatchError::ToolFailure(format!(
                    "failed to create parent directory for `{norm_new}`: {err}"
                ))
            })?;
        }

        let mut incoming_sources: Vec<NoteId> = Vec::new();
        for bref in self.note_index.backlinks_for(old_id) {
            if !incoming_sources.contains(&bref.source) {
                incoming_sources.push(bref.source);
            }
        }

        let new_stem = Path::new(&norm_new)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&norm_new)
            .to_string();
        let new_stem_is_unique = !self
            .note_index
            .iter_notes()
            .any(|r| r.id != old_id && r.stem.eq_ignore_ascii_case(&new_stem));

        fs::rename(&old_abs, &new_abs).map_err(|err| {
            ToolDispatchError::ToolFailure(format!(
                "failed to rename `{}` to `{norm_new}`: {err}",
                old_rec.rel_path
            ))
        })?;

        self.note_index.remove_note(&old_rec.rel_path);
        self.search_index.remove_note(old_id);
        self.contents.remove(&old_id);
        self.file_sizes.remove(&old_rec.rel_path);

        let modified_ns = current_modified_ns(&new_abs);
        let file_size = content.len() as u64;
        let outcome = self
            .note_index
            .upsert_note(&norm_new, &content, modified_ns);
        let new_id = outcome_id(outcome);
        if let Some(rec) = self.note_index.get_note(new_id) {
            self.search_index.upsert_note(rec, &content);
        }
        self.contents.insert(new_id, content);
        self.file_sizes.insert(norm_new.clone(), file_size);
        if let Some((parent, _)) = norm_new.rsplit_once('/') {
            insert_folder_prefixes(&mut self.folders, parent);
        }

        let mut rewritten_files: Vec<String> = Vec::new();
        if update_backlinks {
            for orig_src in incoming_sources {
                let src_id = if orig_src == old_id { new_id } else { orig_src };
                let Some(src_rel_path) =
                    self.note_index.get_note(src_id).map(|r| r.rel_path.clone())
                else {
                    continue;
                };
                let src_abs = join_rel_path(&self.vault_root, &src_rel_path);
                let Some(src_content) = self
                    .ensure_note_content(src_id)
                    .or_else(|| fs::read_to_string(&src_abs).ok())
                else {
                    continue;
                };

                if let Some(rewritten) = rewrite_wikilinks_for_rename(
                    &src_content,
                    &old_rec.rel_path,
                    &old_rec.stem,
                    &norm_new,
                    &new_stem,
                    new_stem_is_unique,
                ) {
                    write_note_atomic(&src_abs, rewritten.as_bytes())
                        .map_err(ToolDispatchError::ToolFailure)?;
                    let src_mod = current_modified_ns(&src_abs);
                    let src_size = rewritten.len() as u64;
                    let src_outcome =
                        self.note_index
                            .upsert_note(&src_rel_path, &rewritten, src_mod);
                    let updated_src_id = outcome_id(src_outcome);
                    if let Some(rec) = self.note_index.get_note(updated_src_id) {
                        self.search_index.upsert_note(rec, &rewritten);
                    }
                    self.file_sizes.insert(src_rel_path.clone(), src_size);
                    self.contents.insert(updated_src_id, rewritten);
                    rewritten_files.push(src_rel_path);
                }
            }
        }

        self.cache_dirty = true;
        self.persist_cache_if_allowed();

        Ok(json!({
            "old_path": old_rec.rel_path,
            "new_path": norm_new,
            "renamed": true,
            "rewritten_files": rewritten_files,
        }))
    }

    fn tool_link_unlinked_mentions(&mut self, args: &Value) -> Result<Value, ToolDispatchError> {
        self.require_writable("link_unlinked_mentions")?;
        let raw_target = required_str(args, "target_path")?;
        let raw_source = optional_str(args, "source_path")?;
        let dry_run = optional_bool(args, "dry_run")?.unwrap_or(false);

        self.reconcile_incremental()
            .map_err(ToolDispatchError::ToolFailure)?;
        self.hydrate_uncached_bodies();

        let (norm_target, _) = self
            .resolve_vault_note_path(raw_target)
            .map_err(ToolDispatchError::ToolFailure)?;
        let target_id = self.find_note_id_case_aware(&norm_target).ok_or_else(|| {
            ToolDispatchError::ToolFailure(format!("target note not found: `{norm_target}`"))
        })?;
        let target_rec = self
            .note_index
            .get_note(target_id)
            .cloned()
            .ok_or_else(|| ToolDispatchError::ToolFailure("target note missing".to_string()))?;

        let source_filter_id = if let Some(src_raw) = raw_source {
            let (norm_src, _) = self
                .resolve_vault_note_path(src_raw)
                .map_err(ToolDispatchError::ToolFailure)?;
            let src_id = self.find_note_id_case_aware(&norm_src).ok_or_else(|| {
                ToolDispatchError::ToolFailure(format!("source note not found: `{norm_src}`"))
            })?;
            Some(src_id)
        } else {
            None
        };

        let mut sources: Vec<(NoteId, String, String)> = self
            .note_index
            .iter_notes()
            .filter(|r| r.id != target_id && source_filter_id.is_none_or(|only| r.id == only))
            .map(|r| (r.id, r.rel_path.clone(), r.title.clone()))
            .collect();
        sources.sort_by(|a, b| a.1.cmp(&b.1));

        let mut total_linked = 0usize;
        let mut modified_files: Vec<Value> = Vec::new();

        for (src_id, src_rel, src_title) in sources {
            let Some(original_text) = self.contents.get(&src_id).cloned() else {
                continue;
            };
            let mut hits = find_unlinked_mentions(
                src_id,
                &src_rel,
                &src_title,
                &original_text,
                target_id,
                &target_rec.title,
                &target_rec.stem,
                &target_rec.aliases,
            );
            if hits.is_empty() {
                continue;
            }

            // Apply conversions in descending byte_range.start order so earlier replacements
            // do not shift subsequent offsets within the same file.
            hits.sort_by_key(|a| std::cmp::Reverse(a.byte_range.start));

            let mut working = original_text;
            let mut file_conversions = 0usize;
            for hit in hits {
                if let Some(updated) = convert_unlinked_mention(
                    &working,
                    hit.byte_range,
                    &hit.matched_text,
                    &target_rec.stem,
                ) {
                    working = updated;
                    file_conversions += 1;
                }
            }

            if file_conversions == 0 {
                continue;
            }

            total_linked += file_conversions;
            if !dry_run {
                let src_abs = join_rel_path(&self.vault_root, &src_rel);
                write_note_atomic(&src_abs, working.as_bytes())
                    .map_err(ToolDispatchError::ToolFailure)?;
                let mod_ns = current_modified_ns(&src_abs);
                let size = working.len() as u64;
                let outcome = self.note_index.upsert_note(&src_rel, &working, mod_ns);
                let updated_id = outcome_id(outcome);
                if let Some(rec) = self.note_index.get_note(updated_id) {
                    self.search_index.upsert_note(rec, &working);
                }
                self.file_sizes.insert(src_rel.clone(), size);
                self.contents.insert(updated_id, working);
                self.cache_dirty = true;
            }

            modified_files.push(json!({
                "rel_path": src_rel,
                "conversions": file_conversions,
            }));
        }

        if !dry_run && total_linked > 0 {
            self.persist_cache_if_allowed();
        }

        Ok(json!({
            "target_path": target_rec.rel_path,
            "target_stem": target_rec.stem,
            "dry_run": dry_run,
            "linked_count": total_linked,
            "modified_files": modified_files,
        }))
    }

    fn find_note_id_case_aware(&self, norm_rel: &str) -> Option<NoteId> {
        if let Some(id) = self.note_index.id_by_path(norm_rel) {
            return Some(id);
        }
        self.note_index
            .iter_notes()
            .find(|r| r.rel_path.eq_ignore_ascii_case(norm_rel))
            .map(|r| r.id)
    }

    fn build_backlinks_json(&self, target_id: NoteId) -> Vec<Value> {
        self.note_index
            .backlinks_for(target_id)
            .iter()
            .filter_map(|bref| {
                let src = self.note_index.get_note(bref.source)?;
                Some(json!({
                    "source_rel_path": src.rel_path,
                    "source_title": src.title,
                    "line": bref.line,
                    "heading": bref.heading,
                    "alias": bref.alias,
                    "is_embed": bref.is_embed,
                }))
            })
            .collect()
    }
}

fn outcome_id(outcome: UpsertOutcome) -> NoteId {
    match outcome {
        UpsertOutcome::Inserted { id }
        | UpsertOutcome::Updated { id }
        | UpsertOutcome::Unchanged { id } => id,
    }
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, ToolDispatchError> {
    match args.get(key) {
        Some(Value::String(s)) => Ok(s.as_str()),
        Some(_) => Err(ToolDispatchError::InvalidParams(format!(
            "parameter `{key}` must be a string"
        ))),
        None => Err(ToolDispatchError::InvalidParams(format!(
            "missing required parameter `{key}`"
        ))),
    }
}

fn optional_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, ToolDispatchError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(ToolDispatchError::InvalidParams(format!(
            "parameter `{key}` must be a string"
        ))),
    }
}

fn optional_bool(args: &Value, key: &str) -> Result<Option<bool>, ToolDispatchError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(ToolDispatchError::InvalidParams(format!(
            "parameter `{key}` must be a boolean"
        ))),
    }
}

fn optional_u64(args: &Value, key: &str) -> Result<Option<u64>, ToolDispatchError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_u64().map(Some).ok_or_else(|| {
            ToolDispatchError::InvalidParams(format!(
                "parameter `{key}` must be a non-negative integer"
            ))
        }),
        Some(_) => Err(ToolDispatchError::InvalidParams(format!(
            "parameter `{key}` must be a non-negative integer"
        ))),
    }
}

fn validate_segment_strict(seg: &str, scan_config: &ScanConfig) -> Result<(), String> {
    if seg.is_empty() || seg == "." || seg == ".." {
        return Err("path contains empty or traversal segment".to_string());
    }
    if seg == CACHE_DIR_NAME || seg.starts_with('.') {
        return Err(format!("hidden or internal segment `{seg}` is not allowed"));
    }
    if seg
        .chars()
        .any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err(format!(
            "segment `{seg}` contains invalid filename characters"
        ));
    }
    if scan_config.ignored_dirs.iter().any(|d| d == seg) {
        return Err(format!("directory `{seg}` is excluded"));
    }
    Ok(())
}

fn auto_format_tables(markdown: &str) -> String {
    let mut tables = parse_tables(markdown);
    if tables.is_empty() {
        return markdown.to_string();
    }
    tables.sort_by_key(|a| std::cmp::Reverse(a.byte_range.start));
    let mut out = markdown.to_string();
    for table in tables {
        let range = table.byte_range.clone();
        if range.start <= range.end
            && range.end <= out.len()
            && out.is_char_boundary(range.start)
            && out.is_char_boundary(range.end)
        {
            let uses_crlf = out[range.clone()].contains("\r\n");
            let mut formatted = format_table(&table);
            if uses_crlf {
                formatted = formatted.replace('\n', "\r\n");
            }
            out.replace_range(range, &formatted);
        }
    }
    out
}

fn write_note_atomic(abs_path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = abs_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|err| format!("failed to create directory `{}`: {err}", parent.display()))?;

    let seq = MCP_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".notef.mcp.tmp.{}.{seq}", std::process::id());
    let tmp_path = parent.join(tmp_name);

    let write_res = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.flush()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("failed to write temp file: {err}"));
    }
    if let Err(err) = fs::rename(&tmp_path, abs_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to rename temp file to `{}`: {err}",
            abs_path.display()
        ));
    }
    Ok(())
}

fn insert_folder_prefixes(set: &mut BTreeSet<String>, dir: &str) {
    let trimmed = dir.trim_matches('/');
    if trimmed.is_empty() {
        return;
    }
    let mut acc = String::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() {
            continue;
        }
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(seg);
        set.insert(acc.clone());
    }
}

fn ends_with_md_ignore_case(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3 && bytes[bytes.len() - 3..].eq_ignore_ascii_case(b".md")
}

fn join_rel_path(root: &Path, rel_path: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for seg in rel_path.split('/') {
        if !seg.is_empty() {
            out.push(seg);
        }
    }
    out
}

fn current_modified_ns(path: &Path) -> u64 {
    let Ok(meta) = fs::metadata(path) else {
        return 0;
    };
    let Ok(modified) = meta.modified() else {
        return 0;
    };
    let Ok(dur) = modified.duration_since(UNIX_EPOCH) else {
        return 0;
    };
    u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use notef_core::cache::cache_file_path;

    struct TempVault {
        root: PathBuf,
    }

    impl TempVault {
        fn new(label: &str) -> std::io::Result<Self> {
            let seq = MCP_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "notef_mcp_tools_{label}_{}_{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&dir)?;
            Ok(Self { root: dir })
        }
    }

    impl Drop for TempVault {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn sandboxing_rejects_traversal_hidden_drive_and_notef_paths() -> std::io::Result<()> {
        let vault = TempVault::new("sandbox")?;
        fs::write(vault.root.join("alpha.md"), "# Alpha\n")?;

        let engine = VaultEngine::open(&vault.root, false).expect("open vault");

        for bad in [
            "../secret.md",
            "..\\secret.md",
            "sub/../../secret.md",
            "/etc/passwd",
            "\\Windows\\win.ini",
            "C:\\Users\\alice\\note.md",
            ".notef/index.bin",
            ".hidden/secret.md",
            "notes/.secret.md",
            "notes/./alpha.md",
            "bad<name>.md",
            "",
        ] {
            assert!(
                engine.resolve_vault_note_path(bad).is_err(),
                "expected `{bad}` to be rejected"
            );
        }

        let (norm, abs) = engine
            .resolve_vault_note_path("notes\\beta")
            .expect("valid relative path");
        assert_eq!(norm, "notes/beta.md");
        assert!(abs.starts_with(&vault.root));
        Ok(())
    }

    #[test]
    fn read_only_blocks_mutations_and_never_writes_cache() -> std::io::Result<()> {
        let vault = TempVault::new("readonly")?;
        fs::write(vault.root.join("alpha.md"), "# Alpha\nBody\n")?;
        fs::write(vault.root.join("beta.md"), "# Beta\nMentions Alpha here.\n")?;

        let mut engine = VaultEngine::open(&vault.root, true).expect("open read-only");
        assert!(!cache_file_path(&vault.root).exists());

        for (tool, args) in [
            (
                "create_note",
                json!({ "path": "new.md", "content": "# New" }),
            ),
            (
                "update_note",
                json!({ "path": "alpha.md", "content": "# Updated" }),
            ),
            (
                "rename_note",
                json!({ "old_path": "alpha.md", "new_path": "gamma.md" }),
            ),
            (
                "link_unlinked_mentions",
                json!({ "target_path": "alpha.md" }),
            ),
        ] {
            let res = engine.call_tool(tool, args).expect("tool call");
            assert!(res.is_error, "expected `{tool}` to fail in read-only mode");
        }

        // Trigger read/search/query to confirm cache is still never written in read-only mode
        let search_res = engine
            .call_tool("search_notes", json!({ "query": "Mentions" }))
            .expect("search");
        assert!(!search_res.is_error);
        assert!(search_res.content[0].text.contains("beta.md"));
        assert!(!cache_file_path(&vault.root).exists());
        Ok(())
    }

    #[test]
    fn create_update_table_formatting_and_multi_mention_linking() -> std::io::Result<()> {
        let vault = TempVault::new("crud_mentions")?;
        fs::write(vault.root.join("alpha.md"), "# Alpha\nCore topic.\n")?;

        let mut engine = VaultEngine::open(&vault.root, false).expect("open rw");

        // create_note auto-formats messy GFM table
        let create_res = engine
            .call_tool(
                "create_note",
                json!({
                    "path": "notes/summary.md",
                    "content": "# Summary\n\nAlpha and Alpha are key.\n\n|Name|Score|\n|---|---:|\n|Alpha|10|\n"
                }),
            )
            .expect("create_note");
        assert!(!create_res.is_error);

        let disk_summary = fs::read_to_string(vault.root.join("notes/summary.md"))?;
        assert!(disk_summary.contains("| Name  | Score |"));
        assert!(disk_summary.contains("| ----- | ----: |"));

        // link_unlinked_mentions converts multiple prose mentions in reverse byte order
        let link_res = engine
            .call_tool(
                "link_unlinked_mentions",
                json!({ "target_path": "alpha.md", "source_path": "notes/summary.md" }),
            )
            .expect("link_unlinked_mentions");
        assert!(!link_res.is_error);

        let linked_disk = fs::read_to_string(vault.root.join("notes/summary.md"))?;
        assert!(linked_disk.contains("[[alpha|Alpha]] and [[alpha|Alpha]] are key."));
        Ok(())
    }

    #[test]
    fn case_only_rename_succeeds_while_distinct_case_collision_fails() -> std::io::Result<()> {
        let vault = TempVault::new("case_rename")?;
        fs::write(vault.root.join("old.md"), "# Old\nBody\n")?;
        fs::write(vault.root.join("Other.md"), "# Other\n")?;
        fs::write(vault.root.join("ref.md"), "Link [[old]].\n")?;

        let mut engine = VaultEngine::open(&vault.root, false).expect("open rw");

        // Case-only rename: old.md -> Old.md
        let ok_res = engine
            .call_tool(
                "rename_note",
                json!({ "old_path": "old.md", "new_path": "Old.md" }),
            )
            .expect("case-only rename");
        assert!(!ok_res.is_error, "unexpected error: {:?}", ok_res.content);
        assert!(fs::read_to_string(vault.root.join("ref.md"))?.contains("[[Old]]"));

        // Distinct-case collision: Old.md -> other.md when Other.md exists
        let err_res = engine
            .call_tool(
                "rename_note",
                json!({ "old_path": "Old.md", "new_path": "other.md" }),
            )
            .expect("collision check");
        assert!(err_res.is_error);
        Ok(())
    }

    #[test]
    fn warm_cache_search_hydrates_bodies_and_detects_external_edits() -> std::io::Result<()> {
        let vault = TempVault::new("warm_reconcile")?;
        fs::write(
            vault.root.join("deep.md"),
            "# Deep Note\nUniqueBodyTokenXYZ inside body.\n",
        )?;

        // Warm up cache first
        let engine = VaultEngine::open(&vault.root, false).expect("cold open");
        drop(engine);
        assert!(cache_file_path(&vault.root).exists());

        // Reopen warm: bodies are not in memory yet until search_notes hydrates them
        let mut warm = VaultEngine::open(&vault.root, false).expect("warm open");
        let search_res = warm
            .call_tool("search_notes", json!({ "query": "UniqueBodyTokenXYZ" }))
            .expect("search warm");
        assert!(!search_res.is_error);
        assert!(search_res.content[0].text.contains("deep.md"));

        // External file creation detected incrementally via reconcile_incremental
        fs::write(
            vault.root.join("external.md"),
            "# External\nAddedExternallyToken99.\n",
        )?;
        let search_ext = warm
            .call_tool("search_notes", json!({ "query": "AddedExternallyToken99" }))
            .expect("search external");
        assert!(!search_ext.is_error);
        assert!(search_ext.content[0].text.contains("external.md"));
        Ok(())
    }
}
