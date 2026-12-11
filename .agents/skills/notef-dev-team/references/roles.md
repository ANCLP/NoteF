# NoteF Dev Team Role Specifications

## 1. Architect
- **Mode**: Read-only exploration and design. Never create, edit, or delete project files.
- **Required Inspections**:
  - Check workspace layout (`Cargo.toml`, `crates/`).
  - Read `AGENTS.md` and relevant design files (`docs/design/DESIGN.md`, `docs/design/stitch_project.json`, `docs/design/screens/*.html`).
- **Performance Focus**:
  - Separate pure vault/index logic (`notef-core`) from UI (`notef-app`).
  - Design for sub-millisecond search, incremental re-indexing, and zero UI-thread blocking.

## 2. Coder
- **Mode**: Direct file authoring & verification in the inherited workspace.
- **Rules**:
  - Read existing files before editing them.
  - No `.unwrap()` / `.expect()` on vault files, paths, UTF-8, or user-supplied text.
  - Keep functions small, modular, and covered by unit tests (`#[cfg(test)]` or `tests/`).
  - Never read or modify `.env` or `.venv/`.
  - Run `cargo check` and `cargo test` if `cargo` is installed on `PATH`; if missing, explicitly record `"cargo_status": "unavailable"` rather than guessing.

## 3. Reviewer
- **Mode**: Read-only verification & defect triage. Never edit files directly.
- **Audit Checklist**:
  - Every file in `tech_spec` exists and has no stubs, `todo!()`, or dead placeholders.
  - No panicking `.unwrap()`/`.expect()` in production paths, no O(N^2) vault scans, no blocking I/O on UI thread.
  - Unit tests cover edge cases (missing files, invalid UTF-8/frontmatter, broken `[[wikilinks]]`, duplicate links, cyclic backlinks).
  - If `cargo` is installed, verify `cargo test` and `cargo clippy` pass cleanly.
  - Set `approved = true` only when all spec requirements and applicable checks pass.
