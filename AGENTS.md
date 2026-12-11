# NoteF Workspace Rules (`AGENTS.md`)

**NoteF** is a local-first, Obsidian-like Markdown knowledge workspace built in **pure Rust** with speed, low latency, and zero-bloat UX as primary goals.

## 1. Architecture & Performance Mandates
- **Workspace split**:
  - `crates/notef-core`: Pure-Rust vault engine (vault filesystem scanning/watching, Markdown + `[[wikilink]]` + `#tag` + YAML frontmatter parsing, in-memory/incremental backlink graph, full-text & fuzzy search index, metadata cache). No UI dependencies.
  - `crates/notef-app`: Pure-Rust native desktop UI (`egui`/`eframe`, `iced`, or `gpui`) consuming `notef-core` via non-blocking channels/snapshots.
- **No panics on user data**: Never use `.unwrap()` or `.expect()` on vault files, paths, UTF-8 decoding, frontmatter, or user input. Propagate structured errors (`thiserror` / `anyhow` / `Result`).
- **UI thread budget**: Never run full vault scans, disk I/O, or full-text re-indexing synchronously on the UI render loop.
- **Speed discipline**: Prefer streaming/slice-based scanning (`&str`/`&[u8]`), incremental per-file index updates, and bounded allocations over whole-vault re-parses.

## 2. UI & Design Blueprint Alignment
- All desktop UI styling, colors, typography, spacing, and pane proportions must align with:
  - [DESIGN.md](docs/design/DESIGN.md)
  - [stitch_project.json](docs/design/stitch_project.json)
  - Screen specs in `docs/design/screens/` (`main-workspace.html`, `quick-switcher.html`, `knowledge-graph.html`)
- Core visual tokens: `#0B0D12` canvas, `#11141B` panels, `#181C26` elevated surfaces, `#242A38` 1px hairline dividers, `#6366F1` primary focus accent, `#38BDF8` wikilinks, `#34D399` tags/telemetry, `Inter` + `JetBrains Mono`.

## 3. Coding & Verification Standards
- Keep modules cohesive and single-purpose with shallow nesting and unit tests alongside each core module.
- Never read, print, or modify `.env` secrets or `.venv/` internals during feature implementation.
- Whenever `cargo` is installed on `PATH` and `Cargo.toml` exists, verify changes with:
  - `cargo fmt --check`
  - `cargo check --workspace --all-targets`
  - `cargo test --workspace`
  - `cargo clippy --workspace --all-targets`
- If `cargo` is unavailable on the host, report that explicitly instead of claiming compilation passed.

## 4. Multi-Agent Workflow
- For multi-file NoteF feature builds, use the **notef-dev-team** skill (`.agents/skills/notef-dev-team/SKILL.md`), which orchestrates **Architect -> Coder <-> Reviewer** via `run_workflow`.
