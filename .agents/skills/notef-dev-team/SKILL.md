---
name: notef-dev-team
description: >-
  Runs the NoteF multi-agent development pipeline (Architect -> Coder <-> Reviewer loop)
  inside Antigravity using run_workflow. Use when building, scaffolding, or refactoring
  NoteF Rust crates, UI components, or multi-file features.
---

# NoteF Multi-Agent Dev Team

This skill adapts the NoteF `Architect -> Coder <-> Reviewer` pipeline from [dev_team/agent.py](../../../dev_team/agent.py) to run natively inside Antigravity via `run_workflow` without external API key quota dependencies.

## Workflow Architecture

1. **Architect Phase (`phase("Architect")`)**
   - Inspects the workspace, existing `Cargo.toml` / crates, and Stitch design assets under `docs/design/`.
   - Produces a structured JSON `tech_spec` (file plan, Rust data structures, performance budgets, edge cases, verification plan).
   - Must NOT modify repository files.
2. **DevReviewLoop Phase (`phase("DevReviewLoop")`, up to `max_iterations` = 3)**
   - **Coder** (stateful across iterations): Implements or updates files from `tech_spec` and any prior `review_feedback`, runs `cargo check` / `cargo test` if `cargo` is installed, and returns `implementation_summary`.
   - **Reviewer** (stateful across iterations): Reads the actual changed files on disk, checks Rust safety/performance rules (see [roles.md](./references/roles.md)), runs `cargo clippy` / `cargo test` if available, and returns `{ "approved": bool, "feedback": str, "checks_run": [...] }`.
   - Loop exits immediately when `approved == true`.

## How to Run

1. Read [run-workflow skill](file:///C:/Users/jayad/.gemini/antigravity-cli/builtin/skills/run-workflow/SKILL.md) if not already loaded in the session.
2. Call `run_workflow` with:
   - `ScriptPath`: `<workspace_root>/.agents/skills/notef-dev-team/scripts/dev_team_workflow.py`
   - `Description`: Short summary of the NoteF task
   - `Args`:
     ```json
     {
       "task": "<clear feature or scaffolding task>",
       "max_iterations": 3
     }
     ```
3. Optional `Args` overrides:
   - `architect_model`, `coder_model`, `reviewer_model`: `"inherit"` (default), `"pro"`, `"flash"`, or `"flash_lite"`.
4. After `run_workflow` finishes, verify modified files and any reported Cargo output before presenting results to the user.
