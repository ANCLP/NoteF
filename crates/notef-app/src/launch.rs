//! Native desktop launch-target resolution and last-vault persistence.

use std::fs;
use std::path::{Path, PathBuf};

/// Resolved startup target for the NoteF desktop application.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LaunchTarget {
    /// Vault directory to open on startup, if available.
    pub vault_root: Option<PathBuf>,
    /// Optional vault-relative path of a note to focus once the vault loads.
    pub initial_note_rel_path: Option<String>,
}

/// Resolves a CLI / OS file-open argument against an optional previously opened vault.
///
/// - If `arg` is a directory, opens it directly as the vault root.
/// - If `arg` is a file inside `last_vault`, opens `last_vault` and focuses that note.
/// - If `arg` is any other file, opens its parent directory as the vault and focuses that file.
/// - If `arg` is `None` (or does not exist), falls back to `last_vault` if it is still a directory.
#[must_use]
pub fn resolve_launch_target(arg: Option<&Path>, last_vault: Option<PathBuf>) -> LaunchTarget {
    let valid_last_vault = last_vault.filter(|p| p.is_dir());

    if let Some(raw_path) = arg {
        if raw_path.is_dir() {
            let root = fs::canonicalize(raw_path).unwrap_or_else(|_| raw_path.to_path_buf());
            return LaunchTarget {
                vault_root: Some(root),
                initial_note_rel_path: None,
            };
        }

        if raw_path.is_file() {
            let file_path = fs::canonicalize(raw_path).unwrap_or_else(|_| raw_path.to_path_buf());
            if let Some(ref vault) = valid_last_vault {
                let vault_canon = fs::canonicalize(vault).unwrap_or_else(|_| vault.clone());
                if let Ok(rel) = file_path.strip_prefix(&vault_canon) {
                    if let Some(rel_str) = normalize_rel_components(rel) {
                        return LaunchTarget {
                            vault_root: Some(vault_canon),
                            initial_note_rel_path: Some(rel_str),
                        };
                    }
                }
            }

            if let Some(parent) = file_path.parent() {
                let root = if parent.as_os_str().is_empty() {
                    PathBuf::from(".")
                } else {
                    parent.to_path_buf()
                };
                let rel = file_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_string);
                return LaunchTarget {
                    vault_root: Some(root),
                    initial_note_rel_path: rel,
                };
            }
        }
    }

    LaunchTarget {
        vault_root: valid_last_vault,
        initial_note_rel_path: None,
    }
}

fn normalize_rel_components(rel: &Path) -> Option<String> {
    let parts: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => s.to_str().map(str::to_string),
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Returns the OS-appropriate config file path used to store the last opened vault.
#[must_use]
pub fn last_vault_config_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(|dir| PathBuf::from(dir).join("NoteF").join("last_vault.txt"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("in.utiloom.notef")
                .join("last_vault.txt")
        })
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
            .map(|dir| dir.join("notef").join("last_vault.txt"))
    }
}

/// Loads the last opened vault directory from the user's OS config file, if still valid.
#[must_use]
pub fn load_last_vault() -> Option<PathBuf> {
    let path = last_vault_config_path()?;
    load_last_vault_from(&path)
}

/// Persists the active vault directory to the user's OS config file (best-effort).
pub fn save_last_vault(vault_root: &Path) {
    if let Some(path) = last_vault_config_path() {
        save_last_vault_to(&path, vault_root);
    }
}

fn load_last_vault_from(config_file: &Path) -> Option<PathBuf> {
    let content = fs::read_to_string(config_file).ok()?;
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = PathBuf::from(trimmed);
    if candidate.is_dir() {
        Some(candidate)
    } else {
        None
    }
}

fn save_last_vault_to(config_file: &Path, vault_root: &Path) {
    let Some(parent) = config_file.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let resolved = fs::canonicalize(vault_root).unwrap_or_else(|_| vault_root.to_path_buf());
    let _ = fs::write(config_file, resolved.to_string_lossy().as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "notef_launch_{label}_{}_{nanos}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn resolve_directory_arg_overrides_last_vault() {
        let dir_a = make_temp_dir("dir_a");
        let dir_b = make_temp_dir("dir_b");

        let target = resolve_launch_target(Some(&dir_a), Some(dir_b.clone()));
        assert_eq!(
            target.vault_root,
            Some(fs::canonicalize(&dir_a).unwrap_or_else(|_| dir_a.clone()))
        );
        assert_eq!(target.initial_note_rel_path, None);

        let _ = fs::remove_dir_all(&dir_a);
        let _ = fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn resolve_file_inside_last_vault_keeps_vault_and_rel_path() {
        let vault = make_temp_dir("vault_file");
        let sub = vault.join("projects");
        let _ = fs::create_dir_all(&sub);
        let note = sub.join("alpha.md");
        let _ = fs::write(&note, "# Alpha\n");

        let target = resolve_launch_target(Some(&note), Some(vault.clone()));
        assert_eq!(
            target.vault_root,
            Some(fs::canonicalize(&vault).unwrap_or_else(|_| vault.clone()))
        );
        assert_eq!(
            target.initial_note_rel_path.as_deref(),
            Some("projects/alpha.md")
        );

        let _ = fs::remove_dir_all(&vault);
    }

    #[test]
    fn resolve_standalone_file_opens_parent_dir_and_filename() {
        let dir = make_temp_dir("standalone");
        let note = dir.join("scratch.md");
        let _ = fs::write(&note, "# Scratch\n");

        let target = resolve_launch_target(Some(&note), None);
        assert_eq!(
            target.vault_root,
            Some(fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone()))
        );
        assert_eq!(target.initial_note_rel_path.as_deref(), Some("scratch.md"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_missing_arg_falls_back_to_existing_last_vault() {
        let vault = make_temp_dir("fallback");
        let missing = vault.join("does-not-exist.md");

        let target = resolve_launch_target(Some(&missing), Some(vault.clone()));
        assert_eq!(target.vault_root, Some(vault.clone()));
        assert_eq!(target.initial_note_rel_path, None);

        let _ = fs::remove_dir_all(&vault);
    }

    #[test]
    fn save_and_load_last_vault_roundtrip_and_missing_dir_returns_none() {
        let root = make_temp_dir("persist");
        let cfg = root.join("nested").join("last_vault.txt");
        let vault = root.join("my_vault");
        let _ = fs::create_dir_all(&vault);

        save_last_vault_to(&cfg, &vault);
        let loaded = load_last_vault_from(&cfg);
        assert_eq!(
            loaded,
            Some(fs::canonicalize(&vault).unwrap_or_else(|_| vault.clone()))
        );

        let _ = fs::remove_dir_all(&vault);
        assert_eq!(load_last_vault_from(&cfg), None);

        let _ = fs::remove_dir_all(&root);
    }
}
