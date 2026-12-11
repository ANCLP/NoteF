# NoteF

**NoteF** is a local-first, Obsidian-like Markdown knowledge workspace built in **pure Rust** for sub-millisecond indexing, instant fuzzy search, and zero-bloat desktop performance.

## Architecture

- [`crates/notef-core`](crates/notef-core): Pure-Rust vault engine (`#![forbid(unsafe_code)]`) providing iterative vault scanning, a checksummed `NTF1` binary metadata cache, zero-copy YAML frontmatter / ATX heading / `[[wikilink]]` / `#tag` parsing, an incremental bidirectional backlink graph, unlinked prose mention detection, a zero-plugin `notef-query` parser/evaluator, sub-millisecond `SearchIndex`, and a debounced filesystem watcher (`notify`).
- [`crates/notef-app`](crates/notef-app): Pure-Rust native desktop UI built on `eframe` / `egui` (`0.38.0`), consuming `notef-core` via a dedicated background `VaultWorker` thread and non-blocking channels.
- [`docs/design/`](docs/design/DESIGN.md): Precision dark-first IDE design tokens and Stitch UI blueprints.

## Features

- **Instant Warm-Start Vault Cache (`NTF1`)**: Checksummed binary index cache (`.notef/index.bin`) with background metadata reconciliation and lazy body hydration (includes a 5,000-note synthetic benchmark via `cargo run --release -p notef-core --example bench_vault`).
- **Native Zero-Plugin `notef-query` Blocks**: Embed live ```` ```notef-query ```` blocks with boolean expressions (`AND`/`OR`/`NOT`, `tag:`, `folder:`, `prop:`, `links-to:`, `linked-from:`, `SORT`, `LIMIT`, `VIEW table|list`) rendered directly in Reading Mode.
- **Split Research Pane & 1-Click Unlinked Mentions**: Open side-by-side notes or Editor + Knowledge Graph (`Ctrl+Shift+S` or `Ctrl+Enter` in Quick Switcher) and convert unlinked prose mentions into `[[wikilinks]]` in one click from the inspector.
- **Vault Explorer**: Hierarchical folder & note tree, live filter, right-click context menus (inline rename with optional incoming `[[wikilink]]` updates, new note/folder, duplicate, reveal in file explorer, delete confirmation).
- **Hybrid Markdown Editor & Inspector**: Tabbed editing, collapsible YAML frontmatter strip, `[[wikilink]]` & `#tag` syntax highlighting, reading mode, live Document Outline, and Backlinks / Linked Mentions.
- **Quick Switcher (`Ctrl+K`)**: Instant search across notes, headings, and `#tags` with UTF-8 match span highlights and microsecond latency telemetry.
- **Interactive Knowledge Graph (`Ctrl+G`)**: Force-directed pan/zoom graph canvas with local-depth filtering, orphan/tag toggles, directed arrows, and hover preview cards.
- **Pure-Rust Export (`Ctrl+E`)**: Self-contained Dark HTML, Print/PDF-ready Light HTML, and Portable Markdown (`.md`).

## Build & Run

```powershell
# Run desktop app (welcome screen with Open Vault / Create Demo Vault)
cargo run -p notef-app

# Or open a specific vault folder directly
cargo run -p notef-app -- "C:\path\to\your\vault"

# Verify formatting, tests, and lints
cargo fmt --check
cargo check --workspace --all-targets
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## License & Support

NoteF is open source under the [MIT License](LICENSE).

If you find NoteF useful, consider supporting development (e.g., via Buy Me a Coffee / GitHub Sponsors).
