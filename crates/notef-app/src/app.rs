//! Top-level `eframe::App` state machine and non-blocking event orchestration.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use egui::{
    CentralPanel, Context, CursorIcon, FontFamily, FontId, Frame, Id, Key, Margin, Modifiers,
    Panel, Pos2, Rect, Sense, Stroke, Ui, UiBuilder, Vec2,
};
use notef_core::extract_notef_query_blocks;
use notef_core::index::fnv1a_64;
use notef_core::{parse_markdown, NoteId};

use crate::graph_sim::{GraphConfig, GraphSimulation};
use crate::launch::{save_last_vault, LaunchTarget};
use crate::theme::{
    self, ACCENT_LINK, ACCENT_WARN, BG_CANVAS, BG_ELEVATED, BG_PANEL, BORDER_FOCUS,
    BORDER_HAIRLINE, FONT_CHROME_SIZE, FONT_MONO_SIZE, ICON_RAIL_WIDTH, INSPECTOR_WIDTH,
    RADIUS_FOUR, SIDEBAR_WIDTH, SPACE_SM, STATUS_BAR_HEIGHT, TAB_BAR_HEIGHT, TEXT_MUTED,
    TEXT_PRIMARY, TEXT_SECONDARY,
};
use crate::views::editor::render_editor_pane;
use crate::views::graph::render_graph_view;
use crate::views::mcp_config::{render_mcp_config_modal, McpConfigState};
use crate::views::quick_switcher::render_quick_switcher;
use crate::views::table_editor::{render_table_editor_modal, TableEditorState};
use crate::views::workspace::{
    render_banner, render_delete_confirm_modal, render_export_modal, render_icon_rail,
    render_inspector_panel, render_new_folder_modal, render_new_note_modal, render_status_bar,
    render_tab_strip, render_vault_explorer, render_welcome_view, ExplorerState,
};
use crate::views::{
    CenterMode, DeletePromptState, DeleteTarget, ExportModalState, FocusedPane, InlineRenameState,
    NewFolderPromptState, NewNotePromptState, OpenTab, QuickSwitcherState, RenameTarget,
    SplitContent, UiAction,
};
use crate::worker::{NoteDetail, VaultSnapshot, VaultWorkerHandle, WorkerCommand, WorkerEvent};

const MAX_EVENTS_PER_FRAME: usize = 64;
const SAVE_COALESCE_WINDOW: Duration = Duration::from_millis(120);
const SPLIT_HEADER_HEIGHT: f32 = 28.0;

/// Main NoteF desktop application state implementing [`eframe::App`].
pub struct NoteFApp {
    worker: VaultWorkerHandle,
    vault: Option<VaultSnapshot>,
    tabs: Vec<OpenTab>,
    active_tab: usize,
    center_mode: CenterMode,
    split_content: SplitContent,
    focused_pane: FocusedPane,
    split_ratio: f32,
    sidebar_open: bool,
    inspector_open: bool,
    unlinked_mentions_expanded: bool,
    explorer: ExplorerState,
    quick_switcher: QuickSwitcherState,
    new_note_prompt: NewNotePromptState,
    new_folder_prompt: NewFolderPromptState,
    delete_prompt: DeletePromptState,
    export_modal: ExportModalState,
    table_editor: TableEditorState,
    mcp_config: McpConfigState,
    graph_config: GraphConfig,
    graph_sim: GraphSimulation,
    banner: Option<(bool, String)>,
    last_save_dispatch: Option<(NoteId, u64, Instant)>,
    pending_scroll_line: Option<(NoteId, u32)>,
    pending_initial_note: Option<String>,
    persist_last_vault: bool,
    query_request_id: u64,
}

impl NoteFApp {
    /// Initializes the theme, spawns `notef-vault-worker`, and optionally opens `initial_vault`.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_vault: Option<PathBuf>,
    ) -> Result<Self, String> {
        Self::with_launch(
            cc,
            LaunchTarget {
                vault_root: initial_vault,
                initial_note_rel_path: None,
            },
        )
    }

    /// Initializes the theme, spawns `notef-vault-worker`, and applies a resolved [`LaunchTarget`].
    pub fn with_launch(
        cc: &eframe::CreationContext<'_>,
        launch: LaunchTarget,
    ) -> Result<Self, String> {
        theme::apply_theme(&cc.egui_ctx);
        let worker = VaultWorkerHandle::spawn(Some(cc.egui_ctx.clone()))
            .map_err(|e| format!("failed to spawn vault worker: {e}"))?;

        if let Some(path) = launch.vault_root {
            let _ = worker.send(WorkerCommand::OpenVault(path));
        }

        Ok(Self {
            worker,
            vault: None,
            tabs: Vec::new(),
            active_tab: 0,
            center_mode: CenterMode::Editor,
            split_content: SplitContent::None,
            focused_pane: FocusedPane::Primary,
            split_ratio: 0.5,
            sidebar_open: true,
            inspector_open: true,
            unlinked_mentions_expanded: true,
            explorer: ExplorerState::default(),
            quick_switcher: QuickSwitcherState::default(),
            new_note_prompt: NewNotePromptState::default(),
            new_folder_prompt: NewFolderPromptState::default(),
            delete_prompt: DeletePromptState::default(),
            export_modal: ExportModalState::default(),
            table_editor: TableEditorState::default(),
            mcp_config: McpConfigState::default(),
            graph_config: GraphConfig::default(),
            graph_sim: GraphSimulation::default(),
            banner: None,
            last_save_dispatch: None,
            pending_scroll_line: None,
            pending_initial_note: launch.initial_note_rel_path,
            persist_last_vault: cfg!(not(test)),
            query_request_id: 0,
        })
    }

    fn drain_worker_events(&mut self) {
        for _ in 0..MAX_EVENTS_PER_FRAME {
            let Some(evt) = self.worker.try_recv() else {
                break;
            };
            self.apply_worker_event(evt);
        }
    }

    fn apply_worker_event(&mut self, evt: WorkerEvent) {
        match evt {
            WorkerEvent::VaultLoaded {
                snapshot,
                first_note,
                warnings,
            } => {
                if self.persist_last_vault {
                    save_last_vault(&snapshot.vault_root);
                }
                let target_rel_path = self.pending_initial_note.take();
                let target_note_id = target_rel_path.as_ref().and_then(|rel| {
                    snapshot
                        .notes
                        .iter()
                        .find(|n| n.rel_path == *rel)
                        .map(|n| n.id)
                });
                self.vault = Some(snapshot);
                self.tabs.clear();
                self.active_tab = 0;
                self.center_mode = CenterMode::Editor;
                self.split_content = SplitContent::None;
                self.focused_pane = FocusedPane::Primary;
                self.graph_sim = GraphSimulation::default();
                if let Some(detail) = first_note {
                    self.open_detail_in_tab(*detail, true, false, None);
                }
                if let Some(note_id) = target_note_id {
                    let already_open = self.tabs.iter().any(|tab| tab.note_id == note_id);
                    if !already_open {
                        let _ = self.worker.send(WorkerCommand::LoadNote {
                            note_id,
                            open_in_new_tab: false,
                            open_in_split: false,
                        });
                    }
                }
                if !warnings.is_empty() {
                    self.banner = Some((
                        false,
                        format!(
                            "Vault opened with {} warning(s): {}",
                            warnings.len(),
                            warnings[0]
                        ),
                    ));
                } else {
                    self.banner = None;
                }
            }
            WorkerEvent::VaultUpdated {
                snapshot,
                updated_details,
            } => {
                for tab in &mut self.tabs {
                    if let Some(summary) =
                        snapshot.notes.iter().find(|n| n.rel_path == tab.rel_path)
                    {
                        tab.note_id = summary.id;
                    }
                }
                if let Some(InlineRenameState {
                    target:
                        RenameTarget::Note {
                            note_id,
                            old_rel_path,
                        },
                    ..
                }) = &mut self.explorer.inline_rename
                {
                    if let Some(summary) =
                        snapshot.notes.iter().find(|n| n.rel_path == *old_rel_path)
                    {
                        *note_id = summary.id;
                    }
                }
                self.vault = Some(snapshot);
                let mut refreshed_ids = Vec::with_capacity(updated_details.len());
                for detail in updated_details {
                    refreshed_ids.push(detail.id);
                    self.refresh_tab_from_detail(detail);
                }
                let other_ids: Vec<NoteId> = self
                    .tabs
                    .iter()
                    .filter(|t| !refreshed_ids.contains(&t.note_id))
                    .map(|t| t.note_id)
                    .collect();
                for id in other_ids {
                    let _ = self
                        .worker
                        .send(WorkerCommand::RefreshNoteDetail { note_id: id });
                }
                let tabs_to_eval: Vec<(NoteId, String)> = self
                    .tabs
                    .iter()
                    .filter(|t| tab_has_query_blocks(t))
                    .map(|t| (t.note_id, t.buffer.clone()))
                    .collect();
                for (note_id, content) in tabs_to_eval {
                    self.dispatch_evaluate_query_blocks(note_id, content);
                }
                if self.center_mode == CenterMode::Graph
                    || self.split_content == SplitContent::Graph
                {
                    self.dispatch_build_graph();
                }
            }
            WorkerEvent::NoteLoaded {
                detail,
                open_in_new_tab,
                open_in_split,
            } => {
                let scroll_line = self.pending_scroll_line.take().and_then(|(id, line)| {
                    if id == detail.id {
                        Some(line)
                    } else {
                        None
                    }
                });
                self.open_detail_in_tab(detail, open_in_new_tab, open_in_split, scroll_line);
            }
            WorkerEvent::NoteDetailRefreshed(detail) => {
                self.refresh_tab_from_detail(detail);
            }
            WorkerEvent::NoteSaved { detail, .. } => {
                for tab in &mut self.tabs {
                    if tab.note_id == detail.id {
                        tab.saved_hash = detail.content_hash;
                        tab.dirty = fnv1a_64(tab.buffer.as_bytes()) != tab.saved_hash;
                        tab.headings = detail.headings.clone();
                        tab.tags = detail.tags.clone();
                        tab.frontmatter_entries = detail.frontmatter_entries.clone();
                        tab.backlinks = detail.backlinks.clone();
                        tab.unlinked_mentions = detail.unlinked_mentions.clone();
                        tab.query_blocks = detail.query_blocks.clone();
                        tab.title = detail.title.clone();
                    }
                }
                let other_ids: Vec<NoteId> = self
                    .tabs
                    .iter()
                    .filter(|t| t.note_id != detail.id)
                    .map(|t| t.note_id)
                    .collect();
                for id in other_ids {
                    let _ = self
                        .worker
                        .send(WorkerCommand::RefreshNoteDetail { note_id: id });
                }
            }
            WorkerEvent::SearchResults {
                request_id,
                response,
            } => {
                if request_id == self.quick_switcher.request_id {
                    self.quick_switcher.response = response;
                    if self.quick_switcher.selected_idx >= self.quick_switcher.response.hits.len() {
                        self.quick_switcher.selected_idx = 0;
                    }
                }
            }
            WorkerEvent::GraphBuilt { mut simulation } => {
                if !self.graph_sim.nodes.is_empty() {
                    simulation.preserve_layout_from(&self.graph_sim);
                }
                self.graph_sim = simulation;
            }
            WorkerEvent::NoteRenamed {
                note_id,
                new_id,
                old_rel_path,
                new_rel_path,
                new_title,
            } => {
                for tab in &mut self.tabs {
                    if tab.note_id == note_id || tab.rel_path == old_rel_path {
                        tab.note_id = new_id;
                        tab.rel_path = new_rel_path.clone();
                        tab.title = new_title.clone();
                        tab.layout_cache = None;
                    }
                }
            }
            WorkerEvent::NoteDeleted { note_id, rel_path } => {
                self.close_tabs_matching(|t| t.note_id == note_id || t.rel_path == rel_path);
            }
            WorkerEvent::FolderRenamed {
                old_rel_path,
                new_rel_path,
                renamed_notes,
            } => {
                for (old_id, new_id, old_note_path, new_note_path) in renamed_notes {
                    for tab in &mut self.tabs {
                        if tab.note_id == old_id || tab.rel_path == old_note_path {
                            tab.note_id = new_id;
                            tab.rel_path = new_note_path.clone();
                            tab.layout_cache = None;
                        }
                    }
                }
                let old_prefix = format!("{old_rel_path}/");
                let moved: Vec<String> = self
                    .explorer
                    .collapsed_folders
                    .iter()
                    .filter(|f| *f == &old_rel_path || f.starts_with(&old_prefix))
                    .cloned()
                    .collect();
                for f in moved {
                    self.explorer.collapsed_folders.remove(&f);
                    let suffix = &f[old_rel_path.len()..];
                    self.explorer
                        .collapsed_folders
                        .insert(format!("{new_rel_path}{suffix}"));
                }
            }
            WorkerEvent::FolderDeleted {
                rel_path,
                deleted_note_ids,
            } => {
                let prefix = format!("{rel_path}/");
                self.close_tabs_matching(|t| {
                    deleted_note_ids.contains(&t.note_id) || t.rel_path.starts_with(&prefix)
                });
                self.explorer
                    .collapsed_folders
                    .retain(|f| f != &rel_path && !f.starts_with(&prefix));
            }
            WorkerEvent::QueryBlocksEvaluated {
                note_id,
                request_id,
                blocks,
            } => {
                for tab in &mut self.tabs {
                    if tab.note_id == note_id && tab.query_request_id == request_id {
                        tab.query_blocks = blocks.clone();
                    }
                }
            }
            WorkerEvent::StatusInfo(msg) => {
                self.banner = Some((false, msg));
            }
            WorkerEvent::Error(msg) => {
                self.banner = Some((true, msg));
            }
        }
    }

    fn focused_tab_index(&self) -> usize {
        match (self.focused_pane, self.split_content) {
            (FocusedPane::Secondary, SplitContent::Note(split_idx))
                if split_idx < self.tabs.len() =>
            {
                split_idx
            }
            _ => self.active_tab,
        }
    }

    fn open_detail_in_tab(
        &mut self,
        detail: NoteDetail,
        open_in_new_tab: bool,
        open_in_split: bool,
        scroll_line: Option<u32>,
    ) {
        if let Some(existing_idx) = self.tabs.iter().position(|t| t.note_id == detail.id) {
            if open_in_split {
                if existing_idx != self.active_tab {
                    self.split_content = SplitContent::Note(existing_idx);
                    self.focused_pane = FocusedPane::Secondary;
                    self.center_mode = CenterMode::Editor;
                } else if self.tabs.len() > 1 {
                    let other = if existing_idx == 0 { 1 } else { 0 };
                    self.active_tab = other;
                    self.split_content = SplitContent::Note(existing_idx);
                    self.focused_pane = FocusedPane::Secondary;
                    self.center_mode = CenterMode::Editor;
                } else {
                    self.focused_pane = FocusedPane::Primary;
                    self.center_mode = CenterMode::Editor;
                }
            } else if self.split_content == SplitContent::Note(existing_idx) {
                self.focused_pane = FocusedPane::Secondary;
            } else {
                self.active_tab = existing_idx;
                self.focused_pane = FocusedPane::Primary;
            }
            if let Some(line) = scroll_line {
                self.tabs[existing_idx].scroll_to_line = Some(line);
            }
            return;
        }

        let new_tab = OpenTab {
            note_id: detail.id,
            rel_path: detail.rel_path,
            title: detail.title,
            buffer: detail.content,
            saved_hash: detail.content_hash,
            dirty: false,
            reading_mode: false,
            frontmatter_expanded: true,
            headings: detail.headings,
            tags: detail.tags,
            frontmatter_entries: detail.frontmatter_entries,
            backlinks: detail.backlinks,
            unlinked_mentions: detail.unlinked_mentions,
            query_blocks: detail.query_blocks,
            query_request_id: 0,
            scroll_to_line: scroll_line,
            cursor_char_idx: 0,
            layout_cache: None,
        };

        if open_in_split {
            self.tabs.push(new_tab);
            let new_idx = self.tabs.len() - 1;
            self.center_mode = CenterMode::Editor;
            if self.tabs.len() == 1 {
                self.active_tab = 0;
                self.split_content = SplitContent::None;
                self.focused_pane = FocusedPane::Primary;
            } else {
                self.split_content = SplitContent::Note(new_idx);
                self.focused_pane = FocusedPane::Secondary;
            }
            return;
        }

        if open_in_new_tab || self.tabs.is_empty() {
            self.tabs.push(new_tab);
            self.active_tab = self.tabs.len() - 1;
            self.focused_pane = FocusedPane::Primary;
        } else if let Some(slot) = self.tabs.get_mut(self.active_tab) {
            if !slot.dirty {
                *slot = new_tab;
            } else {
                self.tabs.push(new_tab);
                self.active_tab = self.tabs.len() - 1;
            }
            self.focused_pane = FocusedPane::Primary;
        }
    }

    fn refresh_tab_from_detail(&mut self, detail: NoteDetail) {
        for tab in &mut self.tabs {
            if tab.note_id != detail.id {
                continue;
            }
            tab.title = detail.title.clone();
            tab.headings = detail.headings.clone();
            tab.tags = detail.tags.clone();
            tab.frontmatter_entries = detail.frontmatter_entries.clone();
            tab.backlinks = detail.backlinks.clone();
            tab.unlinked_mentions = detail.unlinked_mentions.clone();
            if !tab.dirty {
                tab.query_blocks = detail.query_blocks.clone();
            }
            if !tab.dirty && tab.saved_hash != detail.content_hash {
                tab.buffer = detail.content.clone();
                tab.saved_hash = detail.content_hash;
                tab.layout_cache = None;
            }
        }
    }

    fn handle_global_shortcuts(&mut self, ctx: &Context, actions: &mut Vec<UiAction>) {
        if self.quick_switcher.is_open
            || self.new_note_prompt.is_open
            || self.new_folder_prompt.is_open
            || self.delete_prompt.is_open
            || self.export_modal.is_open
            || self.table_editor.is_open
            || self.mcp_config.is_open
            || self.explorer.inline_rename.is_some()
        {
            return;
        }

        let focused_idx = self.focused_tab_index();
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::COMMAND, Key::K) {
                actions.push(UiAction::OpenQuickSwitcher);
            }
            // Check Ctrl+Shift+S / Ctrl+Shift+\ BEFORE Ctrl+S / Ctrl+\ so neither collides.
            if i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::S)
                || i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Backslash)
            {
                actions.push(UiAction::ToggleSplitPane);
            }
            if i.consume_key(Modifiers::COMMAND, Key::S) {
                actions.push(UiAction::SaveActiveNote);
            }
            if i.consume_key(Modifiers::COMMAND, Key::N) {
                actions.push(UiAction::OpenNewNotePrompt);
            }
            if i.consume_key(Modifiers::COMMAND, Key::E) {
                if let Some(tab) = self.tabs.get(focused_idx) {
                    actions.push(UiAction::OpenExportModal {
                        note_id: tab.note_id,
                    });
                }
            }
            if self.sidebar_open && i.consume_key(Modifiers::NONE, Key::F2) {
                actions.push(UiAction::StartInlineRenameActiveNote);
            }
            if i.consume_key(Modifiers::COMMAND, Key::G) {
                let next = if self.center_mode == CenterMode::Graph {
                    CenterMode::Editor
                } else {
                    CenterMode::Graph
                };
                actions.push(UiAction::SetCenterMode(next));
            }
            if i.consume_key(Modifiers::COMMAND, Key::Backslash) {
                actions.push(UiAction::ToggleSidebar);
            }
            if i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::I) {
                actions.push(UiAction::ToggleInspector);
            }
            if i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::R) && !self.tabs.is_empty()
            {
                actions.push(UiAction::ToggleReadingMode);
            }
            if i.consume_key(Modifiers::COMMAND, Key::W) && !self.tabs.is_empty() {
                actions.push(UiAction::CloseTab(focused_idx));
            }
        });
    }

    fn process_actions(&mut self, actions: Vec<UiAction>) {
        for action in actions {
            match action {
                UiAction::OpenNote {
                    note_id,
                    new_tab,
                    open_in_split,
                    line,
                } => {
                    if let Some(idx) = self.tabs.iter().position(|t| t.note_id == note_id) {
                        if open_in_split {
                            if idx != self.active_tab {
                                self.split_content = SplitContent::Note(idx);
                                self.focused_pane = FocusedPane::Secondary;
                                self.center_mode = CenterMode::Editor;
                            } else if self.tabs.len() > 1 {
                                let other = if idx == 0 { 1 } else { 0 };
                                self.active_tab = other;
                                self.split_content = SplitContent::Note(idx);
                                self.focused_pane = FocusedPane::Secondary;
                                self.center_mode = CenterMode::Editor;
                            } else {
                                self.focused_pane = FocusedPane::Primary;
                            }
                        } else if self.split_content == SplitContent::Note(idx) {
                            self.focused_pane = FocusedPane::Secondary;
                        } else {
                            self.active_tab = idx;
                            self.focused_pane = FocusedPane::Primary;
                        }
                        if let Some(l) = line {
                            self.tabs[idx].scroll_to_line = Some(l);
                        }
                    } else {
                        if let Some(l) = line {
                            self.pending_scroll_line = Some((note_id, l));
                        }
                        let _ = self.worker.send(WorkerCommand::LoadNote {
                            note_id,
                            open_in_new_tab: new_tab,
                            open_in_split,
                        });
                    }
                }
                UiAction::OpenOrCreateTarget {
                    raw_target,
                    new_tab,
                    open_in_split,
                } => {
                    let _ = self.worker.send(WorkerCommand::OpenOrCreateTarget {
                        raw_target,
                        open_in_new_tab: new_tab,
                        open_in_split,
                    });
                }
                UiAction::SelectTab(idx) => {
                    if idx < self.tabs.len() {
                        if self.split_content == SplitContent::Note(idx) {
                            self.focused_pane = FocusedPane::Secondary;
                        } else {
                            self.active_tab = idx;
                            self.focused_pane = FocusedPane::Primary;
                        }
                    }
                }
                UiAction::CloseTab(idx) => self.close_tab_at(idx),
                UiAction::SaveActiveNote => self.save_active_tab(),
                UiAction::OpenNewNotePrompt => {
                    if self.vault.is_some() {
                        self.new_note_prompt.is_open = true;
                        self.new_note_prompt.path_input.clear();
                        self.new_note_prompt.focus_input = true;
                    }
                }
                UiAction::CreateNote { rel_path } => {
                    let stem = std::path::Path::new(&rel_path)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Untitled");
                    let content = format!("# {stem}\n\n");
                    let _ = self.worker.send(WorkerCommand::CreateNote {
                        rel_path,
                        initial_content: content,
                        open_in_new_tab: true,
                    });
                }
                UiAction::OpenVaultDialog => {
                    if let Some(folder) = rfd::FileDialog::new()
                        .set_title("Open NoteF Markdown Vault")
                        .pick_folder()
                    {
                        let _ = self.worker.send(WorkerCommand::OpenVault(folder));
                    }
                }
                UiAction::CreateDemoVault => {
                    let target = default_demo_vault_path();
                    let _ = self.worker.send(WorkerCommand::CreateDemoVault(target));
                }
                UiAction::ToggleSidebar => {
                    self.sidebar_open = !self.sidebar_open;
                }
                UiAction::ToggleInspector => {
                    self.inspector_open = !self.inspector_open;
                }
                UiAction::SetCenterMode(mode) => {
                    self.center_mode = mode;
                    if mode == CenterMode::Graph {
                        self.dispatch_build_graph();
                    }
                }
                UiAction::OpenQuickSwitcher => {
                    if self.vault.is_some() {
                        self.quick_switcher.is_open = true;
                        self.quick_switcher.focus_input = true;
                        self.quick_switcher.selected_idx = 0;
                        self.dispatch_search();
                    }
                }
                UiAction::CloseQuickSwitcher => {
                    self.quick_switcher.is_open = false;
                }
                UiAction::TriggerSearch => self.dispatch_search(),
                UiAction::RebuildGraph => self.dispatch_build_graph(),
                UiAction::JumpToLine(line) => {
                    let focused_idx = self.focused_tab_index();
                    if let Some(tab) = self.tabs.get_mut(focused_idx) {
                        tab.scroll_to_line = Some(line);
                    }
                }
                UiAction::DismissBanner => {
                    self.banner = None;
                }
                UiAction::OpenNewNotePromptInFolder { folder_rel_path } => {
                    if self.vault.is_some() {
                        self.new_note_prompt.is_open = true;
                        let trimmed = folder_rel_path.trim_matches('/');
                        self.new_note_prompt.path_input = if trimmed.is_empty() {
                            String::new()
                        } else {
                            format!("{trimmed}/")
                        };
                        self.new_note_prompt.focus_input = true;
                    }
                }
                UiAction::OpenNewFolderPrompt { parent_folder } => {
                    if self.vault.is_some() {
                        self.new_folder_prompt.is_open = true;
                        self.new_folder_prompt.path_input = parent_folder
                            .as_deref()
                            .map(str::trim)
                            .map(|p| p.trim_matches('/'))
                            .filter(|p| !p.is_empty())
                            .map(|p| format!("{p}/"))
                            .unwrap_or_default();
                        self.new_folder_prompt.focus_input = true;
                    }
                }
                UiAction::CreateFolder { rel_path } => {
                    let _ = self.worker.send(WorkerCommand::CreateFolder { rel_path });
                }
                UiAction::RenameNote {
                    note_id,
                    new_rel_path,
                    update_backlinks,
                } => {
                    let _ = self.worker.send(WorkerCommand::RenameNote {
                        note_id,
                        new_rel_path,
                        update_backlinks,
                    });
                }
                UiAction::RenameFolder {
                    old_rel_path,
                    new_rel_path,
                } => {
                    let _ = self.worker.send(WorkerCommand::RenameFolder {
                        old_rel_path,
                        new_rel_path,
                    });
                }
                UiAction::PromptDeleteNote { note_id } => {
                    if let Some(vault) = &self.vault {
                        if let Some(summary) = vault.summary_by_id(note_id) {
                            self.delete_prompt.target = Some(DeleteTarget::Note {
                                note_id,
                                rel_path: summary.rel_path.clone(),
                                backlink_count: summary.backlink_count,
                            });
                            self.delete_prompt.is_open = true;
                        }
                    }
                }
                UiAction::PromptDeleteFolder { rel_path } => {
                    if let Some(vault) = &self.vault {
                        let prefix = format!("{}/", rel_path.trim_end_matches('/'));
                        let mut note_count = 0usize;
                        let mut backlink_count = 0usize;
                        for n in &vault.notes {
                            if n.rel_path.starts_with(&prefix) {
                                note_count += 1;
                                backlink_count += n.backlink_count;
                            }
                        }
                        self.delete_prompt.target = Some(DeleteTarget::Folder {
                            rel_path,
                            note_count,
                            backlink_count,
                        });
                        self.delete_prompt.is_open = true;
                    }
                }
                UiAction::DeleteNote { note_id } => {
                    let _ = self.worker.send(WorkerCommand::DeleteNote { note_id });
                }
                UiAction::DeleteFolder { rel_path } => {
                    let _ = self.worker.send(WorkerCommand::DeleteFolder { rel_path });
                }
                UiAction::DuplicateNote { note_id } => {
                    let _ = self.worker.send(WorkerCommand::DuplicateNote { note_id });
                }
                UiAction::OpenExportModal { note_id } => {
                    let open_info = self.tabs.iter().find(|t| t.note_id == note_id).map(|t| {
                        let stem = Path::new(&t.rel_path)
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("note")
                            .to_string();
                        (t.title.clone(), stem)
                    });
                    let fallback_info = self.vault.as_ref().and_then(|v| {
                        v.summary_by_id(note_id)
                            .map(|s| (s.title.clone(), s.stem.clone()))
                    });
                    if let Some((title, stem)) = open_info.or(fallback_info) {
                        self.export_modal.is_open = true;
                        self.export_modal.note_id = Some(note_id);
                        self.export_modal.note_title = title;
                        self.export_modal.note_stem = stem;
                    }
                }
                UiAction::SubmitExport {
                    note_id,
                    format,
                    dest_path,
                } => {
                    let content_override = self
                        .tabs
                        .iter()
                        .find(|t| t.note_id == note_id)
                        .map(|t| t.buffer.clone());
                    let _ = self.worker.send(WorkerCommand::ExportNote {
                        note_id,
                        format,
                        dest_path,
                        content_override,
                    });
                }
                UiAction::RevealInFileExplorer { rel_path } => {
                    if let Some(vault) = &self.vault {
                        let abs = join_vault_rel(&vault.vault_root, &rel_path);
                        if let Err(err) = reveal_in_file_explorer(&abs) {
                            self.banner = Some((true, err));
                        }
                    }
                }
                UiAction::StartInlineRenameActiveNote => {
                    if self.sidebar_open {
                        let focused_idx = self.focused_tab_index();
                        if let Some(tab) = self.tabs.get(focused_idx) {
                            let mut acc = String::new();
                            if let Some((dir, _)) = tab.rel_path.rsplit_once('/') {
                                for seg in dir.split('/') {
                                    if !acc.is_empty() {
                                        acc.push('/');
                                    }
                                    acc.push_str(seg);
                                    self.explorer.collapsed_folders.remove(&acc);
                                }
                            }
                            self.explorer.inline_rename = Some(InlineRenameState {
                                target: RenameTarget::Note {
                                    note_id: tab.note_id,
                                    old_rel_path: tab.rel_path.clone(),
                                },
                                input: tab.rel_path.clone(),
                                update_backlinks: true,
                                focus_input: true,
                            });
                        }
                    }
                }
                UiAction::ToggleReadingMode => {
                    let focused_idx = self.focused_tab_index();
                    let eval_target = if let Some(tab) = self.tabs.get_mut(focused_idx) {
                        tab.reading_mode = !tab.reading_mode;
                        if tab.reading_mode && (tab.dirty || tab_has_query_blocks(tab)) {
                            Some((tab.note_id, tab.buffer.clone()))
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some((note_id, content)) = eval_target {
                        self.dispatch_evaluate_query_blocks(note_id, content);
                    }
                }
                UiAction::LinkUnlinkedMention {
                    source_note_id,
                    target_note_id,
                    byte_range,
                    matched_text,
                } => {
                    if let Some(dirty_tab) = self
                        .tabs
                        .iter()
                        .find(|t| t.note_id == source_note_id && t.dirty)
                    {
                        self.banner = Some((
                            false,
                            format!(
                                "Save `{}` (Ctrl+S) before linking unlinked mentions inside it.",
                                dirty_tab.rel_path
                            ),
                        ));
                    } else {
                        let _ = self.worker.send(WorkerCommand::LinkUnlinkedMention {
                            source_note_id,
                            target_note_id,
                            byte_range,
                            matched_text,
                        });
                    }
                }
                UiAction::ToggleSplitPane => {
                    if self.split_content != SplitContent::None {
                        self.split_content = SplitContent::None;
                        self.focused_pane = FocusedPane::Primary;
                    } else if self.center_mode == CenterMode::Graph {
                        self.center_mode = CenterMode::Editor;
                        self.split_content = SplitContent::Graph;
                        self.focused_pane = FocusedPane::Secondary;
                        self.dispatch_build_graph();
                    } else if self.tabs.len() >= 2 {
                        let split_idx = if self.active_tab + 1 < self.tabs.len() {
                            self.active_tab + 1
                        } else {
                            self.active_tab - 1
                        };
                        self.split_content = SplitContent::Note(split_idx);
                        self.focused_pane = FocusedPane::Secondary;
                    } else {
                        self.split_content = SplitContent::Graph;
                        self.focused_pane = FocusedPane::Secondary;
                        self.dispatch_build_graph();
                    }
                }
                UiAction::CloseSplitPane => {
                    self.split_content = SplitContent::None;
                    self.focused_pane = FocusedPane::Primary;
                }
                UiAction::FocusPane(pane) => {
                    if pane == FocusedPane::Secondary && self.split_content == SplitContent::None {
                        self.focused_pane = FocusedPane::Primary;
                    } else {
                        self.focused_pane = pane;
                    }
                }
                UiAction::OpenTableBuilder {
                    note_id,
                    existing_table,
                    insert_byte_offset,
                } => {
                    if let Some(table) = existing_table {
                        self.table_editor.open_existing(note_id, table);
                    } else {
                        self.table_editor.open_new(note_id, insert_byte_offset);
                    }
                }
                UiAction::ApplyTableEdit {
                    note_id,
                    formatted_markdown,
                    replace_byte_range,
                    insert_byte_offset,
                } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.note_id == note_id) {
                        apply_table_edit_to_tab(
                            tab,
                            &formatted_markdown,
                            replace_byte_range,
                            insert_byte_offset,
                        );
                    }
                }
                UiAction::OpenMcpConfig => {
                    let active_root = self.vault.as_ref().map(|v| v.vault_root.as_path());
                    self.mcp_config.open(active_root);
                }
            }
        }
    }

    fn close_tab_at(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        let prev_split = self.split_content;
        self.tabs.remove(idx);

        if self.tabs.is_empty() {
            self.active_tab = 0;
            if matches!(self.split_content, SplitContent::Note(_)) {
                self.split_content = SplitContent::None;
            }
            self.focused_pane = FocusedPane::Primary;
            return;
        }

        if idx < self.active_tab {
            self.active_tab -= 1;
        } else if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }

        if let SplitContent::Note(split_idx) = prev_split {
            if idx == split_idx {
                self.split_content = SplitContent::None;
                self.focused_pane = FocusedPane::Primary;
            } else {
                let new_split = if idx < split_idx {
                    split_idx - 1
                } else {
                    split_idx
                };
                if new_split == self.active_tab || new_split >= self.tabs.len() {
                    self.split_content = SplitContent::None;
                    self.focused_pane = FocusedPane::Primary;
                } else {
                    self.split_content = SplitContent::Note(new_split);
                }
            }
        }
    }

    fn close_tabs_matching<F>(&mut self, predicate: F)
    where
        F: Fn(&OpenTab) -> bool,
    {
        let active_id = self.tabs.get(self.active_tab).map(|t| t.note_id);
        let split_id = match self.split_content {
            SplitContent::Note(s) => self.tabs.get(s).map(|t| t.note_id),
            _ => None,
        };
        self.tabs.retain(|t| !predicate(t));
        if self.tabs.is_empty() {
            self.active_tab = 0;
            if matches!(self.split_content, SplitContent::Note(_)) {
                self.split_content = SplitContent::None;
            }
            self.focused_pane = FocusedPane::Primary;
            return;
        }
        if let Some(prev_id) = active_id {
            if let Some(new_idx) = self.tabs.iter().position(|t| t.note_id == prev_id) {
                self.active_tab = new_idx;
            } else if self.active_tab >= self.tabs.len() {
                self.active_tab = self.tabs.len() - 1;
            }
        } else if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }

        if let Some(sid) = split_id {
            if let Some(new_split) = self.tabs.iter().position(|t| t.note_id == sid) {
                if new_split == self.active_tab {
                    self.split_content = SplitContent::None;
                    self.focused_pane = FocusedPane::Primary;
                } else {
                    self.split_content = SplitContent::Note(new_split);
                }
            } else {
                self.split_content = SplitContent::None;
                self.focused_pane = FocusedPane::Primary;
            }
        }
    }

    fn save_active_tab(&mut self) {
        let focused_idx = self.focused_tab_index();
        let Some(tab) = self.tabs.get(focused_idx) else {
            return;
        };
        let content_hash = fnv1a_64(tab.buffer.as_bytes());
        if let Some((prev_id, prev_hash, prev_at)) = self.last_save_dispatch {
            if prev_id == tab.note_id
                && prev_hash == content_hash
                && prev_at.elapsed() < SAVE_COALESCE_WINDOW
            {
                return;
            }
        }
        self.last_save_dispatch = Some((tab.note_id, content_hash, Instant::now()));
        let _ = self.worker.send(WorkerCommand::SaveNote {
            note_id: tab.note_id,
            content: tab.buffer.clone(),
        });
    }

    fn dispatch_search(&mut self) {
        self.quick_switcher.request_id = self.quick_switcher.request_id.wrapping_add(1);
        let _ = self.worker.send(WorkerCommand::Search {
            request_id: self.quick_switcher.request_id,
            text: self.quick_switcher.query.clone(),
            mode: self.quick_switcher.mode,
            limit: 50,
        });
    }

    fn dispatch_build_graph(&self) {
        let focus_note = self.tabs.get(self.focused_tab_index()).map(|t| t.note_id);
        let _ = self.worker.send(WorkerCommand::BuildGraph {
            focus_note,
            config: self.graph_config.clone(),
        });
    }

    fn dispatch_evaluate_query_blocks(&mut self, note_id: NoteId, content: String) {
        self.query_request_id = self.query_request_id.wrapping_add(1);
        let req_id = self.query_request_id;
        for tab in &mut self.tabs {
            if tab.note_id == note_id {
                tab.query_request_id = req_id;
            }
        }
        let _ = self.worker.send(WorkerCommand::EvaluateQueryBlocks {
            note_id,
            request_id: req_id,
            content,
        });
    }
}

fn apply_table_edit_to_tab(
    tab: &mut OpenTab,
    formatted_markdown: &str,
    replace_byte_range: Option<std::ops::Range<usize>>,
    insert_byte_offset: usize,
) {
    if let Some(range) = replace_byte_range {
        if range.start <= range.end
            && range.end <= tab.buffer.len()
            && tab.buffer.is_char_boundary(range.start)
            && tab.buffer.is_char_boundary(range.end)
        {
            let uses_crlf = tab.buffer[range.clone()].contains("\r\n");
            let text = if uses_crlf {
                formatted_markdown.replace('\n', "\r\n")
            } else {
                formatted_markdown.to_string()
            };
            tab.buffer.replace_range(range.clone(), &text);
            tab.cursor_char_idx = tab.buffer[..range.start].chars().count();
        }
    } else {
        let mut safe_pos = insert_byte_offset.min(tab.buffer.len());
        while safe_pos > 0 && !tab.buffer.is_char_boundary(safe_pos) {
            safe_pos -= 1;
        }
        let nl = if tab.buffer.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let table_text = if nl == "\r\n" {
            formatted_markdown.replace('\n', "\r\n")
        } else {
            formatted_markdown.to_string()
        };
        let before = &tab.buffer[..safe_pos];
        let after = &tab.buffer[safe_pos..];
        let two_nl = format!("{nl}{nl}");
        let prefix =
            if before.is_empty() || before.ends_with("\n\n") || before.ends_with("\r\n\r\n") {
                ""
            } else if before.ends_with('\n') {
                nl
            } else {
                two_nl.as_str()
            };
        let suffix =
            if after.is_empty() || after.starts_with("\n\n") || after.starts_with("\r\n\r\n") {
                ""
            } else if after.starts_with('\n') || after.starts_with("\r\n") {
                nl
            } else {
                two_nl.as_str()
            };
        let inserted = format!("{prefix}{table_text}{suffix}");
        tab.buffer.insert_str(safe_pos, &inserted);
        tab.cursor_char_idx = tab.buffer[..(safe_pos + prefix.len())].chars().count();
    }

    tab.layout_cache = None;
    tab.dirty = fnv1a_64(tab.buffer.as_bytes()) != tab.saved_hash;
    let parsed = parse_markdown(&tab.buffer);
    tab.headings = parsed
        .headings
        .iter()
        .map(|h| notef_core::OwnedHeading {
            level: h.level,
            text: h.text.to_string(),
            line: h.line,
        })
        .collect();
}

fn tab_has_query_blocks(tab: &OpenTab) -> bool {
    !tab.query_blocks.is_empty()
        || (tab.buffer.contains("notef-query")
            && !extract_notef_query_blocks(&tab.buffer).is_empty())
}

impl eframe::App for NoteFApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.drain_worker_events();

        let mut actions: Vec<UiAction> = Vec::new();
        let ctx = ui.ctx().clone();

        // Modals run first so Up/Down/Enter/Esc are consumed before editor/global shortcuts.
        render_quick_switcher(&ctx, &mut self.quick_switcher, &mut actions);
        render_new_note_modal(&ctx, &mut self.new_note_prompt, &mut actions);
        render_new_folder_modal(&ctx, &mut self.new_folder_prompt, &mut actions);
        render_delete_confirm_modal(&ctx, &mut self.delete_prompt, &mut actions);
        render_export_modal(&ctx, &mut self.export_modal, &mut actions);
        render_table_editor_modal(&ctx, &mut self.table_editor, &mut actions);
        render_mcp_config_modal(&ctx, &mut self.mcp_config);
        self.handle_global_shortcuts(&ctx, &mut actions);

        if self.vault.is_none() {
            Panel::bottom("welcome_status_bar")
                .exact_size(STATUS_BAR_HEIGHT)
                .frame(panel_frame(BG_PANEL))
                .show_separator_line(true)
                .show(ui, |ui| {
                    render_status_bar(
                        ui,
                        None,
                        None,
                        CenterMode::Editor,
                        &self.graph_sim,
                        self.banner.as_ref(),
                    );
                });

            CentralPanel::no_frame().show(ui, |ui| {
                render_welcome_view(ui, self.banner.as_ref(), &mut actions);
            });

            self.process_actions(actions);
            return;
        }

        // 1. 44px Left Icon Rail
        Panel::left("notef_icon_rail")
            .exact_size(ICON_RAIL_WIDTH)
            .resizable(false)
            .frame(panel_frame(BG_PANEL))
            .show_separator_line(true)
            .show(ui, |ui| {
                render_icon_rail(
                    ui,
                    self.sidebar_open,
                    self.center_mode,
                    self.split_content != SplitContent::None,
                    self.quick_switcher.is_open,
                    self.mcp_config.is_open,
                    &mut actions,
                );
            });

        // 2. 24px Bottom Telemetry Status Bar
        let focused_idx = self.focused_tab_index();
        let active_tab_ref = self.tabs.get(focused_idx);
        Panel::bottom("notef_status_bar")
            .exact_size(STATUS_BAR_HEIGHT)
            .frame(panel_frame(BG_PANEL))
            .show_separator_line(true)
            .show(ui, |ui| {
                render_status_bar(
                    ui,
                    self.vault.as_ref(),
                    active_tab_ref,
                    self.center_mode,
                    &self.graph_sim,
                    self.banner.as_ref(),
                );
            });

        // 3. Collapsible 260px Vault Explorer
        if self.sidebar_open {
            if let Some(vault) = &self.vault {
                let active_id = self.tabs.get(focused_idx).map(|t| t.note_id);
                Panel::left("notef_vault_explorer")
                    .default_size(SIDEBAR_WIDTH)
                    .size_range(190.0..=380.0)
                    .frame(panel_frame(BG_PANEL))
                    .show_separator_line(true)
                    .show(ui, |ui| {
                        render_vault_explorer(
                            ui,
                            vault,
                            &mut self.explorer,
                            active_id,
                            &mut actions,
                        );
                    });
            }
        }

        // 4. Collapsible 280px Right Outline, Linked & Unlinked Mentions Inspector
        if self.inspector_open && self.center_mode == CenterMode::Editor {
            let active_tab_ref = self.tabs.get(focused_idx);
            Panel::right("notef_inspector")
                .default_size(INSPECTOR_WIDTH)
                .size_range(220.0..=400.0)
                .frame(panel_frame(BG_PANEL))
                .show_separator_line(true)
                .show(ui, |ui| {
                    render_inspector_panel(
                        ui,
                        active_tab_ref,
                        &mut self.unlinked_mentions_expanded,
                        &mut actions,
                    );
                });
        }

        // 5. Center Workspace (Tab Strip + Editor / Split Research Pane or Knowledge Graph)
        CentralPanel::no_frame().show(ui, |ui| {
            if let Some((is_error, msg)) = &self.banner {
                render_banner(ui, *is_error, msg, &mut actions);
            }

            Panel::top("notef_tab_strip")
                .exact_size(TAB_BAR_HEIGHT)
                .frame(panel_frame(BG_PANEL))
                .show_separator_line(true)
                .show(ui, |ui| {
                    render_tab_strip(
                        ui,
                        &mut self.tabs,
                        self.active_tab,
                        focused_idx,
                        self.center_mode,
                        self.split_content,
                        self.inspector_open,
                        self.graph_sim.nodes.len(),
                        &mut actions,
                    );
                });

            CentralPanel::no_frame().show(ui, |ui| match self.center_mode {
                CenterMode::Graph => {
                    render_graph_view(
                        ui,
                        &mut self.graph_sim,
                        &mut self.graph_config,
                        &mut actions,
                    );
                }
                CenterMode::Editor => {
                    self.render_editor_or_split_workspace(ui, &mut actions);
                }
            });
        });

        self.process_actions(actions);
    }
}

impl NoteFApp {
    fn render_editor_or_split_workspace(&mut self, ui: &mut Ui, actions: &mut Vec<UiAction>) {
        let Some(vault) = self.vault.as_ref() else {
            render_empty_editor_state(ui, actions);
            return;
        };

        let split_mode = match self.split_content {
            SplitContent::None => None,
            SplitContent::Graph => Some(SplitContent::Graph),
            SplitContent::Note(split_idx) => {
                if split_idx < self.tabs.len() && split_idx != self.active_tab {
                    Some(SplitContent::Note(split_idx))
                } else {
                    self.split_content = SplitContent::None;
                    self.focused_pane = FocusedPane::Primary;
                    None
                }
            }
        };

        let Some(active_split) = split_mode else {
            if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                render_editor_pane(ui, tab, vault, actions);
            } else {
                render_empty_editor_state(ui, actions);
            }
            return;
        };

        let avail = ui.available_rect_before_wrap();
        let divider_w = 5.0;
        let usable_w = (avail.width() - divider_w).max(200.0);
        let left_w = (usable_w * self.split_ratio).clamp(usable_w * 0.25, usable_w * 0.75);
        let right_w = (usable_w - left_w).max(100.0);

        let left_rect = Rect::from_min_size(avail.min, Vec2::new(left_w, avail.height()));
        let div_rect = Rect::from_min_size(
            Pos2::new(left_rect.right(), avail.top()),
            Vec2::new(divider_w, avail.height()),
        );
        let right_rect = Rect::from_min_size(
            Pos2::new(div_rect.right(), avail.top()),
            Vec2::new(right_w, avail.height()),
        );

        if ui.input(|i| i.pointer.primary_pressed()) {
            if let Some(pos) = ui.ctx().pointer_latest_pos() {
                if left_rect.contains(pos) && self.focused_pane != FocusedPane::Primary {
                    actions.push(UiAction::FocusPane(FocusedPane::Primary));
                } else if right_rect.contains(pos) && self.focused_pane != FocusedPane::Secondary {
                    actions.push(UiAction::FocusPane(FocusedPane::Secondary));
                }
            }
        }

        // Left / Primary Pane
        ui.scope_builder(UiBuilder::new().max_rect(left_rect), |ui| {
            ui.set_clip_rect(left_rect);
            let left_label = self
                .tabs
                .get(self.active_tab)
                .map(|t| {
                    if t.dirty {
                        format!("{} *", t.rel_path)
                    } else {
                        t.rel_path.clone()
                    }
                })
                .unwrap_or_else(|| "Empty".to_string());
            render_split_mini_header(
                ui,
                &left_label,
                self.focused_pane == FocusedPane::Primary,
                false,
                FocusedPane::Primary,
                actions,
            );
            match active_split {
                SplitContent::Note(split_idx) => {
                    if let Some((left_tab, _)) =
                        get_two_tabs_mut(&mut self.tabs, self.active_tab, split_idx)
                    {
                        render_editor_pane(ui, left_tab, vault, actions);
                    } else {
                        render_empty_editor_state(ui, actions);
                    }
                }
                SplitContent::Graph => {
                    if let Some(left_tab) = self.tabs.get_mut(self.active_tab) {
                        render_editor_pane(ui, left_tab, vault, actions);
                    } else {
                        render_empty_editor_state(ui, actions);
                    }
                }
                SplitContent::None => {}
            }
        });

        // Draggable Divider
        let div_resp = ui.interact(
            div_rect,
            Id::unique("notef_split_divider"),
            Sense::click_and_drag(),
        );
        let div_color = if div_resp.hovered() || div_resp.dragged() {
            BORDER_FOCUS
        } else {
            BORDER_HAIRLINE
        };
        ui.painter().rect_filled(div_rect, 0.0, BG_CANVAS);
        ui.painter().vline(
            div_rect.center().x,
            div_rect.y_range(),
            Stroke::new(1.0, div_color),
        );
        if div_resp.hovered() || div_resp.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if div_resp.dragged() {
            let delta = div_resp.drag_delta().x;
            self.split_ratio = ((self.split_ratio * usable_w + delta) / usable_w).clamp(0.25, 0.75);
        }
        if div_resp.double_clicked() {
            self.split_ratio = 0.5;
        }

        // Right / Secondary Split Research Pane
        ui.scope_builder(UiBuilder::new().max_rect(right_rect), |ui| {
            ui.set_clip_rect(right_rect);
            let right_label = match active_split {
                SplitContent::Note(split_idx) => self
                    .tabs
                    .get(split_idx)
                    .map(|t| {
                        if t.dirty {
                            format!("{} *", t.rel_path)
                        } else {
                            t.rel_path.clone()
                        }
                    })
                    .unwrap_or_else(|| "Empty".to_string()),
                SplitContent::Graph => {
                    format!("Knowledge Graph ({} nodes)", self.graph_sim.nodes.len())
                }
                SplitContent::None => String::new(),
            };
            render_split_mini_header(
                ui,
                &right_label,
                self.focused_pane == FocusedPane::Secondary,
                true,
                FocusedPane::Secondary,
                actions,
            );
            match active_split {
                SplitContent::Note(split_idx) => {
                    if let Some((_, right_tab)) =
                        get_two_tabs_mut(&mut self.tabs, self.active_tab, split_idx)
                    {
                        render_editor_pane(ui, right_tab, vault, actions);
                    }
                }
                SplitContent::Graph => {
                    render_graph_view(ui, &mut self.graph_sim, &mut self.graph_config, actions);
                }
                SplitContent::None => {}
            }
        });
    }
}

fn get_two_tabs_mut(
    tabs: &mut [OpenTab],
    left_idx: usize,
    right_idx: usize,
) -> Option<(&mut OpenTab, &mut OpenTab)> {
    if left_idx == right_idx || left_idx >= tabs.len() || right_idx >= tabs.len() {
        return None;
    }
    if left_idx < right_idx {
        let (head, tail) = tabs.split_at_mut(right_idx);
        Some((&mut head[left_idx], &mut tail[0]))
    } else {
        let (head, tail) = tabs.split_at_mut(left_idx);
        Some((&mut tail[0], &mut head[right_idx]))
    }
}

fn render_split_mini_header(
    ui: &mut Ui,
    label: &str,
    focused: bool,
    show_close: bool,
    pane: FocusedPane,
    actions: &mut Vec<UiAction>,
) {
    let width = ui.available_width();
    let (header_rect, header_resp) =
        ui.allocate_exact_size(Vec2::new(width, SPLIT_HEADER_HEIGHT), Sense::click());
    let bg = if focused { BG_ELEVATED } else { BG_PANEL };
    ui.painter().rect_filled(header_rect, 0.0, bg);
    ui.painter().hline(
        header_rect.x_range(),
        header_rect.bottom(),
        Stroke::new(1.0, BORDER_HAIRLINE),
    );
    if focused {
        let top_bar = Rect::from_min_size(header_rect.min, Vec2::new(header_rect.width(), 2.0));
        ui.painter().rect_filled(top_bar, 0.0, BORDER_FOCUS);
    }
    if header_resp.clicked() {
        actions.push(UiAction::FocusPane(pane));
    }

    let right_reserve = if show_close {
        28.0
    } else if focused {
        58.0
    } else {
        8.0
    };
    let text_color = if focused {
        TEXT_PRIMARY
    } else {
        TEXT_SECONDARY
    };
    let mut job = egui::text::LayoutJob::simple_singleline(
        label.to_string(),
        FontId::new(FONT_MONO_SIZE, FontFamily::Monospace),
        text_color,
    );
    job.wrap.max_width = (header_rect.width() - right_reserve - SPACE_SM * 2.0).max(40.0);
    job.wrap.max_rows = 1;
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    ui.painter().galley(
        Pos2::new(
            header_rect.left() + SPACE_SM,
            header_rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        text_color,
    );

    if show_close {
        let close_rect = Rect::from_center_size(
            Pos2::new(header_rect.right() - 14.0, header_rect.center().y),
            Vec2::new(20.0, 20.0),
        );
        let close_resp = ui.interact(
            close_rect,
            Id::unique("notef_close_split_btn"),
            Sense::click(),
        );
        if close_resp.hovered() {
            ui.painter().rect_filled(close_rect, RADIUS_FOUR, BG_PANEL);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        ui.painter().text(
            close_rect.center(),
            egui::Align2::CENTER_CENTER,
            "\u{00d7}",
            FontId::new(14.0, FontFamily::Monospace),
            if close_resp.hovered() {
                ACCENT_LINK
            } else {
                TEXT_MUTED
            },
        );
        if close_resp
            .on_hover_text("Close Split Research Pane")
            .clicked()
        {
            actions.push(UiAction::CloseSplitPane);
        }
    } else if focused {
        let badge_pos = Pos2::new(header_rect.right() - SPACE_SM, header_rect.center().y);
        ui.painter().text(
            badge_pos,
            egui::Align2::RIGHT_CENTER,
            "PRIMARY",
            FontId::new(10.0, FontFamily::Monospace),
            ACCENT_WARN,
        );
    }
}

fn panel_frame(fill: egui::Color32) -> Frame {
    Frame::new()
        .fill(fill)
        .stroke(Stroke::NONE)
        .inner_margin(Margin::ZERO)
}

fn render_empty_editor_state(ui: &mut Ui, actions: &mut Vec<UiAction>) {
    let rect = ui.available_rect_before_wrap();
    ui.painter().rect_filled(rect, 0.0, BG_CANVAS);
    ui.centered_and_justified(|ui| {
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new("No note open")
                    .font(egui::FontId::new(
                        FONT_CHROME_SIZE,
                        egui::FontFamily::Proportional,
                    ))
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(theme::SPACE_SM);
            ui.label(
                egui::RichText::new("Select a note from Vault Explorer or press Ctrl+K to search")
                    .font(egui::FontId::new(
                        FONT_MONO_SIZE,
                        egui::FontFamily::Monospace,
                    ))
                    .color(TEXT_MUTED),
            );
            ui.add_space(theme::SPACE_MD);
            if ui
                .add(
                    egui::Button::new("New Note (Ctrl+N)")
                        .fill(theme::BG_ELEVATED)
                        .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                        .corner_radius(theme::RADIUS_FOUR),
                )
                .clicked()
            {
                actions.push(UiAction::OpenNewNotePrompt);
            }
        });
    });
}

fn default_demo_vault_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join("NoteF-Demo-Vault");
            if candidate.parent().is_some() {
                return candidate;
            }
        }
    }
    std::env::temp_dir().join("NoteF-Demo-Vault")
}

fn join_vault_rel(root: &Path, rel_path: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for seg in rel_path.split('/') {
        if !seg.is_empty() {
            out.push(seg);
        }
    }
    out
}

fn reveal_in_file_explorer(abs_path: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let arg = format!("/select,{}", abs_path.display());
        Command::new("explorer")
            .arg(arg)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed to launch File Explorer: {e}"))
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("-R")
            .arg(abs_path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed to launch Finder: {e}"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if abs_path.is_dir() {
            abs_path
        } else {
            abs_path.parent().unwrap_or(abs_path)
        };
        Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed to launch file manager: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notef_core::{NoteIndex, UpsertOutcome};

    fn make_tab(id: NoteId, rel_path: &str, dirty: bool) -> OpenTab {
        OpenTab {
            note_id: id,
            rel_path: rel_path.to_string(),
            title: rel_path.to_string(),
            buffer: format!("# {rel_path}\n"),
            saved_hash: if dirty {
                0
            } else {
                fnv1a_64(format!("# {rel_path}\n").as_bytes())
            },
            dirty,
            reading_mode: false,
            frontmatter_expanded: false,
            headings: Vec::new(),
            tags: Vec::new(),
            frontmatter_entries: Vec::new(),
            backlinks: Vec::new(),
            unlinked_mentions: Vec::new(),
            query_blocks: Vec::new(),
            query_request_id: 0,
            scroll_to_line: None,
            cursor_char_idx: 0,
            layout_cache: None,
        }
    }

    fn make_detail(id: NoteId, rel_path: &str) -> NoteDetail {
        let content = format!("# {rel_path}\n");
        NoteDetail {
            id,
            rel_path: rel_path.to_string(),
            title: rel_path.to_string(),
            content_hash: fnv1a_64(content.as_bytes()),
            content,
            headings: Vec::new(),
            tags: Vec::new(),
            frontmatter_entries: Vec::new(),
            backlinks: Vec::new(),
            unlinked_mentions: Vec::new(),
            query_blocks: Vec::new(),
        }
    }

    fn test_app_with_tabs(specs: &[(&str, bool)]) -> (NoteFApp, NoteIndex) {
        let mut idx = NoteIndex::new();
        let mut tabs = Vec::with_capacity(specs.len());
        for (path, dirty) in specs {
            let id = match idx.upsert_note(path, "# test", 0) {
                UpsertOutcome::Inserted { id }
                | UpsertOutcome::Updated { id }
                | UpsertOutcome::Unchanged { id } => id,
            };
            tabs.push(make_tab(id, path, *dirty));
        }
        let worker = VaultWorkerHandle::spawn(None).expect("spawn test worker");
        let app = NoteFApp {
            worker,
            vault: None,
            tabs,
            active_tab: 0,
            center_mode: CenterMode::Editor,
            split_content: SplitContent::None,
            focused_pane: FocusedPane::Primary,
            split_ratio: 0.5,
            sidebar_open: true,
            inspector_open: true,
            unlinked_mentions_expanded: true,
            explorer: ExplorerState::default(),
            quick_switcher: QuickSwitcherState::default(),
            new_note_prompt: NewNotePromptState::default(),
            new_folder_prompt: NewFolderPromptState::default(),
            delete_prompt: DeletePromptState::default(),
            export_modal: ExportModalState::default(),
            table_editor: TableEditorState::default(),
            mcp_config: McpConfigState::default(),
            graph_config: GraphConfig::default(),
            graph_sim: GraphSimulation::default(),
            banner: None,
            last_save_dispatch: None,
            pending_scroll_line: None,
            pending_initial_note: None,
            persist_last_vault: false,
            query_request_id: 0,
        };
        (app, idx)
    }

    #[test]
    fn get_two_tabs_mut_enforces_distinct_indices_without_cloning() {
        let (mut app, _) = test_app_with_tabs(&[("a.md", false), ("b.md", false), ("c.md", false)]);
        assert!(get_two_tabs_mut(&mut app.tabs, 1, 1).is_none());
        assert!(get_two_tabs_mut(&mut app.tabs, 0, 5).is_none());

        let (left, right) = get_two_tabs_mut(&mut app.tabs, 2, 0).expect("distinct indices");
        assert_eq!(left.rel_path, "c.md");
        assert_eq!(right.rel_path, "a.md");
        left.buffer.push_str("edited");
        assert!(app.tabs[2].buffer.ends_with("edited"));
    }

    #[test]
    fn close_tab_and_select_tab_preserve_split_invariants() {
        let (mut app, _) = test_app_with_tabs(&[("a.md", false), ("b.md", true), ("c.md", false)]);
        app.active_tab = 1;
        app.split_content = SplitContent::Note(2);

        // Selecting the already-split tab focuses Secondary without duplicating into Primary
        app.process_actions(vec![UiAction::SelectTab(2)]);
        assert_eq!(app.active_tab, 1);
        assert_eq!(app.focused_pane, FocusedPane::Secondary);

        // Closing tab below both active_tab and split_idx shifts both indices cleanly
        app.close_tab_at(0);
        assert_eq!(app.active_tab, 0);
        assert_eq!(app.split_content, SplitContent::Note(1));
        assert!(app.tabs[0].dirty);

        // Closing the active tab collapses into split_idx, resetting split cleanly without losing buffer
        app.close_tab_at(0);
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.tabs[0].rel_path, "c.md");
        assert_eq!(app.split_content, SplitContent::None);
        assert_eq!(app.focused_pane, FocusedPane::Primary);
    }

    #[test]
    fn focused_tab_routing_and_dirty_link_guard() {
        let (mut app, mut idx) = test_app_with_tabs(&[("a.md", false), ("b.md", true)]);
        app.active_tab = 0;
        app.split_content = SplitContent::Note(1);
        app.focused_pane = FocusedPane::Secondary;

        assert_eq!(app.focused_tab_index(), 1);
        app.process_actions(vec![UiAction::JumpToLine(42)]);
        assert_eq!(app.tabs[1].scroll_to_line, Some(42));
        assert_eq!(app.tabs[0].scroll_to_line, None);

        // Dirty source buffer rejects LinkUnlinkedMention with non-destructive warning banner
        let src_id = app.tabs[1].note_id;
        let tgt_id = app.tabs[0].note_id;
        app.process_actions(vec![UiAction::LinkUnlinkedMention {
            source_note_id: src_id,
            target_note_id: tgt_id,
            byte_range: 0..2,
            matched_text: "# ".to_string(),
        }]);
        let (is_err, msg) = app.banner.as_ref().expect("warning banner");
        assert!(!is_err);
        assert!(msg.contains("Save `b.md`"));

        // Opening a third note into split keeps active_tab != split_idx
        let c_id = match idx.upsert_note("c.md", "# c", 0) {
            UpsertOutcome::Inserted { id }
            | UpsertOutcome::Updated { id }
            | UpsertOutcome::Unchanged { id } => id,
        };
        app.open_detail_in_tab(make_detail(c_id, "c.md"), true, true, None);
        assert_eq!(app.split_content, SplitContent::Note(2));
        assert_ne!(app.active_tab, 2);
        assert_eq!(app.focused_pane, FocusedPane::Secondary);
    }

    #[test]
    fn vault_updated_refreshes_open_single_pane_tab_and_split_switches_from_graph() {
        let temp_root =
            std::env::temp_dir().join(format!("notef_app_refresh_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_root);
        std::fs::create_dir_all(&temp_root).expect("create temp vault");
        std::fs::write(temp_root.join("alpha.md"), "# Alpha\nCore note.\n").expect("write alpha");
        std::fs::write(temp_root.join("beta.md"), "# Beta\nMentions Alpha.\n").expect("write beta");

        let (mut app, _) = test_app_with_tabs(&[]);
        app.worker
            .send(WorkerCommand::OpenVault(temp_root.clone()))
            .expect("open vault");
        let snapshot = loop {
            match app
                .worker
                .recv_timeout(Duration::from_secs(3))
                .expect("wait VaultLoaded")
            {
                WorkerEvent::VaultLoaded {
                    snapshot,
                    first_note,
                    warnings,
                } => {
                    let s_clone = snapshot.clone();
                    app.apply_worker_event(WorkerEvent::VaultLoaded {
                        snapshot,
                        first_note,
                        warnings,
                    });
                    break s_clone;
                }
                _ => continue,
            }
        };

        assert_eq!(app.split_content, SplitContent::None);
        assert_eq!(app.tabs.len(), 1);
        app.tabs[0].unlinked_mentions.clear();

        // Simulate VaultUpdated with empty updated_details in single-pane mode:
        // app must unconditionally dispatch RefreshNoteDetail for the open tab.
        app.apply_worker_event(WorkerEvent::VaultUpdated {
            snapshot,
            updated_details: Vec::new(),
        });

        let mut refreshed = false;
        for _ in 0..6 {
            if let Ok(WorkerEvent::NoteDetailRefreshed(detail)) =
                app.worker.recv_timeout(Duration::from_secs(2))
            {
                app.apply_worker_event(WorkerEvent::NoteDetailRefreshed(detail));
                refreshed = true;
                break;
            }
        }
        assert!(refreshed);
        assert_eq!(app.tabs[0].unlinked_mentions.len(), 1);

        // Also verify open_in_split on single-tab app resets CenterMode::Graph -> Editor
        app.center_mode = CenterMode::Graph;
        let only_id = app.tabs[0].note_id;
        app.open_detail_in_tab(make_detail(only_id, "alpha.md"), false, true, None);
        assert_eq!(app.center_mode, CenterMode::Editor);

        drop(app);
        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn mcp_config_modal_suppresses_global_shortcuts_when_open() {
        let (mut app, _) = test_app_with_tabs(&[("a.md", false)]);
        app.process_actions(vec![UiAction::OpenMcpConfig]);
        assert!(app.mcp_config.is_open);

        let ctx = Context::default();
        let mut raw_input = egui::RawInput::default();
        raw_input.events.push(egui::Event::Key {
            key: Key::G,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        });
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(raw_input.clone(), |_ui| {
            app.handle_global_shortcuts(&ctx, &mut actions);
        });
        out.textures_delta.clear();
        assert!(actions.is_empty());

        app.mcp_config.is_open = false;
        let mut out2 = ctx.run_ui(raw_input, |_ui| {
            app.handle_global_shortcuts(&ctx, &mut actions);
        });
        out2.textures_delta.clear();
        assert!(matches!(
            actions.as_slice(),
            [UiAction::SetCenterMode(CenterMode::Graph)]
        ));
    }
}
