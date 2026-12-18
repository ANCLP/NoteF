#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Pure-Rust local-first Markdown knowledge vault engine for NoteF.
//!
//! Provides:
//! - [`error`]: Structured, zero-panic error and scan warning types.
//! - [`cache`]: Versioned, checksummed `NTF1` binary metadata cache codec.
//! - [`scanner`]: Fast iterative vault directory traversal and UTF-8 loading.
//! - [`parser`]: Single-pass, zero-copy slice-based Markdown/frontmatter/wikilink/tag parser.
//! - [`index`]: Dense-ID in-memory bidirectional backlink graph and incremental note index.
//! - [`mentions`]: Zero-copy unlinked prose mention scanner and safe `[[wikilink]]` converter.
//! - [`query`]: Zero-panic `notef-query` parser, evaluator, and fenced block extractor.
//! - [`search`]: Sub-millisecond incremental full-text and fuzzy search index.
//! - [`table`]: Single-pass GFM Markdown table parser, formatter, CSV/TSV importer, and cell navigation.
//! - [`watcher`]: Non-blocking, debounced incremental filesystem watcher.

pub mod cache;
pub mod error;
pub mod index;
pub mod mentions;
pub mod parser;
pub mod query;
pub mod scanner;
pub mod search;
pub mod table;
pub mod watcher;

pub use cache::{load_vault_cache, save_vault_cache, CachedNoteEntry, VaultCache};
pub use error::{Result, ScanWarning, VaultError};
pub use index::{
    BacklinkRef, NoteId, NoteIndex, NoteRecord, OwnedHeading, OwnedWikiLink, RemovedNote,
    UpsertOutcome,
};
pub use mentions::{
    convert_unlinked_mention, find_unlinked_mentions, rewrite_wikilinks_for_rename, UnlinkedMention,
};
pub use parser::{
    parse_markdown, Frontmatter, FrontmatterEntry, FrontmatterValue, Heading, ParsedNote, Tag,
    WikiLink,
};
pub use query::{
    evaluate_query, extract_notef_query_blocks, parse_query, ParsedQuery, QueryBlockSpan,
    QueryError, QueryExpr, QueryPredicate, QueryResult, QueryResultRow, QueryView, SortField,
    SortOrder,
};
pub use scanner::{
    load_single_note, normalize_rel_path, scan_vault, scan_vault_metadata, MetadataScanResult,
    ScanConfig, ScanResult, ScannedNote, ScannedNoteMeta,
};
pub use search::{SearchHit, SearchHitKind, SearchIndex, SearchMode, SearchQuery, SearchResponse};
pub use table::{
    format_table, parse_delimited_to_table, parse_tables, table_at_line, table_cell_navigation,
    ColumnAlign, MarkdownTable, TableTabResult,
};
pub use watcher::{
    apply_vault_events, coalesce_events, RawWatchEvent, SyncReport, VaultEvent, VaultEventKind,
    VaultWatcher, WatchConfig,
};
