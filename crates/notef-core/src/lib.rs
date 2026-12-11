#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Pure-Rust local-first Markdown knowledge vault engine for NoteF.
//!
//! Provides:
//! - [`error`]: Structured, zero-panic error and scan warning types.
//! - [`scanner`]: Fast iterative vault directory traversal and UTF-8 loading.
//! - [`parser`]: Single-pass, zero-copy slice-based Markdown/frontmatter/wikilink/tag parser.
//! - [`index`]: Dense-ID in-memory bidirectional backlink graph and incremental note index.
//! - [`search`]: Sub-millisecond incremental full-text and fuzzy search index.
//! - [`watcher`]: Non-blocking, debounced incremental filesystem watcher.

pub mod error;
pub mod index;
pub mod parser;
pub mod scanner;
pub mod search;
pub mod watcher;

pub use error::{Result, ScanWarning, VaultError};
pub use index::{
    BacklinkRef, NoteId, NoteIndex, NoteRecord, OwnedHeading, OwnedWikiLink, RemovedNote,
    UpsertOutcome,
};
pub use parser::{
    parse_markdown, Frontmatter, FrontmatterEntry, FrontmatterValue, Heading, ParsedNote, Tag,
    WikiLink,
};
pub use scanner::{normalize_rel_path, scan_vault, ScanConfig, ScanResult, ScannedNote};
pub use search::{SearchHit, SearchHitKind, SearchIndex, SearchMode, SearchQuery, SearchResponse};
pub use watcher::{
    apply_vault_events, coalesce_events, RawWatchEvent, SyncReport, VaultEvent, VaultEventKind,
    VaultWatcher, WatchConfig,
};
