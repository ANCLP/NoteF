//! Top-level `eframe::App` state machine and non-blocking event orchestration.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use egui::{CentralPanel, Context, Frame, Key, Margin, Modifiers, Panel, Stroke, Ui};
use notef_core::index::fnv1a_64;
use notef_core::NoteId;

use crate::graph_sim::{GraphConfig, GraphSimulation};
use crate::theme::{
    self, BG_CANVAS, BG_PANEL, BORDER_HAIRLINE, FONT_CHROME_SIZE, FONT_MONO_SIZE, ICON_RAIL_WIDTH,
    INSPECTOR_WIDTH, SIDEBAR_WIDTH, STATUS_BAR_HEIGHT, TAB_BAR_HEIGHT, TEXT_MUTED, TEXT_PRIMARY,
};
use crate::views::editor::render_editor_pane;
use crate::views::graph::render_graph_view;
use crate::views::quick_switcher::render_quick_switcher;
use crate::views::workspace::{
    render_banner, render_delete_confirm_modal, render_export_modal, render_icon_rail,
    render_inspector_panel, render_new_folder_modal, render_new_note_modal, render_status_bar,
    render_tab_strip, render_vault_explorer, render_welcome_view, ExplorerState,
};
use crate::views::{
    CenterMode, DeletePromptState, DeleteTarget, ExportModalState, InlineRenameState,
    NewFolderPromptState, NewNotePromptState, OpenTab, QuickSwitcherState, RenameTarget, UiAction,
};
use crate::worker::{NoteDetail, VaultSnapshot, VaultWorkerHandle, WorkerCommand, WorkerEvent};

const MAX_EVENTS_PER_FRAME: usize = 64;
const SAVE_COALESCE_WINDOW: Duration = Duration::from_millis(120);

/// Main NoteF desktop application state implementing [`eframe::App`].
pub struct NoteFApp {
    worker: VaultWorkerHandle,
    vault: Option<VaultSnapshot>,
    tabs: Vec<OpenTab>,
    active_tab: usize,
    center_mode: CenterMode,
    sidebar_open: bool,
    inspector_open: bool,
    explorer: ExplorerState,
    quick_switcher: QuickSwitcherState,
    new_note_prompt: NewNotePromptState,
    new_folder_prompt: NewFolderPromptState,
    delete_prompt: DeletePromptState,
    export_modal: ExportModalState,
    graph_config: GraphConfig,
    graph_sim: GraphSimulation,
    banner: Option<(bool, String)>,
    last_save_dispatch: Option<(NoteId, u64, Instant)>,
    pending_scroll_line: Option<(NoteId, u32)>,
}

impl NoteFApp {
    /// Initializes the theme, spawns `notef-vault-worker`, and optionally opens `initial_vault`.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_vault: Option<PathBuf>,
    ) -> Result<Self, String> {
        theme::apply_theme(&cc.egui_ctx);
        let worker = VaultWorkerHandle::spawn(Some(cc.egui_ctx.clone()))
            .map_err(|e| format!("failed to spawn vault worker: {e}"))?;

        if let Some(path) = initial_vault {
            let _ = worker.send(WorkerCommand::OpenVault(path));
        }

        Ok(Self {
            worker,
            vault: None,
            tabs: Vec::new(),
            active_tab: 0,
            center_mode: CenterMode::Editor,
            sidebar_open: true,
            inspector_open: true,
            explorer: ExplorerState::default(),
            quick_switcher: QuickSwitcherState::default(),
            new_note_prompt: NewNotePromptState::default(),
            new_folder_prompt: NewFolderPromptState::default(),
            delete_prompt: DeletePromptState::default(),
            export_modal: ExportModalState::default(),
            graph_config: GraphConfig::default(),
            graph_sim: GraphSimulation::default(),
            banner: None,
            last_save_dispatch: None,
            pending_scroll_line: None,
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
                self.vault = Some(snapshot);
                self.tabs.clear();
                self.active_tab = 0;
                self.center_mode = CenterMode::Editor;
                self.graph_sim = GraphSimulation::default();
                if let Some(detail) = first_note {
                    self.open_detail_in_tab(detail, true, None);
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
                for detail in updated_details {
                    self.refresh_tab_from_detail(detail);
                }
                if self.center_mode == CenterMode::Graph {
                    self.dispatch_build_graph();
                }
            }
            WorkerEvent::NoteLoaded {
                detail,
                open_in_new_tab,
            } => {
                let scroll_line = self.pending_scroll_line.take().and_then(|(id, line)| {
                    if id == detail.id {
                        Some(line)
                    } else {
                        None
                    }
                });
                self.open_detail_in_tab(detail, open_in_new_tab, scroll_line);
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
                        tab.title = detail.title.clone();
                    }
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
            WorkerEvent::StatusInfo(msg) => {
                self.banner = Some((false, msg));
            }
            WorkerEvent::Error(msg) => {
                self.banner = Some((true, msg));
            }
        }
    }

    fn open_detail_in_tab(
        &mut self,
        detail: NoteDetail,
        open_in_new_tab: bool,
        scroll_line: Option<u32>,
    ) {
        if let Some(existing_idx) = self.tabs.iter().position(|t| t.note_id == detail.id) {
            self.active_tab = existing_idx;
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
            scroll_to_line: scroll_line,
            layout_cache: None,
        };

        if open_in_new_tab || self.tabs.is_empty() {
            self.tabs.push(new_tab);
            self.active_tab = self.tabs.len() - 1;
        } else if let Some(slot) = self.tabs.get_mut(self.active_tab) {
            if !slot.dirty {
                *slot = new_tab;
            } else {
                self.tabs.push(new_tab);
                self.active_tab = self.tabs.len() - 1;
            }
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
            || self.explorer.inline_rename.is_some()
        {
            return;
        }

        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::COMMAND, Key::K) {
                actions.push(UiAction::OpenQuickSwitcher);
            }
            if i.consume_key(Modifiers::COMMAND, Key::S) {
                actions.push(UiAction::SaveActiveNote);
            }
            if i.consume_key(Modifiers::COMMAND, Key::N) {
                actions.push(UiAction::OpenNewNotePrompt);
            }
            if i.consume_key(Modifiers::COMMAND, Key::E) {
                if let Some(tab) = self.tabs.get(self.active_tab) {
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
            if i.consume_key(Modifiers::COMMAND, Key::W) && !self.tabs.is_empty() {
                actions.push(UiAction::CloseTab(self.active_tab));
            }
        });
    }

    fn process_actions(&mut self, actions: Vec<UiAction>) {
        for action in actions {
            match action {
                UiAction::OpenNote {
                    note_id,
                    new_tab,
                    line,
                } => {
                    if let Some(idx) = self.tabs.iter().position(|t| t.note_id == note_id) {
                        self.active_tab = idx;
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
                        });
                    }
                }
                UiAction::OpenOrCreateTarget {
                    raw_target,
                    new_tab,
                } => {
                    let _ = self.worker.send(WorkerCommand::OpenOrCreateTarget {
                        raw_target,
                        open_in_new_tab: new_tab,
                    });
                }
                UiAction::SelectTab(idx) => {
                    if idx < self.tabs.len() {
                        self.active_tab = idx;
                    }
                }
                UiAction::CloseTab(idx) => {
                    if idx < self.tabs.len() {
                        self.tabs.remove(idx);
                        if self.tabs.is_empty() {
                            self.active_tab = 0;
                        } else if idx < self.active_tab {
                            self.active_tab -= 1;
                        } else if self.active_tab >= self.tabs.len() {
                            self.active_tab = self.tabs.len() - 1;
                        }
                    }
                }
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
                    if let Some(tab) = self.tabs.get_mut(self.active_tab) {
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
                        if let Some(tab) = self.tabs.get(self.active_tab) {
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
            }
        }
    }

    fn close_tabs_matching<F>(&mut self, predicate: F)
    where
        F: Fn(&OpenTab) -> bool,
    {
        let active_id = self.tabs.get(self.active_tab).map(|t| t.note_id);
        self.tabs.retain(|t| !predicate(t));
        if self.tabs.is_empty() {
            self.active_tab = 0;
        } else if let Some(prev_id) = active_id {
            if let Some(new_idx) = self.tabs.iter().position(|t| t.note_id == prev_id) {
                self.active_tab = new_idx;
            } else if self.active_tab >= self.tabs.len() {
                self.active_tab = self.tabs.len() - 1;
            }
        } else if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }
    }

    fn save_active_tab(&mut self) {
        let Some(tab) = self.tabs.get(self.active_tab) else {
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
        let focus_note = self.tabs.get(self.active_tab).map(|t| t.note_id);
        let _ = self.worker.send(WorkerCommand::BuildGraph {
            focus_note,
            config: self.graph_config.clone(),
        });
    }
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
                    self.quick_switcher.is_open,
                    &mut actions,
                );
            });

        // 2. 24px Bottom Telemetry Status Bar
        let active_tab_ref = self.tabs.get(self.active_tab);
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
                let active_id = self.tabs.get(self.active_tab).map(|t| t.note_id);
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

        // 4. Collapsible 280px Right Outline & Linked Mentions Inspector
        if self.inspector_open && self.center_mode == CenterMode::Editor {
            let active_tab_ref = self.tabs.get(self.active_tab);
            Panel::right("notef_inspector")
                .default_size(INSPECTOR_WIDTH)
                .size_range(220.0..=400.0)
                .frame(panel_frame(BG_PANEL))
                .show_separator_line(true)
                .show(ui, |ui| {
                    render_inspector_panel(ui, active_tab_ref, &mut actions);
                });
        }

        // 5. Center Workspace (Tab Strip + Editor or Knowledge Graph)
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
                        self.center_mode,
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
                    if let (Some(vault), Some(tab)) =
                        (&self.vault, self.tabs.get_mut(self.active_tab))
                    {
                        render_editor_pane(ui, tab, vault, &mut actions);
                    } else {
                        render_empty_editor_state(ui, &mut actions);
                    }
                }
            });
        });

        self.process_actions(actions);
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
