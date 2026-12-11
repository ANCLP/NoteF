//! Dedicated background vault worker thread (`notef-vault-worker`).
//!
//! Exclusively owns `NoteIndex`, `SearchIndex`, `Option<VaultWatcher>`, the active
//! vault root, and an in-memory note text cache so all filesystem scanning, watching,
//! searching, backlink excerpting, and graph construction stay off the UI thread.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use egui::Context;
use notef_core::index::fnv1a_64;
use notef_core::{
    apply_vault_events, normalize_rel_path, parse_markdown, scan_vault, FrontmatterValue, NoteId,
    NoteIndex, NoteRecord, OwnedHeading, ScanConfig, SearchIndex, SearchMode, SearchQuery,
    SearchResponse, UpsertOutcome, VaultEvent, VaultEventKind, VaultWatcher, WatchConfig,
};

use crate::export::{export_note, ExportFormat};
use crate::graph_sim::{GraphConfig, GraphSimulation};

const WORKER_POLL_TIMEOUT: Duration = Duration::from_millis(50);

/// Commands dispatched from the UI thread to [`VaultWorker`].
#[derive(Debug)]
pub enum WorkerCommand {
    /// Open and index a vault directory on disk.
    OpenVault(PathBuf),
    /// Populate a starter demo vault at `PathBuf` and open it.
    CreateDemoVault(PathBuf),
    /// Load full note contents, metadata, and backlink excerpts from memory/disk.
    LoadNote {
        /// Target note ID.
        note_id: NoteId,
        /// Whether to open in a new tab if not already open.
        open_in_new_tab: bool,
    },
    /// Resolve a `[[wikilink]]` target or create a new `.md` note if unresolved.
    OpenOrCreateTarget {
        /// Raw wikilink target string (without `#heading` or `|alias`).
        raw_target: String,
        /// Whether to open in a new tab.
        open_in_new_tab: bool,
    },
    /// Persist edited note text to disk and incrementally re-index.
    SaveNote {
        /// Target note ID.
        note_id: NoteId,
        /// Full updated Markdown content.
        content: String,
    },
    /// Create a new Markdown note on disk and index it.
    CreateNote {
        /// Vault-relative path (`.md` appended if omitted).
        rel_path: String,
        /// Initial file contents.
        initial_content: String,
        /// Whether to open in a new tab.
        open_in_new_tab: bool,
    },
    /// Execute an in-memory Quick Switcher search query.
    Search {
        /// Monotonically increasing UI request ID to discard stale responses.
        request_id: u64,
        /// Raw search text.
        text: String,
        /// Active search mode filter.
        mode: SearchMode,
        /// Maximum number of hits to return.
        limit: usize,
    },
    /// Build a [`GraphSimulation`] snapshot from the current [`NoteIndex`].
    BuildGraph {
        /// Currently focused note ID (if any).
        focus_note: Option<NoteId>,
        /// Graph layout and visibility configuration.
        config: GraphConfig,
    },
    /// Rename or move an indexed note, optionally updating incoming `[[wikilinks]]`.
    RenameNote {
        /// Target note ID.
        note_id: NoteId,
        /// New vault-relative path.
        new_rel_path: String,
        /// Whether to rewrite incoming wikilinks across the vault.
        update_backlinks: bool,
    },
    /// Delete a note from disk and remove it from all indices.
    DeleteNote {
        /// Target note ID.
        note_id: NoteId,
    },
    /// Duplicate a note in the same directory with a unique `-Copy` / `Copy` suffix.
    DuplicateNote {
        /// Source note ID.
        note_id: NoteId,
    },
    /// Create a new folder (and missing parent folders) inside the vault.
    CreateFolder {
        /// Vault-relative directory path.
        rel_path: String,
    },
    /// Rename or move a folder and re-index all notes inside it.
    RenameFolder {
        /// Current vault-relative directory path.
        old_rel_path: String,
        /// Destination vault-relative directory path.
        new_rel_path: String,
    },
    /// Recursively delete a folder and purge its notes from all indices.
    DeleteFolder {
        /// Vault-relative directory path.
        rel_path: String,
    },
    /// Export a note off-thread to HTML or Portable Markdown.
    ExportNote {
        /// Target note ID.
        note_id: NoteId,
        /// Export format.
        format: ExportFormat,
        /// Destination filesystem path.
        dest_path: PathBuf,
        /// Optional unsaved editor buffer override.
        content_override: Option<String>,
    },
    /// Gracefully shut down the worker thread.
    Shutdown,
}

/// Lightweight per-note metadata sent to the UI thread in [`VaultSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteSummary {
    /// Dense ID of the note.
    pub id: NoteId,
    /// Normalized vault-relative path (`"folder/note.md"`).
    pub rel_path: String,
    /// Display title.
    pub title: String,
    /// File stem without `.md`.
    pub stem: String,
    /// Content hash for detecting external changes.
    pub content_hash: u64,
    /// Number of incoming backlinks.
    pub backlink_count: usize,
    /// Number of outgoing resolved links.
    pub outgoing_count: usize,
    /// Combined tags (without `#`).
    pub tags: Vec<String>,
    /// Frontmatter aliases.
    pub aliases: Vec<String>,
    /// ATX headings for outline rendering.
    pub headings: Vec<OwnedHeading>,
}

/// Lightweight snapshot of the entire indexed vault for UI rendering.
#[derive(Debug, Clone, Default)]
pub struct VaultSnapshot {
    /// Display name of the vault directory.
    pub vault_name: String,
    /// Filesystem root of the active vault.
    pub vault_root: PathBuf,
    /// All notes sorted deterministically by `rel_path`.
    pub notes: Vec<NoteSummary>,
    /// All known vault-relative folders (including empty ones), sorted deterministically.
    pub folders: Vec<String>,
    /// Duration of the last index/update operation in microseconds.
    pub index_elapsed_us: u64,
    /// Non-fatal scan/watch warning count.
    pub warning_count: usize,
    id_by_path: HashMap<String, NoteId>,
    id_by_lower_no_ext: HashMap<String, NoteId>,
    id_by_stem: HashMap<String, NoteId>,
    id_by_alias: HashMap<String, NoteId>,
}

impl VaultSnapshot {
    /// Builds a [`VaultSnapshot`] from a [`NoteIndex`].
    #[must_use]
    pub fn from_index(
        vault_root: &Path,
        index: &NoteIndex,
        index_elapsed_us: u64,
        warning_count: usize,
    ) -> Self {
        Self::from_index_with_folders(
            vault_root,
            index,
            &BTreeSet::new(),
            index_elapsed_us,
            warning_count,
        )
    }

    /// Builds a [`VaultSnapshot`] from a [`NoteIndex`] merged with known empty/tracked folders.
    #[must_use]
    pub fn from_index_with_folders(
        vault_root: &Path,
        index: &NoteIndex,
        extra_folders: &BTreeSet<String>,
        index_elapsed_us: u64,
        warning_count: usize,
    ) -> Self {
        let vault_name = vault_root
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("NoteF-Vault")
            .to_string();

        let mut records: Vec<&NoteRecord> = index.iter_notes().collect();
        records.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));

        let mut notes = Vec::with_capacity(records.len());
        let mut id_by_path = HashMap::with_capacity(records.len());
        let mut id_by_lower_no_ext = HashMap::with_capacity(records.len());
        let mut id_by_stem = HashMap::with_capacity(records.len());
        let mut id_by_alias = HashMap::new();
        let mut folder_set: BTreeSet<String> = BTreeSet::new();

        for dir in extra_folders {
            insert_folder_prefixes(&mut folder_set, dir);
        }

        for rec in records {
            if let Some((parent, _)) = rec.rel_path.rsplit_once('/') {
                insert_folder_prefixes(&mut folder_set, parent);
            }
            id_by_path.insert(rec.rel_path.clone(), rec.id);
            let lower_no_ext = strip_md_lower(&rec.rel_path);
            id_by_lower_no_ext.entry(lower_no_ext).or_insert(rec.id);
            if !rec.stem.is_empty() {
                id_by_stem.entry(rec.stem.to_lowercase()).or_insert(rec.id);
            }
            for alias in &rec.aliases {
                let key = alias.trim().to_lowercase();
                if !key.is_empty() {
                    id_by_alias.entry(key).or_insert(rec.id);
                }
            }

            notes.push(NoteSummary {
                id: rec.id,
                rel_path: rec.rel_path.clone(),
                title: rec.title.clone(),
                stem: rec.stem.clone(),
                content_hash: rec.content_hash,
                backlink_count: index.backlinks_for(rec.id).len(),
                outgoing_count: index.resolved_targets_for(rec.id).len(),
                tags: rec.tags.clone(),
                aliases: rec.aliases.clone(),
                headings: rec.headings.clone(),
            });
        }

        Self {
            vault_name,
            vault_root: vault_root.to_path_buf(),
            notes,
            folders: folder_set.into_iter().collect(),
            index_elapsed_us,
            warning_count,
            id_by_path,
            id_by_lower_no_ext,
            id_by_stem,
            id_by_alias,
        }
    }

    /// Resolves a raw `[[wikilink]]` target against indexed notes in `O(1)` time without disk I/O.
    #[must_use]
    pub fn resolve_target(&self, raw_target: &str) -> Option<NoteId> {
        let cleaned = raw_target.trim().replace('\\', "/");
        let cleaned = cleaned.trim_start_matches("./");
        if cleaned.is_empty() {
            return None;
        }
        if let Some(&id) = self.id_by_path.get(cleaned) {
            return Some(id);
        }
        let lower_no_ext = strip_md_lower(cleaned);
        if let Some(&id) = self.id_by_lower_no_ext.get(&lower_no_ext) {
            return Some(id);
        }
        if !cleaned.contains('/') {
            if let Some(&id) = self.id_by_stem.get(&lower_no_ext) {
                return Some(id);
            }
        }
        self.id_by_alias.get(&cleaned.to_lowercase()).copied()
    }

    /// Looks up a [`NoteSummary`] by [`NoteId`].
    #[must_use]
    pub fn summary_by_id(&self, id: NoteId) -> Option<&NoteSummary> {
        self.notes.iter().find(|n| n.id == id)
    }
}

/// Incoming backlink preview displayed in the right-hand Inspector panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklinkPreview {
    /// Source note ID.
    pub source_id: NoteId,
    /// Source note vault-relative path.
    pub source_rel_path: String,
    /// Source note display title.
    pub source_title: String,
    /// 1-based line number of the link.
    pub line: u32,
    /// Short line excerpt around the link.
    pub excerpt: String,
}

/// Full note payload delivered to the editor when opening or refreshing a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteDetail {
    /// Dense note ID.
    pub id: NoteId,
    /// Vault-relative path.
    pub rel_path: String,
    /// Note display title.
    pub title: String,
    /// Full UTF-8 Markdown content.
    pub content: String,
    /// FNV-1a 64-bit content hash.
    pub content_hash: u64,
    /// Extracted headings.
    pub headings: Vec<OwnedHeading>,
    /// Combined tags.
    pub tags: Vec<String>,
    /// Frontmatter key-value pairs for the collapsible Properties pill bar.
    pub frontmatter_entries: Vec<(String, Vec<String>)>,
    /// Incoming backlink previews with excerpts.
    pub backlinks: Vec<BacklinkPreview>,
}

/// Events emitted by [`VaultWorker`] to the UI thread.
#[derive(Debug)]
pub enum WorkerEvent {
    /// Initial vault load completed.
    VaultLoaded {
        /// Indexed vault snapshot.
        snapshot: VaultSnapshot,
        /// Optional first note preloaded for immediate display.
        first_note: Option<NoteDetail>,
        /// Non-fatal scan warnings formatted for status display.
        warnings: Vec<String>,
    },
    /// Incremental vault update (from filesystem watcher or save/create).
    VaultUpdated {
        /// Updated vault snapshot.
        snapshot: VaultSnapshot,
        /// Updated details for notes whose contents changed.
        updated_details: Vec<NoteDetail>,
    },
    /// Note contents and backlinks loaded for an editor tab.
    NoteLoaded {
        /// Loaded note payload.
        detail: NoteDetail,
        /// Whether the UI should open it in a new tab if not already open.
        open_in_new_tab: bool,
    },
    /// Note save succeeded.
    NoteSaved {
        /// Updated note payload.
        detail: NoteDetail,
        /// Incremental re-index time in microseconds.
        elapsed_us: u64,
    },
    /// Quick Switcher search completed.
    SearchResults {
        /// Matching request ID.
        request_id: u64,
        /// Ranked search response with microsecond timing.
        response: SearchResponse,
    },
    /// Knowledge Graph snapshot built off-thread.
    GraphBuilt {
        /// Initialized simulation ready for rendering.
        simulation: GraphSimulation,
    },
    /// Note was renamed or moved on disk.
    NoteRenamed {
        /// Previous note ID.
        note_id: NoteId,
        /// Newly assigned note ID.
        new_id: NoteId,
        /// Previous vault-relative path.
        old_rel_path: String,
        /// New vault-relative path.
        new_rel_path: String,
        /// Updated display title.
        new_title: String,
    },
    /// Note was deleted from disk.
    NoteDeleted {
        /// Deleted note ID.
        note_id: NoteId,
        /// Vault-relative path of the deleted note.
        rel_path: String,
    },
    /// Folder was renamed or moved, along with any affected notes inside it.
    FolderRenamed {
        /// Previous vault-relative folder path.
        old_rel_path: String,
        /// New vault-relative folder path.
        new_rel_path: String,
        /// Renamed notes as `(old_id, new_id, old_rel_path, new_rel_path)`.
        renamed_notes: Vec<(NoteId, NoteId, String, String)>,
    },
    /// Folder was recursively deleted.
    FolderDeleted {
        /// Deleted vault-relative folder path.
        rel_path: String,
        /// Note IDs that were purged along with the folder.
        deleted_note_ids: Vec<NoteId>,
    },
    /// Non-blocking informational status message.
    StatusInfo(String),
    /// Structured non-fatal error message for the status banner.
    Error(String),
}

/// Handle to the running [`VaultWorker`] thread owned by the UI.
#[derive(Debug)]
pub struct VaultWorkerHandle {
    cmd_tx: Sender<WorkerCommand>,
    evt_rx: Receiver<WorkerEvent>,
    thread: Option<JoinHandle<()>>,
}

impl VaultWorkerHandle {
    /// Spawns `"notef-vault-worker"` and returns the channel endpoints.
    ///
    /// Pass `Some(egui_ctx)` in production so the worker calls `request_repaint()`
    /// immediately after emitting events; pass `None` in headless tests.
    pub fn spawn(egui_ctx: Option<Context>) -> std::io::Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (evt_tx, evt_rx) = mpsc::channel();

        let thread = thread::Builder::new()
            .name("notef-vault-worker".to_string())
            .spawn(move || {
                let mut worker = VaultWorker::new(cmd_rx, evt_tx, egui_ctx);
                worker.run();
            })?;

        Ok(Self {
            cmd_tx,
            evt_rx,
            thread: Some(thread),
        })
    }

    /// Sends a command to the background worker without blocking.
    pub fn send(&self, cmd: WorkerCommand) -> Result<(), String> {
        self.cmd_tx
            .send(cmd)
            .map_err(|e| format!("worker channel closed: {e}"))
    }

    /// Non-blocking receive of the next queued worker event.
    #[must_use]
    pub fn try_recv(&self) -> Option<WorkerEvent> {
        self.evt_rx.try_recv().ok()
    }

    /// Blocking receive with timeout (useful for integration tests).
    pub fn recv_timeout(&self, timeout: Duration) -> Result<WorkerEvent, RecvTimeoutError> {
        self.evt_rx.recv_timeout(timeout)
    }
}

impl Drop for VaultWorkerHandle {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(WorkerCommand::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// Exclusive owner of all vault state and disk I/O on the worker thread.
struct VaultWorker {
    cmd_rx: Receiver<WorkerCommand>,
    evt_tx: Sender<WorkerEvent>,
    egui_ctx: Option<Context>,
    vault_root: Option<PathBuf>,
    scan_config: ScanConfig,
    note_index: NoteIndex,
    search_index: SearchIndex,
    contents: HashMap<NoteId, String>,
    folders: BTreeSet<String>,
    watcher: Option<VaultWatcher>,
}

impl VaultWorker {
    fn new(
        cmd_rx: Receiver<WorkerCommand>,
        evt_tx: Sender<WorkerEvent>,
        egui_ctx: Option<Context>,
    ) -> Self {
        Self {
            cmd_rx,
            evt_tx,
            egui_ctx,
            vault_root: None,
            scan_config: ScanConfig::default(),
            note_index: NoteIndex::new(),
            search_index: SearchIndex::new(),
            contents: HashMap::new(),
            folders: BTreeSet::new(),
            watcher: None,
        }
    }

    fn run(&mut self) {
        loop {
            match self.cmd_rx.recv_timeout(WORKER_POLL_TIMEOUT) {
                Ok(WorkerCommand::Shutdown) => break,
                Ok(cmd) => {
                    self.handle_command(cmd);
                    while let Ok(next_cmd) = self.cmd_rx.try_recv() {
                        if matches!(next_cmd, WorkerCommand::Shutdown) {
                            return;
                        }
                        self.handle_command(next_cmd);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.poll_watcher();
        }
    }

    fn emit(&self, event: WorkerEvent) {
        if self.evt_tx.send(event).is_ok() {
            if let Some(ctx) = &self.egui_ctx {
                ctx.request_repaint();
            }
        }
    }

    fn handle_command(&mut self, cmd: WorkerCommand) {
        match cmd {
            WorkerCommand::OpenVault(root) => self.open_vault(root),
            WorkerCommand::CreateDemoVault(root) => self.create_demo_vault(root),
            WorkerCommand::LoadNote {
                note_id,
                open_in_new_tab,
            } => self.load_note(note_id, open_in_new_tab),
            WorkerCommand::OpenOrCreateTarget {
                raw_target,
                open_in_new_tab,
            } => self.open_or_create_target(&raw_target, open_in_new_tab),
            WorkerCommand::SaveNote { note_id, content } => self.save_note(note_id, content),
            WorkerCommand::CreateNote {
                rel_path,
                initial_content,
                open_in_new_tab,
            } => self.create_note(&rel_path, &initial_content, open_in_new_tab),
            WorkerCommand::Search {
                request_id,
                text,
                mode,
                limit,
            } => {
                let response = self.search_index.search(SearchQuery {
                    text: &text,
                    mode,
                    limit,
                });
                self.emit(WorkerEvent::SearchResults {
                    request_id,
                    response,
                });
            }
            WorkerCommand::BuildGraph { focus_note, config } => {
                let simulation = GraphSimulation::from_index(
                    &self.note_index,
                    &self.contents,
                    focus_note,
                    &config,
                );
                self.emit(WorkerEvent::GraphBuilt { simulation });
            }
            WorkerCommand::RenameNote {
                note_id,
                new_rel_path,
                update_backlinks,
            } => self.rename_note(note_id, &new_rel_path, update_backlinks),
            WorkerCommand::DeleteNote { note_id } => self.delete_note(note_id),
            WorkerCommand::DuplicateNote { note_id } => self.duplicate_note(note_id),
            WorkerCommand::CreateFolder { rel_path } => self.create_folder(&rel_path),
            WorkerCommand::RenameFolder {
                old_rel_path,
                new_rel_path,
            } => self.rename_folder(&old_rel_path, &new_rel_path),
            WorkerCommand::DeleteFolder { rel_path } => self.delete_folder(&rel_path),
            WorkerCommand::ExportNote {
                note_id,
                format,
                dest_path,
                content_override,
            } => self.export_note_to_disk(note_id, format, &dest_path, content_override),
            WorkerCommand::Shutdown => {}
        }
    }

    fn open_vault(&mut self, root: PathBuf) {
        let started = Instant::now();
        let scan = match scan_vault(&root, &self.scan_config) {
            Ok(res) => res,
            Err(err) => {
                self.emit(WorkerEvent::Error(format!(
                    "Failed to open vault `{}`: {err}",
                    root.display()
                )));
                return;
            }
        };

        self.watcher.take();
        self.note_index = NoteIndex::new();
        self.search_index = SearchIndex::new();
        self.contents.clear();
        self.folders.clear();

        for dir in &scan.dirs {
            insert_folder_prefixes(&mut self.folders, dir);
        }

        for scanned in scan.notes {
            if let Some((parent, _)) = scanned.rel_path.rsplit_once('/') {
                insert_folder_prefixes(&mut self.folders, parent);
            }
            let outcome = self.note_index.upsert_note(
                &scanned.rel_path,
                &scanned.content,
                scanned.modified_ns,
            );
            let id = match outcome {
                UpsertOutcome::Inserted { id }
                | UpsertOutcome::Updated { id }
                | UpsertOutcome::Unchanged { id } => id,
            };
            if let Some(rec) = self.note_index.get_note(id) {
                self.search_index.upsert_note(rec, &scanned.content);
            }
            self.contents.insert(id, scanned.content);
        }

        let mut warnings: Vec<String> = scan
            .warnings
            .iter()
            .map(|w| format!("{}: {}", w.path.display(), w.error))
            .collect();

        let watch_cfg = WatchConfig {
            scan: self.scan_config.clone(),
            ..WatchConfig::default()
        };
        match VaultWatcher::start(&root, watch_cfg) {
            Ok(w) => self.watcher = Some(w),
            Err(err) => warnings.push(format!("Filesystem watcher disabled: {err}")),
        }

        self.vault_root = Some(root.clone());
        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let snapshot = VaultSnapshot::from_index_with_folders(
            &root,
            &self.note_index,
            &self.folders,
            elapsed_us,
            warnings.len(),
        );

        let first_note = snapshot
            .notes
            .iter()
            .find(|n| n.rel_path.eq_ignore_ascii_case("readme.md"))
            .or_else(|| snapshot.notes.first())
            .and_then(|n| self.build_note_detail(n.id));

        self.emit(WorkerEvent::VaultLoaded {
            snapshot,
            first_note,
            warnings,
        });
    }

    fn create_demo_vault(&mut self, root: PathBuf) {
        if let Err(err) = write_demo_vault_files(&root) {
            self.emit(WorkerEvent::Error(format!(
                "Failed to create demo vault `{}`: {err}",
                root.display()
            )));
            return;
        }
        self.open_vault(root);
    }

    fn load_note(&mut self, note_id: NoteId, open_in_new_tab: bool) {
        if let Some(detail) = self.build_note_detail(note_id) {
            self.emit(WorkerEvent::NoteLoaded {
                detail,
                open_in_new_tab,
            });
        } else {
            self.emit(WorkerEvent::Error(format!(
                "Note #{} is no longer indexed",
                note_id.as_u32()
            )));
        }
    }

    fn open_or_create_target(&mut self, raw_target: &str, open_in_new_tab: bool) {
        let trimmed = raw_target.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(id) = self.note_index.resolve_target(trimmed) {
            self.load_note(id, open_in_new_tab);
            return;
        }

        let mut rel = trimmed.replace('\\', "/");
        if !rel.to_lowercase().ends_with(".md") {
            rel.push_str(".md");
        }
        let stem = Path::new(&rel)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled");
        let content = format!("# {stem}\n\nCreated from `[[{trimmed}]]`.\n");
        self.create_note(&rel, &content, open_in_new_tab);
    }

    fn save_note(&mut self, note_id: NoteId, content: String) {
        let Some(root) = self.vault_root.clone() else {
            self.emit(WorkerEvent::Error("No active vault opened".to_string()));
            return;
        };
        let Some(rel_path) = self
            .note_index
            .get_note(note_id)
            .map(|r| r.rel_path.clone())
        else {
            self.emit(WorkerEvent::Error("Cannot save unknown note".to_string()));
            return;
        };

        let abs_path = join_rel_path(&root, &rel_path);
        if let Some(parent) = abs_path.parent() {
            if let Err(err) = fs::create_dir_all(parent) {
                self.emit(WorkerEvent::Error(format!(
                    "Failed to create directory `{}`: {err}",
                    parent.display()
                )));
                return;
            }
        }

        if let Err(err) = fs::write(&abs_path, content.as_bytes()) {
            self.emit(WorkerEvent::Error(format!(
                "Failed to write `{rel_path}`: {err}"
            )));
            return;
        }

        let started = Instant::now();
        let modified_ns = current_modified_ns(&abs_path);
        let outcome = self
            .note_index
            .upsert_note(&rel_path, &content, modified_ns);
        let id = match outcome {
            UpsertOutcome::Inserted { id }
            | UpsertOutcome::Updated { id }
            | UpsertOutcome::Unchanged { id } => id,
        };
        if let Some(rec) = self.note_index.get_note(id) {
            self.search_index.upsert_note(rec, &content);
        }
        self.contents.insert(id, content);
        if let Some((parent, _)) = rel_path.rsplit_once('/') {
            insert_folder_prefixes(&mut self.folders, parent);
        }

        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let snapshot = VaultSnapshot::from_index_with_folders(
            &root,
            &self.note_index,
            &self.folders,
            elapsed_us,
            0,
        );
        if let Some(detail) = self.build_note_detail(id) {
            self.emit(WorkerEvent::NoteSaved {
                detail: detail.clone(),
                elapsed_us,
            });
            self.emit(WorkerEvent::VaultUpdated {
                snapshot,
                updated_details: vec![detail],
            });
        }
    }

    fn create_note(&mut self, raw_rel_path: &str, initial_content: &str, open_in_new_tab: bool) {
        let Some(root) = self.vault_root.clone() else {
            self.emit(WorkerEvent::Error(
                "Open a vault before creating notes".to_string(),
            ));
            return;
        };

        let mut candidate = raw_rel_path.trim().replace('\\', "/");
        if candidate.is_empty() {
            candidate = "untitled.md".to_string();
        }
        if !candidate.to_lowercase().ends_with(".md") {
            candidate.push_str(".md");
        }

        let norm_rel = match normalize_rel_path(Path::new(&candidate)) {
            Ok(p) => p,
            Err(err) => {
                self.emit(WorkerEvent::Error(format!("Invalid note path: {err}")));
                return;
            }
        };

        if let Some(existing_id) = self.note_index.id_by_path(&norm_rel) {
            self.load_note(existing_id, open_in_new_tab);
            return;
        }

        let abs_path = join_rel_path(&root, &norm_rel);
        if let Some(parent) = abs_path.parent() {
            if let Err(err) = fs::create_dir_all(parent) {
                self.emit(WorkerEvent::Error(format!(
                    "Failed to create directory `{}`: {err}",
                    parent.display()
                )));
                return;
            }
        }

        let content_to_write = if abs_path.exists() {
            match fs::read_to_string(&abs_path) {
                Ok(existing) => existing,
                Err(err) => {
                    self.emit(WorkerEvent::Error(format!(
                        "Failed to read existing `{norm_rel}`: {err}"
                    )));
                    return;
                }
            }
        } else {
            if let Err(err) = fs::write(&abs_path, initial_content.as_bytes()) {
                self.emit(WorkerEvent::Error(format!(
                    "Failed to create `{norm_rel}`: {err}"
                )));
                return;
            }
            initial_content.to_string()
        };

        let started = Instant::now();
        let modified_ns = current_modified_ns(&abs_path);
        let outcome = self
            .note_index
            .upsert_note(&norm_rel, &content_to_write, modified_ns);
        let id = match outcome {
            UpsertOutcome::Inserted { id }
            | UpsertOutcome::Updated { id }
            | UpsertOutcome::Unchanged { id } => id,
        };
        if let Some(rec) = self.note_index.get_note(id) {
            self.search_index.upsert_note(rec, &content_to_write);
        }
        self.contents.insert(id, content_to_write);
        if let Some((parent, _)) = norm_rel.rsplit_once('/') {
            insert_folder_prefixes(&mut self.folders, parent);
        }

        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let snapshot = VaultSnapshot::from_index_with_folders(
            &root,
            &self.note_index,
            &self.folders,
            elapsed_us,
            0,
        );
        if let Some(detail) = self.build_note_detail(id) {
            self.emit(WorkerEvent::VaultUpdated {
                snapshot,
                updated_details: vec![detail.clone()],
            });
            self.emit(WorkerEvent::NoteLoaded {
                detail,
                open_in_new_tab,
            });
        }
    }

    fn poll_watcher(&mut self) {
        let Some(root) = self.vault_root.clone() else {
            return;
        };
        let events = match self.watcher.as_ref() {
            Some(w) => w.drain_batches(),
            None => return,
        };
        if events.is_empty() {
            return;
        }
        self.apply_watcher_batch(&root, &events);
    }

    fn apply_watcher_batch(&mut self, root: &Path, events: &[VaultEvent]) {
        let started = Instant::now();
        let report = apply_vault_events(
            root,
            &self.scan_config,
            events,
            &mut self.note_index,
            &mut self.search_index,
        );

        if report.rescan_required {
            self.rescan_in_place(root);
            return;
        }

        let mut folders_changed = false;
        for ev in events {
            match &ev.kind {
                VaultEventKind::Upsert { rel_path } => {
                    if let Some((parent, _)) = rel_path.rsplit_once('/') {
                        let before = self.folders.len();
                        insert_folder_prefixes(&mut self.folders, parent);
                        if self.folders.len() != before {
                            folders_changed = true;
                        }
                    }
                }
                VaultEventKind::RemoveDir { rel_path } => {
                    let before = self.folders.len();
                    prune_folder_subtree(&mut self.folders, rel_path);
                    if self.folders.len() != before {
                        folders_changed = true;
                    }
                }
                VaultEventKind::Remove { rel_path } => {
                    if self.folders.contains(rel_path) {
                        let before = self.folders.len();
                        prune_folder_subtree(&mut self.folders, rel_path);
                        if self.folders.len() != before {
                            folders_changed = true;
                        }
                    }
                }
                VaultEventKind::RescanRequired => {}
            }
        }

        if report.upserted == 0
            && report.removed == 0
            && report.warnings.is_empty()
            && !folders_changed
        {
            return;
        }

        self.contents
            .retain(|id, _| self.note_index.get_note(*id).is_some());

        let mut updated_ids: HashSet<NoteId> = HashSet::new();
        for ev in events {
            if let VaultEventKind::Upsert { rel_path } = &ev.kind {
                if let Some(rec) = self.note_index.note_by_path(rel_path) {
                    let needs_refresh = self
                        .contents
                        .get(&rec.id)
                        .is_none_or(|c| fnv1a_64(c.as_bytes()) != rec.content_hash);
                    if needs_refresh {
                        let abs = join_rel_path(root, &rec.rel_path);
                        if let Ok(text) = fs::read_to_string(&abs) {
                            self.contents.insert(rec.id, text);
                            updated_ids.insert(rec.id);
                        }
                    }
                }
            }
        }

        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let snapshot = VaultSnapshot::from_index_with_folders(
            root,
            &self.note_index,
            &self.folders,
            elapsed_us,
            report.warnings.len(),
        );
        let updated_details: Vec<NoteDetail> = updated_ids
            .into_iter()
            .filter_map(|id| self.build_note_detail(id))
            .collect();

        self.emit(WorkerEvent::VaultUpdated {
            snapshot,
            updated_details,
        });
    }

    fn rescan_in_place(&mut self, root: &Path) {
        let started = Instant::now();
        let Ok(scan) = scan_vault(root, &self.scan_config) else {
            self.emit(WorkerEvent::Error(format!(
                "Vault rescan failed for `{}`",
                root.display()
            )));
            return;
        };

        self.note_index = NoteIndex::new();
        self.search_index = SearchIndex::new();
        self.contents.clear();
        self.folders.clear();

        for dir in &scan.dirs {
            insert_folder_prefixes(&mut self.folders, dir);
        }

        let mut updated_details = Vec::new();
        for scanned in scan.notes {
            if let Some((parent, _)) = scanned.rel_path.rsplit_once('/') {
                insert_folder_prefixes(&mut self.folders, parent);
            }
            let outcome = self.note_index.upsert_note(
                &scanned.rel_path,
                &scanned.content,
                scanned.modified_ns,
            );
            let id = match outcome {
                UpsertOutcome::Inserted { id }
                | UpsertOutcome::Updated { id }
                | UpsertOutcome::Unchanged { id } => id,
            };
            if let Some(rec) = self.note_index.get_note(id) {
                self.search_index.upsert_note(rec, &scanned.content);
            }
            self.contents.insert(id, scanned.content);
        }

        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let snapshot = VaultSnapshot::from_index_with_folders(
            root,
            &self.note_index,
            &self.folders,
            elapsed_us,
            scan.warnings.len(),
        );
        for summary in &snapshot.notes {
            if let Some(detail) = self.build_note_detail(summary.id) {
                updated_details.push(detail);
            }
        }
        self.emit(WorkerEvent::VaultUpdated {
            snapshot,
            updated_details,
        });
    }

    fn build_note_detail(&mut self, note_id: NoteId) -> Option<NoteDetail> {
        let rec = self.note_index.get_note(note_id)?.clone();
        let content = match self.contents.get(&note_id) {
            Some(c) => c.clone(),
            None => {
                let root = self.vault_root.as_ref()?;
                let abs = join_rel_path(root, &rec.rel_path);
                let loaded = fs::read_to_string(&abs).ok()?;
                self.contents.insert(note_id, loaded.clone());
                loaded
            }
        };

        let parsed = parse_markdown(&content);
        let frontmatter_entries = parsed
            .frontmatter
            .as_ref()
            .map(|fm| {
                fm.entries
                    .iter()
                    .map(|e| {
                        let vals = match &e.value {
                            FrontmatterValue::Scalar(s) => vec![(*s).to_string()],
                            FrontmatterValue::List(items) => {
                                items.iter().map(|s| (*s).to_string()).collect()
                            }
                        };
                        (e.key.to_string(), vals)
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut backlinks = Vec::new();
        for bref in self.note_index.backlinks_for(note_id) {
            let Some(src_rec) = self.note_index.get_note(bref.source) else {
                continue;
            };
            let excerpt = self
                .contents
                .get(&bref.source)
                .map(|text| extract_line_excerpt(text, bref.line))
                .unwrap_or_default();
            backlinks.push(BacklinkPreview {
                source_id: bref.source,
                source_rel_path: src_rec.rel_path.clone(),
                source_title: src_rec.title.clone(),
                line: bref.line,
                excerpt,
            });
        }
        backlinks.sort_by(|a, b| {
            a.source_rel_path
                .cmp(&b.source_rel_path)
                .then_with(|| a.line.cmp(&b.line))
        });

        Some(NoteDetail {
            id: rec.id,
            rel_path: rec.rel_path,
            title: rec.title,
            content,
            content_hash: rec.content_hash,
            headings: rec.headings,
            tags: rec.tags,
            frontmatter_entries,
            backlinks,
        })
    }

    fn rename_note(&mut self, note_id: NoteId, raw_new_rel_path: &str, update_backlinks: bool) {
        let Some(root) = self.vault_root.clone() else {
            self.emit(WorkerEvent::Error("No active vault opened".to_string()));
            return;
        };
        let Some(old_rec) = self.note_index.get_note(note_id).cloned() else {
            self.emit(WorkerEvent::Error("Cannot rename unknown note".to_string()));
            return;
        };

        let norm_new = match validate_note_rel_path(raw_new_rel_path, &self.scan_config) {
            Ok(p) => p,
            Err(err) => {
                self.emit(WorkerEvent::Error(format!("Invalid note name/path: {err}")));
                return;
            }
        };

        if norm_new == old_rec.rel_path {
            return;
        }

        if let Some(existing_id) = self.note_index.id_by_path(&norm_new) {
            if existing_id != note_id {
                self.emit(WorkerEvent::Error(format!(
                    "A note already exists at `{norm_new}`"
                )));
                return;
            }
        }

        let old_abs = join_rel_path(&root, &old_rec.rel_path);
        let new_abs = join_rel_path(&root, &norm_new);
        if !old_rec.rel_path.eq_ignore_ascii_case(&norm_new) && new_abs.exists() {
            self.emit(WorkerEvent::Error(format!(
                "A file already exists at `{norm_new}`"
            )));
            return;
        }

        if let Some(parent) = new_abs.parent() {
            if let Err(err) = fs::create_dir_all(parent) {
                self.emit(WorkerEvent::Error(format!(
                    "Failed to create folder for `{norm_new}`: {err}"
                )));
                return;
            }
        }

        if let Err(err) = fs::rename(&old_abs, &new_abs) {
            self.emit(WorkerEvent::Error(format!(
                "Failed to rename `{}` to `{norm_new}`: {err}",
                old_rec.rel_path
            )));
            return;
        }

        let content = match self.contents.get(&note_id).cloned() {
            Some(c) => c,
            None => match fs::read_to_string(&new_abs) {
                Ok(c) => c,
                Err(err) => {
                    self.emit(WorkerEvent::Error(format!(
                        "Renamed `{norm_new}` but failed to read contents: {err}"
                    )));
                    return;
                }
            },
        };

        let mut incoming_sources: Vec<NoteId> = Vec::new();
        for bref in self.note_index.backlinks_for(note_id) {
            if !incoming_sources.contains(&bref.source) {
                incoming_sources.push(bref.source);
            }
        }

        let new_stem = Path::new(&norm_new)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&norm_new)
            .to_string();
        let new_id_unique_stem = !self
            .note_index
            .iter_notes()
            .any(|r| r.id != note_id && r.stem.eq_ignore_ascii_case(&new_stem));

        self.note_index.remove_note(&old_rec.rel_path);
        self.search_index.remove_note(note_id);
        self.contents.remove(&note_id);

        let started = Instant::now();
        let modified_ns = current_modified_ns(&new_abs);
        let outcome = self
            .note_index
            .upsert_note(&norm_new, &content, modified_ns);
        let new_id = match outcome {
            UpsertOutcome::Inserted { id }
            | UpsertOutcome::Updated { id }
            | UpsertOutcome::Unchanged { id } => id,
        };
        if let Some(rec) = self.note_index.get_note(new_id) {
            self.search_index.upsert_note(rec, &content);
        }
        self.contents.insert(new_id, content);
        if let Some((parent, _)) = norm_new.rsplit_once('/') {
            insert_folder_prefixes(&mut self.folders, parent);
        }

        let mut detail_ids: Vec<NoteId> = vec![new_id];
        if update_backlinks {
            for orig_src in incoming_sources {
                let src_id = if orig_src == note_id {
                    new_id
                } else {
                    orig_src
                };
                let Some(src_rel_path) =
                    self.note_index.get_note(src_id).map(|r| r.rel_path.clone())
                else {
                    continue;
                };
                let src_abs = join_rel_path(&root, &src_rel_path);
                let src_content = match self.contents.get(&src_id).cloned() {
                    Some(c) => c,
                    None => match fs::read_to_string(&src_abs) {
                        Ok(c) => c,
                        Err(_) => continue,
                    },
                };
                if let Some(rewritten) = rewrite_incoming_wikilinks(
                    &src_content,
                    &old_rec.rel_path,
                    &old_rec.stem,
                    &norm_new,
                    &new_stem,
                    new_id_unique_stem,
                ) {
                    if fs::write(&src_abs, rewritten.as_bytes()).is_ok() {
                        let src_mod = current_modified_ns(&src_abs);
                        let src_outcome =
                            self.note_index
                                .upsert_note(&src_rel_path, &rewritten, src_mod);
                        let updated_src_id = match src_outcome {
                            UpsertOutcome::Inserted { id }
                            | UpsertOutcome::Updated { id }
                            | UpsertOutcome::Unchanged { id } => id,
                        };
                        if let Some(rec) = self.note_index.get_note(updated_src_id) {
                            self.search_index.upsert_note(rec, &rewritten);
                        }
                        self.contents.insert(updated_src_id, rewritten);
                        if !detail_ids.contains(&updated_src_id) {
                            detail_ids.push(updated_src_id);
                        }
                    }
                }
            }
        }

        let new_title = self
            .note_index
            .get_note(new_id)
            .map(|r| r.title.clone())
            .unwrap_or(new_stem);

        self.emit(WorkerEvent::NoteRenamed {
            note_id,
            new_id,
            old_rel_path: old_rec.rel_path,
            new_rel_path: norm_new,
            new_title,
        });

        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let snapshot = VaultSnapshot::from_index_with_folders(
            &root,
            &self.note_index,
            &self.folders,
            elapsed_us,
            0,
        );
        let updated_details: Vec<NoteDetail> = detail_ids
            .into_iter()
            .filter_map(|id| self.build_note_detail(id))
            .collect();
        self.emit(WorkerEvent::VaultUpdated {
            snapshot,
            updated_details,
        });
    }

    fn delete_note(&mut self, note_id: NoteId) {
        let Some(root) = self.vault_root.clone() else {
            self.emit(WorkerEvent::Error("No active vault opened".to_string()));
            return;
        };
        let Some(rel_path) = self
            .note_index
            .get_note(note_id)
            .map(|r| r.rel_path.clone())
        else {
            self.emit(WorkerEvent::Error("Cannot delete unknown note".to_string()));
            return;
        };

        let abs_path = join_rel_path(&root, &rel_path);
        if let Err(err) = fs::remove_file(&abs_path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                self.emit(WorkerEvent::Error(format!(
                    "Failed to delete `{rel_path}`: {err}"
                )));
                return;
            }
        }

        let started = Instant::now();
        self.note_index.remove_note(&rel_path);
        self.search_index.remove_note(note_id);
        self.contents.remove(&note_id);

        self.emit(WorkerEvent::NoteDeleted { note_id, rel_path });

        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let snapshot = VaultSnapshot::from_index_with_folders(
            &root,
            &self.note_index,
            &self.folders,
            elapsed_us,
            0,
        );
        self.emit(WorkerEvent::VaultUpdated {
            snapshot,
            updated_details: Vec::new(),
        });
    }

    fn duplicate_note(&mut self, note_id: NoteId) {
        let Some(root) = self.vault_root.clone() else {
            self.emit(WorkerEvent::Error("No active vault opened".to_string()));
            return;
        };
        let Some(rec) = self.note_index.get_note(note_id).cloned() else {
            self.emit(WorkerEvent::Error(
                "Cannot duplicate unknown note".to_string(),
            ));
            return;
        };

        let abs_src = join_rel_path(&root, &rec.rel_path);
        let content = match self.contents.get(&note_id).cloned() {
            Some(c) => c,
            None => match fs::read_to_string(&abs_src) {
                Ok(c) => c,
                Err(err) => {
                    self.emit(WorkerEvent::Error(format!(
                        "Failed to read `{}`: {err}",
                        rec.rel_path
                    )));
                    return;
                }
            },
        };

        let parent_dir = rec.rel_path.rsplit_once('/').map(|(d, _)| d);
        let mut copy_num = 1usize;
        let dest_rel = loop {
            let file_name = if copy_num == 1 {
                format!("{} Copy.md", rec.stem)
            } else {
                format!("{} Copy {copy_num}.md", rec.stem)
            };
            let cand = match parent_dir {
                Some(dir) if !dir.is_empty() => format!("{dir}/{file_name}"),
                _ => file_name,
            };
            let exists_in_index = self.note_index.id_by_path(&cand).is_some();
            let exists_on_disk = join_rel_path(&root, &cand).exists();
            if !exists_in_index && !exists_on_disk {
                break cand;
            }
            copy_num += 1;
            if copy_num > 10_000 {
                self.emit(WorkerEvent::Error(
                    "Could not find free filename for duplicate note".to_string(),
                ));
                return;
            }
        };

        self.create_note(&dest_rel, &content, true);
    }

    fn create_folder(&mut self, raw_rel_path: &str) {
        let Some(root) = self.vault_root.clone() else {
            self.emit(WorkerEvent::Error(
                "Open a vault before creating folders".to_string(),
            ));
            return;
        };
        let norm = match validate_dir_rel_path(raw_rel_path, &self.scan_config) {
            Ok(p) => p,
            Err(err) => {
                self.emit(WorkerEvent::Error(format!("Invalid folder path: {err}")));
                return;
            }
        };

        let abs_dir = join_rel_path(&root, &norm);
        if let Err(err) = fs::create_dir_all(&abs_dir) {
            self.emit(WorkerEvent::Error(format!(
                "Failed to create folder `{norm}`: {err}"
            )));
            return;
        }

        insert_folder_prefixes(&mut self.folders, &norm);
        let snapshot =
            VaultSnapshot::from_index_with_folders(&root, &self.note_index, &self.folders, 0, 0);
        self.emit(WorkerEvent::VaultUpdated {
            snapshot,
            updated_details: Vec::new(),
        });
    }

    fn rename_folder(&mut self, raw_old_rel_path: &str, raw_new_rel_path: &str) {
        let Some(root) = self.vault_root.clone() else {
            self.emit(WorkerEvent::Error("No active vault opened".to_string()));
            return;
        };

        let old_norm = match validate_dir_rel_path(raw_old_rel_path, &self.scan_config) {
            Ok(p) => p,
            Err(err) => {
                self.emit(WorkerEvent::Error(format!(
                    "Invalid source folder path: {err}"
                )));
                return;
            }
        };
        let new_norm = match validate_dir_rel_path(raw_new_rel_path, &self.scan_config) {
            Ok(p) => p,
            Err(err) => {
                self.emit(WorkerEvent::Error(format!(
                    "Invalid target folder path: {err}"
                )));
                return;
            }
        };

        if old_norm == new_norm {
            return;
        }
        if new_norm.starts_with(&format!("{old_norm}/")) {
            self.emit(WorkerEvent::Error(format!(
                "Cannot move folder `{old_norm}` into its own descendant `{new_norm}`"
            )));
            return;
        }

        let old_abs = join_rel_path(&root, &old_norm);
        if !old_abs.is_dir() {
            self.emit(WorkerEvent::Error(format!(
                "Source folder `{old_norm}` does not exist"
            )));
            return;
        }

        let new_abs = join_rel_path(&root, &new_norm);
        if !old_norm.eq_ignore_ascii_case(&new_norm) && new_abs.exists() {
            self.emit(WorkerEvent::Error(format!(
                "Destination `{new_norm}` already exists"
            )));
            return;
        }

        if let Some(parent) = new_abs.parent() {
            if let Err(err) = fs::create_dir_all(parent) {
                self.emit(WorkerEvent::Error(format!(
                    "Failed to create parent folder for `{new_norm}`: {err}"
                )));
                return;
            }
        }

        if let Err(err) = fs::rename(&old_abs, &new_abs) {
            self.emit(WorkerEvent::Error(format!(
                "Failed to rename folder `{old_norm}` to `{new_norm}`: {err}"
            )));
            return;
        }

        let started = Instant::now();
        let old_prefix = format!("{old_norm}/");
        let matching_folders: Vec<String> = self
            .folders
            .iter()
            .filter(|f| *f == &old_norm || f.starts_with(&old_prefix))
            .cloned()
            .collect();
        for f in &matching_folders {
            self.folders.remove(f);
            let suffix = &f[old_norm.len()..];
            let renamed = format!("{new_norm}{suffix}");
            insert_folder_prefixes(&mut self.folders, &renamed);
        }
        insert_folder_prefixes(&mut self.folders, &new_norm);

        let affected_paths = self.note_index.paths_under_dir(&old_norm);
        let mut renamed_notes: Vec<(NoteId, NoteId, String, String)> = Vec::new();
        let mut new_ids: Vec<NoteId> = Vec::new();

        for old_note_path in affected_paths {
            let Some(old_id) = self.note_index.id_by_path(&old_note_path) else {
                continue;
            };
            let suffix = &old_note_path[old_norm.len()..];
            let new_note_path = format!("{new_norm}{suffix}");
            let new_note_abs = join_rel_path(&root, &new_note_path);
            let content = match self.contents.get(&old_id).cloned() {
                Some(c) => c,
                None => match fs::read_to_string(&new_note_abs) {
                    Ok(c) => c,
                    Err(_) => continue,
                },
            };

            self.note_index.remove_note(&old_note_path);
            self.search_index.remove_note(old_id);
            self.contents.remove(&old_id);

            let modified_ns = current_modified_ns(&new_note_abs);
            let outcome = self
                .note_index
                .upsert_note(&new_note_path, &content, modified_ns);
            let new_id = match outcome {
                UpsertOutcome::Inserted { id }
                | UpsertOutcome::Updated { id }
                | UpsertOutcome::Unchanged { id } => id,
            };
            if let Some(rec) = self.note_index.get_note(new_id) {
                self.search_index.upsert_note(rec, &content);
            }
            self.contents.insert(new_id, content);
            renamed_notes.push((old_id, new_id, old_note_path, new_note_path));
            new_ids.push(new_id);
        }

        self.emit(WorkerEvent::FolderRenamed {
            old_rel_path: old_norm,
            new_rel_path: new_norm,
            renamed_notes,
        });

        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let snapshot = VaultSnapshot::from_index_with_folders(
            &root,
            &self.note_index,
            &self.folders,
            elapsed_us,
            0,
        );
        let updated_details: Vec<NoteDetail> = new_ids
            .into_iter()
            .filter_map(|id| self.build_note_detail(id))
            .collect();
        self.emit(WorkerEvent::VaultUpdated {
            snapshot,
            updated_details,
        });
    }

    fn delete_folder(&mut self, raw_rel_path: &str) {
        let Some(root) = self.vault_root.clone() else {
            self.emit(WorkerEvent::Error("No active vault opened".to_string()));
            return;
        };
        let norm = match validate_dir_rel_path(raw_rel_path, &self.scan_config) {
            Ok(p) => p,
            Err(err) => {
                self.emit(WorkerEvent::Error(format!("Invalid folder path: {err}")));
                return;
            }
        };

        let abs_dir = join_rel_path(&root, &norm);
        if let Err(err) = fs::remove_dir_all(&abs_dir) {
            if err.kind() != std::io::ErrorKind::NotFound {
                self.emit(WorkerEvent::Error(format!(
                    "Failed to delete folder `{norm}`: {err}"
                )));
                return;
            }
        }

        let started = Instant::now();
        let affected_paths = self.note_index.paths_under_dir(&norm);
        let mut deleted_note_ids = Vec::with_capacity(affected_paths.len());
        for path in affected_paths {
            if let Some(removed) = self.note_index.remove_note(&path) {
                self.search_index.remove_note(removed.id);
                self.contents.remove(&removed.id);
                deleted_note_ids.push(removed.id);
            }
        }
        prune_folder_subtree(&mut self.folders, &norm);

        self.emit(WorkerEvent::FolderDeleted {
            rel_path: norm,
            deleted_note_ids,
        });

        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let snapshot = VaultSnapshot::from_index_with_folders(
            &root,
            &self.note_index,
            &self.folders,
            elapsed_us,
            0,
        );
        self.emit(WorkerEvent::VaultUpdated {
            snapshot,
            updated_details: Vec::new(),
        });
    }

    fn export_note_to_disk(
        &mut self,
        note_id: NoteId,
        format: ExportFormat,
        dest_path: &Path,
        content_override: Option<String>,
    ) {
        let Some(rec) = self.note_index.get_note(note_id).cloned() else {
            self.emit(WorkerEvent::Error("Cannot export unknown note".to_string()));
            return;
        };

        let markdown = if let Some(buf) = content_override {
            buf
        } else if let Some(cached) = self.contents.get(&note_id) {
            cached.clone()
        } else {
            let Some(root) = &self.vault_root else {
                self.emit(WorkerEvent::Error("No active vault opened".to_string()));
                return;
            };
            let abs = join_rel_path(root, &rec.rel_path);
            match fs::read_to_string(&abs) {
                Ok(text) => text,
                Err(err) => {
                    self.emit(WorkerEvent::Error(format!(
                        "Failed to read `{}` for export: {err}",
                        rec.rel_path
                    )));
                    return;
                }
            }
        };

        let exported = export_note(&rec.title, &markdown, format);
        if let Some(parent) = dest_path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(err) = fs::create_dir_all(parent) {
                    self.emit(WorkerEvent::Error(format!(
                        "Failed to create export directory `{}`: {err}",
                        parent.display()
                    )));
                    return;
                }
            }
        }
        if let Err(err) = fs::write(dest_path, exported.as_bytes()) {
            self.emit(WorkerEvent::Error(format!(
                "Failed to write export `{}`: {err}",
                dest_path.display()
            )));
            return;
        }

        self.emit(WorkerEvent::StatusInfo(format!(
            "Exported `{}` to `{}`",
            rec.rel_path,
            dest_path.display()
        )));
    }
}

/// Validates and normalizes a vault-relative note path without panicking.
pub fn validate_note_rel_path(raw: &str, scan_config: &ScanConfig) -> Result<String, String> {
    let mut candidate = raw.trim().replace('\\', "/");
    if candidate.is_empty() {
        return Err("note path cannot be empty".to_string());
    }
    if !ends_with_md_ignore_case(&candidate) {
        candidate.push_str(".md");
    }
    let norm = normalize_rel_path(Path::new(&candidate)).map_err(|e| e.to_string())?;
    let mut segments = norm.split('/').peekable();
    while let Some(seg) = segments.next() {
        validate_segment_chars(seg, scan_config.skip_hidden)?;
        if segments.peek().is_some() && scan_config.ignored_dirs.iter().any(|d| d == seg) {
            return Err(format!("directory `{seg}` is in ignored_dirs"));
        }
    }
    Ok(norm)
}

/// Validates and normalizes a vault-relative folder path without panicking.
pub fn validate_dir_rel_path(raw: &str, scan_config: &ScanConfig) -> Result<String, String> {
    let trimmed = raw.trim().replace('\\', "/");
    let trimmed = trimmed.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("folder path cannot be empty".to_string());
    }
    let norm = normalize_rel_path(Path::new(trimmed)).map_err(|e| e.to_string())?;
    for seg in norm.split('/') {
        validate_segment_chars(seg, scan_config.skip_hidden)?;
        if scan_config.ignored_dirs.iter().any(|d| d == seg) {
            return Err(format!("directory `{seg}` is in ignored_dirs"));
        }
    }
    Ok(norm)
}

fn validate_segment_chars(seg: &str, skip_hidden: bool) -> Result<(), String> {
    if seg.is_empty() || seg == "." || seg == ".." {
        return Err("path contains empty or traversal segment".to_string());
    }
    if skip_hidden && seg.starts_with('.') {
        return Err(format!(
            "hidden dot-prefixed segment `{seg}` is not allowed"
        ));
    }
    if seg
        .chars()
        .any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err(format!(
            "segment `{seg}` contains invalid filename characters"
        ));
    }
    Ok(())
}

/// Rewrites incoming `[[wikilinks]]` and `![[embeds]]` in `src_content` pointing to
/// `old_rel_path`/`old_stem` so they target `new_rel_path`/`new_stem`.
///
/// Uses [`notef_core::parse_markdown`] so frontmatter, fenced code blocks, inline code,
/// and escaped `\[[` are never modified. Returns `None` when no wikilinks changed.
#[must_use]
pub fn rewrite_incoming_wikilinks(
    src_content: &str,
    old_rel_path: &str,
    old_stem: &str,
    new_rel_path: &str,
    new_stem: &str,
    new_id_unique_stem: bool,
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

        let base_target = if had_slash || !new_id_unique_stem {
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

fn prune_folder_subtree(set: &mut BTreeSet<String>, dir: &str) {
    let trimmed = dir.trim_matches('/');
    if trimmed.is_empty() {
        return;
    }
    let prefix = format!("{trimmed}/");
    set.retain(|f| f != trimmed && !f.starts_with(&prefix));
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

fn extract_line_excerpt(text: &str, line_num: u32) -> String {
    let idx = line_num.saturating_sub(1) as usize;
    let raw = text.lines().nth(idx).unwrap_or("").trim();
    if raw.chars().count() <= 110 {
        raw.to_string()
    } else {
        let clipped: String = raw.chars().take(107).collect();
        format!("{clipped}...")
    }
}

fn strip_md_lower(s: &str) -> String {
    let lower = s.trim().to_lowercase();
    lower.strip_suffix(".md").unwrap_or(&lower).to_string()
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
    let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH) else {
        return 0;
    };
    u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX)
}

fn write_demo_vault_files(root: &Path) -> std::io::Result<()> {
    fs::create_dir_all(root.join("Rust-Core"))?;
    fs::create_dir_all(root.join("Architecture"))?;
    fs::create_dir_all(root.join("Daily"))?;

    let files: &[(&str, &str)] = &[
        (
            "README.md",
            "---\ntitle: NoteF Knowledge Workspace\ntags: [notef, rust, workspace]\nupdated: 2m ago\n---\n# NoteF Knowledge Workspace\n\nWelcome to **NoteF**, a local-first Markdown workspace built in pure Rust.\n\n## Core Architecture\n- Explore [[rust-indexing-engine]] and [[zero-copy-parser]] in `Rust-Core/`\n- Inspect [[graph-layout]] and [[ipc-bridge]] in `Architecture/`\n- Check today's log in [[2025-05-14]] or plan [[roadmap-2026]]\n\nUse `Ctrl+K` for sub-millisecond Quick Switcher search, or `Ctrl+G` for the Knowledge Graph.\n",
        ),
        (
            "Rust-Core/rust-indexing-engine.md",
            "---\ntitle: Rust Indexing Engine\ntags: [rust, simd, perf]\nupdated: 2m ago\n---\n# Rust Indexing Engine\n\nNoteF's core indexing pipeline is engineered for sub-millisecond incremental updates across thousands of Markdown files. By combining [[tantivy-search]] with a custom [[zero-copy-parser]], the vault remains responsive even during bulk imports.\n\n## Zero-Allocation Tokenization\n\nIncoming UTF-8 byte slices are scanned using slice-based newline and delimiter detection. Wikilinks and frontmatter blocks are extracted directly without redundant allocations.\n\n```rust\npub fn scan_vault_batch<'a>(files: &[&'a str]) -> Vec<IndexEntry<'a>> {\n    files.iter().map(|src| parse_markdown(src)).collect()\n}\n```\n\n## Throughput Benchmarks\n\nIncremental delta indexing completes in sub-millisecond time while [[memory-mapped-vault]] and [[ipc-bridge]] keep the UI thread unblocked at 120Hz. #rust #perf\n",
        ),
        (
            "Rust-Core/zero-copy-parser.md",
            "---\ntags: [rust, simd]\n---\n# Zero-Copy Parser\n\nSingle-pass UTF-8 Markdown, YAML frontmatter, `[[wikilink]]`, and `#tag` tokenizer.\n\n## Design Goals\n- Zero heap allocations during parsing\n- Feeds slices directly into [[rust-indexing-engine]]\n- Supports [[graph-layout]] metadata extraction #rust #simd\n",
        ),
        (
            "Rust-Core/memory-mapped-vault.md",
            "---\ntags: [rust, simd]\n---\n# Memory-Mapped Vault\n\nOS-level file watcher and incremental content-hash delta cache powering [[rust-indexing-engine]] and [[zero-copy-parser]]. #rust #simd\n",
        ),
        (
            "Rust-Core/tantivy-search.md",
            "---\ntags: [rust, perf]\n---\n# Tantivy Search\n\nSub-millisecond inverted prefix and fuzzy search layer indexing tokens emitted by [[rust-indexing-engine]] and [[zero-copy-parser]]. #rust #perf\n",
        ),
        (
            "Architecture/graph-layout.md",
            "---\ntags: [perf]\n---\n# Graph Layout\n\nPure-Rust Fruchterman-Reingold force-directed solver with early sleep and deterministic spiral placement.\n\nAdjacency updates are emitted by [[rust-indexing-engine]] on save and streamed via [[ipc-bridge]]. #perf\n",
        ),
        (
            "Architecture/ipc-bridge.md",
            "---\ntags: [perf, rust]\n---\n# IPC Bridge\n\nLock-free `mpsc` message-passing channel between the dedicated `notef-vault-worker` thread and the `egui` desktop renderer.\n\nConsumes snapshots from [[rust-indexing-engine]] and delivers layouts to [[graph-layout]]. #perf\n",
        ),
        (
            "Daily/2025-05-14.md",
            "---\ntags: [daily, workspace]\n---\n# 2025-05-14\n\nReviewed [[rust-indexing-engine]] latency telemetry and [[graph-layout]] convergence.\nNext up: [[roadmap-2026]]. #daily\n",
        ),
    ];

    for (rel, body) in files {
        let path = join_rel_path(root, rel);
        if !path.exists() {
            fs::write(path, body.as_bytes())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        root: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> std::io::Result<Self> {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "notef_app_worker_{label}_{}_{id}",
                std::process::id()
            ));
            fs::create_dir_all(&root)?;
            Ok(Self { root })
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn worker_opens_demo_vault_searches_creates_saves_and_builds_graph() -> std::io::Result<()> {
        let temp = TempDir::new("e2e")?;
        let handle = VaultWorkerHandle::spawn(None)?;
        handle
            .send(WorkerCommand::CreateDemoVault(temp.root.clone()))
            .map_err(std::io::Error::other)?;

        let loaded = handle
            .recv_timeout(Duration::from_secs(5))
            .map_err(std::io::Error::other)?;
        let snapshot = match loaded {
            WorkerEvent::VaultLoaded {
                snapshot,
                first_note,
                ..
            } => {
                assert!(snapshot.notes.len() >= 7);
                assert!(first_note.is_some());
                snapshot
            }
            other => panic!("expected VaultLoaded, got {other:?}"),
        };

        // Search off-thread with zero disk I/O
        handle
            .send(WorkerCommand::Search {
                request_id: 42,
                text: "rust".to_string(),
                mode: SearchMode::All,
                limit: 20,
            })
            .map_err(std::io::Error::other)?;

        let search_evt = handle
            .recv_timeout(Duration::from_secs(5))
            .map_err(std::io::Error::other)?;
        match search_evt {
            WorkerEvent::SearchResults {
                request_id,
                response,
            } => {
                assert_eq!(request_id, 42);
                assert!(!response.hits.is_empty());
            }
            other => panic!("expected SearchResults, got {other:?}"),
        }

        // Save active note and verify updated hash propagates
        let readme = snapshot
            .notes
            .iter()
            .find(|n| n.rel_path == "README.md")
            .expect("README.md exists");
        handle
            .send(WorkerCommand::SaveNote {
                note_id: readme.id,
                content: "# Updated README\nLinks [[rust-indexing-engine]]\n".to_string(),
            })
            .map_err(std::io::Error::other)?;

        let mut saw_saved = false;
        for _ in 0..4 {
            if let Ok(WorkerEvent::NoteSaved { detail, .. }) =
                handle.recv_timeout(Duration::from_secs(2))
            {
                assert_eq!(detail.title, "Updated README");
                saw_saved = true;
                break;
            }
        }
        assert!(saw_saved);

        // Build graph off-thread
        handle
            .send(WorkerCommand::BuildGraph {
                focus_note: Some(readme.id),
                config: GraphConfig::default(),
            })
            .map_err(std::io::Error::other)?;

        let mut saw_graph = false;
        for _ in 0..4 {
            match handle.recv_timeout(Duration::from_secs(2)) {
                Ok(WorkerEvent::GraphBuilt { simulation }) => {
                    assert!(!simulation.nodes.is_empty());
                    saw_graph = true;
                    break;
                }
                Ok(_) => continue,
                Err(e) => return Err(std::io::Error::other(e)),
            }
        }
        assert!(saw_graph);
        Ok(())
    }

    #[test]
    fn worker_maps_missing_vault_to_error_event_without_panicking() -> std::io::Result<()> {
        let missing = std::env::temp_dir().join("notef_missing_vault_999999");
        let handle = VaultWorkerHandle::spawn(None)?;
        handle
            .send(WorkerCommand::OpenVault(missing))
            .map_err(std::io::Error::other)?;

        let evt = handle
            .recv_timeout(Duration::from_secs(3))
            .map_err(std::io::Error::other)?;
        assert!(matches!(evt, WorkerEvent::Error(_)));
        Ok(())
    }

    #[test]
    fn validate_paths_reject_traversal_hidden_ignored_and_invalid_chars() {
        let cfg = ScanConfig {
            ignored_dirs: vec!["node_modules".to_string()],
            ..ScanConfig::default()
        };
        assert_eq!(
            validate_note_rel_path("notes\\idea", &cfg).as_deref(),
            Ok("notes/idea.md")
        );
        assert_eq!(
            validate_dir_rel_path("docs\\sub/", &cfg).as_deref(),
            Ok("docs/sub")
        );
        assert!(validate_note_rel_path("../escape.md", &cfg).is_err());
        assert!(validate_note_rel_path(".hidden/note.md", &cfg).is_err());
        assert!(validate_note_rel_path("node_modules/a.md", &cfg).is_err());
        assert!(validate_note_rel_path("bad<name>.md", &cfg).is_err());
        assert!(validate_dir_rel_path(".git", &cfg).is_err());
        assert!(validate_dir_rel_path("node_modules", &cfg).is_err());
        assert!(validate_dir_rel_path("", &cfg).is_err());
    }

    #[test]
    fn rewrite_incoming_wikilinks_skips_code_and_preserves_anchors_aliases_and_embeds() {
        let src = "---\nref: \"[[old]]\"\n---\n\
            See [[old]], [[old.md#Sec|Alias]], [[docs/old]], and ![[old#Clip]].\n\
            Ignore `[[old]]`, \\[[old]], and [[#Local]].\n\
            ```md\n[[old]]\n```\n";

        let rewritten =
            rewrite_incoming_wikilinks(src, "docs/old.md", "old", "archive/new.md", "new", true)
                .expect("should rewrite");

        assert!(rewritten.contains("ref: \"[[old]]\""));
        assert!(rewritten
            .contains("See [[new]], [[new.md#Sec|Alias]], [[archive/new]], and ![[new#Clip]]."));
        assert!(rewritten.contains("Ignore `[[old]]`, \\[[old]], and [[#Local]]."));
        assert!(rewritten.contains("```md\n[[old]]\n```"));

        // Non-unique stem forces full relative path even without original slash
        let disambiguated = rewrite_incoming_wikilinks(
            "Link [[old]]",
            "docs/old.md",
            "old",
            "archive/new.md",
            "new",
            false,
        )
        .expect("should rewrite");
        assert_eq!(disambiguated, "Link [[archive/new]]");
    }

    #[test]
    fn worker_crud_folders_rename_backlinks_duplicate_delete_and_export() -> std::io::Result<()> {
        let temp = TempDir::new("crud")?;
        fs::write(
            temp.root.join("source.md"),
            "# Source\nLinks [[target#Heading|Label]] and `[[target]]`.\n",
        )?;
        fs::write(temp.root.join("target.md"), "# Target\nBody\n")?;

        let handle = VaultWorkerHandle::spawn(None)?;
        handle
            .send(WorkerCommand::OpenVault(temp.root.clone()))
            .map_err(std::io::Error::other)?;

        let _snap = match handle
            .recv_timeout(Duration::from_secs(5))
            .map_err(std::io::Error::other)?
        {
            WorkerEvent::VaultLoaded { snapshot, .. } => snapshot,
            other => panic!("expected VaultLoaded, got {other:?}"),
        };

        // 1. Create empty folder
        handle
            .send(WorkerCommand::CreateFolder {
                rel_path: "Empty/Nested".to_string(),
            })
            .map_err(std::io::Error::other)?;
        let snap = wait_for_vault_updated(&handle)?;
        assert!(snap.folders.contains(&"Empty".to_string()));
        assert!(snap.folders.contains(&"Empty/Nested".to_string()));

        // 2. Rename note + rewrite incoming backlinks
        let target = snap
            .notes
            .iter()
            .find(|n| n.rel_path == "target.md")
            .ok_or_else(|| std::io::Error::other("target missing"))?;
        handle
            .send(WorkerCommand::RenameNote {
                note_id: target.id,
                new_rel_path: "Empty/renamed.md".to_string(),
                update_backlinks: true,
            })
            .map_err(std::io::Error::other)?;

        let mut saw_renamed = false;
        let mut latest_snap = None;
        for _ in 0..6 {
            match handle
                .recv_timeout(Duration::from_secs(3))
                .map_err(std::io::Error::other)?
            {
                WorkerEvent::NoteRenamed { new_rel_path, .. } => {
                    assert_eq!(new_rel_path, "Empty/renamed.md");
                    saw_renamed = true;
                }
                WorkerEvent::VaultUpdated { snapshot, .. } => {
                    latest_snap = Some(snapshot);
                    if saw_renamed {
                        break;
                    }
                }
                _ => {}
            }
        }
        assert!(saw_renamed);
        let snap = latest_snap.ok_or_else(|| std::io::Error::other("missing VaultUpdated"))?;
        assert!(snap.notes.iter().any(|n| n.rel_path == "Empty/renamed.md"));
        let source_on_disk = fs::read_to_string(temp.root.join("source.md"))?;
        assert!(source_on_disk.contains("[[renamed#Heading|Label]]"));
        assert!(source_on_disk.contains("`[[target]]`"));

        // 3. Reject moving folder into its own descendant
        handle
            .send(WorkerCommand::RenameFolder {
                old_rel_path: "Empty".to_string(),
                new_rel_path: "Empty/Sub".to_string(),
            })
            .map_err(std::io::Error::other)?;
        let err_evt = handle
            .recv_timeout(Duration::from_secs(3))
            .map_err(std::io::Error::other)?;
        assert!(matches!(err_evt, WorkerEvent::Error(_)));

        // 4. Rename folder cleanly
        handle
            .send(WorkerCommand::RenameFolder {
                old_rel_path: "Empty".to_string(),
                new_rel_path: "Archive".to_string(),
            })
            .map_err(std::io::Error::other)?;
        let mut saw_folder_renamed = false;
        let mut snap_after_folder = None;
        for _ in 0..6 {
            match handle
                .recv_timeout(Duration::from_secs(3))
                .map_err(std::io::Error::other)?
            {
                WorkerEvent::FolderRenamed {
                    old_rel_path,
                    new_rel_path,
                    renamed_notes,
                } => {
                    assert_eq!(old_rel_path, "Empty");
                    assert_eq!(new_rel_path, "Archive");
                    assert_eq!(renamed_notes.len(), 1);
                    saw_folder_renamed = true;
                }
                WorkerEvent::VaultUpdated { snapshot, .. } => {
                    snap_after_folder = Some(snapshot);
                    if saw_folder_renamed {
                        break;
                    }
                }
                _ => {}
            }
        }
        assert!(saw_folder_renamed);
        let snap = snap_after_folder.ok_or_else(|| std::io::Error::other("missing snap"))?;
        assert!(snap.folders.contains(&"Archive".to_string()));
        assert!(snap.folders.contains(&"Archive/Nested".to_string()));
        assert!(snap
            .notes
            .iter()
            .any(|n| n.rel_path == "Archive/renamed.md"));

        // 5. Duplicate and Export note
        let renamed_note = snap
            .notes
            .iter()
            .find(|n| n.rel_path == "Archive/renamed.md")
            .ok_or_else(|| std::io::Error::other("renamed note missing"))?;
        handle
            .send(WorkerCommand::DuplicateNote {
                note_id: renamed_note.id,
            })
            .map_err(std::io::Error::other)?;
        let snap = wait_for_vault_updated(&handle)?;
        assert!(snap
            .notes
            .iter()
            .any(|n| n.rel_path == "Archive/renamed Copy.md"));

        let export_dest = temp.root.join("exported.html");
        handle
            .send(WorkerCommand::ExportNote {
                note_id: renamed_note.id,
                format: ExportFormat::HtmlDark,
                dest_path: export_dest.clone(),
                content_override: None,
            })
            .map_err(std::io::Error::other)?;
        let mut saw_export_status = false;
        for _ in 0..4 {
            if let Ok(WorkerEvent::StatusInfo(_)) = handle.recv_timeout(Duration::from_secs(2)) {
                saw_export_status = true;
                break;
            }
        }
        assert!(saw_export_status);
        assert!(fs::read_to_string(&export_dest)?.contains("<!DOCTYPE html>"));

        // 6. Delete note & delete folder
        let copy_note = snap
            .notes
            .iter()
            .find(|n| n.rel_path == "Archive/renamed Copy.md")
            .ok_or_else(|| std::io::Error::other("copy note missing"))?;
        handle
            .send(WorkerCommand::DeleteNote {
                note_id: copy_note.id,
            })
            .map_err(std::io::Error::other)?;
        let snap = wait_for_vault_updated(&handle)?;
        assert!(!snap
            .notes
            .iter()
            .any(|n| n.rel_path == "Archive/renamed Copy.md"));

        handle
            .send(WorkerCommand::DeleteFolder {
                rel_path: "Archive".to_string(),
            })
            .map_err(std::io::Error::other)?;
        let snap = wait_for_vault_updated(&handle)?;
        assert!(!snap.folders.contains(&"Archive".to_string()));
        assert!(!snap
            .notes
            .iter()
            .any(|n| n.rel_path.starts_with("Archive/")));
        Ok(())
    }

    #[test]
    fn multibyte_utf8_stems_do_not_panic_in_path_validation_or_wikilink_rewrite() {
        let cfg = ScanConfig::default();
        assert_eq!(validate_note_rel_path("日a", &cfg).as_deref(), Ok("日a.md"));
        assert_eq!(validate_note_rel_path("éab", &cfg).as_deref(), Ok("éab.md"));
        assert_eq!(
            validate_note_rel_path("éab.MD", &cfg).as_deref(),
            Ok("éab.MD")
        );

        let rewritten = rewrite_incoming_wikilinks(
            "See [[éab]] and [[日a#H1|Alias]].",
            "éab.md",
            "éab",
            "folder/新a.md",
            "新a",
            true,
        )
        .expect("should rewrite multibyte stem");
        assert_eq!(rewritten, "See [[新a]] and [[日a#H1|Alias]].");
    }

    #[test]
    fn watcher_batch_prunes_deleted_empty_folders_and_emits_vault_updated() -> std::io::Result<()> {
        let temp = TempDir::new("watcher_empty_dir")?;
        fs::create_dir_all(temp.root.join("EmptyTop/Nested"))?;
        fs::create_dir_all(temp.root.join("OtherEmpty"))?;

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (evt_tx, evt_rx) = mpsc::channel();
        let _keep_tx = cmd_tx;
        let mut worker = VaultWorker::new(cmd_rx, evt_tx, None);
        worker.open_vault(temp.root.clone());

        let loaded = evt_rx
            .recv_timeout(Duration::from_secs(2))
            .map_err(std::io::Error::other)?;
        match loaded {
            WorkerEvent::VaultLoaded { snapshot, .. } => {
                assert!(snapshot.folders.contains(&"EmptyTop".to_string()));
                assert!(snapshot.folders.contains(&"EmptyTop/Nested".to_string()));
                assert!(snapshot.folders.contains(&"OtherEmpty".to_string()));
            }
            other => panic!("expected VaultLoaded, got {other:?}"),
        }

        // Simulate external deletion of an empty folder (zero notes removed, so report.removed == 0)
        fs::remove_dir_all(temp.root.join("EmptyTop"))?;
        worker.apply_watcher_batch(
            &temp.root,
            &[VaultEvent::new(VaultEventKind::RemoveDir {
                rel_path: "EmptyTop".to_string(),
            })],
        );

        let updated = evt_rx
            .recv_timeout(Duration::from_secs(2))
            .map_err(std::io::Error::other)?;
        match updated {
            WorkerEvent::VaultUpdated { snapshot, .. } => {
                assert!(!snapshot.folders.contains(&"EmptyTop".to_string()));
                assert!(!snapshot.folders.contains(&"EmptyTop/Nested".to_string()));
                assert!(snapshot.folders.contains(&"OtherEmpty".to_string()));
            }
            other => panic!("expected VaultUpdated, got {other:?}"),
        }

        // Also verify VaultEventKind::Remove on a tracked empty folder name
        fs::remove_dir_all(temp.root.join("OtherEmpty"))?;
        worker.apply_watcher_batch(
            &temp.root,
            &[VaultEvent::new(VaultEventKind::Remove {
                rel_path: "OtherEmpty".to_string(),
            })],
        );
        let updated2 = evt_rx
            .recv_timeout(Duration::from_secs(2))
            .map_err(std::io::Error::other)?;
        match updated2 {
            WorkerEvent::VaultUpdated { snapshot, .. } => {
                assert!(snapshot.folders.is_empty());
            }
            other => panic!("expected VaultUpdated, got {other:?}"),
        }
        Ok(())
    }

    fn wait_for_vault_updated(handle: &VaultWorkerHandle) -> std::io::Result<VaultSnapshot> {
        for _ in 0..8 {
            match handle
                .recv_timeout(Duration::from_secs(3))
                .map_err(std::io::Error::other)?
            {
                WorkerEvent::VaultUpdated { snapshot, .. } => return Ok(snapshot),
                WorkerEvent::Error(e) => return Err(std::io::Error::other(e)),
                _ => continue,
            }
        }
        Err(std::io::Error::other("timed out waiting for VaultUpdated"))
    }
}
