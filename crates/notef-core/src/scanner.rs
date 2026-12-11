//! Fast iterative local Markdown vault scanner.

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::cache::CACHE_DIR_NAME;
use crate::error::{Result, ScanWarning, VaultError};

/// Default maximum note file size (16 MiB).
pub const DEFAULT_MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Configuration options controlling vault traversal and filtering.
#[derive(Debug, Clone)]
pub struct ScanConfig {
    /// Skip dot-prefixed files and directories (e.g. `.obsidian`, `.git`, `.env`).
    pub skip_hidden: bool,
    /// On Windows, also skip entries marked with `FILE_ATTRIBUTE_HIDDEN`.
    pub skip_os_hidden: bool,
    /// Follow symbolic links while guarding against directory cycles.
    pub follow_symlinks: bool,
    /// Maximum size in bytes of any note file before it is skipped with a warning.
    pub max_file_bytes: u64,
    /// Directory names (exact match) to exclude from scanning.
    pub ignored_dirs: Vec<String>,
    /// File extensions (case-insensitive, without leading dot) treated as Markdown notes.
    pub extensions: Vec<String>,
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self {
            skip_hidden: true,
            skip_os_hidden: true,
            follow_symlinks: false,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            ignored_dirs: Vec::new(),
            extensions: vec!["md".to_string()],
        }
    }
}

/// A Markdown note loaded from disk during a vault scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedNote {
    /// Forward-slash-normalized vault-relative path (e.g. `"folder/note.md"`).
    pub rel_path: String,
    /// Full UTF-8 text content of the note.
    pub content: String,
    /// Last modification timestamp in nanoseconds since the Unix epoch (0 if unavailable).
    pub modified_ns: u64,
}

/// Lightweight metadata for a Markdown note discovered without reading file contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedNoteMeta {
    /// Forward-slash-normalized vault-relative path (e.g. `"folder/note.md"`).
    pub rel_path: String,
    /// Last modification timestamp in nanoseconds since the Unix epoch (0 if unavailable).
    pub modified_ns: u64,
    /// File length in bytes reported by filesystem metadata.
    pub file_size: u64,
}

/// Output of scanning a vault directory, including non-fatal per-entry warnings.
#[derive(Debug, Default)]
pub struct ScanResult {
    /// Successfully loaded Markdown notes, sorted deterministically by `rel_path`.
    pub notes: Vec<ScannedNote>,
    /// Discovered vault-relative directories (including empty folders), sorted and deduplicated.
    pub dirs: Vec<String>,
    /// Non-fatal per-file or per-subdirectory issues encountered during scanning.
    pub warnings: Vec<ScanWarning>,
}

/// Output of a metadata-only vault scan without opening or reading Markdown files.
#[derive(Debug, Default)]
pub struct MetadataScanResult {
    /// Discovered Markdown note metadata, sorted deterministically by `rel_path`.
    pub notes: Vec<ScannedNoteMeta>,
    /// Discovered vault-relative directories (including empty folders), sorted and deduplicated.
    pub dirs: Vec<String>,
    /// Non-fatal per-entry traversal issues encountered during scanning.
    pub warnings: Vec<ScanWarning>,
}

/// Normalizes a vault-relative path to use `/` separators without parent/root segments.
pub fn normalize_rel_path(rel: &Path) -> Result<String> {
    let mut parts: Vec<&str> = Vec::new();

    for component in rel.components() {
        match component {
            Component::Normal(os_part) => {
                let s = os_part
                    .to_str()
                    .ok_or_else(|| VaultError::InvalidRelativePath {
                        path: rel.to_path_buf(),
                    })?;
                // Split on backslashes as well so cross-platform inputs normalize uniformly.
                for sub in s.split('\\') {
                    if sub.is_empty() || sub == "." {
                        continue;
                    }
                    if sub == ".." {
                        return Err(VaultError::InvalidRelativePath {
                            path: rel.to_path_buf(),
                        });
                    }
                    parts.push(sub);
                }
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(VaultError::InvalidRelativePath {
                    path: rel.to_path_buf(),
                });
            }
        }
    }

    if parts.is_empty() {
        return Err(VaultError::InvalidRelativePath {
            path: rel.to_path_buf(),
        });
    }

    Ok(parts.join("/"))
}

/// Iteratively scans `root` for Markdown notes according to `config`.
///
/// Per-file I/O, UTF-8, or size errors are recorded in [`ScanResult::warnings`] so a single
/// unreadable or malformed file never aborts scanning the rest of the vault.
pub fn scan_vault(root: &Path, config: &ScanConfig) -> Result<ScanResult> {
    let mut result = ScanResult::default();
    walk_vault_entries(
        root,
        config,
        &mut result.dirs,
        &mut result.warnings,
        |path, rel_path, meta, warnings| match read_validated_note(path, rel_path, meta, config) {
            Ok(note) => result.notes.push(note),
            Err(warning) => warnings.push(warning),
        },
    )?;

    result.notes.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    result.dirs.sort();
    result.dirs.dedup();
    Ok(result)
}

/// Iteratively walks `root` collecting only `(rel_path, modified_ns, file_size)` metadata
/// without opening or reading any Markdown files.
pub fn scan_vault_metadata(root: &Path, config: &ScanConfig) -> Result<MetadataScanResult> {
    let mut result = MetadataScanResult::default();
    walk_vault_entries(
        root,
        config,
        &mut result.dirs,
        &mut result.warnings,
        |_path, rel_path, meta, _warnings| {
            result.notes.push(ScannedNoteMeta {
                rel_path,
                modified_ns: modified_ns(meta),
                file_size: meta.len(),
            });
        },
    )?;

    result.notes.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    result.dirs.sort();
    result.dirs.dedup();
    Ok(result)
}

fn validate_vault_root(root: &Path, config: &ScanConfig) -> Result<()> {
    let root_meta = fs::symlink_metadata(root).map_err(|err| VaultError::InvalidVaultRoot {
        path: root.to_path_buf(),
        reason: err.to_string(),
    })?;

    if root_meta.file_type().is_symlink() {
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
    } else if !root_meta.is_dir() {
        return Err(VaultError::InvalidVaultRoot {
            path: root.to_path_buf(),
            reason: "vault root is not a directory".to_string(),
        });
    }

    Ok(())
}

fn walk_vault_entries<F>(
    root: &Path,
    config: &ScanConfig,
    dirs: &mut Vec<String>,
    warnings: &mut Vec<ScanWarning>,
    mut on_note: F,
) -> Result<()>
where
    F: FnMut(&Path, String, &fs::Metadata, &mut Vec<ScanWarning>),
{
    validate_vault_root(root, config)?;

    let root_entries = fs::read_dir(root).map_err(|err| VaultError::InvalidVaultRoot {
        path: root.to_path_buf(),
        reason: err.to_string(),
    })?;

    let mut stack: Vec<PathBuf> = Vec::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();

    if config.follow_symlinks {
        if let Ok(canon) = fs::canonicalize(root) {
            visited_dirs.insert(canon);
        }
    }

    process_dir_entries(
        root,
        root_entries,
        config,
        &mut stack,
        &mut visited_dirs,
        dirs,
        warnings,
        &mut on_note,
    );

    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) => {
                warnings.push(ScanWarning {
                    path: dir.clone(),
                    error: VaultError::Io {
                        path: dir,
                        source: err,
                    },
                });
                continue;
            }
        };

        process_dir_entries(
            root,
            entries,
            config,
            &mut stack,
            &mut visited_dirs,
            dirs,
            warnings,
            &mut on_note,
        );
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn process_dir_entries<F>(
    root: &Path,
    entries: fs::ReadDir,
    config: &ScanConfig,
    stack: &mut Vec<PathBuf>,
    visited_dirs: &mut HashSet<PathBuf>,
    dirs: &mut Vec<String>,
    warnings: &mut Vec<ScanWarning>,
    on_note: &mut F,
) where
    F: FnMut(&Path, String, &fs::Metadata, &mut Vec<ScanWarning>),
{
    for entry_res in entries {
        let entry = match entry_res {
            Ok(entry) => entry,
            Err(err) => {
                warnings.push(ScanWarning {
                    path: root.to_path_buf(),
                    error: VaultError::Io {
                        path: root.to_path_buf(),
                        source: err,
                    },
                });
                continue;
            }
        };

        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(err) => {
                warnings.push(ScanWarning {
                    path: path.clone(),
                    error: VaultError::Io { path, source: err },
                });
                continue;
            }
        };

        let is_symlink = file_type.is_symlink();
        if is_symlink && !config.follow_symlinks {
            continue;
        }

        let file_name_os = entry.file_name();
        let Some(file_name) = file_name_os.to_str() else {
            warnings.push(ScanWarning {
                path: path.clone(),
                error: VaultError::InvalidRelativePath { path },
            });
            continue;
        };

        if file_name == CACHE_DIR_NAME {
            continue;
        }
        if config.skip_hidden && file_name.starts_with('.') {
            continue;
        }

        let meta = if is_symlink {
            match fs::metadata(&path) {
                Ok(m) => m,
                Err(err) => {
                    warnings.push(ScanWarning {
                        path: path.clone(),
                        error: VaultError::Io { path, source: err },
                    });
                    continue;
                }
            }
        } else {
            match entry.metadata() {
                Ok(m) => m,
                Err(err) => {
                    warnings.push(ScanWarning {
                        path: path.clone(),
                        error: VaultError::Io { path, source: err },
                    });
                    continue;
                }
            }
        };

        if config.skip_os_hidden && is_os_hidden(&meta) {
            continue;
        }

        if meta.is_dir() {
            if config
                .ignored_dirs
                .iter()
                .any(|ignored| ignored == file_name)
            {
                continue;
            }
            if config.follow_symlinks {
                match fs::canonicalize(&path) {
                    Ok(canon) => {
                        if !visited_dirs.insert(canon) {
                            continue;
                        }
                    }
                    Err(err) => {
                        warnings.push(ScanWarning {
                            path: path.clone(),
                            error: VaultError::Io { path, source: err },
                        });
                        continue;
                    }
                }
            }
            let rel = match path.strip_prefix(root) {
                Ok(rel) => rel,
                Err(_) => {
                    warnings.push(ScanWarning {
                        path: path.clone(),
                        error: VaultError::InvalidRelativePath { path },
                    });
                    continue;
                }
            };
            match normalize_rel_path(rel) {
                Ok(rel_dir) => dirs.push(rel_dir),
                Err(err) => {
                    warnings.push(ScanWarning {
                        path: path.clone(),
                        error: err,
                    });
                    continue;
                }
            }
            stack.push(path);
            continue;
        }

        if !meta.is_file() || !has_allowed_extension(&path, &config.extensions) {
            continue;
        }

        let rel = match path.strip_prefix(root) {
            Ok(rel) => rel,
            Err(_) => {
                warnings.push(ScanWarning {
                    path: path.clone(),
                    error: VaultError::InvalidRelativePath { path },
                });
                continue;
            }
        };

        let rel_path = match normalize_rel_path(rel) {
            Ok(p) => p,
            Err(err) => {
                warnings.push(ScanWarning {
                    path: path.clone(),
                    error: err,
                });
                continue;
            }
        };

        on_note(&path, rel_path, &meta, warnings);
    }
}

pub(crate) fn read_validated_note(
    path: &Path,
    rel_path: String,
    meta: &fs::Metadata,
    config: &ScanConfig,
) -> std::result::Result<ScannedNote, ScanWarning> {
    let size = meta.len();
    if size > config.max_file_bytes {
        return Err(ScanWarning {
            path: path.to_path_buf(),
            error: VaultError::FileTooLarge {
                path: path.to_path_buf(),
                size,
                max_bytes: config.max_file_bytes,
            },
        });
    }

    let bytes = fs::read(path).map_err(|err| ScanWarning {
        path: path.to_path_buf(),
        error: VaultError::Io {
            path: path.to_path_buf(),
            source: err,
        },
    })?;

    let content = String::from_utf8(bytes).map_err(|err| {
        let valid_up_to = err.utf8_error().valid_up_to();
        ScanWarning {
            path: path.to_path_buf(),
            error: VaultError::InvalidUtf8 {
                path: path.to_path_buf(),
                valid_up_to,
            },
        }
    })?;

    Ok(ScannedNote {
        rel_path,
        content,
        modified_ns: modified_ns(meta),
    })
}

/// Checks whether a normalized vault-relative file path passes `ScanConfig` lexical filters
/// (traversal segments, hidden dot-segments, `ignored_dirs`, and allowed note extensions).
pub(crate) fn is_rel_note_eligible(rel_path: &str, config: &ScanConfig) -> bool {
    if rel_path.is_empty() || rel_path.contains('\\') {
        return false;
    }
    let mut segments = rel_path.split('/').peekable();
    while let Some(seg) = segments.next() {
        if seg.is_empty() || seg == "." || seg == ".." || seg == CACHE_DIR_NAME {
            return false;
        }
        if config.skip_hidden && seg.starts_with('.') {
            return false;
        }
        let is_dir_segment = segments.peek().is_some();
        if is_dir_segment && config.ignored_dirs.iter().any(|ignored| ignored == seg) {
            return false;
        }
    }
    has_allowed_extension(Path::new(rel_path), &config.extensions)
}

/// Checks whether a normalized vault-relative directory path passes `ScanConfig` lexical filters
/// (traversal segments, hidden dot-segments, and `ignored_dirs`).
pub(crate) fn is_rel_dir_eligible(rel_dir: &str, config: &ScanConfig) -> bool {
    if rel_dir.contains('\\') {
        return false;
    }
    let trimmed = rel_dir.trim_end_matches('/');
    if trimmed.is_empty() {
        return false;
    }
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg == CACHE_DIR_NAME {
            return false;
        }
        if config.skip_hidden && seg.starts_with('.') {
            return false;
        }
        if config.ignored_dirs.iter().any(|ignored| ignored == seg) {
            return false;
        }
    }
    true
}

/// Loads a single note at `rel_path` under `root` while enforcing all `ScanConfig` rules
/// (path normalization, lexical filters, symlink policy, OS hidden flags, max size, UTF-8).
///
/// Returns `Ok(None)` if the path is invalid, filtered out, or no longer exists on disk.
pub fn load_single_note(
    root: &Path,
    rel_path: &str,
    config: &ScanConfig,
) -> std::result::Result<Option<ScannedNote>, ScanWarning> {
    let Ok(norm_rel) = normalize_rel_path(Path::new(rel_path)) else {
        return Ok(None);
    };
    if !is_rel_note_eligible(&norm_rel, config) {
        return Ok(None);
    }

    let mut current = root.to_path_buf();
    let segments: Vec<&str> = norm_rel.split('/').collect();
    let Some((&file_seg, dir_segs)) = segments.split_last() else {
        return Ok(None);
    };

    for dir_seg in dir_segs {
        current.push(dir_seg);
        let Some(meta) = inspect_entry_metadata(&current, config)? else {
            return Ok(None);
        };
        if !meta.is_dir() {
            return Ok(None);
        }
    }

    current.push(file_seg);
    let Some(file_meta) = inspect_entry_metadata(&current, config)? else {
        return Ok(None);
    };
    if !file_meta.is_file() {
        return Ok(None);
    }

    read_validated_note(&current, norm_rel, &file_meta, config).map(Some)
}

fn inspect_entry_metadata(
    path: &Path,
    config: &ScanConfig,
) -> std::result::Result<Option<fs::Metadata>, ScanWarning> {
    let link_meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(ScanWarning {
                path: path.to_path_buf(),
                error: VaultError::Io {
                    path: path.to_path_buf(),
                    source: err,
                },
            });
        }
    };

    let meta = if link_meta.file_type().is_symlink() {
        if !config.follow_symlinks {
            return Ok(None);
        }
        match fs::metadata(path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(ScanWarning {
                    path: path.to_path_buf(),
                    error: VaultError::Io {
                        path: path.to_path_buf(),
                        source: err,
                    },
                });
            }
        }
    } else {
        link_meta
    };

    if config.skip_os_hidden && is_os_hidden(&meta) {
        return Ok(None);
    }

    Ok(Some(meta))
}

pub(crate) fn has_allowed_extension(path: &Path, extensions: &[String]) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    extensions
        .iter()
        .any(|allowed| ext.eq_ignore_ascii_case(allowed))
}

pub(crate) fn modified_ns(meta: &fs::Metadata) -> u64 {
    let Ok(modified) = meta.modified() else {
        return 0;
    };
    let Ok(duration) = modified.duration_since(UNIX_EPOCH) else {
        return 0;
    };
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(windows)]
pub(crate) fn is_os_hidden(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    (meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN) != 0
}

#[cfg(not(windows))]
pub(crate) fn is_os_hidden(_meta: &fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempVault {
        root: PathBuf,
    }

    impl TempVault {
        fn new(label: &str) -> std::io::Result<Self> {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("notef_test_{label}_{}_{id}", std::process::id()));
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
    fn invalid_vault_roots_return_structured_error() -> std::io::Result<()> {
        let missing = std::env::temp_dir().join("notef_definitely_missing_vault_12345");
        let err = scan_vault(&missing, &ScanConfig::default()).err();
        assert!(matches!(err, Some(VaultError::InvalidVaultRoot { .. })));

        let vault = TempVault::new("file_as_root")?;
        let file = vault.write("single.md", b"# Not a dir")?;
        let err = scan_vault(&file, &ScanConfig::default()).err();
        assert!(matches!(err, Some(VaultError::InvalidVaultRoot { .. })));
        Ok(())
    }

    #[test]
    fn scans_nested_notes_and_skips_hidden_and_non_markdown() -> std::io::Result<()> {
        let vault = TempVault::new("nested")?;
        vault.write("index.md", b"# Home")?;
        vault.write("sub/deep/note.md", b"# Deep")?;
        vault.write("sub/image.png", b"PNG")?;
        vault.write(".obsidian/app.json", b"{}")?;
        vault.write(".git/HEAD", b"ref: refs/heads/main")?;
        vault.write(".hidden.md", b"# Secret")?;
        vault.write("ignored_dir/skip.md", b"# Ignored")?;

        let config = ScanConfig {
            ignored_dirs: vec!["ignored_dir".to_string()],
            ..ScanConfig::default()
        };
        let res = scan_vault(&vault.root, &config).map_err(std::io::Error::other)?;
        let paths: Vec<&str> = res.notes.iter().map(|n| n.rel_path.as_str()).collect();
        assert_eq!(paths, vec!["index.md", "sub/deep/note.md"]);
        assert!(res.warnings.is_empty());
        Ok(())
    }

    #[test]
    fn non_utf8_and_oversized_emit_warnings_without_aborting() -> std::io::Result<()> {
        let vault = TempVault::new("warnings")?;
        vault.write("good.md", b"# Good")?;
        vault.write("bad_utf8.md", b"hi \xff\xfe")?;
        vault.write("big.md", b"0123456789abcdef")?;

        let config = ScanConfig {
            max_file_bytes: 10,
            ..ScanConfig::default()
        };
        let res = scan_vault(&vault.root, &config).map_err(std::io::Error::other)?;
        assert_eq!(res.notes.len(), 1);
        assert_eq!(res.notes[0].rel_path, "good.md");
        assert_eq!(res.warnings.len(), 2);

        let has_utf8 = res
            .warnings
            .iter()
            .any(|w| matches!(w.error, VaultError::InvalidUtf8 { valid_up_to: 3, .. }));
        let has_large = res.warnings.iter().any(|w| {
            matches!(
                w.error,
                VaultError::FileTooLarge {
                    size: 16,
                    max_bytes: 10,
                    ..
                }
            )
        });
        assert!(has_utf8);
        assert!(has_large);
        Ok(())
    }

    #[test]
    fn normalize_rel_path_handles_separators_and_rejects_traversal() {
        assert_eq!(
            normalize_rel_path(Path::new("folder\\sub\\note.md"))
                .ok()
                .as_deref(),
            Some("folder/sub/note.md")
        );
        assert_eq!(
            normalize_rel_path(Path::new("./a/b.md")).ok().as_deref(),
            Some("a/b.md")
        );
        assert!(matches!(
            normalize_rel_path(Path::new("../escape.md")),
            Err(VaultError::InvalidRelativePath { .. })
        ));
        assert!(matches!(
            normalize_rel_path(Path::new("")),
            Err(VaultError::InvalidRelativePath { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_safety_and_cycle_detection() -> std::io::Result<()> {
        use std::os::unix::fs::symlink;
        let vault = TempVault::new("symlink")?;
        vault.write("real/note.md", b"# Real")?;
        symlink(vault.root.join("real"), vault.root.join("real/loop"))?;

        let no_follow =
            scan_vault(&vault.root, &ScanConfig::default()).map_err(std::io::Error::other)?;
        assert_eq!(no_follow.notes.len(), 1);

        let follow = scan_vault(
            &vault.root,
            &ScanConfig {
                follow_symlinks: true,
                ..ScanConfig::default()
            },
        )
        .map_err(std::io::Error::other)?;
        assert_eq!(follow.notes.len(), 1);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn symlink_safety_and_cycle_detection_windows() -> std::io::Result<()> {
        use std::os::windows::fs::symlink_dir;
        let vault = TempVault::new("symlink_win")?;
        vault.write("real/note.md", b"# Real")?;
        match symlink_dir(vault.root.join("real"), vault.root.join("real/loop")) {
            Ok(()) => {
                let no_follow = scan_vault(&vault.root, &ScanConfig::default())
                    .map_err(std::io::Error::other)?;
                assert_eq!(no_follow.notes.len(), 1);

                let follow = scan_vault(
                    &vault.root,
                    &ScanConfig {
                        follow_symlinks: true,
                        ..ScanConfig::default()
                    },
                )
                .map_err(std::io::Error::other)?;
                assert_eq!(follow.notes.len(), 1);
            }
            Err(e)
                if e.raw_os_error() == Some(1314)
                    || e.kind() == std::io::ErrorKind::PermissionDenied =>
            {
                // Symlink creation privilege not granted on this Windows host; skip gracefully.
            }
            Err(e) => return Err(e),
        }
        Ok(())
    }

    #[test]
    fn empty_vault_returns_zero_notes_and_warnings() -> std::io::Result<()> {
        let vault = TempVault::new("empty")?;
        let res = scan_vault(&vault.root, &ScanConfig::default()).map_err(std::io::Error::other)?;
        assert!(res.notes.is_empty());
        assert!(res.dirs.is_empty());
        assert!(res.warnings.is_empty());
        Ok(())
    }

    #[test]
    fn scans_empty_directories_and_skips_hidden_or_ignored_dirs() -> std::io::Result<()> {
        let vault = TempVault::new("empty_dirs")?;
        fs::create_dir_all(vault.root.join("alpha/nested_empty"))?;
        fs::create_dir_all(vault.root.join("beta"))?;
        fs::create_dir_all(vault.root.join(".hidden_dir/inner"))?;
        fs::create_dir_all(vault.root.join("ignored_dir/inner"))?;
        vault.write("beta/note.md", b"# Beta")?;

        let config = ScanConfig {
            ignored_dirs: vec!["ignored_dir".to_string()],
            ..ScanConfig::default()
        };
        let res = scan_vault(&vault.root, &config).map_err(std::io::Error::other)?;
        assert_eq!(res.dirs, vec!["alpha", "alpha/nested_empty", "beta"]);
        assert_eq!(res.notes.len(), 1);
        assert!(res.warnings.is_empty());
        Ok(())
    }

    #[test]
    fn notef_cache_dir_is_always_skipped_even_when_skip_hidden_is_false() -> std::io::Result<()> {
        let vault = TempVault::new("notef_excl")?;
        vault.write(".notef/index.bin", b"NTF1")?;
        vault.write(".notef/scratch.md", b"# Should never be indexed")?;
        vault.write(".hidden_note.md", b"# Hidden Note")?;
        vault.write("sub/visible.md", b"# Visible")?;

        let config = ScanConfig {
            skip_hidden: false,
            skip_os_hidden: false,
            ..ScanConfig::default()
        };

        let full = scan_vault(&vault.root, &config).map_err(std::io::Error::other)?;
        let full_paths: Vec<&str> = full.notes.iter().map(|n| n.rel_path.as_str()).collect();
        assert_eq!(full_paths, vec![".hidden_note.md", "sub/visible.md"]);
        assert!(!full.dirs.iter().any(|d| d == ".notef"));

        let meta = scan_vault_metadata(&vault.root, &config).map_err(std::io::Error::other)?;
        let meta_paths: Vec<&str> = meta.notes.iter().map(|n| n.rel_path.as_str()).collect();
        assert_eq!(meta_paths, vec![".hidden_note.md", "sub/visible.md"]);
        assert_eq!(meta.dirs, full.dirs);
        assert_eq!(meta.notes[0].file_size, b"# Hidden Note".len() as u64);
        assert_eq!(meta.notes[1].file_size, b"# Visible".len() as u64);

        assert!(!is_rel_note_eligible(".notef/scratch.md", &config));
        assert!(!is_rel_dir_eligible(".notef", &config));
        assert!(is_rel_note_eligible(".hidden_note.md", &config));
        Ok(())
    }
}
