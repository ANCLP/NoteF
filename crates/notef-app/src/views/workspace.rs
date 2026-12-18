//! Main workspace chrome: Welcome screen, 44px icon rail, 260px Vault Explorer,
//! 36px tab strip, 280px Document Outline & Linked Mentions inspector, and 24px status bar.

use std::collections::{BTreeMap, BTreeSet};

use egui::{
    Align, Color32, CursorIcon, FontFamily, FontId, Frame, Id, Key, Layout, Margin, Modal, Pos2,
    Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, Vec2,
};
use notef_core::NoteId;

use crate::export::ExportFormat;
use crate::graph_sim::GraphSimulation;
use crate::theme::{
    ACCENT_ERROR, ACCENT_LINK, ACCENT_PRIMARY, ACCENT_TAG, ACCENT_WARN, BG_CANVAS, BG_ELEVATED,
    BG_HOVER, BG_PANEL, BORDER_FOCUS, BORDER_HAIRLINE, FONT_CHROME_SIZE, FONT_H1_SIZE,
    FONT_H2_SIZE, FONT_MONO_SIZE, ICON_RAIL_WIDTH, INSPECTOR_WIDTH, RADIUS_EIGHT, RADIUS_FOUR,
    RADIUS_PILL, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS, STATUS_BAR_HEIGHT, TAB_BAR_HEIGHT,
    TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, TREE_ROW_HEIGHT,
};
use crate::views::{
    CenterMode, DeletePromptState, DeleteTarget, ExportModalState, InlineRenameState,
    NewFolderPromptState, NewNotePromptState, OpenTab, RenameTarget, SplitContent, UiAction,
};
use crate::worker::{NoteSummary, VaultSnapshot};

/// State owned by the Vault Explorer tree (collapsed folder set, filter query, and inline rename).
#[derive(Debug, Default)]
pub struct ExplorerState {
    /// Live filename/path filter string.
    pub filter_query: String,
    /// Set of collapsed relative folder paths.
    pub collapsed_folders: BTreeSet<String>,
    /// Active inline rename editor state (if any).
    pub inline_rename: Option<InlineRenameState>,
}

/// Renders the Welcome screen when no vault has been opened yet.
pub fn render_welcome_view(
    ui: &mut Ui,
    banner: Option<&(bool, String)>,
    actions: &mut Vec<UiAction>,
) {
    let rect = ui.available_rect_before_wrap();
    ui.painter().rect_filled(rect, 0.0, BG_CANVAS);

    if let Some((is_error, msg)) = banner {
        render_banner(ui, *is_error, msg, actions);
    }

    ui.centered_and_justified(|ui| {
        Frame::new()
            .fill(BG_PANEL)
            .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
            .corner_radius(RADIUS_EIGHT)
            .inner_margin(Margin::same(28))
            .show(ui, |ui| {
                ui.set_max_width(460.0);
                ui.vertical_centered(|ui| {
                    Frame::new()
                        .fill(BG_ELEVATED)
                        .stroke(Stroke::new(1.0, BORDER_FOCUS))
                        .corner_radius(RADIUS_EIGHT)
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("NF")
                                    .font(FontId::new(FONT_H2_SIZE, FontFamily::Monospace))
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                        });

                    ui.add_space(SPACE_MD);
                    ui.label(
                        RichText::new("NoteF")
                            .font(FontId::new(FONT_H1_SIZE, FontFamily::Proportional))
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.add_space(SPACE_XS);
                    ui.label(
                        RichText::new("Local-first, pure-Rust Markdown knowledge workspace")
                            .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                            .color(TEXT_SECONDARY),
                    );
                    ui.add_space(SPACE_LG);

                    ui.horizontal(|ui| {
                        ui.add_space(48.0);
                        let open_btn = ui.add_sized(
                            [160.0, 34.0],
                            egui::Button::new(
                                RichText::new("Open Vault...")
                                    .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            )
                            .fill(ACCENT_PRIMARY)
                            .stroke(Stroke::new(1.0, BORDER_FOCUS))
                            .corner_radius(RADIUS_FOUR),
                        );
                        if open_btn.clicked() {
                            actions.push(UiAction::OpenVaultDialog);
                        }

                        ui.add_space(SPACE_SM);

                        let demo_btn = ui.add_sized(
                            [170.0, 34.0],
                            egui::Button::new(
                                RichText::new("Create Demo Vault")
                                    .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                                    .color(TEXT_PRIMARY),
                            )
                            .fill(BG_ELEVATED)
                            .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                            .corner_radius(RADIUS_FOUR),
                        );
                        if demo_btn.clicked() {
                            actions.push(UiAction::CreateDemoVault);
                        }
                    });

                    ui.add_space(SPACE_LG);
                    ui.label(
                        RichText::new(
                            "Ctrl+K Quick Switcher  ·  Ctrl+G Knowledge Graph  ·  Ctrl+N New Note",
                        )
                        .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                        .color(TEXT_MUTED),
                    );
                });
            });
    });
}

/// Renders the 44px left activity/icon rail.
pub fn render_icon_rail(
    ui: &mut Ui,
    sidebar_open: bool,
    center_mode: CenterMode,
    split_active: bool,
    quick_switcher_open: bool,
    mcp_open: bool,
    actions: &mut Vec<UiAction>,
) {
    ui.set_width(ICON_RAIL_WIDTH);
    ui.vertical_centered(|ui| {
        ui.add_space(SPACE_SM);

        // Brand badge
        Frame::new()
            .fill(BG_ELEVATED)
            .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
            .corner_radius(RADIUS_FOUR)
            .inner_margin(Margin::symmetric(6, 5))
            .show(ui, |ui| {
                ui.label(
                    RichText::new("NF")
                        .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                        .strong()
                        .color(TEXT_PRIMARY),
                );
            });

        ui.add_space(SPACE_MD);

        if rail_button(
            ui,
            RailIcon::Explorer,
            sidebar_open && center_mode == CenterMode::Editor && !quick_switcher_open,
            "Vault Explorer (Ctrl+\\)",
        ) {
            actions.push(UiAction::ToggleSidebar);
        }
        if rail_button(
            ui,
            RailIcon::Search,
            quick_switcher_open,
            "Quick Switcher & Search (Ctrl+K)",
        ) {
            actions.push(UiAction::OpenQuickSwitcher);
        }
        if rail_button(
            ui,
            RailIcon::Graph,
            center_mode == CenterMode::Graph,
            "Knowledge Graph (Ctrl+G)",
        ) {
            let next = if center_mode == CenterMode::Graph {
                CenterMode::Editor
            } else {
                CenterMode::Graph
            };
            actions.push(UiAction::SetCenterMode(next));
        }
        if rail_button(
            ui,
            RailIcon::Split,
            split_active,
            "Split Research Pane (Ctrl+Shift+S)",
        ) {
            actions.push(UiAction::ToggleSplitPane);
        }
        if rail_button(ui, RailIcon::NewNote, false, "New Note (Ctrl+N)") {
            actions.push(UiAction::OpenNewNotePrompt);
        }

        ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
            ui.add_space(SPACE_SM);
            if rail_button(ui, RailIcon::OpenVault, false, "Open Another Vault...") {
                actions.push(UiAction::OpenVaultDialog);
            }
            if rail_button(ui, RailIcon::Mcp, mcp_open, "MCP Server Setup") {
                actions.push(UiAction::OpenMcpConfig);
            }
        });
    });
}

#[derive(Clone, Copy)]
enum RailIcon {
    Explorer,
    Search,
    Graph,
    Split,
    NewNote,
    Mcp,
    OpenVault,
}

fn rail_button(ui: &mut Ui, icon: RailIcon, active: bool, tooltip: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ICON_RAIL_WIDTH, 36.0), Sense::click());
    if active {
        ui.painter().rect_filled(rect, 0.0, BG_ELEVATED);
        let bar = Rect::from_min_size(rect.min, Vec2::new(2.0, rect.height()));
        ui.painter().rect_filled(bar, 0.0, BORDER_FOCUS);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 0.0, BG_HOVER);
    }

    let fg = if active {
        Color32::from_rgb(0xC0, 0xC1, 0xFF)
    } else if resp.hovered() {
        TEXT_PRIMARY
    } else {
        TEXT_SECONDARY
    };

    paint_rail_icon(ui.painter(), rect.center(), icon, fg);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.on_hover_text(tooltip).clicked()
}

fn paint_rail_icon(painter: &egui::Painter, c: Pos2, icon: RailIcon, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    match icon {
        RailIcon::Explorer => {
            let folder = Rect::from_center_size(c + Vec2::new(0.0, 1.0), Vec2::new(15.0, 11.0));
            painter.rect_stroke(folder, 2.0, stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(folder.left() + 1.0, folder.top() - 2.0),
                    Pos2::new(folder.left() + 6.0, folder.top() - 2.0),
                ],
                stroke,
            );
        }
        RailIcon::Search => {
            let center = c - Vec2::new(1.5, 1.5);
            painter.circle_stroke(center, 5.5, stroke);
            painter.line_segment(
                [center + Vec2::new(4.0, 4.0), center + Vec2::new(8.0, 8.0)],
                stroke,
            );
        }
        RailIcon::Graph => {
            let p1 = c + Vec2::new(-5.5, 3.0);
            let p2 = c + Vec2::new(0.0, -5.0);
            let p3 = c + Vec2::new(5.5, 3.5);
            painter.line_segment([p1, p2], stroke);
            painter.line_segment([p2, p3], stroke);
            painter.line_segment([p1, p3], stroke);
            painter.circle_filled(p1, 2.5, color);
            painter.circle_filled(p2, 2.5, color);
            painter.circle_filled(p3, 2.5, color);
        }
        RailIcon::Split => {
            let box_rect = Rect::from_center_size(c, Vec2::new(15.0, 12.0));
            painter.rect_stroke(box_rect, 2.0, stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(c.x, box_rect.top()),
                    Pos2::new(c.x, box_rect.bottom()),
                ],
                stroke,
            );
        }
        RailIcon::NewNote => {
            let page = Rect::from_center_size(c, Vec2::new(13.0, 15.0));
            painter.rect_stroke(page, 2.0, stroke, egui::StrokeKind::Inside);
            painter.line_segment([c - Vec2::new(3.5, 0.0), c + Vec2::new(3.5, 0.0)], stroke);
            painter.line_segment([c - Vec2::new(0.0, 3.5), c + Vec2::new(0.0, 3.5)], stroke);
        }
        RailIcon::Mcp => {
            let box_rect = Rect::from_center_size(c, Vec2::new(15.0, 11.0));
            painter.rect_stroke(box_rect, 2.0, stroke, egui::StrokeKind::Inside);
            painter.circle_filled(c - Vec2::new(3.5, 0.0), 1.6, color);
            painter.circle_filled(c + Vec2::new(3.5, 0.0), 1.6, color);
            painter.line_segment([c - Vec2::new(1.8, 0.0), c + Vec2::new(1.8, 0.0)], stroke);
        }
        RailIcon::OpenVault => {
            let box_rect = Rect::from_center_size(c, Vec2::new(14.0, 14.0));
            painter.rect_stroke(box_rect, 2.0, stroke, egui::StrokeKind::Inside);
            painter.circle_stroke(c, 2.2, stroke);
        }
    }
}

/// Renders the collapsible 260px Vault Explorer sidebar.
pub fn render_vault_explorer(
    ui: &mut Ui,
    vault: &VaultSnapshot,
    explorer: &mut ExplorerState,
    active_note_id: Option<NoteId>,
    actions: &mut Vec<UiAction>,
) {
    // Header (36px)
    let header_rect = Rect::from_min_size(
        ui.cursor().min,
        Vec2::new(ui.available_width(), TAB_BAR_HEIGHT),
    );
    ui.allocate_ui_with_layout(
        header_rect.size(),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.add_space(SPACE_MD);
            ui.label(
                RichText::new(&vault.vault_name)
                    .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.label(
                RichText::new(format!("{}", vault.notes.len()))
                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                    .color(TEXT_MUTED),
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(SPACE_SM);
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("+")
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(TEXT_SECONDARY),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE),
                    )
                    .on_hover_text("New Note (Ctrl+N)")
                    .clicked()
                {
                    actions.push(UiAction::OpenNewNotePrompt);
                }

                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("+F")
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(TEXT_SECONDARY),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE),
                    )
                    .on_hover_text("New Folder")
                    .clicked()
                {
                    actions.push(UiAction::OpenNewFolderPrompt {
                        parent_folder: None,
                    });
                }

                let collapse_all = ui
                    .add(
                        egui::Button::new(
                            RichText::new("[-]")
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(TEXT_MUTED),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE),
                    )
                    .on_hover_text("Collapse / Expand All Folders");
                if collapse_all.clicked() {
                    if explorer.collapsed_folders.is_empty() {
                        collapse_all_folders(
                            &vault.folders,
                            &vault.notes,
                            &mut explorer.collapsed_folders,
                        );
                    } else {
                        explorer.collapsed_folders.clear();
                    }
                }
            });
        },
    );

    let sep = ui.available_rect_before_wrap();
    ui.painter()
        .hline(sep.x_range(), sep.top(), Stroke::new(1.0, BORDER_HAIRLINE));

    // Filter input
    Frame::new()
        .inner_margin(Margin::same(SPACE_SM as i8))
        .show(ui, |ui| {
            ui.add(
                TextEdit::singleline(&mut explorer.filter_query)
                    .desired_width(ui.available_width())
                    .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                    .hint_text("Filter files..."),
            );
        });

    let sep2 = ui.available_rect_before_wrap();
    ui.painter().hline(
        sep2.x_range(),
        sep2.top(),
        Stroke::new(1.0, BORDER_HAIRLINE),
    );

    // Tree scroll area
    let filter_lower = explorer.filter_query.trim().to_lowercase();
    let tree = build_folder_tree(&vault.notes, &vault.folders, &filter_lower);

    let (rename_enter, rename_esc) = if explorer.inline_rename.is_some() {
        ui.ctx().input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, Key::Enter),
                i.consume_key(egui::Modifiers::NONE, Key::Escape),
            )
        })
    } else {
        (false, false)
    };

    if rename_esc {
        explorer.inline_rename = None;
    }

    let mut pending_rename_start: Option<InlineRenameState> = None;
    let mut clear_rename = false;

    ScrollArea::vertical()
        .id_salt("vault_explorer_tree")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(SPACE_XS);
            render_tree_node(
                ui,
                &tree,
                "",
                0,
                &mut explorer.collapsed_folders,
                explorer.inline_rename.as_mut(),
                rename_enter,
                &mut clear_rename,
                &mut pending_rename_start,
                !filter_lower.is_empty(),
                active_note_id,
                actions,
            );

            // Trailing empty space context menu
            let remaining_h = ui.available_height().max(80.0);
            let remaining_w = ui.available_width();
            let (_empty_rect, empty_resp) =
                ui.allocate_exact_size(Vec2::new(remaining_w, remaining_h), Sense::click());
            empty_resp.context_menu(|ui| {
                if ui.button("New Note...").clicked() {
                    actions.push(UiAction::OpenNewNotePrompt);
                    ui.close();
                }
                if ui.button("New Folder...").clicked() {
                    actions.push(UiAction::OpenNewFolderPrompt {
                        parent_folder: None,
                    });
                    ui.close();
                }
                ui.separator();
                let label = if explorer.collapsed_folders.is_empty() {
                    "Collapse All"
                } else {
                    "Expand All"
                };
                if ui.button(label).clicked() {
                    if explorer.collapsed_folders.is_empty() {
                        collapse_all_folders(
                            &vault.folders,
                            &vault.notes,
                            &mut explorer.collapsed_folders,
                        );
                    } else {
                        explorer.collapsed_folders.clear();
                    }
                    ui.close();
                }
            });
        });

    if clear_rename {
        explorer.inline_rename = None;
    }
    if let Some(next_rename) = pending_rename_start {
        explorer.inline_rename = Some(next_rename);
    }
}

fn collapse_all_folders(
    folders: &[String],
    notes: &[NoteSummary],
    collapsed: &mut BTreeSet<String>,
) {
    for dir in folders {
        for prefix in folder_prefixes(dir) {
            collapsed.insert(prefix);
        }
    }
    for n in notes {
        if let Some((dir, _)) = n.rel_path.rsplit_once('/') {
            for prefix in folder_prefixes(dir) {
                collapsed.insert(prefix);
            }
        }
    }
}

#[derive(Default)]
struct FolderNode<'a> {
    folders: BTreeMap<&'a str, FolderNode<'a>>,
    files: Vec<&'a NoteSummary>,
    total_files: usize,
}

fn build_folder_tree<'a>(
    notes: &'a [NoteSummary],
    folders: &'a [String],
    filter_lower: &str,
) -> FolderNode<'a> {
    let mut root = FolderNode::default();

    for dir in folders {
        if !filter_lower.is_empty() && !dir.to_lowercase().contains(filter_lower) {
            continue;
        }
        let mut curr = &mut root;
        for seg in dir.split('/') {
            if !seg.is_empty() {
                curr = curr.folders.entry(seg).or_default();
            }
        }
    }

    for note in notes {
        if !filter_lower.is_empty()
            && !note.rel_path.to_lowercase().contains(filter_lower)
            && !note.title.to_lowercase().contains(filter_lower)
        {
            continue;
        }
        let mut curr = &mut root;
        curr.total_files += 1;
        let parts: Vec<&str> = note.rel_path.split('/').collect();
        if parts.len() > 1 {
            for &dir in &parts[..parts.len() - 1] {
                curr = curr.folders.entry(dir).or_default();
                curr.total_files += 1;
            }
        }
        curr.files.push(note);
    }
    root
}

#[allow(clippy::too_many_arguments)]
fn render_tree_node(
    ui: &mut Ui,
    node: &FolderNode<'_>,
    parent_path: &str,
    depth: usize,
    collapsed: &mut BTreeSet<String>,
    mut inline_rename: Option<&mut InlineRenameState>,
    rename_enter: bool,
    clear_rename: &mut bool,
    pending_rename_start: &mut Option<InlineRenameState>,
    force_expand: bool,
    active_note_id: Option<NoteId>,
    actions: &mut Vec<UiAction>,
) {
    for (folder_name, child) in &node.folders {
        let full_path = if parent_path.is_empty() {
            (*folder_name).to_string()
        } else {
            format!("{parent_path}/{folder_name}")
        };
        let is_collapsed = !force_expand && collapsed.contains(&full_path);

        let renaming_this_folder = inline_rename.as_ref().is_some_and(|r| {
            matches!(&r.target, RenameTarget::Folder { old_rel_path } if old_rel_path == &full_path)
        });

        if renaming_this_folder {
            if let Some(rename) = inline_rename.as_deref_mut() {
                let indent = SPACE_SM + (depth as f32) * 14.0;
                ui.horizontal(|ui| {
                    ui.add_space(indent);
                    let te = ui.add(
                        TextEdit::singleline(&mut rename.input)
                            .desired_width((ui.available_width() - SPACE_SM).max(60.0))
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace)),
                    );
                    if rename.focus_input {
                        te.request_focus();
                        rename.focus_input = false;
                    }
                });
                if rename_enter {
                    let trimmed = rename.input.trim().to_string();
                    if !trimmed.is_empty() {
                        actions.push(UiAction::RenameFolder {
                            old_rel_path: full_path.clone(),
                            new_rel_path: trimmed,
                        });
                    }
                    *clear_rename = true;
                }
            }
        } else {
            let width = ui.available_width();
            let (rect, resp) =
                ui.allocate_exact_size(Vec2::new(width, TREE_ROW_HEIGHT), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(rect, 0.0, BG_HOVER);
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }

            let indent = SPACE_SM + (depth as f32) * 14.0;
            let chevron = if is_collapsed { ">" } else { "v" };
            ui.painter().text(
                Pos2::new(rect.left() + indent, rect.center().y),
                egui::Align2::LEFT_CENTER,
                chevron,
                FontId::new(FONT_MONO_SIZE, FontFamily::Monospace),
                TEXT_MUTED,
            );
            ui.painter().text(
                Pos2::new(rect.left() + indent + 16.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                *folder_name,
                FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional),
                TEXT_SECONDARY,
            );
            ui.painter().text(
                Pos2::new(rect.right() - SPACE_SM, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                format!("{}", child.total_files),
                FontId::new(FONT_MONO_SIZE, FontFamily::Monospace),
                TEXT_MUTED,
            );

            if resp.clicked() {
                if is_collapsed {
                    collapsed.remove(&full_path);
                } else {
                    collapsed.insert(full_path.clone());
                }
            }

            resp.context_menu(|ui| {
                if ui.button("New Note Here...").clicked() {
                    actions.push(UiAction::OpenNewNotePromptInFolder {
                        folder_rel_path: full_path.clone(),
                    });
                    ui.close();
                }
                if ui.button("New Subfolder...").clicked() {
                    actions.push(UiAction::OpenNewFolderPrompt {
                        parent_folder: Some(full_path.clone()),
                    });
                    ui.close();
                }
                ui.separator();
                if ui.button("Rename Folder").clicked() {
                    *pending_rename_start = Some(InlineRenameState {
                        target: RenameTarget::Folder {
                            old_rel_path: full_path.clone(),
                        },
                        input: full_path.clone(),
                        update_backlinks: false,
                        focus_input: true,
                    });
                    ui.close();
                }
                if ui.button("Copy Folder Path").clicked() {
                    ui.ctx().copy_text(full_path.clone());
                    ui.close();
                }
                if ui.button("Reveal in File Explorer").clicked() {
                    actions.push(UiAction::RevealInFileExplorer {
                        rel_path: full_path.clone(),
                    });
                    ui.close();
                }
                ui.separator();
                if ui
                    .button(RichText::new("Delete Folder...").color(ACCENT_ERROR))
                    .clicked()
                {
                    actions.push(UiAction::PromptDeleteFolder {
                        rel_path: full_path.clone(),
                    });
                    ui.close();
                }
            });
        }

        if !is_collapsed {
            render_tree_node(
                ui,
                child,
                &full_path,
                depth + 1,
                collapsed,
                inline_rename.as_deref_mut(),
                rename_enter,
                clear_rename,
                pending_rename_start,
                force_expand,
                active_note_id,
                actions,
            );
        }
    }

    for note in &node.files {
        let renaming_this_note = inline_rename.as_ref().is_some_and(
            |r| matches!(&r.target, RenameTarget::Note { note_id, .. } if *note_id == note.id),
        );

        if renaming_this_note {
            if let Some(rename) = inline_rename.as_deref_mut() {
                let indent = SPACE_SM + (depth as f32) * 14.0 + 8.0;
                ui.horizontal(|ui| {
                    ui.add_space(indent);
                    let te = ui.add(
                        TextEdit::singleline(&mut rename.input)
                            .desired_width((ui.available_width() - SPACE_SM).max(60.0))
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace)),
                    );
                    if rename.focus_input {
                        te.request_focus();
                        rename.focus_input = false;
                    }
                });
                ui.horizontal(|ui| {
                    ui.add_space(indent);
                    ui.checkbox(
                        &mut rename.update_backlinks,
                        "Update incoming [[wikilinks]]",
                    );
                });
                if rename_enter {
                    let trimmed = rename.input.trim().to_string();
                    if !trimmed.is_empty() {
                        actions.push(UiAction::RenameNote {
                            note_id: note.id,
                            new_rel_path: trimmed,
                            update_backlinks: rename.update_backlinks,
                        });
                    }
                    *clear_rename = true;
                }
            }
            continue;
        }

        let is_active = active_note_id == Some(note.id);
        let width = ui.available_width();
        let (rect, resp) =
            ui.allocate_exact_size(Vec2::new(width, TREE_ROW_HEIGHT), Sense::click());

        if is_active {
            ui.painter().rect_filled(rect, 0.0, BG_ELEVATED);
            let bar = Rect::from_min_size(rect.min, Vec2::new(2.0, rect.height()));
            ui.painter().rect_filled(bar, 0.0, BORDER_FOCUS);
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, 0.0, BG_HOVER);
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        let file_name = note
            .rel_path
            .rsplit('/')
            .next()
            .unwrap_or(note.rel_path.as_str());
        let indent = SPACE_SM + (depth as f32) * 14.0 + 14.0;
        let dot_color = if is_active {
            ACCENT_PRIMARY
        } else {
            TEXT_MUTED
        };
        ui.painter().circle_filled(
            Pos2::new(rect.left() + indent, rect.center().y),
            2.5,
            dot_color,
        );

        let text_color = if is_active {
            TEXT_PRIMARY
        } else {
            TEXT_SECONDARY
        };
        let max_label_w = (rect.right() - (rect.left() + indent + 10.0) - SPACE_SM).max(40.0);
        let mut job = egui::text::LayoutJob::simple_singleline(
            file_name.to_string(),
            FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional),
            text_color,
        );
        job.wrap.max_width = max_label_w;
        job.wrap.max_rows = 1;
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        ui.painter().galley(
            Pos2::new(
                rect.left() + indent + 10.0,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            text_color,
        );

        if resp.clicked() {
            actions.push(UiAction::OpenNote {
                note_id: note.id,
                new_tab: ui.input(|i| i.modifiers.command),
                open_in_split: false,
                line: None,
            });
            actions.push(UiAction::SetCenterMode(CenterMode::Editor));
        }

        resp.context_menu(|ui| {
            if ui.button("Open").clicked() {
                actions.push(UiAction::OpenNote {
                    note_id: note.id,
                    new_tab: false,
                    open_in_split: false,
                    line: None,
                });
                actions.push(UiAction::SetCenterMode(CenterMode::Editor));
                ui.close();
            }
            if ui.button("Open in New Tab").clicked() {
                actions.push(UiAction::OpenNote {
                    note_id: note.id,
                    new_tab: true,
                    open_in_split: false,
                    line: None,
                });
                actions.push(UiAction::SetCenterMode(CenterMode::Editor));
                ui.close();
            }
            if ui.button("Open in Split").clicked() {
                actions.push(UiAction::OpenNote {
                    note_id: note.id,
                    new_tab: true,
                    open_in_split: true,
                    line: None,
                });
                actions.push(UiAction::SetCenterMode(CenterMode::Editor));
                ui.close();
            }
            ui.separator();
            if ui.button("Rename (F2)").clicked() {
                *pending_rename_start = Some(InlineRenameState {
                    target: RenameTarget::Note {
                        note_id: note.id,
                        old_rel_path: note.rel_path.clone(),
                    },
                    input: note.rel_path.clone(),
                    update_backlinks: true,
                    focus_input: true,
                });
                ui.close();
            }
            if ui.button("Duplicate").clicked() {
                actions.push(UiAction::DuplicateNote { note_id: note.id });
                ui.close();
            }
            if ui.button("Export...").clicked() {
                actions.push(UiAction::OpenExportModal { note_id: note.id });
                ui.close();
            }
            ui.separator();
            if ui.button("Copy Relative Path").clicked() {
                ui.ctx().copy_text(note.rel_path.clone());
                ui.close();
            }
            if ui.button("Reveal in File Explorer").clicked() {
                actions.push(UiAction::RevealInFileExplorer {
                    rel_path: note.rel_path.clone(),
                });
                ui.close();
            }
            ui.separator();
            if ui
                .button(RichText::new("Delete...").color(ACCENT_ERROR))
                .clicked()
            {
                actions.push(UiAction::PromptDeleteNote { note_id: note.id });
                ui.close();
            }
        });
    }
}

fn folder_prefixes(dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut acc = String::new();
    for seg in dir.split('/') {
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(seg);
        out.push(acc.clone());
    }
    out
}

/// Renders the 36px top tab strip + reading/inspector/graph/split controls.
#[allow(clippy::too_many_arguments)]
pub fn render_tab_strip(
    ui: &mut Ui,
    tabs: &mut [OpenTab],
    active_tab: usize,
    focused_tab: usize,
    center_mode: CenterMode,
    split_content: SplitContent,
    inspector_open: bool,
    graph_node_count: usize,
    actions: &mut Vec<UiAction>,
) {
    ui.set_height(TAB_BAR_HEIGHT);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;

        if center_mode == CenterMode::Graph {
            let label = format!("Vault Graph ({graph_node_count} nodes)");
            let resp = draw_tab_item(ui, &label, false, true, false, false);
            if resp.close_clicked {
                actions.push(UiAction::SetCenterMode(CenterMode::Editor));
            }
        }

        for (idx, tab) in tabs.iter().enumerate() {
            let is_active = center_mode == CenterMode::Editor && idx == active_tab;
            let is_split = center_mode == CenterMode::Editor
                && matches!(split_content, SplitContent::Note(s) if s == idx);
            let file_name = tab
                .rel_path
                .rsplit('/')
                .next()
                .unwrap_or(tab.rel_path.as_str());
            let resp = draw_tab_item(ui, file_name, tab.dirty, is_active, is_split, true);
            if resp.close_clicked {
                actions.push(UiAction::CloseTab(idx));
            } else if resp.selected {
                actions.push(UiAction::SelectTab(idx));
                actions.push(UiAction::SetCenterMode(CenterMode::Editor));
            }
        }

        // New note '+' button
        let (plus_rect, plus_resp) =
            ui.allocate_exact_size(Vec2::new(32.0, TAB_BAR_HEIGHT), Sense::click());
        if plus_resp.hovered() {
            ui.painter().rect_filled(plus_rect, 0.0, BG_HOVER);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        ui.painter().text(
            plus_rect.center(),
            egui::Align2::CENTER_CENTER,
            "+",
            FontId::new(15.0, FontFamily::Monospace),
            TEXT_MUTED,
        );
        if plus_resp.on_hover_text("New Note (Ctrl+N)").clicked() {
            actions.push(UiAction::OpenNewNotePrompt);
        }

        // Right-aligned view controls
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(SPACE_SM);

            let insp_label = if inspector_open {
                "Inspector"
            } else {
                "Outline"
            };
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(insp_label)
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(if inspector_open {
                                TEXT_PRIMARY
                            } else {
                                TEXT_SECONDARY
                            }),
                    )
                    .fill(if inspector_open {
                        BG_ELEVATED
                    } else {
                        BG_PANEL
                    })
                    .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                    .corner_radius(RADIUS_FOUR),
                )
                .on_hover_text("Toggle Inspector (Ctrl+Shift+I)")
                .clicked()
            {
                actions.push(UiAction::ToggleInspector);
            }

            ui.add_space(SPACE_XS);

            if let Some(tab) = tabs.get(focused_tab) {
                let mode_label = if tab.reading_mode { "Edit" } else { "Read" };
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(mode_label)
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(if tab.reading_mode {
                                    ACCENT_LINK
                                } else {
                                    TEXT_SECONDARY
                                }),
                        )
                        .fill(BG_ELEVATED)
                        .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                        .corner_radius(RADIUS_FOUR),
                    )
                    .on_hover_text("Toggle Reading / Edit View (Ctrl+Shift+R)")
                    .clicked()
                {
                    actions.push(UiAction::ToggleReadingMode);
                }

                ui.add_space(SPACE_XS);

                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Export")
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(TEXT_SECONDARY),
                        )
                        .fill(BG_ELEVATED)
                        .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                        .corner_radius(RADIUS_FOUR),
                    )
                    .on_hover_text("Export Note (Ctrl+E)")
                    .clicked()
                {
                    actions.push(UiAction::OpenExportModal {
                        note_id: tab.note_id,
                    });
                }
            }

            ui.add_space(SPACE_XS);

            let split_active = split_content != SplitContent::None;
            if ui
                .add(
                    egui::Button::new(
                        RichText::new("Split")
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(if split_active {
                                ACCENT_LINK
                            } else {
                                TEXT_SECONDARY
                            }),
                    )
                    .fill(BG_ELEVATED)
                    .stroke(Stroke::new(
                        1.0,
                        if split_active {
                            BORDER_FOCUS
                        } else {
                            BORDER_HAIRLINE
                        },
                    ))
                    .corner_radius(RADIUS_FOUR),
                )
                .on_hover_text("Toggle Split Research Pane (Ctrl+Shift+S)")
                .clicked()
            {
                actions.push(UiAction::ToggleSplitPane);
            }

            ui.add_space(SPACE_XS);

            let graph_active = center_mode == CenterMode::Graph;
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(if graph_active { "Editor" } else { "Graph" })
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(if graph_active {
                                ACCENT_PRIMARY
                            } else {
                                TEXT_SECONDARY
                            }),
                    )
                    .fill(BG_ELEVATED)
                    .stroke(Stroke::new(
                        1.0,
                        if graph_active {
                            BORDER_FOCUS
                        } else {
                            BORDER_HAIRLINE
                        },
                    ))
                    .corner_radius(RADIUS_FOUR),
                )
                .on_hover_text("Toggle Knowledge Graph (Ctrl+G)")
                .clicked()
            {
                let next = if graph_active {
                    CenterMode::Editor
                } else {
                    CenterMode::Graph
                };
                actions.push(UiAction::SetCenterMode(next));
            }
        });
    });
}

struct TabHit {
    selected: bool,
    close_clicked: bool,
}

fn draw_tab_item(
    ui: &mut Ui,
    label: &str,
    dirty: bool,
    active: bool,
    is_split: bool,
    allow_select: bool,
) -> TabHit {
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional),
        if active || is_split {
            TEXT_PRIMARY
        } else {
            TEXT_SECONDARY
        },
    );
    let tab_w = (galley.size().x + 48.0).clamp(110.0, 220.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(tab_w, TAB_BAR_HEIGHT), Sense::click());

    let bg = if active {
        BG_CANVAS
    } else if is_split {
        BG_ELEVATED
    } else if resp.hovered() {
        BG_HOVER
    } else {
        BG_PANEL
    };
    ui.painter().rect_filled(rect, 0.0, bg);
    ui.painter().vline(
        rect.right(),
        rect.y_range(),
        Stroke::new(1.0, BORDER_HAIRLINE),
    );
    if active {
        let top = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 2.0));
        ui.painter().rect_filled(top, 0.0, BORDER_FOCUS);
    } else if is_split {
        let top = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 2.0));
        ui.painter().rect_filled(top, 0.0, ACCENT_LINK);
    }

    let dot_color = if dirty {
        ACCENT_WARN
    } else if active {
        ACCENT_PRIMARY
    } else if is_split {
        ACCENT_LINK
    } else {
        TEXT_MUTED
    };
    ui.painter().circle_filled(
        Pos2::new(rect.left() + 12.0, rect.center().y),
        3.0,
        dot_color,
    );

    ui.painter().galley(
        Pos2::new(rect.left() + 22.0, rect.center().y - galley.size().y * 0.5),
        galley,
        if active { TEXT_PRIMARY } else { TEXT_SECONDARY },
    );

    let close_rect = Rect::from_center_size(
        Pos2::new(rect.right() - 14.0, rect.center().y),
        Vec2::new(16.0, 16.0),
    );
    let close_hovered = ui
        .ctx()
        .pointer_latest_pos()
        .is_some_and(|p| close_rect.contains(p));
    let close_color = if close_hovered {
        TEXT_PRIMARY
    } else {
        TEXT_MUTED
    };
    ui.painter().text(
        close_rect.center(),
        egui::Align2::CENTER_CENTER,
        "x",
        FontId::new(12.0, FontFamily::Monospace),
        close_color,
    );

    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let clicked = resp.clicked();
    let close_clicked = clicked && close_hovered;
    TabHit {
        selected: allow_select && clicked && !close_clicked,
        close_clicked,
    }
}

/// Renders the collapsible 280px right Document Outline, Linked Mentions & Unlinked Mentions inspector.
pub fn render_inspector_panel(
    ui: &mut Ui,
    tab: Option<&OpenTab>,
    unlinked_mentions_expanded: &mut bool,
    actions: &mut Vec<UiAction>,
) {
    ui.set_width(INSPECTOR_WIDTH);
    let Some(tab) = tab else {
        Frame::new()
            .inner_margin(Margin::same(SPACE_MD as i8))
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Open a note to inspect headings and backlinks.")
                        .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                        .color(TEXT_MUTED),
                );
            });
        return;
    };

    ScrollArea::vertical()
        .id_salt("inspector_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin::same(SPACE_MD as i8))
                .show(ui, |ui| {
                    // Document Outline
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("DOCUMENT OUTLINE")
                                .font(FontId::new(11.0, FontFamily::Monospace))
                                .color(TEXT_SECONDARY),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{}", tab.headings.len()))
                                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                    .color(TEXT_MUTED),
                            );
                        });
                    });
                    ui.add_space(SPACE_SM);

                    if tab.headings.is_empty() {
                        ui.label(
                            RichText::new("No headings")
                                .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                                .color(TEXT_MUTED),
                        );
                    } else {
                        for (idx, h) in tab.headings.iter().enumerate() {
                            let indent = f32::from(h.level.saturating_sub(1)) * 10.0;
                            let width = ui.available_width();
                            let (row_rect, resp) =
                                ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::click());
                            if idx == 0 {
                                ui.painter().rect_filled(row_rect, 4.0, BG_ELEVATED);
                                let bar = Rect::from_min_size(
                                    row_rect.min,
                                    Vec2::new(2.0, row_rect.height()),
                                );
                                ui.painter().rect_filled(bar, 0.0, BORDER_FOCUS);
                            } else if resp.hovered() {
                                ui.painter().rect_filled(row_rect, 4.0, BG_HOVER);
                            }
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            }
                            let color = if idx == 0 {
                                TEXT_PRIMARY
                            } else {
                                TEXT_SECONDARY
                            };
                            ui.painter().text(
                                Pos2::new(row_rect.left() + 8.0 + indent, row_rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                &h.text,
                                FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional),
                                color,
                            );
                            if resp.clicked() {
                                actions.push(UiAction::JumpToLine(h.line));
                            }
                        }
                    }

                    ui.add_space(SPACE_MD);
                    ui.separator();
                    ui.add_space(SPACE_MD);

                    // Linked Mentions
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("LINKED MENTIONS")
                                .font(FontId::new(11.0, FontFamily::Monospace))
                                .color(TEXT_SECONDARY),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            Frame::new()
                                .fill(BG_ELEVATED)
                                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                                .corner_radius(RADIUS_FOUR)
                                .inner_margin(Margin::symmetric(6, 1))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(format!("{}", tab.backlinks.len()))
                                            .font(FontId::new(
                                                FONT_MONO_SIZE,
                                                FontFamily::Monospace,
                                            ))
                                            .color(TEXT_MUTED),
                                    );
                                });
                        });
                    });
                    ui.add_space(SPACE_SM);

                    if tab.backlinks.is_empty() {
                        ui.label(
                            RichText::new("No incoming wikilinks yet.")
                                .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                                .color(TEXT_MUTED),
                        );
                    } else {
                        for bl in &tab.backlinks {
                            let card = Frame::new()
                                .fill(BG_ELEVATED)
                                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                                .corner_radius(RADIUS_FOUR)
                                .inner_margin(Margin::same(SPACE_SM as i8))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        let name = bl
                                            .source_rel_path
                                            .rsplit('/')
                                            .next()
                                            .unwrap_or(&bl.source_rel_path);
                                        ui.label(
                                            RichText::new(name)
                                                .font(FontId::new(
                                                    FONT_CHROME_SIZE,
                                                    FontFamily::Proportional,
                                                ))
                                                .color(ACCENT_LINK),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format!("L{}", bl.line))
                                                        .font(FontId::new(
                                                            FONT_MONO_SIZE,
                                                            FontFamily::Monospace,
                                                        ))
                                                        .color(TEXT_MUTED),
                                                );
                                            },
                                        );
                                    });
                                    if !bl.excerpt.is_empty() {
                                        ui.add_space(2.0);
                                        ui.label(
                                            RichText::new(&bl.excerpt)
                                                .font(FontId::new(
                                                    FONT_MONO_SIZE,
                                                    FontFamily::Monospace,
                                                ))
                                                .color(TEXT_SECONDARY),
                                        );
                                    }
                                });

                            let resp = card.response.interact(Sense::click());
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            }
                            if resp.clicked() {
                                actions.push(UiAction::OpenNote {
                                    note_id: bl.source_id,
                                    new_tab: ui.input(|i| i.modifiers.command),
                                    open_in_split: false,
                                    line: Some(bl.line),
                                });
                                actions.push(UiAction::SetCenterMode(CenterMode::Editor));
                            }
                            ui.add_space(SPACE_XS);
                        }
                    }

                    ui.add_space(SPACE_MD);
                    ui.separator();
                    ui.add_space(SPACE_MD);

                    // Unlinked Mentions (collapsible)
                    ui.horizontal(|ui| {
                        let arrow = if *unlinked_mentions_expanded { "v" } else { ">" };
                        let header_resp = ui.add(
                            egui::Button::new(
                                RichText::new(format!("{arrow} UNLINKED MENTIONS"))
                                    .font(FontId::new(11.0, FontFamily::Monospace))
                                    .color(TEXT_SECONDARY),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .frame(false),
                        );
                        if header_resp.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if header_resp.clicked() {
                            *unlinked_mentions_expanded = !*unlinked_mentions_expanded;
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            Frame::new()
                                .fill(BG_ELEVATED)
                                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                                .corner_radius(RADIUS_FOUR)
                                .inner_margin(Margin::symmetric(6, 1))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(format!("{}", tab.unlinked_mentions.len()))
                                            .font(FontId::new(
                                                FONT_MONO_SIZE,
                                                FontFamily::Monospace,
                                            ))
                                            .color(TEXT_MUTED),
                                    );
                                });
                        });
                    });

                    if *unlinked_mentions_expanded {
                        ui.add_space(SPACE_SM);
                        if tab.unlinked_mentions.is_empty() {
                            ui.label(
                                RichText::new("No unlinked mentions found.")
                                    .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                                    .color(TEXT_MUTED),
                            );
                        } else {
                            for mention in &tab.unlinked_mentions {
                                Frame::new()
                                    .fill(BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                                    .corner_radius(RADIUS_FOUR)
                                    .inner_margin(Margin::same(SPACE_SM as i8))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            let name = mention
                                                .source_rel_path
                                                .rsplit('/')
                                                .next()
                                                .unwrap_or(&mention.source_rel_path);
                                            let file_btn = ui.add(
                                                egui::Button::new(
                                                    RichText::new(name)
                                                        .font(FontId::new(
                                                            FONT_CHROME_SIZE,
                                                            FontFamily::Proportional,
                                                        ))
                                                        .color(ACCENT_LINK),
                                                )
                                                .fill(Color32::TRANSPARENT)
                                                .stroke(Stroke::NONE)
                                                .frame(false),
                                            );
                                            if file_btn.hovered() {
                                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                            }
                                            if file_btn.clicked() {
                                                actions.push(UiAction::OpenNote {
                                                    note_id: mention.source_id,
                                                    new_tab: ui.input(|i| i.modifiers.command),
                                                    open_in_split: false,
                                                    line: Some(mention.line),
                                                });
                                                actions.push(UiAction::SetCenterMode(
                                                    CenterMode::Editor,
                                                ));
                                            }

                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    let link_btn = ui.add(
                                                        egui::Button::new(
                                                            RichText::new("Link")
                                                                .font(FontId::new(
                                                                    FONT_MONO_SIZE,
                                                                    FontFamily::Monospace,
                                                                ))
                                                                .color(ACCENT_PRIMARY),
                                                        )
                                                        .fill(BG_PANEL)
                                                        .stroke(Stroke::new(1.0, BORDER_FOCUS))
                                                        .corner_radius(RADIUS_FOUR),
                                                    );
                                                    if link_btn.hovered() {
                                                        ui.ctx().set_cursor_icon(
                                                            CursorIcon::PointingHand,
                                                        );
                                                    }
                                                    if link_btn
                                                        .on_hover_text(
                                                            "Convert prose mention into [[wikilink]]",
                                                        )
                                                        .clicked()
                                                    {
                                                        actions.push(
                                                            UiAction::LinkUnlinkedMention {
                                                                source_note_id: mention.source_id,
                                                                target_note_id: tab.note_id,
                                                                byte_range: mention
                                                                    .byte_range
                                                                    .clone(),
                                                                matched_text: mention
                                                                    .matched_text
                                                                    .clone(),
                                                            },
                                                        );
                                                    }

                                                    ui.label(
                                                        RichText::new(format!("L{}", mention.line))
                                                            .font(FontId::new(
                                                                FONT_MONO_SIZE,
                                                                FontFamily::Monospace,
                                                            ))
                                                            .color(TEXT_MUTED),
                                                    );
                                                },
                                            );
                                        });

                                        if !mention.excerpt.is_empty() {
                                            ui.add_space(2.0);
                                            ui.label(
                                                RichText::new(&mention.excerpt)
                                                    .font(FontId::new(
                                                        FONT_MONO_SIZE,
                                                        FontFamily::Monospace,
                                                    ))
                                                    .color(TEXT_SECONDARY),
                                            );
                                        }
                                    });
                                ui.add_space(SPACE_XS);
                            }
                        }
                    }
                });
        });
}

/// Renders the 24px bottom telemetry status bar.
pub fn render_status_bar(
    ui: &mut Ui,
    vault: Option<&VaultSnapshot>,
    active_tab: Option<&OpenTab>,
    center_mode: CenterMode,
    graph: &GraphSimulation,
    banner: Option<&(bool, String)>,
) {
    ui.set_height(STATUS_BAR_HEIGHT);
    ui.horizontal(|ui| {
        ui.add_space(SPACE_MD);

        let dot_color = match banner {
            Some((true, _)) => ACCENT_ERROR,
            _ if active_tab.is_some_and(|t| t.dirty) => ACCENT_WARN,
            _ => ACCENT_TAG,
        };
        let (dot_rect, _) = ui.allocate_exact_size(Vec2::new(8.0, 8.0), Sense::hover());
        ui.painter().circle_filled(dot_rect.center(), 3.5, dot_color);

        let left_text = match (center_mode, vault) {
            (CenterMode::Graph, Some(_)) => {
                let state = if graph.sleeping { "settled" } else { "simulating" };
                format!(
                    "Knowledge Graph · {} nodes · {} edges · {state}",
                    graph.nodes.len(),
                    graph.edges.len()
                )
            }
            (_, Some(v)) => {
                let index_ms = (v.index_elapsed_us as f64) / 1000.0;
                if let Some(tab) = active_tab {
                    let words = tab.buffer.split_whitespace().count();
                    let backlinks = tab.backlinks.len();
                    let dirty_hint = if tab.dirty { " · Unsaved (Ctrl+S)" } else { "" };
                    format!(
                        "Indexed {} notes in {index_ms:.1}ms | UTF-8 | {words} words | {backlinks} backlinks{dirty_hint}",
                        v.notes.len()
                    )
                } else {
                    format!("Indexed {} notes in {index_ms:.1}ms | UTF-8", v.notes.len())
                }
            }
            (_, None) => "No vault open · UTF-8".to_string(),
        };

        ui.label(
            RichText::new(left_text)
                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                .color(TEXT_SECONDARY),
        );

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(SPACE_MD);
            ui.label(
                RichText::new("NoteF v0.1.0-rust")
                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                    .color(TEXT_MUTED),
            );
            if let Some(tab) = active_tab {
                ui.add_space(SPACE_MD);
                ui.label(
                    RichText::new(&tab.rel_path)
                        .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                        .color(TEXT_MUTED),
                );
            }
        });
    });
}

/// Renders a non-intrusive status or error banner at the top of the workspace.
pub fn render_banner(ui: &mut Ui, is_error: bool, message: &str, actions: &mut Vec<UiAction>) {
    let accent = if is_error { ACCENT_ERROR } else { ACCENT_WARN };
    Frame::new()
        .fill(BG_ELEVATED)
        .stroke(Stroke::new(1.0, accent))
        .corner_radius(RADIUS_FOUR)
        .inner_margin(Margin::symmetric(SPACE_MD as i8, SPACE_XS as i8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(message)
                        .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                        .color(accent),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Dismiss")
                                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                    .color(TEXT_SECONDARY),
                            )
                            .fill(BG_PANEL)
                            .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                            .corner_radius(RADIUS_FOUR),
                        )
                        .clicked()
                    {
                        actions.push(UiAction::DismissBanner);
                    }
                });
            });
        });
}

/// Renders the `Ctrl+N` New Note path prompt modal.
pub fn render_new_note_modal(
    ctx: &egui::Context,
    state: &mut NewNotePromptState,
    actions: &mut Vec<UiAction>,
) {
    if !state.is_open {
        return;
    }

    let (confirm, cancel) = ctx.input_mut(|i| {
        let enter = i.consume_key(egui::Modifiers::NONE, Key::Enter);
        let esc = i.consume_key(egui::Modifiers::NONE, Key::Escape);
        (enter, esc)
    });

    if cancel {
        state.is_open = false;
        return;
    }
    if confirm && !state.path_input.trim().is_empty() {
        let rel = state.path_input.trim().to_string();
        state.is_open = false;
        actions.push(UiAction::CreateNote { rel_path: rel });
        return;
    }

    let modal = Modal::new(Id::unique("notef_new_note_modal"))
        .backdrop_color(Color32::from_rgba_unmultiplied(0x0B, 0x0D, 0x12, 180))
        .frame(
            Frame::new()
                .fill(BG_ELEVATED)
                .stroke(Stroke::new(1.0, BORDER_FOCUS))
                .corner_radius(RADIUS_EIGHT)
                .inner_margin(Margin::same(SPACE_LG as i8)),
        )
        .show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(
                RichText::new("Create New Note")
                    .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(SPACE_SM);
            let resp = ui.add(
                TextEdit::singleline(&mut state.path_input)
                    .desired_width(ui.available_width())
                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                    .hint_text("folder/note-name.md"),
            );
            if state.focus_input {
                resp.request_focus();
                state.focus_input = false;
            }
            ui.add_space(SPACE_MD);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new("Create")
                                .fill(ACCENT_PRIMARY)
                                .stroke(Stroke::new(1.0, BORDER_FOCUS))
                                .corner_radius(RADIUS_FOUR),
                        )
                        .clicked()
                        && !state.path_input.trim().is_empty()
                    {
                        let rel = state.path_input.trim().to_string();
                        state.is_open = false;
                        actions.push(UiAction::CreateNote { rel_path: rel });
                    }
                    if ui
                        .add(
                            egui::Button::new("Cancel")
                                .fill(BG_PANEL)
                                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                                .corner_radius(RADIUS_FOUR),
                        )
                        .clicked()
                    {
                        state.is_open = false;
                    }
                });
            });
        });

    if modal.backdrop_response.clicked() {
        state.is_open = false;
    }
}

/// Renders the New Folder path prompt modal.
pub fn render_new_folder_modal(
    ctx: &egui::Context,
    state: &mut NewFolderPromptState,
    actions: &mut Vec<UiAction>,
) {
    if !state.is_open {
        return;
    }

    let (confirm, cancel) = ctx.input_mut(|i| {
        let enter = i.consume_key(egui::Modifiers::NONE, Key::Enter);
        let esc = i.consume_key(egui::Modifiers::NONE, Key::Escape);
        (enter, esc)
    });

    if cancel {
        state.is_open = false;
        return;
    }
    if confirm && !state.path_input.trim().is_empty() {
        let rel = state.path_input.trim().to_string();
        state.is_open = false;
        actions.push(UiAction::CreateFolder { rel_path: rel });
        return;
    }

    let modal = Modal::new(Id::unique("notef_new_folder_modal"))
        .backdrop_color(Color32::from_rgba_unmultiplied(0x0B, 0x0D, 0x12, 180))
        .frame(
            Frame::new()
                .fill(BG_ELEVATED)
                .stroke(Stroke::new(1.0, BORDER_FOCUS))
                .corner_radius(RADIUS_EIGHT)
                .inner_margin(Margin::same(SPACE_LG as i8)),
        )
        .show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(
                RichText::new("Create New Folder")
                    .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(SPACE_SM);
            let resp = ui.add(
                TextEdit::singleline(&mut state.path_input)
                    .desired_width(ui.available_width())
                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                    .hint_text("folder/subfolder"),
            );
            if state.focus_input {
                resp.request_focus();
                state.focus_input = false;
            }
            ui.add_space(SPACE_MD);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new("Create Folder")
                                .fill(ACCENT_PRIMARY)
                                .stroke(Stroke::new(1.0, BORDER_FOCUS))
                                .corner_radius(RADIUS_FOUR),
                        )
                        .clicked()
                        && !state.path_input.trim().is_empty()
                    {
                        let rel = state.path_input.trim().to_string();
                        state.is_open = false;
                        actions.push(UiAction::CreateFolder { rel_path: rel });
                    }
                    if ui
                        .add(
                            egui::Button::new("Cancel")
                                .fill(BG_PANEL)
                                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                                .corner_radius(RADIUS_FOUR),
                        )
                        .clicked()
                    {
                        state.is_open = false;
                    }
                });
            });
        });

    if modal.backdrop_response.clicked() {
        state.is_open = false;
    }
}

/// Renders the destructive Delete Confirmation modal showing affected path, note count, and backlink count.
pub fn render_delete_confirm_modal(
    ctx: &egui::Context,
    state: &mut DeletePromptState,
    actions: &mut Vec<UiAction>,
) {
    if !state.is_open {
        return;
    }
    let Some(target) = state.target.clone() else {
        state.is_open = false;
        return;
    };

    let cancel = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
    if cancel {
        state.is_open = false;
        state.target = None;
        return;
    }

    let modal = Modal::new(Id::unique("notef_delete_confirm_modal"))
        .backdrop_color(Color32::from_rgba_unmultiplied(0x0B, 0x0D, 0x12, 180))
        .frame(
            Frame::new()
                .fill(BG_ELEVATED)
                .stroke(Stroke::new(1.0, ACCENT_ERROR))
                .corner_radius(RADIUS_EIGHT)
                .inner_margin(Margin::same(SPACE_LG as i8)),
        )
        .show(ctx, |ui| {
            ui.set_width(440.0);
            match &target {
                DeleteTarget::Note {
                    rel_path,
                    backlink_count,
                    ..
                } => {
                    ui.label(
                        RichText::new("Delete Note?")
                            .font(FontId::new(FONT_H2_SIZE, FontFamily::Proportional))
                            .strong()
                            .color(ACCENT_ERROR),
                    );
                    ui.add_space(SPACE_SM);
                    ui.label(
                        RichText::new(format!("This will permanently remove `{rel_path}` from disk."))
                            .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                            .color(TEXT_PRIMARY),
                    );
                    if *backlink_count > 0 {
                        ui.add_space(SPACE_XS);
                        ui.label(
                            RichText::new(format!(
                                "Warning: {backlink_count} incoming [[wikilink]](s) will become unresolved."
                            ))
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(ACCENT_WARN),
                        );
                    }
                }
                DeleteTarget::Folder {
                    rel_path,
                    note_count,
                    backlink_count,
                } => {
                    ui.label(
                        RichText::new("Delete Folder?")
                            .font(FontId::new(FONT_H2_SIZE, FontFamily::Proportional))
                            .strong()
                            .color(ACCENT_ERROR),
                    );
                    ui.add_space(SPACE_SM);
                    ui.label(
                        RichText::new(format!(
                            "This will permanently delete folder `{rel_path}` and {note_count} note(s) inside it."
                        ))
                        .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                        .color(TEXT_PRIMARY),
                    );
                    if *backlink_count > 0 {
                        ui.add_space(SPACE_XS);
                        ui.label(
                            RichText::new(format!(
                                "Warning: {backlink_count} incoming [[wikilink]](s) across the vault will become unresolved."
                            ))
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(ACCENT_WARN),
                        );
                    }
                }
            }

            ui.add_space(SPACE_MD);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Delete")
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            )
                            .fill(Color32::from_rgb(0x99, 0x1B, 0x1B))
                            .stroke(Stroke::new(1.0, ACCENT_ERROR))
                            .corner_radius(RADIUS_FOUR),
                        )
                        .clicked()
                    {
                        state.is_open = false;
                        state.target = None;
                        match target {
                            DeleteTarget::Note { note_id, .. } => {
                                actions.push(UiAction::DeleteNote { note_id });
                            }
                            DeleteTarget::Folder { rel_path, .. } => {
                                actions.push(UiAction::DeleteFolder { rel_path });
                            }
                        }
                    }
                    if ui
                        .add(
                            egui::Button::new("Cancel")
                                .fill(BG_PANEL)
                                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                                .corner_radius(RADIUS_FOUR),
                        )
                        .clicked()
                    {
                        state.is_open = false;
                        state.target = None;
                    }
                });
            });
        });

    if modal.backdrop_response.clicked() {
        state.is_open = false;
        state.target = None;
    }
}

/// Renders the Export Note format selector modal and OS save dialog trigger.
pub fn render_export_modal(
    ctx: &egui::Context,
    state: &mut ExportModalState,
    actions: &mut Vec<UiAction>,
) {
    if !state.is_open {
        return;
    }
    let Some(note_id) = state.note_id else {
        state.is_open = false;
        return;
    };

    let cancel = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
    if cancel {
        state.is_open = false;
        return;
    }

    let modal = Modal::new(Id::unique("notef_export_modal"))
        .backdrop_color(Color32::from_rgba_unmultiplied(0x0B, 0x0D, 0x12, 180))
        .frame(
            Frame::new()
                .fill(BG_ELEVATED)
                .stroke(Stroke::new(1.0, BORDER_FOCUS))
                .corner_radius(RADIUS_EIGHT)
                .inner_margin(Margin::same(SPACE_LG as i8)),
        )
        .show(ctx, |ui| {
            ui.set_width(440.0);
            ui.label(
                RichText::new("Export Note")
                    .font(FontId::new(FONT_H2_SIZE, FontFamily::Proportional))
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(SPACE_XS);
            ui.label(
                RichText::new(format!("Note: {}", state.note_title))
                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                    .color(TEXT_SECONDARY),
            );
            ui.add_space(SPACE_MD);

            for &fmt in ExportFormat::all() {
                ui.radio_value(&mut state.format, fmt, fmt.label());
                ui.add_space(SPACE_XS);
            }

            ui.add_space(SPACE_SM);
            let suggested = state.format.default_filename(&state.note_stem);
            ui.label(
                RichText::new(format!("Suggested file: {suggested}"))
                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                    .color(TEXT_MUTED),
            );
            ui.add_space(SPACE_MD);

            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new("Export...")
                                .fill(ACCENT_PRIMARY)
                                .stroke(Stroke::new(1.0, BORDER_FOCUS))
                                .corner_radius(RADIUS_FOUR),
                        )
                        .clicked()
                    {
                        let ext = state.format.extension();
                        if let Some(dest_path) = rfd::FileDialog::new()
                            .set_title("Export Note")
                            .set_file_name(&suggested)
                            .add_filter(state.format.label(), &[ext])
                            .save_file()
                        {
                            state.is_open = false;
                            actions.push(UiAction::SubmitExport {
                                note_id,
                                format: state.format,
                                dest_path,
                            });
                        }
                    }
                    if ui
                        .add(
                            egui::Button::new("Cancel")
                                .fill(BG_PANEL)
                                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                                .corner_radius(RADIUS_FOUR),
                        )
                        .clicked()
                    {
                        state.is_open = false;
                    }
                });
            });
        });

    if modal.backdrop_response.clicked() {
        state.is_open = false;
    }
}

/// Helper referencing `RADIUS_PILL` cleanly if needed by tests/callers.
#[must_use]
pub fn pill_radius() -> egui::CornerRadius {
    RADIUS_PILL
}
