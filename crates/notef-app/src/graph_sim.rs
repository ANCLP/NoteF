//! Pure-Rust force-directed knowledge graph builder and physics simulation.
//!
//! Completely decoupled from `egui` so layout, filtering, local-depth BFS, and
//! numerical stability can be unit-tested independently.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use notef_core::{NoteId, NoteIndex, NoteRecord};

const SLEEP_ENERGY_EPSILON: f32 = 0.04;
const MAX_STEP_DISPLACEMENT: f32 = 24.0;
const DAMPING: f32 = 0.80;
const GRAVITY: f32 = 0.035;

/// Semantic kind of node rendered in the Knowledge Graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphNodeKind {
    /// An indexed Markdown note.
    Note,
    /// A `#tag` cluster node aggregating notes sharing that tag.
    Tag,
    /// An unresolved `[[wikilink]]` target referenced by one or more notes.
    Unresolved,
}

/// A single node inside [`GraphSimulation`].
#[derive(Debug, Clone)]
pub struct GraphNode {
    /// Stable key across graph rebuilds (e.g. `"note:foo.md"`, `"tag:rust"`, `"unresolved:bar"`).
    pub key: String,
    /// Underlying [`NoteId`] when `kind == GraphNodeKind::Note`.
    pub note_id: Option<NoteId>,
    /// Vault-relative path for note nodes.
    pub rel_path: Option<String>,
    /// Display label rendered beneath the node circle.
    pub label: String,
    /// Node category.
    pub kind: GraphNodeKind,
    /// Tags associated with this node (without leading `#`).
    pub tags: Vec<String>,
    /// Short body excerpt for the floating preview card.
    pub excerpt: String,
    /// Number of incoming backlinks.
    pub backlink_count: usize,
    /// Number of outgoing resolved links.
    pub outgoing_count: usize,
    /// Total incident graph degree (used for sizing & orphan checks).
    pub degree: usize,
    /// World X coordinate.
    pub x: f32,
    /// World Y coordinate.
    pub y: f32,
    /// Velocity X component.
    pub vx: f32,
    /// Velocity Y component.
    pub vy: f32,
    /// Whether the user is actively pinning/dragging this node.
    pub pinned: bool,
    /// Whether this node passes the live search filter query.
    pub matches_filter: bool,
}

/// A directed (or tag-cluster) edge between two node indices in [`GraphSimulation`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphEdge {
    /// Source node index in [`GraphSimulation::nodes`].
    pub from: usize,
    /// Target node index in [`GraphSimulation::nodes`].
    pub to: usize,
    /// True if connecting a note to a `#tag` cluster node.
    pub is_tag_edge: bool,
    /// True if targeting an unresolved `[[wikilink]]` placeholder node.
    pub is_unresolved: bool,
}

/// User-tunable graph controls matching the Knowledge Graph drawer.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphConfig {
    /// Live filter text dimming non-matching nodes.
    pub filter_query: String,
    /// Include degree-0 orphan notes.
    pub show_orphans: bool,
    /// Include `#tag` cluster nodes and edges.
    pub show_tags: bool,
    /// Render directional arrowheads on edges.
    pub directed_arrows: bool,
    /// Target spring rest length (`60.0..=260.0`).
    pub link_distance: f32,
    /// Coulombic repulsion constant (`100.0..=600.0`).
    pub repel_force: f32,
    /// Hop radius when `local_only` is active (`1..=5`).
    pub local_depth: usize,
    /// Restrict graph to BFS neighborhood around the focused note.
    pub local_only: bool,
}

impl Default for GraphConfig {
    fn default() -> Self {
        Self {
            filter_query: String::new(),
            show_orphans: false,
            show_tags: true,
            directed_arrows: true,
            link_distance: 140.0,
            repel_force: 320.0,
            local_depth: 2,
            local_only: false,
        }
    }
}

/// Decoupled force-directed graph state and physics solver.
#[derive(Debug, Clone)]
pub struct GraphSimulation {
    /// Nodes currently in the graph.
    pub nodes: Vec<GraphNode>,
    /// Edges connecting indices inside `nodes`.
    pub edges: Vec<GraphEdge>,
    /// Focused/primary note ID (highlighted in `#6366F1`).
    pub focus_note: Option<NoteId>,
    /// Selected node index for the floating preview card.
    pub selected_idx: Option<usize>,
    /// Hovered node index under the cursor.
    pub hovered_idx: Option<usize>,
    /// Kinetic energy metric; settles below `SLEEP_ENERGY_EPSILON`.
    pub energy: f32,
    /// Whether the physics solver has settled and is sleeping.
    pub sleeping: bool,
    /// Warmup steps already executed (prevents premature sleep on frame 0).
    warmup_steps: u32,
    /// World-space pan offset.
    pub pan: [f32; 2],
    /// Canvas zoom factor (`0.2..=4.0`).
    pub zoom: f32,
}

impl Default for GraphSimulation {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            edges: Vec::new(),
            focus_note: None,
            selected_idx: None,
            hovered_idx: None,
            energy: 0.0,
            sleeping: true,
            warmup_steps: 0,
            pan: [0.0, 0.0],
            zoom: 1.0,
        }
    }
}

impl GraphSimulation {
    /// Builds a deterministic graph snapshot from `index` and cached note text `contents`.
    #[must_use]
    pub fn from_index(
        index: &NoteIndex,
        contents: &HashMap<NoteId, String>,
        focus_note: Option<NoteId>,
        config: &GraphConfig,
    ) -> Self {
        let mut records: Vec<&NoteRecord> = index.iter_notes().collect();
        records.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));

        if records.is_empty() {
            return Self::default();
        }

        let mut note_to_raw: HashMap<NoteId, usize> = HashMap::with_capacity(records.len());
        let mut raw_nodes: Vec<GraphNode> = Vec::new();

        for rec in &records {
            let idx = raw_nodes.len();
            note_to_raw.insert(rec.id, idx);
            let excerpt = contents
                .get(&rec.id)
                .map(|c| extract_plain_excerpt(c))
                .unwrap_or_default();
            let backlinks = index.backlinks_for(rec.id).len();
            let outgoing = index.resolved_targets_for(rec.id).len();
            raw_nodes.push(GraphNode {
                key: format!("note:{}", rec.rel_path),
                note_id: Some(rec.id),
                rel_path: Some(rec.rel_path.clone()),
                label: rec.stem.clone(),
                kind: GraphNodeKind::Note,
                tags: rec.tags.clone(),
                excerpt,
                backlink_count: backlinks,
                outgoing_count: outgoing,
                degree: 0,
                x: 0.0,
                y: 0.0,
                vx: 0.0,
                vy: 0.0,
                pinned: false,
                matches_filter: true,
            });
        }

        let mut tag_map: BTreeMap<String, Vec<NoteId>> = BTreeMap::new();
        let mut unresolved_sources: BTreeMap<String, Vec<NoteId>> = BTreeMap::new();

        for rec in &records {
            if config.show_tags {
                for tag in &rec.tags {
                    let norm = tag.trim_start_matches('#').to_lowercase();
                    if !norm.is_empty() {
                        tag_map.entry(norm).or_default().push(rec.id);
                    }
                }
            }
            for target in index.unresolved_targets_for(rec.id) {
                unresolved_sources
                    .entry(target.clone())
                    .or_default()
                    .push(rec.id);
            }
        }

        let mut tag_to_raw: HashMap<String, usize> = HashMap::new();
        for (tag, note_ids) in &tag_map {
            let idx = raw_nodes.len();
            tag_to_raw.insert(tag.clone(), idx);
            raw_nodes.push(GraphNode {
                key: format!("tag:{tag}"),
                note_id: None,
                rel_path: None,
                label: format!("#{tag}"),
                kind: GraphNodeKind::Tag,
                tags: vec![tag.clone()],
                excerpt: format!(
                    "Tag cluster aggregating {} note(s) tagged #{tag}.",
                    note_ids.len()
                ),
                backlink_count: note_ids.len(),
                outgoing_count: 0,
                degree: 0,
                x: 0.0,
                y: 0.0,
                vx: 0.0,
                vy: 0.0,
                pinned: false,
                matches_filter: true,
            });
        }

        let mut unresolved_to_raw: HashMap<String, usize> = HashMap::new();
        for (target, sources) in &unresolved_sources {
            let idx = raw_nodes.len();
            unresolved_to_raw.insert(target.clone(), idx);
            raw_nodes.push(GraphNode {
                key: format!("unresolved:{target}"),
                note_id: None,
                rel_path: None,
                label: target.clone(),
                kind: GraphNodeKind::Unresolved,
                tags: Vec::new(),
                excerpt: format!(
                    "Unresolved wikilink [[{target}]] referenced by {} note(s). Click to create.",
                    sources.len()
                ),
                backlink_count: sources.len(),
                outgoing_count: 0,
                degree: 0,
                x: 0.0,
                y: 0.0,
                vx: 0.0,
                vy: 0.0,
                pinned: false,
                matches_filter: true,
            });
        }

        let mut raw_edges: Vec<GraphEdge> = Vec::new();
        let mut seen_edges: BTreeSet<(usize, usize, bool)> = BTreeSet::new();

        for rec in &records {
            let Some(&from) = note_to_raw.get(&rec.id) else {
                continue;
            };
            for &target_id in index.resolved_targets_for(rec.id) {
                if let Some(&to) = note_to_raw.get(&target_id) {
                    if from != to && seen_edges.insert((from, to, false)) {
                        raw_edges.push(GraphEdge {
                            from,
                            to,
                            is_tag_edge: false,
                            is_unresolved: false,
                        });
                    }
                }
            }
            for target in index.unresolved_targets_for(rec.id) {
                if let Some(&to) = unresolved_to_raw.get(target) {
                    if seen_edges.insert((from, to, false)) {
                        raw_edges.push(GraphEdge {
                            from,
                            to,
                            is_tag_edge: false,
                            is_unresolved: true,
                        });
                    }
                }
            }
            if config.show_tags {
                for tag in &rec.tags {
                    let norm = tag.trim_start_matches('#').to_lowercase();
                    if let Some(&to) = tag_to_raw.get(&norm) {
                        if seen_edges.insert((from, to, true)) {
                            raw_edges.push(GraphEdge {
                                from,
                                to,
                                is_tag_edge: true,
                                is_unresolved: false,
                            });
                        }
                    }
                }
            }
        }

        for edge in &raw_edges {
            raw_nodes[edge.from].degree += 1;
            raw_nodes[edge.to].degree += 1;
        }

        let keep_mask = compute_keep_mask(&raw_nodes, &raw_edges, focus_note, config);

        let mut remap: Vec<Option<usize>> = vec![None; raw_nodes.len()];
        let mut nodes = Vec::new();
        for (old_idx, node) in raw_nodes.into_iter().enumerate() {
            if keep_mask[old_idx] {
                remap[old_idx] = Some(nodes.len());
                nodes.push(node);
            }
        }

        let mut edges = Vec::new();
        for edge in raw_edges {
            if let (Some(from), Some(to)) = (remap[edge.from], remap[edge.to]) {
                edges.push(GraphEdge {
                    from,
                    to,
                    is_tag_edge: edge.is_tag_edge,
                    is_unresolved: edge.is_unresolved,
                });
            }
        }

        // Recompute degree on filtered subgraph and assign deterministic initial spiral positions.
        for n in &mut nodes {
            n.degree = 0;
        }
        for e in &edges {
            nodes[e.from].degree += 1;
            nodes[e.to].degree += 1;
        }

        place_initial_spiral(&mut nodes, focus_note);

        let selected_idx = focus_note.and_then(|fid| {
            nodes
                .iter()
                .position(|n| n.note_id == Some(fid))
                .or(if nodes.is_empty() { None } else { Some(0) })
        });

        let mut sim = Self {
            sleeping: nodes.len() <= 1,
            energy: if nodes.len() <= 1 { 0.0 } else { 1.0 },
            nodes,
            edges,
            focus_note,
            selected_idx,
            hovered_idx: None,
            warmup_steps: 0,
            pan: [0.0, 0.0],
            zoom: 1.0,
        };
        sim.apply_filter(&config.filter_query);
        sim
    }

    /// Preserves world positions, pan, zoom, and selection from `prev` when rebuilding.
    pub fn preserve_layout_from(&mut self, prev: &Self) {
        let prev_positions: HashMap<&str, (f32, f32, f32, f32)> = prev
            .nodes
            .iter()
            .map(|n| (n.key.as_str(), (n.x, n.y, n.vx, n.vy)))
            .collect();

        let mut matched = 0usize;
        for node in &mut self.nodes {
            if let Some(&(x, y, vx, vy)) = prev_positions.get(node.key.as_str()) {
                if x.is_finite() && y.is_finite() {
                    node.x = x;
                    node.y = y;
                    node.vx = if vx.is_finite() { vx } else { 0.0 };
                    node.vy = if vy.is_finite() { vy } else { 0.0 };
                    matched += 1;
                }
            }
        }

        if let Some(prev_sel) = prev.selected_idx.and_then(|i| prev.nodes.get(i)) {
            if let Some(new_idx) = self.nodes.iter().position(|n| n.key == prev_sel.key) {
                self.selected_idx = Some(new_idx);
            }
        }

        self.pan = prev.pan;
        self.zoom = prev.zoom;
        if matched == self.nodes.len() && self.nodes.len() > 1 {
            self.energy = 0.25;
            self.sleeping = false;
        }
    }

    /// Updates `matches_filter` flags without rebuilding graph topology or resetting positions.
    pub fn apply_filter(&mut self, query: &str) {
        let q = query.trim().to_lowercase();
        for node in &mut self.nodes {
            if q.is_empty() {
                node.matches_filter = true;
            } else {
                node.matches_filter = node.label.to_lowercase().contains(&q)
                    || node
                        .rel_path
                        .as_ref()
                        .is_some_and(|p| p.to_lowercase().contains(&q))
                    || node.tags.iter().any(|t| t.to_lowercase().contains(&q));
            }
        }
    }

    /// Wakes the simulation (e.g. after slider adjustments or node dragging).
    pub fn wake(&mut self) {
        if self.nodes.len() > 1 {
            self.sleeping = false;
            self.energy = self.energy.max(1.0);
        }
    }

    /// Advances the Fruchterman-Reingold layout by one bounded step.
    ///
    /// Returns `true` if the simulation remains active (`!sleeping`).
    pub fn step(&mut self, dt: f32, config: &GraphConfig) -> bool {
        let n = self.nodes.len();
        if n <= 1 {
            self.energy = 0.0;
            self.sleeping = true;
            return false;
        }
        if self.sleeping {
            return false;
        }

        let dt = dt.clamp(0.004, 0.033);
        let step_scale = dt * 60.0;
        let repel = config.repel_force.clamp(50.0, 1000.0) * 18.0;
        let rest_len = config.link_distance.clamp(40.0, 320.0);
        let spring_k = 0.045;

        let mut fx = vec![0.0f32; n];
        let mut fy = vec![0.0f32; n];

        // Pairwise repulsion O(N^2) with minimum distance guard.
        for i in 0..n {
            for j in (i + 1)..n {
                let mut dx = self.nodes[i].x - self.nodes[j].x;
                let mut dy = self.nodes[i].y - self.nodes[j].y;
                let mut dist_sq = dx * dx + dy * dy;
                if dist_sq < 1.0 || !dist_sq.is_finite() {
                    // Deterministic slight separation for coincident nodes.
                    dx = ((i as f32 + 1.0) * 0.7).cos() * 2.0;
                    dy = ((j as f32 + 1.0) * 0.7).sin() * 2.0;
                    dist_sq = (dx * dx + dy * dy).max(1.0);
                }
                let dist = dist_sq.sqrt();
                let force = (repel / dist_sq).min(40.0);
                let ux = dx / dist;
                let uy = dy / dist;
                fx[i] += ux * force;
                fy[i] += uy * force;
                fx[j] -= ux * force;
                fy[j] -= uy * force;
            }
        }

        // Edge spring attraction.
        for edge in &self.edges {
            if edge.from == edge.to || edge.from >= n || edge.to >= n {
                continue;
            }
            let dx = self.nodes[edge.to].x - self.nodes[edge.from].x;
            let dy = self.nodes[edge.to].y - self.nodes[edge.from].y;
            let dist = (dx * dx + dy * dy).sqrt().max(1.0);
            let target = if edge.is_tag_edge {
                rest_len * 1.15
            } else {
                rest_len
            };
            let displacement = dist - target;
            let force = displacement * spring_k;
            let ux = dx / dist;
            let uy = dy / dist;
            fx[edge.from] += ux * force;
            fy[edge.from] += uy * force;
            fx[edge.to] -= ux * force;
            fy[edge.to] -= uy * force;
        }

        // Gentle central gravity + velocity integration with clamping.
        let mut total_disp = 0.0f32;
        for i in 0..n {
            let node = &mut self.nodes[i];
            if node.pinned {
                node.vx = 0.0;
                node.vy = 0.0;
                continue;
            }
            fx[i] -= node.x * GRAVITY;
            fy[i] -= node.y * GRAVITY;

            node.vx = (node.vx + fx[i] * step_scale) * DAMPING;
            node.vy = (node.vy + fy[i] * step_scale) * DAMPING;

            let speed = (node.vx * node.vx + node.vy * node.vy).sqrt();
            if speed > MAX_STEP_DISPLACEMENT {
                let scale = MAX_STEP_DISPLACEMENT / speed;
                node.vx *= scale;
                node.vy *= scale;
            }

            if !node.vx.is_finite() || !node.vy.is_finite() {
                node.vx = 0.0;
                node.vy = 0.0;
            }

            node.x += node.vx;
            node.y += node.vy;
            if !node.x.is_finite() || !node.y.is_finite() {
                node.x = 0.0;
                node.y = 0.0;
            }
            total_disp += (node.vx * node.vx + node.vy * node.vy).sqrt();
        }

        self.warmup_steps = self.warmup_steps.saturating_add(1);
        self.energy = total_disp / (n as f32);
        if self.warmup_steps >= 24 && self.energy < SLEEP_ENERGY_EPSILON {
            self.sleeping = true;
        }
        !self.sleeping
    }

    /// Returns the index of the topmost node under `(world_x, world_y)`.
    #[must_use]
    pub fn hit_test(&self, world_x: f32, world_y: f32, padding: f32) -> Option<usize> {
        for (idx, node) in self.nodes.iter().enumerate().rev() {
            let is_focus = self.focus_note.is_some() && node.note_id == self.focus_note;
            let r = node_radius(node, is_focus) + padding;
            let dx = world_x - node.x;
            let dy = world_y - node.y;
            if dx * dx + dy * dy <= r * r {
                return Some(idx);
            }
        }
        None
    }
}

/// Computes visual circle radius scaled by node degree and focus status.
#[must_use]
pub fn node_radius(node: &GraphNode, is_focus: bool) -> f32 {
    if is_focus {
        return 17.0;
    }
    match node.kind {
        GraphNodeKind::Note => (8.5 + (node.degree as f32).sqrt() * 1.8).clamp(8.5, 16.0),
        GraphNodeKind::Tag => (7.0 + (node.degree as f32).sqrt() * 1.1).clamp(7.0, 12.5),
        GraphNodeKind::Unresolved => 7.5,
    }
}

fn compute_keep_mask(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    focus_note: Option<NoteId>,
    config: &GraphConfig,
) -> Vec<bool> {
    let n = nodes.len();
    let mut keep = vec![true; n];

    if config.local_only {
        if let Some(fid) = focus_note {
            if let Some(start) = nodes.iter().position(|node| node.note_id == Some(fid)) {
                keep.fill(false);
                let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
                for e in edges {
                    adj[e.from].push(e.to);
                    adj[e.to].push(e.from);
                }
                let mut dist: Vec<Option<usize>> = vec![None; n];
                let mut queue = VecDeque::new();
                dist[start] = Some(0);
                keep[start] = true;
                queue.push_back(start);

                let max_depth = config.local_depth.clamp(1, 5);
                while let Some(curr) = queue.pop_front() {
                    let d = dist[curr].unwrap_or(0);
                    if d >= max_depth {
                        continue;
                    }
                    for &next in &adj[curr] {
                        if dist[next].is_none() {
                            dist[next] = Some(d + 1);
                            keep[next] = true;
                            queue.push_back(next);
                        }
                    }
                }
            }
        }
    }

    if !config.show_orphans {
        for (i, node) in nodes.iter().enumerate() {
            let is_focus = focus_note.is_some() && node.note_id == focus_note;
            if node.kind == GraphNodeKind::Note && node.degree == 0 && !is_focus {
                keep[i] = false;
            }
        }
    }

    keep
}

fn place_initial_spiral(nodes: &mut [GraphNode], focus_note: Option<NoteId>) {
    if nodes.is_empty() {
        return;
    }
    if nodes.len() == 1 {
        nodes[0].x = 0.0;
        nodes[0].y = 0.0;
        return;
    }

    let golden_angle = std::f32::consts::PI * (3.0 - 5.0f32.sqrt());
    let mut spiral_slot = 0usize;
    for node in nodes.iter_mut() {
        if focus_note.is_some() && node.note_id == focus_note {
            node.x = 0.0;
            node.y = 0.0;
            continue;
        }
        spiral_slot += 1;
        let angle = (spiral_slot as f32) * golden_angle;
        let radius = 48.0 * (spiral_slot as f32).sqrt();
        node.x = angle.cos() * radius;
        node.y = angle.sin() * radius;
    }
}

fn extract_plain_excerpt(content: &str) -> String {
    let mut out = String::new();
    let mut in_frontmatter = false;
    for (idx, raw_line) in content.lines().enumerate() {
        let trimmed = raw_line.trim();
        if idx == 0 && trimmed == "---" {
            in_frontmatter = true;
            continue;
        }
        if in_frontmatter {
            if trimmed == "---" || trimmed == "..." {
                in_frontmatter = false;
            }
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("```") {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(trimmed);
        if out.chars().count() >= 140 {
            break;
        }
    }
    if out.chars().count() > 140 {
        let clipped: String = out.chars().take(137).collect();
        format!("{clipped}...")
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notef_core::UpsertOutcome;

    #[test]
    fn handles_zero_and_single_node_without_nan() {
        let empty = NoteIndex::new();
        let contents = HashMap::new();
        let mut sim = GraphSimulation::from_index(&empty, &contents, None, &GraphConfig::default());
        assert!(sim.nodes.is_empty());
        assert!(!sim.step(0.016, &GraphConfig::default()));

        let mut single = NoteIndex::new();
        let id = match single.upsert_note("solo.md", "# Solo\nPlain note", 1) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };
        let mut one_contents = HashMap::new();
        one_contents.insert(id, "# Solo\nPlain note".to_string());
        let mut cfg = GraphConfig {
            show_orphans: true,
            ..GraphConfig::default()
        };
        let mut sim1 = GraphSimulation::from_index(&single, &one_contents, Some(id), &cfg);
        assert_eq!(sim1.nodes.len(), 1);
        assert_eq!(sim1.nodes[0].x, 0.0);
        assert_eq!(sim1.nodes[0].y, 0.0);
        assert!(!sim1.step(0.016, &cfg));
        cfg.show_orphans = false;
        // Focused note stays visible even when show_orphans is false.
        let sim1_focus = GraphSimulation::from_index(&single, &one_contents, Some(id), &cfg);
        assert_eq!(sim1_focus.nodes.len(), 1);
    }

    #[test]
    fn builds_notes_tags_unresolved_and_settles_cleanly() {
        let mut idx = NoteIndex::new();
        let a = match idx.upsert_note("a.md", "# A\nSee [[b]] and [[missing]] #rust", 1) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("insert"),
        };
        let b = match idx.upsert_note("b.md", "# B\nBack to [[a]] #rust #perf", 1) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("insert"),
        };
        let _orphan = idx.upsert_note("orphan.md", "# Orphan\nAlone", 1);

        let mut contents = HashMap::new();
        contents.insert(a, "# A\nSee [[b]] and [[missing]] #rust".to_string());
        contents.insert(b, "# B\nBack to [[a]] #rust #perf".to_string());

        let cfg = GraphConfig::default();
        let mut sim = GraphSimulation::from_index(&idx, &contents, Some(a), &cfg);

        // Expect a, b, #rust, #perf, unresolved:missing (orphan excluded because show_orphans=false)
        assert_eq!(sim.nodes.len(), 5);
        assert!(sim
            .nodes
            .iter()
            .any(|n| n.kind == GraphNodeKind::Unresolved && n.label == "missing"));
        assert!(!sim.nodes.iter().any(|n| n.label == "orphan"));

        for _ in 0..400 {
            if !sim.step(0.016, &cfg) {
                break;
            }
        }
        assert!(sim.sleeping);
        for node in &sim.nodes {
            assert!(node.x.is_finite() && node.y.is_finite());
        }
    }

    #[test]
    fn local_depth_bfs_respects_hop_radius() {
        let mut idx = NoteIndex::new();
        let a = match idx.upsert_note("a.md", "[[b]]", 1) {
            UpsertOutcome::Inserted { id } => id,
            _ => panic!("insert"),
        };
        idx.upsert_note("b.md", "[[c]]", 1);
        idx.upsert_note("c.md", "[[d]]", 1);
        idx.upsert_note("d.md", "end", 1);

        let cfg = GraphConfig {
            local_only: true,
            local_depth: 1,
            show_tags: false,
            ..GraphConfig::default()
        };
        let sim = GraphSimulation::from_index(&idx, &HashMap::new(), Some(a), &cfg);
        let labels: Vec<&str> = sim.nodes.iter().map(|n| n.label.as_str()).collect();
        assert_eq!(labels, vec!["a", "b"]);
    }
}
