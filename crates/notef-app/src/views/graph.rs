//! Interactive pan/zoom Knowledge Graph canvas + floating Graph Controls drawer.

use egui::{
    Align, Align2, Area, Color32, Context, CursorIcon, FontFamily, FontId, Frame, Id, Layout,
    Margin, Order, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2,
};

use crate::graph_sim::{node_radius, GraphConfig, GraphNodeKind, GraphSimulation};
use crate::theme::{
    ACCENT_LINK, ACCENT_PRIMARY, ACCENT_TAG, ACCENT_WARN, BG_CANVAS, BG_ELEVATED, BG_HOVER,
    BG_PANEL, BORDER_FOCUS, BORDER_HAIRLINE, FONT_CHROME_SIZE, FONT_MONO_SIZE, RADIUS_EIGHT,
    RADIUS_FOUR, RADIUS_PILL, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS, TEXT_MUTED, TEXT_PRIMARY,
    TEXT_SECONDARY,
};
use crate::views::UiAction;

/// Renders the full Knowledge Graph canvas, node preview card, and floating controls drawer.
pub fn render_graph_view(
    ui: &mut Ui,
    sim: &mut GraphSimulation,
    config: &mut GraphConfig,
    actions: &mut Vec<UiAction>,
) {
    let canvas_rect = ui.available_rect_before_wrap();
    let response = ui.allocate_rect(canvas_rect, Sense::click_and_drag());
    let painter = ui.painter_at(canvas_rect);

    // 1. Canvas background & subtle 28px coordinate dot grid.
    painter.rect_filled(canvas_rect, 0.0, BG_CANVAS);
    paint_grid_backdrop(&painter, canvas_rect, sim.pan, sim.zoom);

    let dt = ui.input(|i| i.stable_dt).clamp(0.004, 0.033);
    let dragging_node = sim.nodes.iter().position(|n| n.pinned);

    if sim.step(dt, config) || dragging_node.is_some() {
        ui.ctx().request_repaint();
    }

    let center = canvas_rect.center();

    // 2. Pointer hit-testing, node dragging, canvas pan, and scroll zoom.
    let pointer_pos = response
        .hover_pos()
        .or_else(|| ui.ctx().pointer_latest_pos());
    if response.hovered() {
        if let Some(pos) = pointer_pos {
            let (wx, wy) = screen_to_world(pos, center, sim.pan, sim.zoom);
            sim.hovered_idx = sim.hit_test(wx, wy, 6.0 / sim.zoom.max(0.2));
        }
        let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll_y.abs() > 0.1 {
            let factor = (1.0 + scroll_y * 0.0015).clamp(0.8, 1.25);
            let old_zoom = sim.zoom;
            let new_zoom = (old_zoom * factor).clamp(0.25, 3.5);
            if let Some(pos) = pointer_pos {
                let wx_before = (pos.x - center.x) / old_zoom - sim.pan[0];
                let wy_before = (pos.y - center.y) / old_zoom - sim.pan[1];
                sim.zoom = new_zoom;
                let wx_after = (pos.x - center.x) / new_zoom - sim.pan[0];
                let wy_after = (pos.y - center.y) / new_zoom - sim.pan[1];
                sim.pan[0] += wx_after - wx_before;
                sim.pan[1] += wy_after - wy_before;
            } else {
                sim.zoom = new_zoom;
            }
        }
    } else if dragging_node.is_none() {
        sim.hovered_idx = None;
    }

    if response.drag_started() {
        if let Some(pos) = response.interact_pointer_pos() {
            let (wx, wy) = screen_to_world(pos, center, sim.pan, sim.zoom);
            if let Some(idx) = sim.hit_test(wx, wy, 8.0 / sim.zoom.max(0.2)) {
                sim.nodes[idx].pinned = true;
                sim.selected_idx = Some(idx);
                sim.wake();
            }
        }
    }

    if response.dragged() {
        let delta = response.drag_delta();
        if let Some(idx) = sim.nodes.iter().position(|n| n.pinned) {
            let z = sim.zoom.max(0.1);
            sim.nodes[idx].x += delta.x / z;
            sim.nodes[idx].y += delta.y / z;
            sim.wake();
        } else {
            let z = sim.zoom.max(0.1);
            sim.pan[0] += delta.x / z;
            sim.pan[1] += delta.y / z;
        }
    }

    if response.drag_stopped() {
        for node in &mut sim.nodes {
            node.pinned = false;
        }
    }

    if response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let (wx, wy) = screen_to_world(pos, center, sim.pan, sim.zoom);
            if let Some(idx) = sim.hit_test(wx, wy, 8.0 / sim.zoom.max(0.2)) {
                sim.selected_idx = Some(idx);
            }
        }
    }

    if response.double_clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let (wx, wy) = screen_to_world(pos, center, sim.pan, sim.zoom);
            if let Some(idx) = sim.hit_test(wx, wy, 8.0 / sim.zoom.max(0.2)) {
                trigger_node_open(&sim.nodes[idx], actions);
            }
        }
    }

    if sim.hovered_idx.is_some() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    } else if response.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }

    // 3. Draw edges & optional arrowheads.
    let active_idx = sim.hovered_idx.or(sim.selected_idx);
    for edge in &sim.edges {
        let (Some(a), Some(b)) = (sim.nodes.get(edge.from), sim.nodes.get(edge.to)) else {
            continue;
        };
        let p1 = world_to_screen(a.x, a.y, center, sim.pan, sim.zoom);
        let p2 = world_to_screen(b.x, b.y, center, sim.pan, sim.zoom);
        if !canvas_rect
            .expand(40.0)
            .intersects(Rect::from_two_pos(p1, p2))
        {
            continue;
        }

        let touches_active = active_idx == Some(edge.from) || active_idx == Some(edge.to);
        let both_match = a.matches_filter && b.matches_filter;
        let base_color = if touches_active {
            Color32::from_rgba_unmultiplied(0x63, 0x66, 0xF1, 210)
        } else if !both_match {
            Color32::from_rgba_unmultiplied(0x24, 0x2A, 0x38, 60)
        } else if edge.is_unresolved {
            Color32::from_rgba_unmultiplied(0xF5, 0x9E, 0x0B, 110)
        } else {
            BORDER_HAIRLINE
        };

        let width = if touches_active { 1.6 } else { 1.15 };
        painter.line_segment([p1, p2], Stroke::new(width, base_color));

        if config.directed_arrows && !edge.is_tag_edge {
            let b_focus = sim.focus_note.is_some() && b.note_id == sim.focus_note;
            let target_r = node_radius(b, b_focus) * sim.zoom;
            paint_arrowhead(&painter, p1, p2, target_r + 3.0, base_color);
        }
    }

    // 4. Draw nodes + labels.
    if sim.nodes.is_empty() {
        painter.text(
            canvas_rect.center(),
            Align2::CENTER_CENTER,
            "No connected notes match the current graph filters.\nEnable \"Show Orphans\" or add [[wikilinks]].",
            FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional),
            TEXT_MUTED,
        );
    } else {
        for (idx, node) in sim.nodes.iter().enumerate() {
            let pos = world_to_screen(node.x, node.y, center, sim.pan, sim.zoom);
            if !canvas_rect.expand(80.0).contains(pos) {
                continue;
            }
            let is_focus = sim.focus_note.is_some() && node.note_id == sim.focus_note;
            let is_selected = sim.selected_idx == Some(idx);
            let is_hovered = sim.hovered_idx == Some(idx);
            let r = (node_radius(node, is_focus) * sim.zoom).clamp(4.0, 32.0);

            let mut fill = match node.kind {
                GraphNodeKind::Note if is_focus => ACCENT_PRIMARY,
                GraphNodeKind::Note => ACCENT_LINK,
                GraphNodeKind::Tag => ACCENT_TAG,
                GraphNodeKind::Unresolved => ACCENT_WARN,
            };
            let alpha = if node.matches_filter { 255 } else { 46 };
            fill = Color32::from_rgba_unmultiplied(fill.r(), fill.g(), fill.b(), alpha);

            if (is_focus || is_selected || is_hovered) && node.matches_filter {
                painter.circle_filled(
                    pos,
                    r * 2.4,
                    Color32::from_rgba_unmultiplied(fill.r(), fill.g(), fill.b(), 28),
                );
                painter.circle_filled(
                    pos,
                    r * 1.55,
                    Color32::from_rgba_unmultiplied(fill.r(), fill.g(), fill.b(), 54),
                );
            }

            let stroke = if is_focus || is_selected {
                Stroke::new(2.0, Color32::from_rgb(0xC0, 0xC1, 0xFF))
            } else {
                Stroke::new(1.5, BG_CANVAS)
            };
            painter.circle(pos, r, fill, stroke);

            if sim.zoom >= 0.55 || is_focus || is_selected || is_hovered {
                let label_color = if !node.matches_filter {
                    Color32::from_rgba_unmultiplied(0x64, 0x74, 0x8B, 60)
                } else if is_focus || is_selected {
                    TEXT_PRIMARY
                } else if node.kind == GraphNodeKind::Tag {
                    ACCENT_TAG
                } else {
                    TEXT_SECONDARY
                };
                painter.text(
                    pos + Vec2::new(0.0, r + 10.0),
                    Align2::CENTER_TOP,
                    &node.label,
                    FontId::new(FONT_MONO_SIZE, FontFamily::Monospace),
                    label_color,
                );
            }
        }
    }

    // 5. Floating top-left Local Depth pill + top-right Graph Controls drawer + bottom-left Preview Card.
    render_local_depth_pill(ui.ctx(), canvas_rect, config, actions);
    render_controls_drawer(ui.ctx(), canvas_rect, sim, config, actions);
    render_preview_card(ui.ctx(), canvas_rect, sim, actions);
}

fn world_to_screen(wx: f32, wy: f32, center: Pos2, pan: [f32; 2], zoom: f32) -> Pos2 {
    Pos2::new(
        center.x + (wx + pan[0]) * zoom,
        center.y + (wy + pan[1]) * zoom,
    )
}

fn screen_to_world(sp: Pos2, center: Pos2, pan: [f32; 2], zoom: f32) -> (f32, f32) {
    let z = zoom.max(0.1);
    (
        (sp.x - center.x) / z - pan[0],
        (sp.y - center.y) / z - pan[1],
    )
}

fn paint_grid_backdrop(painter: &egui::Painter, rect: Rect, pan: [f32; 2], zoom: f32) {
    let step = (28.0 * zoom).clamp(14.0, 56.0);
    let dot_color = Color32::from_rgba_unmultiplied(0x24, 0x2A, 0x38, 120);
    let offset_x = ((pan[0] * zoom) % step + step) % step;
    let offset_y = ((pan[1] * zoom) % step + step) % step;

    let mut x = rect.left() + offset_x;
    while x < rect.right() {
        let mut y = rect.top() + offset_y;
        while y < rect.bottom() {
            painter.circle_filled(Pos2::new(x, y), 1.0, dot_color);
            y += step;
        }
        x += step;
    }
}

fn paint_arrowhead(
    painter: &egui::Painter,
    from: Pos2,
    to: Pos2,
    tip_backoff: f32,
    color: Color32,
) {
    let dir = to - from;
    let len = dir.length();
    if len <= tip_backoff + 8.0 {
        return;
    }
    let u = dir / len;
    let perp = Vec2::new(-u.y, u.x);
    let tip = to - u * tip_backoff;
    let base = tip - u * 7.0;
    let left = base + perp * 3.5;
    let right = base - perp * 3.5;
    painter.add(egui::Shape::convex_polygon(
        vec![tip, left, right],
        color,
        Stroke::NONE,
    ));
}

fn render_local_depth_pill(
    ctx: &Context,
    canvas_rect: Rect,
    config: &mut GraphConfig,
    actions: &mut Vec<UiAction>,
) {
    let pos = canvas_rect.left_top() + Vec2::new(SPACE_LG, SPACE_LG);
    Area::new(Id::unique("graph_local_depth_pill"))
        .fixed_pos(pos)
        .order(Order::Middle)
        .show(ctx, |ui| {
            let active = config.local_only;
            let fill = if active {
                Color32::from_rgba_unmultiplied(0x63, 0x66, 0xF1, 36)
            } else {
                BG_ELEVATED
            };
            let stroke = Stroke::new(
                1.0,
                if active {
                    BORDER_FOCUS
                } else {
                    BORDER_HAIRLINE
                },
            );
            let label = if active {
                format!("Local Depth: {} (Active)", config.local_depth)
            } else {
                format!("Global Graph · Local Depth: {}", config.local_depth)
            };
            let resp = ui.add(
                egui::Button::new(
                    RichText::new(label)
                        .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                        .color(TEXT_PRIMARY),
                )
                .fill(fill)
                .stroke(stroke)
                .corner_radius(RADIUS_PILL),
            );
            if resp.clicked() {
                config.local_only = !config.local_only;
                actions.push(UiAction::RebuildGraph);
            }
        });
}

fn render_controls_drawer(
    ctx: &Context,
    canvas_rect: Rect,
    sim: &mut GraphSimulation,
    config: &mut GraphConfig,
    actions: &mut Vec<UiAction>,
) {
    let drawer_width = (canvas_rect.width() - SPACE_LG * 2.0).clamp(180.0, 260.0);
    let top_offset = if canvas_rect.width() < 520.0 {
        SPACE_LG + 36.0
    } else {
        SPACE_LG
    };
    let pos = Pos2::new(
        (canvas_rect.right() - drawer_width - SPACE_LG).max(canvas_rect.left() + SPACE_LG),
        canvas_rect.top() + top_offset,
    );

    Area::new(Id::unique("graph_controls_drawer"))
        .fixed_pos(pos)
        .order(Order::Middle)
        .show(ctx, |ui| {
            Frame::new()
                .fill(BG_PANEL)
                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                .corner_radius(RADIUS_EIGHT)
                .inner_margin(Margin::same(SPACE_MD as i8))
                .show(ui, |ui| {
                    ui.set_width(drawer_width - SPACE_MD * 2.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Graph Controls")
                                .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Reset")
                                            .font(FontId::new(
                                                FONT_MONO_SIZE,
                                                FontFamily::Monospace,
                                            ))
                                            .color(TEXT_SECONDARY),
                                    )
                                    .fill(BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                                    .corner_radius(RADIUS_FOUR),
                                )
                                .clicked()
                            {
                                sim.pan = [0.0, 0.0];
                                sim.zoom = 1.0;
                                sim.wake();
                            }
                        });
                    });

                    ui.add_space(SPACE_XS);
                    ui.separator();
                    ui.add_space(SPACE_SM);

                    let filter_resp = ui.add(
                        TextEdit::singleline(&mut config.filter_query)
                            .desired_width(ui.available_width())
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .hint_text("Filter nodes..."),
                    );
                    if filter_resp.changed() {
                        sim.apply_filter(&config.filter_query);
                    }

                    ui.add_space(SPACE_SM);
                    if ui
                        .checkbox(&mut config.show_orphans, "Show Orphans")
                        .changed()
                    {
                        actions.push(UiAction::RebuildGraph);
                    }
                    if ui.checkbox(&mut config.show_tags, "Show Tags").changed() {
                        actions.push(UiAction::RebuildGraph);
                    }
                    ui.checkbox(&mut config.directed_arrows, "Directed Arrows");

                    ui.add_space(SPACE_SM);
                    ui.separator();
                    ui.add_space(SPACE_SM);

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Link Distance")
                                .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                                .color(TEXT_SECONDARY),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{:.0}", config.link_distance))
                                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                    .color(TEXT_PRIMARY),
                            );
                        });
                    });
                    if ui
                        .add(
                            egui::Slider::new(&mut config.link_distance, 60.0..=260.0)
                                .show_value(false),
                        )
                        .changed()
                    {
                        sim.wake();
                    }

                    ui.add_space(SPACE_XS);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Repel Force")
                                .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                                .color(TEXT_SECONDARY),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{:.0}", config.repel_force))
                                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                    .color(TEXT_PRIMARY),
                            );
                        });
                    });
                    if ui
                        .add(
                            egui::Slider::new(&mut config.repel_force, 100.0..=600.0)
                                .show_value(false),
                        )
                        .changed()
                    {
                        sim.wake();
                    }

                    ui.add_space(SPACE_XS);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Depth")
                                .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                                .color(TEXT_SECONDARY),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{}", config.local_depth))
                                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                    .color(TEXT_PRIMARY),
                            );
                        });
                    });
                    let mut depth_u32 = config.local_depth as u32;
                    if ui
                        .add(egui::Slider::new(&mut depth_u32, 1..=5).show_value(false))
                        .changed()
                    {
                        config.local_depth = depth_u32 as usize;
                        if config.local_only {
                            actions.push(UiAction::RebuildGraph);
                        }
                    }
                });
        });
}

fn render_preview_card(
    ctx: &Context,
    canvas_rect: Rect,
    sim: &GraphSimulation,
    actions: &mut Vec<UiAction>,
) {
    let Some(node) = sim.selected_idx.and_then(|i| sim.nodes.get(i)) else {
        return;
    };

    let card_width = (canvas_rect.width() - SPACE_LG * 2.0).clamp(200.0, 310.0);
    let pos = Pos2::new(
        canvas_rect.left() + SPACE_LG,
        (canvas_rect.bottom() - 185.0).max(canvas_rect.top() + 64.0),
    );

    Area::new(Id::unique("graph_node_preview_card"))
        .fixed_pos(pos)
        .order(Order::Middle)
        .show(ctx, |ui| {
            let resp = Frame::new()
                .fill(BG_ELEVATED)
                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                .corner_radius(RADIUS_EIGHT)
                .inner_margin(Margin::same(SPACE_MD as i8))
                .show(ui, |ui| {
                    ui.set_width(card_width - SPACE_MD * 2.0);
                    let title = node.rel_path.as_deref().unwrap_or(&node.label);
                    ui.horizontal(|ui| {
                        let dot_color = match node.kind {
                            GraphNodeKind::Note => ACCENT_LINK,
                            GraphNodeKind::Tag => ACCENT_TAG,
                            GraphNodeKind::Unresolved => ACCENT_WARN,
                        };
                        ui.label(
                            RichText::new("●")
                                .font(FontId::new(11.0, FontFamily::Monospace))
                                .color(dot_color),
                        );
                        ui.label(
                            RichText::new(title)
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                    });

                    if !node.tags.is_empty() {
                        ui.add_space(SPACE_XS);
                        ui.horizontal_wrapped(|ui| {
                            for tag in node.tags.iter().take(5) {
                                Frame::new()
                                    .fill(BG_PANEL)
                                    .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                                    .corner_radius(RADIUS_PILL)
                                    .inner_margin(Margin::symmetric(6, 1))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(format!("#{tag}"))
                                                .font(FontId::new(
                                                    FONT_MONO_SIZE,
                                                    FontFamily::Monospace,
                                                ))
                                                .color(ACCENT_TAG),
                                        );
                                    });
                            }
                        });
                    }

                    if !node.excerpt.is_empty() {
                        ui.add_space(SPACE_SM);
                        ui.label(
                            RichText::new(&node.excerpt)
                                .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                                .color(TEXT_SECONDARY),
                        );
                    }

                    ui.add_space(SPACE_SM);
                    ui.separator();
                    ui.add_space(SPACE_XS);

                    ui.horizontal(|ui| {
                        let meta = match node.kind {
                            GraphNodeKind::Note => {
                                format!(
                                    "{} backlinks · {} outgoing",
                                    node.backlink_count, node.outgoing_count
                                )
                            }
                            GraphNodeKind::Tag => format!("{} tagged notes", node.backlink_count),
                            GraphNodeKind::Unresolved => {
                                format!("{} incoming refs", node.backlink_count)
                            }
                        };
                        ui.label(
                            RichText::new(meta)
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(TEXT_MUTED),
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let cta = match node.kind {
                                GraphNodeKind::Note => Some("Open Note"),
                                GraphNodeKind::Unresolved => Some("Create Note"),
                                GraphNodeKind::Tag => None,
                            };
                            if let Some(cta_label) = cta {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(cta_label)
                                                .font(FontId::new(
                                                    FONT_MONO_SIZE,
                                                    FontFamily::Monospace,
                                                ))
                                                .color(ACCENT_LINK),
                                        )
                                        .fill(BG_HOVER)
                                        .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                                        .corner_radius(RADIUS_FOUR),
                                    )
                                    .clicked()
                                {
                                    trigger_node_open(node, actions);
                                }
                            }
                        });
                    });
                });

            // Subtle 2px top accent line on preview card.
            let r = resp.response.rect;
            ui.painter()
                .rect_stroke(r, RADIUS_EIGHT, Stroke::NONE, StrokeKind::Inside);
            let top_line = Rect::from_min_size(
                r.min + Vec2::new(6.0, 0.0),
                Vec2::new(r.width() - 12.0, 2.0),
            );
            ui.painter().rect_filled(top_line, 1.0, BORDER_FOCUS);
        });
}

fn trigger_node_open(node: &crate::graph_sim::GraphNode, actions: &mut Vec<UiAction>) {
    match node.kind {
        GraphNodeKind::Note => {
            if let Some(id) = node.note_id {
                actions.push(UiAction::OpenNote {
                    note_id: id,
                    new_tab: false,
                    open_in_split: false,
                    line: None,
                });
                actions.push(UiAction::SetCenterMode(crate::views::CenterMode::Editor));
            }
        }
        GraphNodeKind::Unresolved => {
            actions.push(UiAction::OpenOrCreateTarget {
                raw_target: node.label.clone(),
                new_tab: false,
                open_in_split: false,
            });
            actions.push(UiAction::SetCenterMode(crate::views::CenterMode::Editor));
        }
        GraphNodeKind::Tag => {}
    }
}
