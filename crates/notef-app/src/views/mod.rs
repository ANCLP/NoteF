//! UI views and shared lightweight presentation state for NoteF.

pub mod editor;
pub mod graph;
pub mod mcp_config;
pub mod quick_switcher;
pub mod table_editor;
pub mod workspace;

use std::ops::Range;
use std::path::PathBuf;

use notef_core::{
    MarkdownTable, NoteId, OwnedHeading, SearchMode, SearchResponse, UnlinkedMention,
};

use crate::export::ExportFormat;
use crate::worker::{BacklinkPreview, EvaluatedQueryBlock};

/// Active center pane mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CenterMode {
    /// Markdown note editor / reader.
    #[default]
    Editor,
    /// Interactive Knowledge Graph canvas.
    Graph,
}

/// Content rendered inside the secondary (right) Split Research Pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SplitContent {
    /// Split pane is closed.
    #[default]
    None,
    /// Split pane renders the open tab at index `usize`.
    Note(usize),
    /// Split pane renders a live Knowledge Graph synchronized with the vault.
    Graph,
}

/// Which workspace pane currently owns keyboard, toolbar, and inspector focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusedPane {
    /// Left / primary editor pane.
    #[default]
    Primary,
    /// Right / secondary split research pane.
    Secondary,
}

/// Cached `LayoutJob` for a note buffer to avoid re-tokenizing unchanged frames.
#[derive(Debug, Clone)]
pub struct EditorLayoutCache {
    /// FNV-1a content hash of the buffer when the job was built.
    pub content_hash: u64,
    /// Quantized wrap width bucket (`(wrap_width / 8.0).round() as i32`).
    pub wrap_width_bucket: i32,
    /// Currently hovered wikilink target (if any).
    pub hovered_link: Option<String>,
    /// Number of notes in `VaultSnapshot` (invalidates unresolved-link colors on note creation).
    pub vault_note_count: usize,
    /// Memoized egui layout job.
    pub job: egui::text::LayoutJob,
}

/// An open editor tab backed by an in-memory UTF-8 buffer.
#[derive(Debug, Clone)]
pub struct OpenTab {
    /// Note ID in `NoteIndex`.
    pub note_id: NoteId,
    /// Vault-relative path.
    pub rel_path: String,
    /// Display title.
    pub title: String,
    /// Live editable Markdown text buffer.
    pub buffer: String,
    /// Content hash at last load or save.
    pub saved_hash: u64,
    /// Whether `buffer` has unsaved edits.
    pub dirty: bool,
    /// Toggle between Reading View and Live Edit View.
    pub reading_mode: bool,
    /// Collapsible YAML frontmatter properties strip state.
    pub frontmatter_expanded: bool,
    /// Headings parsed from the note.
    pub headings: Vec<OwnedHeading>,
    /// Combined tags.
    pub tags: Vec<String>,
    /// Frontmatter key-value pairs.
    pub frontmatter_entries: Vec<(String, Vec<String>)>,
    /// Incoming backlink previews.
    pub backlinks: Vec<BacklinkPreview>,
    /// Unlinked prose mentions of this note found across the vault.
    pub unlinked_mentions: Vec<UnlinkedMention>,
    /// Pre-evaluated `notef-query` blocks for Reading View.
    pub query_blocks: Vec<EvaluatedQueryBlock>,
    /// Monotonic request ID for the latest in-flight query block evaluation.
    pub query_request_id: u64,
    /// Pending 1-based line scroll target from Outline / Backlinks.
    pub scroll_to_line: Option<u32>,
    /// Latest live editor cursor character index (`CCursor`).
    pub cursor_char_idx: usize,
    /// Memoized syntax-highlighted `LayoutJob`.
    pub layout_cache: Option<EditorLayoutCache>,
}

/// State for the `Ctrl+K` Quick Switcher modal.
#[derive(Debug, Clone, Default)]
pub struct QuickSwitcherState {
    /// Whether the modal is currently visible.
    pub is_open: bool,
    /// Current query input string.
    pub query: String,
    /// Active filter mode (`All`, `Notes`, `Headings`, `#Tags`).
    pub mode: SearchMode,
    /// Keyboard-highlighted row index.
    pub selected_idx: usize,
    /// Monotonic request counter to discard stale worker responses.
    pub request_id: u64,
    /// Latest ranked search response from `VaultWorker`.
    pub response: SearchResponse,
    /// Focus the text input on the next frame after opening.
    pub focus_input: bool,
}

/// State for the inline "New Note" modal/bar.
#[derive(Debug, Clone, Default)]
pub struct NewNotePromptState {
    /// Whether the prompt is visible.
    pub is_open: bool,
    /// Proposed vault-relative path (e.g. `notes/idea.md`).
    pub path_input: String,
    /// Request input focus on open.
    pub focus_input: bool,
}

/// Target entity for an inline rename in the Vault Explorer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameTarget {
    /// Renaming a Markdown note.
    Note {
        /// Target note ID.
        note_id: NoteId,
        /// Original vault-relative path.
        old_rel_path: String,
    },
    /// Renaming a folder.
    Folder {
        /// Original vault-relative folder path.
        old_rel_path: String,
    },
}

/// Active inline rename state inside the Vault Explorer tree.
#[derive(Debug, Clone)]
pub struct InlineRenameState {
    /// Note or folder being renamed.
    pub target: RenameTarget,
    /// Editable name/path buffer.
    pub input: String,
    /// Whether to rewrite incoming `[[wikilinks]]` when renaming a note.
    pub update_backlinks: bool,
    /// Request `TextEdit` focus on the next frame.
    pub focus_input: bool,
}

/// Target entity for the destructive delete confirmation modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteTarget {
    /// Deleting a single Markdown note.
    Note {
        /// Target note ID.
        note_id: NoteId,
        /// Vault-relative path.
        rel_path: String,
        /// Number of incoming backlinks that will become unresolved.
        backlink_count: usize,
    },
    /// Recursively deleting a folder and all notes inside it.
    Folder {
        /// Vault-relative folder path.
        rel_path: String,
        /// Number of indexed notes contained inside this folder subtree.
        note_count: usize,
        /// Total incoming backlinks pointing to notes inside this folder.
        backlink_count: usize,
    },
}

/// State for the Delete Confirmation modal.
#[derive(Debug, Clone, Default)]
pub struct DeletePromptState {
    /// Whether the modal is currently open.
    pub is_open: bool,
    /// Entity pending deletion.
    pub target: Option<DeleteTarget>,
}

/// State for the "New Folder" modal.
#[derive(Debug, Clone, Default)]
pub struct NewFolderPromptState {
    /// Whether the modal is currently open.
    pub is_open: bool,
    /// Proposed vault-relative folder path.
    pub path_input: String,
    /// Request input focus on open.
    pub focus_input: bool,
}

/// State for the Note Export modal.
#[derive(Debug, Clone, Default)]
pub struct ExportModalState {
    /// Whether the modal is currently open.
    pub is_open: bool,
    /// Target note ID to export.
    pub note_id: Option<NoteId>,
    /// Note display title.
    pub note_title: String,
    /// Note file stem for default export filenames.
    pub note_stem: String,
    /// Selected export format.
    pub format: ExportFormat,
}

/// High-level actions emitted by views and processed by `NoteFApp`.
#[derive(Debug, Clone)]
pub enum UiAction {
    /// Open a note by ID in the active tab, a new tab, or the split pane.
    OpenNote {
        /// Target note ID.
        note_id: NoteId,
        /// Open in a separate tab when `true`.
        new_tab: bool,
        /// Open in the secondary split pane when `true`.
        open_in_split: bool,
        /// Optional 1-based line to jump to.
        line: Option<u32>,
    },
    /// Resolve a `[[wikilink]]` target or create the note if unresolved.
    OpenOrCreateTarget {
        /// Raw wikilink target string.
        raw_target: String,
        /// Open in a new tab when `true`.
        new_tab: bool,
        /// Open in the secondary split pane when `true`.
        open_in_split: bool,
    },
    /// Switch active editor tab by index.
    SelectTab(usize),
    /// Close editor tab by index.
    CloseTab(usize),
    /// Save the currently active tab to disk.
    SaveActiveNote,
    /// Open the New Note prompt.
    OpenNewNotePrompt,
    /// Submit creation of a new note at `rel_path`.
    CreateNote {
        /// Vault-relative path.
        rel_path: String,
    },
    /// Open an OS folder picker to select a vault.
    OpenVaultDialog,
    /// Create and open a starter demo vault.
    CreateDemoVault,
    /// Toggle left Vault Explorer sidebar visibility.
    ToggleSidebar,
    /// Toggle right Outline & Linked Mentions inspector visibility.
    ToggleInspector,
    /// Switch between Editor and Knowledge Graph views.
    SetCenterMode(CenterMode),
    /// Open the Quick Switcher modal.
    OpenQuickSwitcher,
    /// Close the Quick Switcher modal.
    CloseQuickSwitcher,
    /// Dispatch an updated search query to `VaultWorker`.
    TriggerSearch,
    /// Rebuild the Knowledge Graph on the worker thread.
    RebuildGraph,
    /// Scroll the active note to a 1-based line number.
    JumpToLine(u32),
    /// Dismiss the status/error banner.
    DismissBanner,
    /// Open the New Note prompt pre-filled with a folder prefix.
    OpenNewNotePromptInFolder {
        /// Folder path prefix.
        folder_rel_path: String,
    },
    /// Open the New Folder prompt, optionally scoped under `parent_folder`.
    OpenNewFolderPrompt {
        /// Optional parent folder prefix.
        parent_folder: Option<String>,
    },
    /// Submit creation of a new folder at `rel_path`.
    CreateFolder {
        /// Vault-relative directory path.
        rel_path: String,
    },
    /// Submit a note rename/move.
    RenameNote {
        /// Target note ID.
        note_id: NoteId,
        /// Destination vault-relative path.
        new_rel_path: String,
        /// Whether to rewrite incoming wikilinks.
        update_backlinks: bool,
    },
    /// Submit a folder rename/move.
    RenameFolder {
        /// Current vault-relative folder path.
        old_rel_path: String,
        /// Destination vault-relative folder path.
        new_rel_path: String,
    },
    /// Open the delete confirmation modal for a note.
    PromptDeleteNote {
        /// Target note ID.
        note_id: NoteId,
    },
    /// Open the delete confirmation modal for a folder.
    PromptDeleteFolder {
        /// Target vault-relative folder path.
        rel_path: String,
    },
    /// Confirm and execute deletion of a note.
    DeleteNote {
        /// Target note ID.
        note_id: NoteId,
    },
    /// Confirm and execute recursive deletion of a folder.
    DeleteFolder {
        /// Vault-relative folder path.
        rel_path: String,
    },
    /// Duplicate a note in the same folder.
    DuplicateNote {
        /// Source note ID.
        note_id: NoteId,
    },
    /// Open the Export modal for `note_id`.
    OpenExportModal {
        /// Target note ID.
        note_id: NoteId,
    },
    /// Execute a note export to `dest_path`.
    SubmitExport {
        /// Target note ID.
        note_id: NoteId,
        /// Export format.
        format: ExportFormat,
        /// Destination file path.
        dest_path: PathBuf,
    },
    /// Reveal a vault-relative note or folder in the OS file explorer.
    RevealInFileExplorer {
        /// Vault-relative path.
        rel_path: String,
    },
    /// Begin inline rename in the Vault Explorer for the active note.
    StartInlineRenameActiveNote,
    /// Toggle Reading / Edit mode on the active note tab.
    ToggleReadingMode,
    /// Convert an unlinked prose mention into a `[[wikilink]]` on disk.
    LinkUnlinkedMention {
        /// Source note ID containing the prose mention.
        source_note_id: NoteId,
        /// Target note ID being linked to.
        target_note_id: NoteId,
        /// Exact UTF-8 byte range in the source note.
        byte_range: Range<usize>,
        /// Expected matched text at `byte_range`.
        matched_text: String,
    },
    /// Toggle the Split Research Pane on or off.
    ToggleSplitPane,
    /// Close the Split Research Pane without discarding open tabs or unsaved edits.
    CloseSplitPane,
    /// Move focus to the Primary or Secondary pane.
    FocusPane(FocusedPane),
    /// Open the Visual Table Builder modal for a new or existing table.
    OpenTableBuilder {
        /// Target note ID.
        note_id: NoteId,
        /// Existing table to edit (or `None` to create a blank 3x3 table).
        existing_table: Option<MarkdownTable>,
        /// UTF-8 byte offset where a new table should be inserted.
        insert_byte_offset: usize,
    },
    /// Apply a formatted GFM Markdown table edit or insertion into a note buffer.
    ApplyTableEdit {
        /// Target note ID.
        note_id: NoteId,
        /// Formatted GFM Markdown table string.
        formatted_markdown: String,
        /// Existing byte range to replace (if editing), or `None` for insertion.
        replace_byte_range: Option<Range<usize>>,
        /// UTF-8 byte offset for insertion when `replace_byte_range` is `None`.
        insert_byte_offset: usize,
    },
    /// Open the Multi-Agent MCP Server Setup modal.
    OpenMcpConfig,
}
