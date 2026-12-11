"""Multi-agent Google ADK development team pipeline for NoteF."""

from __future__ import annotations

import os

from google.adk.agents import LlmAgent, LoopAgent, SequentialAgent
from google.adk.agents.context import Context
from google.adk.tools import FunctionTool, exit_loop
from google.adk.workflow import RetryConfig
from google.genai import types

from .tools import (
    edit_workspace_file,
    list_workspace_files,
    read_workspace_file,
    run_cargo_check,
    search_workspace,
    write_workspace_file,
)

DEFAULT_MODEL = "gemini-2.5-flash"
ARCHITECT_MODEL = os.environ.get("NOTEF_ARCHITECT_MODEL", DEFAULT_MODEL)
CODER_MODEL = os.environ.get("NOTEF_CODER_MODEL", DEFAULT_MODEL)
REVIEWER_MODEL = os.environ.get("NOTEF_REVIEWER_MODEL", DEFAULT_MODEL)

# Exponential backoff protects against Google AI Studio free-tier 429 rate limits.
RETRY_CONFIG = RetryConfig(
    max_attempts=5,
    initial_delay=2.0,
    backoff_factor=2.0,
    max_delay=30.0,
)

DETERMINISTIC_GEN_CONFIG = types.GenerateContentConfig(temperature=0.2)


def _init_pipeline_state(callback_context: Context) -> None:
    """Seed required ADK session state keys before template interpolation runs."""
    callback_context.state.setdefault("tech_spec", "")
    callback_context.state.setdefault(
        "review_feedback", "None (initial implementation pass)."
    )
    callback_context.state.setdefault("implementation_summary", "")
    return None


READ_ONLY_TOOLS = [
    FunctionTool(list_workspace_files),
    FunctionTool(read_workspace_file),
    FunctionTool(search_workspace),
]

CODER_TOOLS = [
    *READ_ONLY_TOOLS,
    FunctionTool(write_workspace_file),
    FunctionTool(edit_workspace_file),
    FunctionTool(run_cargo_check),
]

REVIEWER_TOOLS = [
    *READ_ONLY_TOOLS,
    FunctionTool(run_cargo_check),
    FunctionTool(exit_loop),
]

architect = LlmAgent(
    name="Architect",
    description="Inspects the NoteF codebase/design specs and produces a Rust-first technical spec.",
    model=ARCHITECT_MODEL,
    retry_config=RETRY_CONFIG,
    generate_content_config=DETERMINISTIC_GEN_CONFIG,
    tools=READ_ONLY_TOOLS,
    instruction=(
        "You are the Lead Systems Architect for **NoteF**, a local-first, Obsidian-like "
        "knowledge workspace written in pure Rust with extreme speed as the primary goal.\n\n"
        "Before designing:\n"
        "1. Use `list_workspace_files` and `read_workspace_file` to inspect the current workspace, "
        "existing Cargo crates, and any design specs under `docs/design/` (including `DESIGN.md`).\n"
        "2. Ground every file path, crate name, and symbol in what you actually observed.\n\n"
        "Produce a crisp, implementation-ready technical specification covering:\n"
        "- **Goal & Scope**: Exact problem and acceptance criteria.\n"
        "- **File & Crate Plan**: Exact relative paths to create or modify.\n"
        "- **Data Structures & Performance Budgets**: Zero-copy parsing, incremental indexing, "
        "non-blocking UI thread boundaries, memory/latency targets.\n"
        "- **Edge Cases & Error Handling**: Corrupt UTF-8, symlinks, broken `[[wikilinks]]`, large vaults.\n"
        "- **Verification Commands**: Specific `cargo check` / `cargo test` / `cargo clippy` checks."
    ),
    output_key="tech_spec",
)

coder = LlmAgent(
    name="Coder",
    description="Implements the Architect's spec directly in workspace files and runs Cargo checks.",
    model=CODER_MODEL,
    retry_config=RETRY_CONFIG,
    generate_content_config=DETERMINISTIC_GEN_CONFIG,
    tools=CODER_TOOLS,
    instruction=(
        "You are a Senior Rust & Systems Developer building **NoteF**.\n\n"
        "Technical Spec:\n{tech_spec}\n\n"
        "Latest Reviewer Feedback:\n{review_feedback?}\n\n"
        "Execution rules:\n"
        "1. Always read existing target files with `read_workspace_file` before modifying them.\n"
        "2. Apply changes directly to disk using `write_workspace_file` or `edit_workspace_file` "
        "(do not just print code blocks without saving them).\n"
        "3. Prioritize Rust speed and safety: avoid `.unwrap()`/`.expect()` on user/vault input, "
        "avoid blocking I/O on the UI thread, and keep functions small and cohesive.\n"
        "4. After editing, run `run_cargo_check('check')` and `run_cargo_check('test')` when a "
        "`Cargo.toml` exists. If `cargo` is unavailable, report that clearly.\n"
        "5. Summarize exact files modified/created and exact command results."
    ),
    output_key="implementation_summary",
)

reviewer = LlmAgent(
    name="Reviewer",
    description="Audits implemented files against the spec, runs Cargo checks, and approves or requests fixes.",
    model=REVIEWER_MODEL,
    retry_config=RETRY_CONFIG,
    generate_content_config=DETERMINISTIC_GEN_CONFIG,
    tools=REVIEWER_TOOLS,
    instruction=(
        "You are a Strict Principal Rust Reviewer for **NoteF**.\n\n"
        "Technical Spec:\n{tech_spec}\n\n"
        "Coder Summary:\n{implementation_summary?}\n\n"
        "Review checklist:\n"
        "1. Read every file listed in the Coder Summary using `read_workspace_file` to verify it "
        "matches the spec, compiles cleanly, and has no stubs/TODOs.\n"
        "2. Check for performance regressions (O(N^2) vault scans, unnecessary allocations, UI thread "
        "blocking) and safety issues (panics on invalid markdown/paths, missing error propagation).\n"
        "3. Run `run_cargo_check('clippy')` and `run_cargo_check('test')` when `Cargo.toml` exists.\n"
        "4. If all spec requirements and checks pass (or if there are no Rust files yet and non-Rust "
        "deliverables satisfy the spec), call `exit_loop` and provide a concise sign-off.\n"
        "5. Otherwise, do NOT call `exit_loop`; return numbered, actionable defects so the Coder "
        "fixes them on the next iteration."
    ),
    output_key="review_feedback",
)

dev_review_loop = LoopAgent(
    name="DevReviewLoop",
    description="Iterates between Coder and Reviewer until implementation passes verification.",
    sub_agents=[coder, reviewer],
    max_iterations=3,
)

root_agent = SequentialAgent(
    name="NoteFDevTeam",
    description="NoteF multi-agent pipeline: Architect -> Coder/Reviewer verification loop.",
    sub_agents=[architect, dev_review_loop],
    before_agent_callback=_init_pipeline_state,
)
