"""Antigravity run_workflow script mirroring the NoteF Architect -> Coder <-> Reviewer loop."""

import json

task = (args.get("task") or "").strip()
if not task:
    raise ValueError("args['task'] is required and must be a non-empty string.")

max_iterations = max(1, min(int(args.get("max_iterations", 3)), 5))
architect_model = args.get("architect_model", "inherit")
coder_model = args.get("coder_model", "inherit")
reviewer_model = args.get("reviewer_model", "inherit")

TECH_SPEC_SCHEMA = {
    "type": "object",
    "properties": {
        "goal": {"type": "string"},
        "files_plan": {
            "type": "array",
            "items": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "action": {"type": "string", "enum": ["create", "modify"]},
                    "purpose": {"type": "string"},
                },
                "required": ["path", "action", "purpose"],
            },
        },
        "architecture_and_perf": {"type": "string"},
        "edge_cases": {"type": "array", "items": {"type": "string"}},
        "verification_commands": {"type": "array", "items": {"type": "string"}},
    },
    "required": [
        "goal",
        "files_plan",
        "architecture_and_perf",
        "edge_cases",
        "verification_commands",
    ],
}

CODER_SCHEMA = {
    "type": "object",
    "properties": {
        "files_changed": {"type": "array", "items": {"type": "string"}},
        "summary": {"type": "string"},
        "cargo_status": {
            "type": "string",
            "enum": ["passed", "failed", "unavailable", "not_applicable"],
        },
        "command_results": {"type": "string"},
    },
    "required": ["files_changed", "summary", "cargo_status", "command_results"],
}

REVIEWER_SCHEMA = {
    "type": "object",
    "properties": {
        "approved": {"type": "boolean"},
        "feedback": {"type": "string"},
        "defects": {"type": "array", "items": {"type": "string"}},
        "cargo_status": {
            "type": "string",
            "enum": ["passed", "failed", "unavailable", "not_applicable"],
        },
    },
    "required": ["approved", "feedback", "defects", "cargo_status"],
}

phase("Architect")
log(f"Starting NoteF Dev Team for task: {task}")

tech_spec = await agent(
    prompt=(
        "You are the Lead Systems Architect for NoteF (pure-Rust, speed-first Obsidian-like app).\n"
        "READ-ONLY ROLE: Do NOT create, edit, or delete any files.\n\n"
        "First inspect the current workspace (`AGENTS.md`, `docs/design/DESIGN.md`, "
        "`docs/design/stitch_project.json`, and any existing `Cargo.toml` or `crates/`).\n\n"
        f"User Task:\n{task}\n\n"
        "Produce a concrete, minimal, high-performance Rust implementation spec in the `finish` schema."
    ),
    schema=TECH_SPEC_SCHEMA,
    role="Architect",
    type_name="self",
    workspace="inherit",
    model=architect_model,
)
log(f"Architect produced plan for {len(tech_spec['files_plan'])} file(s).")

phase("DevReviewLoop")
coder = agent(
    prompt=(
        "You are a Senior Rust & Systems Developer building NoteF.\n"
        "Follow AGENTS.md strictly: no .unwrap()/.expect() on vault/user data, keep functions small, "
        "write unit tests, and never touch .env or .venv.\n"
        "When implementing, read existing files first, write/edit files directly on disk, and check "
        "if `cargo` is installed on PATH (`cargo check`, `cargo test`). If `cargo` is not installed, "
        "set `cargo_status` to `'unavailable'` and report that honestly."
    ),
    role="Coder",
    type_name="self",
    workspace="inherit",
    model=coder_model,
)

reviewer = agent(
    prompt=(
        "You are a Strict Principal Rust Reviewer for NoteF.\n"
        "READ-ONLY AUDIT ROLE: Do NOT modify files directly.\n"
        "Verify every file on disk against the tech spec and AGENTS.md: check for panics/unwraps, "
        "O(N^2) vault scans, edge-case test coverage (invalid UTF-8, broken [[wikilinks]], cycles, "
        "empty vaults), and code cleanliness. Run `cargo test` / `cargo clippy` if `cargo` is "
        "installed; if `cargo` is missing, set `cargo_status` to `'unavailable'` and review code "
        "rigorously by inspection. Set `approved: true` only when everything meets the spec."
    ),
    role="Reviewer",
    type_name="self",
    workspace="inherit",
    model=reviewer_model,
)

spec_json = json.dumps(tech_spec, indent=2)
review_feedback = "None (initial implementation pass)."
last_impl = None
last_review = None
iterations_completed = 0

for iteration in range(1, max_iterations + 1):
    iterations_completed = iteration
    log(f"Iteration {iteration}/{max_iterations}: Coder implementing...")
    last_impl = await coder(
        (
            f"Iteration {iteration}/{max_iterations}.\n\n"
            f"Technical Spec:\n{spec_json}\n\n"
            f"Reviewer Feedback to Address:\n{review_feedback}\n\n"
            "Implement all required files cleanly on disk and verify."
        ),
        schema=CODER_SCHEMA,
    )
    log(
        f"Coder changed {len(last_impl['files_changed'])} file(s), "
        f"cargo_status={last_impl['cargo_status']}"
    )

    log(f"Iteration {iteration}/{max_iterations}: Reviewer auditing...")
    last_review = await reviewer(
        (
            f"Iteration {iteration}/{max_iterations}.\n\n"
            f"Technical Spec:\n{spec_json}\n\n"
            f"Coder Summary:\n{json.dumps(last_impl, indent=2)}\n\n"
            "Inspect the actual files on disk and verify correctness, performance, and tests."
        ),
        schema=REVIEWER_SCHEMA,
    )
    log(
        f"Reviewer approved={last_review['approved']}, "
        f"defects={len(last_review['defects'])}, "
        f"cargo_status={last_review['cargo_status']}"
    )

    if last_review["approved"]:
        break

    review_feedback = json.dumps(
        {
            "feedback": last_review["feedback"],
            "defects": last_review["defects"],
        },
        indent=2,
    )

del coder
del reviewer

result = {
    "task": task,
    "iterations_completed": iterations_completed,
    "approved": bool(last_review and last_review["approved"]),
    "tech_spec": tech_spec,
    "implementation": last_impl,
    "review": last_review,
}
print(json.dumps(result, indent=2))
