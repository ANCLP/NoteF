//! Structured error and non-fatal scan warning types for NoteF vaults.

use std::path::PathBuf;
use thiserror::Error;

/// Crate-wide result alias using [`VaultError`].
pub type Result<T> = std::result::Result<T, VaultError>;

/// Errors returned when validating or reading a NoteF vault.
#[derive(Debug, Error)]
pub enum VaultError {
    /// The configured vault root is missing, not a directory, or unreadable.
    #[error("invalid vault root `{path}`: {reason}")]
    InvalidVaultRoot {
        /// Path provided as the vault root.
        path: PathBuf,
        /// Human-readable explanation of why the root is invalid.
        reason: String,
    },

    /// An I/O operation failed while inspecting or reading a vault entry.
    #[error("I/O error at `{path}`: {source}")]
    Io {
        /// Path associated with the I/O failure.
        path: PathBuf,
        /// Underlying OS I/O error.
        #[source]
        source: std::io::Error,
    },

    /// A note file contained invalid UTF-8 bytes.
    #[error("invalid UTF-8 in `{path}` at byte offset {valid_up_to}")]
    InvalidUtf8 {
        /// Path of the offending file.
        path: PathBuf,
        /// Byte index up to which the file was valid UTF-8.
        valid_up_to: usize,
    },

    /// A note file exceeded the configured maximum byte limit.
    #[error("file `{path}` is too large ({size} bytes; max {max_bytes} bytes)")]
    FileTooLarge {
        /// Path of the oversized file.
        path: PathBuf,
        /// Actual file size in bytes.
        size: u64,
        /// Maximum permitted file size in bytes.
        max_bytes: u64,
    },

    /// A path could not be normalized into a safe vault-relative UTF-8 path.
    #[error("invalid vault-relative path `{path}`")]
    InvalidRelativePath {
        /// Path that failed normalization.
        path: PathBuf,
    },

    /// A filesystem watcher failed to initialize or encountered a runtime error.
    #[error("filesystem watcher error: {reason}")]
    Watcher {
        /// Human-readable description of the watcher failure.
        reason: String,
    },

    /// A binary vault cache file could not be read, validated, or persisted.
    #[error("vault cache error at `{path}`: {reason}")]
    Cache {
        /// Path of the cache file.
        path: PathBuf,
        /// Human-readable explanation of the cache failure.
        reason: String,
    },
}

/// Non-fatal per-file or per-directory issue encountered during a vault scan.
#[derive(Debug)]
pub struct ScanWarning {
    /// Path where the warning occurred.
    pub path: PathBuf,
    /// Structured error describing what went wrong.
    pub error: VaultError,
}
