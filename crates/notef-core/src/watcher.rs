//! Non-blocking, debounced, `ScanConfig`-aware incremental filesystem watcher.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use notify::event::{CreateKind, MetadataKind, ModifyKind, RemoveKind, RenameMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::error::{Result, ScanWarning, VaultError};
use crate::index::{NoteIndex, UpsertOutcome};
use crate::scanner::{
    is_rel_dir_eligible, is_rel_note_eligible, load_single_note, normalize_rel_path, ScanConfig,
};
use crate::search::SearchIndex;

/// Default debounce window for coalescing bursts of filesystem events.
pub const DEFAULT_WATCH_DEBOUNCE: Duration = Duration::from_millis(50);

/// Configuration for [`VaultWatcher`].
#[derive(Debug, Clone)]
pub struct WatchConfig {
    /// Vault scanning and filtering rules enforced on watched paths.
    pub scan: ScanConfig,
    /// Debounce window for coalescing rapid bursts of filesystem notifications.
    pub debounce: Duration,
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            scan: ScanConfig::default(),
            debounce: DEFAULT_WATCH_DEBOUNCE,
        }
    }
}

/// Platform-independent raw filesystem event decoupled from `notify::Event`
/// for deterministic coalescing and testing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawWatchEvent {
    /// A file or directory was created.
    Create {
        /// Vault-relative path.
        rel_path: String,
        /// Whether the target is a directory.
        is_dir: bool,
    },
    /// A file or directory was modified.
    Modify {
        /// Vault-relative path.
        rel_path: String,
        /// Whether the target is a directory.
        is_dir: bool,
    },
    /// A file or directory was removed.
    Remove {
        /// Vault-relative path.
        rel_path: String,
        /// Whether the target was a directory.
        is_dir: bool,
    },
    /// A file or directory was renamed or moved within the vault.
    Rename {
        /// Previous vault-relative path.
        from_rel_path: String,
        /// New vault-relative path.
        to_rel_path: String,
        /// Whether the renamed entry is a directory.
        is_dir: bool,
    },
    /// Watcher queue overflow or rescan hint requiring an async full vault rescan.
    RescanRequired,
}

/// Coalesced vault-level filesystem event emitted by [`VaultWatcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultEvent {
    /// Specific incremental action to apply.
    pub kind: VaultEventKind,
}

impl VaultEvent {
    /// Constructs a [`VaultEvent`] from a [`VaultEventKind`].
    #[must_use]
    pub fn new(kind: VaultEventKind) -> Self {
        Self { kind }
    }
}

/// Specific incremental action represented by a [`VaultEvent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultEventKind {
    /// A note file was created or modified and should be reloaded incrementally.
    Upsert {
        /// Forward-slash-normalized vault-relative note path.
        rel_path: String,
    },
    /// A note file was deleted or moved out of eligible vault scope.
    Remove {
        /// Forward-slash-normalized vault-relative note path.
        rel_path: String,
    },
    /// A directory was deleted or renamed away; remove all indexed notes under its prefix.
    RemoveDir {
        /// Forward-slash-normalized vault-relative directory path.
        rel_path: String,
    },
    /// Kernel event queue overflow or directory move requires a full vault rescan.
    RescanRequired,
}

/// Summary produced by [`apply_vault_events`].
#[derive(Debug, Default)]
pub struct SyncReport {
    /// Number of notes inserted or updated across `NoteIndex` and `SearchIndex`.
    pub upserted: usize,
    /// Number of notes removed across `NoteIndex` and `SearchIndex`.
    pub removed: usize,
    /// Number of upserted files whose content hash matched the existing indexed note.
    pub unchanged: usize,
    /// Whether the caller should schedule an asynchronous `scan_vault` recovery.
    pub rescan_required: bool,
    /// Non-fatal per-file warnings (e.g. oversized file, invalid UTF-8, I/O error).
    pub warnings: Vec<ScanWarning>,
}

/// Non-blocking, debounced OS filesystem watcher for a NoteF vault directory.
#[derive(Debug)]
pub struct VaultWatcher {
    watcher: Option<RecommendedWatcher>,
    batch_rx: mpsc::Receiver<Vec<VaultEvent>>,
    stop_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl VaultWatcher {
    /// Starts watching `root` recursively and coalescing events on a background thread.
    pub fn start(root: &Path, config: WatchConfig) -> Result<Self> {
        validate_watch_root(root, &config.scan)?;

        let root_owned = root.to_path_buf();
        let canon_root = fs::canonicalize(root).ok();

        let (raw_tx, raw_rx) = mpsc::channel::<std::result::Result<Event, notify::Error>>();
        let (batch_tx, batch_rx) = mpsc::channel::<Vec<VaultEvent>>();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_flag);

        let mut watcher = RecommendedWatcher::new(
            move |res| {
                let _ = raw_tx.send(res);
            },
            notify::Config::default(),
        )
        .map_err(|err| VaultError::Watcher {
            reason: err.to_string(),
        })?;

        watcher
            .watch(root, RecursiveMode::Recursive)
            .map_err(|err| VaultError::Watcher {
                reason: err.to_string(),
            })?;

        let worker = std::thread::Builder::new()
            .name("notef-watcher".to_string())
            .spawn(move || {
                run_debounce_loop(
                    &root_owned,
                    canon_root.as_deref(),
                    &config,
                    &raw_rx,
                    &batch_tx,
                    &worker_stop,
                );
            })
            .map_err(|err| VaultError::Watcher {
                reason: format!("failed to spawn watcher debounce thread: {err}"),
            })?;

        Ok(Self {
            watcher: Some(watcher),
            batch_rx,
            stop_flag,
            worker: Some(worker),
        })
    }

    /// Non-blocking poll for the next coalesced batch of [`VaultEvent`]s.
    #[must_use]
    pub fn try_recv_batch(&self) -> Option<Vec<VaultEvent>> {
        self.batch_rx.try_recv().ok()
    }

    /// Drains all currently queued coalesced event batches without blocking.
    #[must_use]
    pub fn drain_batches(&self) -> Vec<VaultEvent> {
        let mut all = Vec::new();
        while let Ok(mut batch) = self.batch_rx.try_recv() {
            all.append(&mut batch);
        }
        all
    }
}

impl Drop for VaultWatcher {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        // Dropping the notify watcher closes `raw_tx` so the debounce thread wakes immediately.
        self.watcher.take();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn validate_watch_root(root: &Path, config: &ScanConfig) -> Result<()> {
    let meta = fs::symlink_metadata(root).map_err(|err| VaultError::InvalidVaultRoot {
        path: root.to_path_buf(),
        reason: err.to_string(),
    })?;

    if meta.file_type().is_symlink() {
        if !config.follow_symlinks {
            return Err(VaultError::InvalidVaultRoot {
                path: root.to_path_buf(),
                reason: "vault root is a symlink and follow_symlinks is disabled".to_string(),
            });
        }
        let target_meta = fs::metadata(root).map_err(|err| VaultError::InvalidVaultRoot {
            path: root.to_path_buf(),
            reason: err.to_string(),
        })?;
        if !target_meta.is_dir() {
            return Err(VaultError::InvalidVaultRoot {
                path: root.to_path_buf(),
                reason: "vault root symlink target is not a directory".to_string(),
            });
        }
    } else if !meta.is_dir() {
        return Err(VaultError::InvalidVaultRoot {
            path: root.to_path_buf(),
            reason: "vault root is not a directory".to_string(),
        });
    }

    Ok(())
}

fn run_debounce_loop(
    root: &Path,
    canon_root: Option<&Path>,
    config: &WatchConfig,
    raw_rx: &mpsc::Receiver<std::result::Result<Event, notify::Error>>,
    batch_tx: &mpsc::Sender<Vec<VaultEvent>>,
    stop_flag: &AtomicBool,
) {
    let poll_step = config
        .debounce
        .clamp(Duration::from_millis(5), Duration::from_millis(50));
    let mut raw_buf: Vec<RawWatchEvent> = Vec::new();

    while !stop_flag.load(Ordering::Acquire) {
        let first = match raw_rx.recv_timeout(poll_step) {
            Ok(ev) => ev,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };

        raw_buf.clear();
        push_translated_event(root, canon_root, &config.scan, first, &mut raw_buf);

        let deadline = Instant::now() + config.debounce;
        while !stop_flag.load(Ordering::Acquire) {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(now);
            match raw_rx.recv_timeout(remaining) {
                Ok(ev) => push_translated_event(root, canon_root, &config.scan, ev, &mut raw_buf),
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let batch = coalesce_events(&raw_buf, &config.scan);
                    if !batch.is_empty() {
                        let _ = batch_tx.send(batch);
                    }
                    return;
                }
            }
        }

        let batch = coalesce_events(&raw_buf, &config.scan);
        if !batch.is_empty() && batch_tx.send(batch).is_err() {
            break;
        }
    }
}

fn push_translated_event(
    root: &Path,
    canon_root: Option<&Path>,
    config: &ScanConfig,
    event_res: std::result::Result<Event, notify::Error>,
    out: &mut Vec<RawWatchEvent>,
) {
    match event_res {
        Ok(event) => translate_notify_event(root, canon_root, config, &event, out),
        Err(_) => out.push(RawWatchEvent::RescanRequired),
    }
}

fn translate_notify_event(
    root: &Path,
    canon_root: Option<&Path>,
    config: &ScanConfig,
    event: &Event,
    out: &mut Vec<RawWatchEvent>,
) {
    if event.need_rescan() || matches!(event.kind, EventKind::Other) {
        out.push(RawWatchEvent::RescanRequired);
        if matches!(event.kind, EventKind::Other) {
            return;
        }
    }

    match event.kind {
        EventKind::Access(_) => {}
        EventKind::Create(create_kind) => {
            for path in &event.paths {
                let Some(rel_path) = to_rel_path(root, canon_root, path) else {
                    continue;
                };
                let is_dir = match fs::symlink_metadata(path) {
                    Ok(meta) => matches!(create_kind, CreateKind::Folder) || meta.is_dir(),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        // A coalesced OS burst (e.g. macOS FSEvents) can deliver Create after
                        // unlink; skip phantom Create so paired Remove is not cancelled out.
                        continue;
                    }
                    Err(_) => matches!(create_kind, CreateKind::Folder),
                };
                out.push(RawWatchEvent::Create { rel_path, is_dir });
            }
        }
        EventKind::Modify(ModifyKind::Metadata(MetadataKind::AccessTime)) => {}
        EventKind::Modify(ModifyKind::Name(rename_mode)) => {
            translate_rename_event(root, canon_root, config, rename_mode, &event.paths, out);
        }
        EventKind::Modify(_) => {
            for path in &event.paths {
                let Some(rel_path) = to_rel_path(root, canon_root, path) else {
                    continue;
                };
                match fs::symlink_metadata(path) {
                    Ok(meta) => out.push(RawWatchEvent::Modify {
                        rel_path,
                        is_dir: meta.is_dir(),
                    }),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        let is_dir = classify_removed_is_dir(RemoveKind::Any, &rel_path, config);
                        out.push(RawWatchEvent::Remove { rel_path, is_dir });
                    }
                    Err(_) => out.push(RawWatchEvent::Modify {
                        rel_path,
                        is_dir: false,
                    }),
                }
            }
        }
        EventKind::Remove(remove_kind) => {
            for path in &event.paths {
                let Some(rel_path) = to_rel_path(root, canon_root, path) else {
                    continue;
                };
                let is_dir = classify_removed_is_dir(remove_kind, &rel_path, config);
                out.push(RawWatchEvent::Remove { rel_path, is_dir });
            }
        }
        EventKind::Any => {
            for path in &event.paths {
                let Some(rel_path) = to_rel_path(root, canon_root, path) else {
                    continue;
                };
                match fs::symlink_metadata(path) {
                    Ok(meta) => out.push(RawWatchEvent::Modify {
                        rel_path,
                        is_dir: meta.is_dir(),
                    }),
                    Err(_) => {
                        let is_dir = classify_removed_is_dir(RemoveKind::Any, &rel_path, config);
                        out.push(RawWatchEvent::Remove { rel_path, is_dir });
                    }
                }
            }
        }
        EventKind::Other => {}
    }
}

fn translate_rename_event(
    root: &Path,
    canon_root: Option<&Path>,
    config: &ScanConfig,
    rename_mode: RenameMode,
    paths: &[PathBuf],
    out: &mut Vec<RawWatchEvent>,
) {
    match rename_mode {
        RenameMode::Both if paths.len() >= 2 => {
            translate_two_path_rename(root, canon_root, config, &paths[0], &paths[1], out);
        }
        RenameMode::From => {
            for path in paths {
                if let Some(rel_path) = to_rel_path(root, canon_root, path) {
                    let is_dir = classify_removed_is_dir(RemoveKind::Any, &rel_path, config);
                    out.push(RawWatchEvent::Remove { rel_path, is_dir });
                }
            }
        }
        RenameMode::To => {
            for path in paths {
                if let Some(rel_path) = to_rel_path(root, canon_root, path) {
                    let is_dir = fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
                    out.push(RawWatchEvent::Create { rel_path, is_dir });
                }
            }
        }
        RenameMode::Any | RenameMode::Other | RenameMode::Both => {
            if paths.len() >= 2 {
                translate_two_path_rename(root, canon_root, config, &paths[0], &paths[1], out);
            } else if let Some(path) = paths.first() {
                if let Some(rel_path) = to_rel_path(root, canon_root, path) {
                    match fs::symlink_metadata(path) {
                        Ok(meta) => out.push(RawWatchEvent::Create {
                            rel_path,
                            is_dir: meta.is_dir(),
                        }),
                        Err(_) => {
                            let is_dir =
                                classify_removed_is_dir(RemoveKind::Any, &rel_path, config);
                            out.push(RawWatchEvent::Remove { rel_path, is_dir });
                        }
                    }
                }
            }
        }
    }
}

fn translate_two_path_rename(
    root: &Path,
    canon_root: Option<&Path>,
    config: &ScanConfig,
    from_path: &Path,
    to_path: &Path,
    out: &mut Vec<RawWatchEvent>,
) {
    let from_rel = to_rel_path(root, canon_root, from_path);
    let to_rel = to_rel_path(root, canon_root, to_path);
    let is_dir = fs::symlink_metadata(to_path).is_ok_and(|m| m.is_dir());
    match (from_rel, to_rel) {
        (Some(from_rel_path), Some(to_rel_path)) => {
            out.push(RawWatchEvent::Rename {
                from_rel_path,
                to_rel_path,
                is_dir,
            });
        }
        (Some(from_rel_path), None) => {
            let rm_dir = is_dir || classify_removed_is_dir(RemoveKind::Any, &from_rel_path, config);
            out.push(RawWatchEvent::Remove {
                rel_path: from_rel_path,
                is_dir: rm_dir,
            });
        }
        (None, Some(to_rel_path)) => {
            out.push(RawWatchEvent::Create {
                rel_path: to_rel_path,
                is_dir,
            });
        }
        (None, None) => {}
    }
}

fn classify_removed_is_dir(remove_kind: RemoveKind, rel_path: &str, config: &ScanConfig) -> bool {
    match remove_kind {
        RemoveKind::Folder => true,
        RemoveKind::File => false,
        RemoveKind::Any | RemoveKind::Other => {
            !is_rel_note_eligible(rel_path, config) && is_rel_dir_eligible(rel_path, config)
        }
    }
}

fn to_rel_path(root: &Path, canon_root: Option<&Path>, path: &Path) -> Option<String> {
    if let Ok(rel) = path.strip_prefix(root) {
        return normalize_rel_path(rel).ok();
    }
    if let Some(canon) = canon_root {
        if let Ok(rel) = path.strip_prefix(canon) {
            return normalize_rel_path(rel).ok();
        }
        // Handle Windows verbatim `\\?\` prefix mismatches when one path is verbatim and the other is not.
        if let (Some(stripped_canon), Some(stripped_path)) =
            (strip_verbatim_prefix(canon), strip_verbatim_prefix(path))
        {
            if let Ok(rel) = Path::new(stripped_path).strip_prefix(stripped_canon) {
                return normalize_rel_path(rel).ok();
            }
        }
    }
    if let (Some(stripped_root), Some(stripped_path)) =
        (strip_verbatim_prefix(root), strip_verbatim_prefix(path))
    {
        if let Ok(rel) = Path::new(stripped_path).strip_prefix(stripped_root) {
            return normalize_rel_path(rel).ok();
        }
    }
    None
}

fn strip_verbatim_prefix(path: &Path) -> Option<&str> {
    let s = path.to_str()?;
    Some(s.strip_prefix(r"\\?\").unwrap_or(s))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilePending {
    Created,
    ExistedUpsert,
    Removed,
}

impl FilePending {
    fn on_create(current: Option<Self>) -> Option<Self> {
        match current {
            None => Some(Self::Created),
            Some(Self::Created) => Some(Self::Created),
            Some(Self::ExistedUpsert | Self::Removed) => Some(Self::ExistedUpsert),
        }
    }

    fn on_modify(current: Option<Self>) -> Option<Self> {
        match current {
            None | Some(Self::ExistedUpsert | Self::Removed) => Some(Self::ExistedUpsert),
            Some(Self::Created) => Some(Self::Created),
        }
    }

    fn on_remove(current: Option<Self>) -> Option<Self> {
        match current {
            Some(Self::Created) => None,
            None | Some(Self::ExistedUpsert | Self::Removed) => Some(Self::Removed),
        }
    }
}

/// Coalesces a batch of [`RawWatchEvent`]s into minimal deterministic [`VaultEvent`]s
/// while enforcing `config` (`ScanConfig`) path eligibility filters.
#[must_use]
pub fn coalesce_events(events: &[RawWatchEvent], config: &ScanConfig) -> Vec<VaultEvent> {
    let mut file_states: BTreeMap<String, FilePending> = BTreeMap::new();
    let mut dir_removes: BTreeSet<String> = BTreeSet::new();
    let mut rescan_required = false;

    for ev in events {
        match ev {
            RawWatchEvent::RescanRequired => {
                rescan_required = true;
            }
            RawWatchEvent::Create { rel_path, is_dir } => {
                apply_raw_create(
                    rel_path,
                    *is_dir,
                    config,
                    &mut file_states,
                    &mut dir_removes,
                );
            }
            RawWatchEvent::Modify { rel_path, is_dir } => {
                if !*is_dir {
                    if let Ok(norm) = normalize_rel_path(Path::new(rel_path)) {
                        if is_rel_note_eligible(&norm, config) {
                            let next = FilePending::on_modify(file_states.get(&norm).copied());
                            set_file_state(&mut file_states, norm, next);
                        }
                    }
                }
            }
            RawWatchEvent::Remove { rel_path, is_dir } => {
                apply_raw_remove(
                    rel_path,
                    *is_dir,
                    config,
                    &mut file_states,
                    &mut dir_removes,
                );
            }
            RawWatchEvent::Rename {
                from_rel_path,
                to_rel_path,
                is_dir,
            } => {
                apply_raw_remove(
                    from_rel_path,
                    *is_dir,
                    config,
                    &mut file_states,
                    &mut dir_removes,
                );
                if *is_dir {
                    if let Ok(norm_to) = normalize_rel_path(Path::new(to_rel_path)) {
                        if is_rel_dir_eligible(&norm_to, config) {
                            rescan_required = true;
                        }
                    }
                } else {
                    apply_raw_create(
                        to_rel_path,
                        false,
                        config,
                        &mut file_states,
                        &mut dir_removes,
                    );
                }
            }
        }
    }

    let mut out = Vec::new();
    for dir in dir_removes {
        out.push(VaultEvent::new(VaultEventKind::RemoveDir { rel_path: dir }));
    }
    for (path, state) in &file_states {
        if matches!(state, FilePending::Removed) {
            out.push(VaultEvent::new(VaultEventKind::Remove {
                rel_path: path.clone(),
            }));
        }
    }
    for (path, state) in file_states {
        if matches!(state, FilePending::Created | FilePending::ExistedUpsert) {
            out.push(VaultEvent::new(VaultEventKind::Upsert { rel_path: path }));
        }
    }
    if rescan_required {
        out.push(VaultEvent::new(VaultEventKind::RescanRequired));
    }
    out
}

fn apply_raw_create(
    rel_path: &str,
    is_dir: bool,
    config: &ScanConfig,
    file_states: &mut BTreeMap<String, FilePending>,
    _dir_removes: &mut BTreeSet<String>,
) {
    if is_dir {
        return;
    }
    if let Ok(norm) = normalize_rel_path(Path::new(rel_path)) {
        if is_rel_note_eligible(&norm, config) {
            let next = FilePending::on_create(file_states.get(&norm).copied());
            set_file_state(file_states, norm, next);
        }
    }
}

fn apply_raw_remove(
    rel_path: &str,
    is_dir: bool,
    config: &ScanConfig,
    file_states: &mut BTreeMap<String, FilePending>,
    dir_removes: &mut BTreeSet<String>,
) {
    let Ok(norm) = normalize_rel_path(Path::new(rel_path)) else {
        return;
    };
    if is_dir {
        if is_rel_dir_eligible(&norm, config) {
            let prefix = format!("{norm}/");
            file_states.retain(|path, state| {
                if path.starts_with(&prefix) {
                    matches!(state, FilePending::Removed)
                } else {
                    true
                }
            });
            dir_removes.insert(norm);
        }
    } else if is_rel_note_eligible(&norm, config) {
        let next = FilePending::on_remove(file_states.get(&norm).copied());
        set_file_state(file_states, norm, next);
    }
}

fn set_file_state(
    file_states: &mut BTreeMap<String, FilePending>,
    path: String,
    state: Option<FilePending>,
) {
    match state {
        Some(s) => {
            file_states.insert(path, s);
        }
        None => {
            file_states.remove(&path);
        }
    }
}

/// Applies coalesced [`VaultEvent`]s incrementally to both [`NoteIndex`] and [`SearchIndex`].
pub fn apply_vault_events(
    root: &Path,
    config: &ScanConfig,
    events: &[VaultEvent],
    note_index: &mut NoteIndex,
    search_index: &mut SearchIndex,
) -> SyncReport {
    let mut report = SyncReport::default();

    for ev in events {
        match &ev.kind {
            VaultEventKind::RescanRequired => {
                report.rescan_required = true;
            }
            VaultEventKind::RemoveDir { rel_path } => {
                let Ok(norm_dir) = normalize_rel_path(Path::new(rel_path)) else {
                    continue;
                };
                let paths = note_index.paths_under_dir(&norm_dir);
                for p in paths {
                    if let Some(removed) = note_index.remove_note(&p) {
                        search_index.remove_note(removed.id);
                        report.removed += 1;
                    }
                }
            }
            VaultEventKind::Remove { rel_path } => {
                let Ok(norm_path) = normalize_rel_path(Path::new(rel_path)) else {
                    continue;
                };
                if let Some(removed) = note_index.remove_note(&norm_path) {
                    search_index.remove_note(removed.id);
                    report.removed += 1;
                } else {
                    for p in note_index.paths_under_dir(&norm_path) {
                        if let Some(removed) = note_index.remove_note(&p) {
                            search_index.remove_note(removed.id);
                            report.removed += 1;
                        }
                    }
                }
            }
            VaultEventKind::Upsert { rel_path } => match load_single_note(root, rel_path, config) {
                Ok(Some(scanned)) => {
                    match note_index.upsert_note(
                        &scanned.rel_path,
                        &scanned.content,
                        scanned.modified_ns,
                    ) {
                        UpsertOutcome::Inserted { id } | UpsertOutcome::Updated { id } => {
                            if let Some(record) = note_index.get_note(id) {
                                search_index.upsert_note(record, &scanned.content);
                            }
                            report.upserted += 1;
                        }
                        UpsertOutcome::Unchanged { .. } => {
                            report.unchanged += 1;
                        }
                    }
                }
                Ok(None) => {
                    if let Ok(norm_path) = normalize_rel_path(Path::new(rel_path)) {
                        if let Some(removed) = note_index.remove_note(&norm_path) {
                            search_index.remove_note(removed.id);
                            report.removed += 1;
                        }
                    }
                }
                Err(warning) => {
                    report.warnings.push(warning);
                }
            },
        }
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::SearchQuery;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempVault {
        root: PathBuf,
    }

    impl TempVault {
        fn new(label: &str) -> std::io::Result<Self> {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "notef_watch_test_{label}_{}_{id}",
                std::process::id()
            ));
            fs::create_dir_all(&dir)?;
            Ok(Self { root: dir })
        }

        fn write(&self, rel: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
            let path = self.root.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, bytes)?;
            Ok(path)
        }
    }

    impl Drop for TempVault {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn coalesces_bursts_and_cross_boundary_renames() {
        let config = ScanConfig {
            ignored_dirs: vec!["ignored".to_string()],
            ..ScanConfig::default()
        };

        let raw = vec![
            // Create + Modify -> Upsert
            RawWatchEvent::Create {
                rel_path: "a.md".into(),
                is_dir: false,
            },
            RawWatchEvent::Modify {
                rel_path: "a.md".into(),
                is_dir: false,
            },
            // Create + Remove -> cancelled no-op
            RawWatchEvent::Create {
                rel_path: "temp.md".into(),
                is_dir: false,
            },
            RawWatchEvent::Remove {
                rel_path: "temp.md".into(),
                is_dir: false,
            },
            // Modify + Remove -> Remove
            RawWatchEvent::Modify {
                rel_path: "gone.md".into(),
                is_dir: false,
            },
            RawWatchEvent::Remove {
                rel_path: "gone.md".into(),
                is_dir: false,
            },
            // Remove + Create -> Upsert
            RawWatchEvent::Remove {
                rel_path: "reborn.md".into(),
                is_dir: false,
            },
            RawWatchEvent::Create {
                rel_path: "reborn.md".into(),
                is_dir: false,
            },
            // Rename from non-md `.tmp` into eligible `promoted.md` -> Upsert only
            RawWatchEvent::Rename {
                from_rel_path: "draft.tmp".into(),
                to_rel_path: "promoted.md".into(),
                is_dir: false,
            },
            // Rename from eligible `moved.md` into `.obsidian/moved.md` -> Remove only
            RawWatchEvent::Rename {
                from_rel_path: "moved.md".into(),
                to_rel_path: ".obsidian/moved.md".into(),
                is_dir: false,
            },
            // Hidden and ignored paths filtered out
            RawWatchEvent::Create {
                rel_path: ".git/config.md".into(),
                is_dir: false,
            },
            RawWatchEvent::Create {
                rel_path: "ignored/skip.md".into(),
                is_dir: false,
            },
        ];

        let coalesced = coalesce_events(&raw, &config);
        assert_eq!(
            coalesced,
            vec![
                VaultEvent::new(VaultEventKind::Remove {
                    rel_path: "gone.md".into()
                }),
                VaultEvent::new(VaultEventKind::Remove {
                    rel_path: "moved.md".into()
                }),
                VaultEvent::new(VaultEventKind::Upsert {
                    rel_path: "a.md".into()
                }),
                VaultEvent::new(VaultEventKind::Upsert {
                    rel_path: "promoted.md".into()
                }),
                VaultEvent::new(VaultEventKind::Upsert {
                    rel_path: "reborn.md".into()
                }),
            ]
        );
    }

    #[test]
    fn dir_removal_and_rescan_propagate_through_apply_vault_events() -> std::io::Result<()> {
        let vault = TempVault::new("apply_dir")?;
        vault.write("folder/one.md", b"# One\nalpha")?;
        vault.write("folder/sub/two.md", b"# Two\nbeta")?;
        vault.write("keep.md", b"# Keep\ngamma")?;
        vault.write("bad.md", b"bad \xff\xfe")?;

        let config = ScanConfig::default();
        let mut ni = NoteIndex::new();
        let mut si = SearchIndex::new();

        let initial = vec![
            VaultEvent::new(VaultEventKind::Upsert {
                rel_path: "folder/one.md".into(),
            }),
            VaultEvent::new(VaultEventKind::Upsert {
                rel_path: "folder/sub/two.md".into(),
            }),
            VaultEvent::new(VaultEventKind::Upsert {
                rel_path: "keep.md".into(),
            }),
            VaultEvent::new(VaultEventKind::Upsert {
                rel_path: "bad.md".into(),
            }),
        ];
        let r1 = apply_vault_events(&vault.root, &config, &initial, &mut ni, &mut si);
        assert_eq!(r1.upserted, 3);
        assert_eq!(r1.warnings.len(), 1);
        assert!(matches!(
            r1.warnings[0].error,
            VaultError::InvalidUtf8 { .. }
        ));
        assert_eq!(si.len(), 3);

        // Re-applying unchanged keep.md short-circuits without re-indexing.
        let unchanged_ev = vec![VaultEvent::new(VaultEventKind::Upsert {
            rel_path: "keep.md".into(),
        })];
        let r2 = apply_vault_events(&vault.root, &config, &unchanged_ev, &mut ni, &mut si);
        assert_eq!(r2.unchanged, 1);
        assert_eq!(r2.upserted, 0);

        // Remove directory and trigger RescanRequired.
        let dir_ev = coalesce_events(
            &[
                RawWatchEvent::Remove {
                    rel_path: "folder".into(),
                    is_dir: true,
                },
                RawWatchEvent::RescanRequired,
            ],
            &config,
        );
        let r3 = apply_vault_events(&vault.root, &config, &dir_ev, &mut ni, &mut si);
        assert_eq!(r3.removed, 2);
        assert!(r3.rescan_required);
        assert_eq!(ni.len(), 1);
        assert_eq!(si.len(), 1);
        assert_eq!(si.search(SearchQuery::new("alpha")).total_matches, 0);
        assert_eq!(si.search(SearchQuery::new("gamma")).total_matches, 1);
        Ok(())
    }

    #[test]
    fn real_temp_dir_watcher_delivers_create_modify_remove_and_ignores_hidden(
    ) -> std::io::Result<()> {
        let vault = TempVault::new("live_watch")?;
        let config = WatchConfig {
            scan: ScanConfig::default(),
            debounce: Duration::from_millis(30),
        };
        let watcher =
            VaultWatcher::start(&vault.root, config.clone()).map_err(std::io::Error::other)?;

        let mut ni = NoteIndex::new();
        let mut si = SearchIndex::new();

        // Write an eligible note and a hidden note.
        vault.write("live.md", b"# Live\ninitialtoken")?;
        vault.write(".obsidian/ignored.md", b"# Ignored\nhiddentoken")?;

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let batch = watcher.drain_batches();
            if !batch.is_empty() {
                apply_vault_events(&vault.root, &config.scan, &batch, &mut ni, &mut si);
                if si.search(SearchQuery::new("initialtoken")).total_matches == 1 {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(20));
        }

        assert_eq!(si.search(SearchQuery::new("initialtoken")).total_matches, 1);
        assert_eq!(si.search(SearchQuery::new("hiddentoken")).total_matches, 0);

        // Modify live.md and verify old token is purged and new token appears.
        vault.write("live.md", b"# Live\nupdatedtoken")?;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let batch = watcher.drain_batches();
            if !batch.is_empty() {
                apply_vault_events(&vault.root, &config.scan, &batch, &mut ni, &mut si);
                if si.search(SearchQuery::new("updatedtoken")).total_matches == 1 {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(si.search(SearchQuery::new("updatedtoken")).total_matches, 1);
        assert_eq!(si.search(SearchQuery::new("initialtoken")).total_matches, 0);

        // Delete live.md and verify removal propagates cleanly.
        fs::remove_file(vault.root.join("live.md"))?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let batch = watcher.drain_batches();
            if !batch.is_empty() {
                apply_vault_events(&vault.root, &config.scan, &batch, &mut ni, &mut si);
                if ni.is_empty() && si.is_empty() {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(ni.is_empty());
        assert!(si.is_empty());

        Ok(())
    }

    #[test]
    fn translate_deleted_file_burst_and_missing_upsert_remove_stale_note() -> std::io::Result<()> {
        let vault = TempVault::new("deleted_burst")?;
        vault.write("live.md", b"# Live\nstale")?;

        let config = ScanConfig::default();
        let mut ni = NoteIndex::new();
        let mut si = SearchIndex::new();
        let init = apply_vault_events(
            &vault.root,
            &config,
            &[VaultEvent::new(VaultEventKind::Upsert {
                rel_path: "live.md".into(),
            })],
            &mut ni,
            &mut si,
        );
        assert_eq!(init.upserted, 1);
        assert_eq!(ni.len(), 1);

        // Delete file, then simulate a coalesced OS burst (Create + Remove + Modify) as macOS FSEvents emits.
        let abs_path = vault.root.join("live.md");
        fs::remove_file(&abs_path)?;
        let mut raw = Vec::new();
        for kind in [
            EventKind::Create(CreateKind::File),
            EventKind::Remove(RemoveKind::File),
            EventKind::Modify(ModifyKind::Data(notify::event::DataChange::Content)),
        ] {
            let ev = Event::new(kind).add_path(abs_path.clone());
            translate_notify_event(&vault.root, None, &config, &ev, &mut raw);
        }
        let coalesced = coalesce_events(&raw, &config);
        assert_eq!(
            coalesced,
            vec![VaultEvent::new(VaultEventKind::Remove {
                rel_path: "live.md".into()
            })]
        );

        let report = apply_vault_events(&vault.root, &config, &coalesced, &mut ni, &mut si);
        assert_eq!(report.removed, 1);
        assert!(ni.is_empty());
        assert!(si.is_empty());

        // Also ensure a direct Upsert for a deleted file removes any stale indexed entry.
        vault.write("ghost.md", b"# Ghost\ntoken")?;
        apply_vault_events(
            &vault.root,
            &config,
            &[VaultEvent::new(VaultEventKind::Upsert {
                rel_path: "ghost.md".into(),
            })],
            &mut ni,
            &mut si,
        );
        assert_eq!(ni.len(), 1);
        fs::remove_file(vault.root.join("ghost.md"))?;
        let ghost_report = apply_vault_events(
            &vault.root,
            &config,
            &[VaultEvent::new(VaultEventKind::Upsert {
                rel_path: "ghost.md".into(),
            })],
            &mut ni,
            &mut si,
        );
        assert_eq!(ghost_report.removed, 1);
        assert!(ni.is_empty());
        assert!(si.is_empty());

        Ok(())
    }

    #[test]
    fn traversal_paths_rejected_even_when_skip_hidden_false() -> std::io::Result<()> {
        let parent = TempVault::new("traversal_guard")?;
        let vault_root = parent.root.join("vault");
        fs::create_dir_all(&vault_root)?;
        parent.write("escape.md", b"# Outside Vault\nsecret")?;

        let config = ScanConfig {
            skip_hidden: false,
            ..ScanConfig::default()
        };
        assert!(!is_rel_note_eligible("../escape.md", &config));
        assert!(!is_rel_note_eligible("./note.md", &config));
        assert!(!is_rel_dir_eligible("../outside", &config));
        assert!(!is_rel_dir_eligible(".", &config));

        let mut ni = NoteIndex::new();
        let mut si = SearchIndex::new();
        let events = vec![VaultEvent::new(VaultEventKind::Upsert {
            rel_path: "../escape.md".into(),
        })];
        let report = apply_vault_events(&vault_root, &config, &events, &mut ni, &mut si);
        assert_eq!(report.upserted, 0);
        assert!(report.warnings.is_empty());
        assert!(ni.is_empty());
        assert!(si.is_empty());
        Ok(())
    }

    #[test]
    fn rename_any_handles_cross_vault_boundary_consistently_with_both() {
        let root = Path::new("/vault");
        let outside = Path::new("/outside/note.md");
        let inside = Path::new("/vault/note.md");
        let config = ScanConfig::default();

        for mode in [RenameMode::Both, RenameMode::Any, RenameMode::Other] {
            let mut out_move_out = Vec::new();
            translate_rename_event(
                root,
                None,
                &config,
                mode,
                &[inside.to_path_buf(), outside.to_path_buf()],
                &mut out_move_out,
            );
            assert_eq!(
                out_move_out,
                vec![RawWatchEvent::Remove {
                    rel_path: "note.md".into(),
                    is_dir: false,
                }]
            );

            let mut out_move_in = Vec::new();
            translate_rename_event(
                root,
                None,
                &config,
                mode,
                &[outside.to_path_buf(), inside.to_path_buf()],
                &mut out_move_in,
            );
            assert_eq!(
                out_move_in,
                vec![RawWatchEvent::Create {
                    rel_path: "note.md".into(),
                    is_dir: false,
                }]
            );
        }
    }
}
