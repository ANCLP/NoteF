"""Sandboxed workspace and Rust verification tools for the NoteF ADK dev team."""

from __future__ import annotations

import os
import re
import shlex
import shutil
import subprocess
from pathlib import Path
from typing import Any

PROJECT_ROOT = Path(__file__).resolve().parent.parent

_IGNORED_DIRS = frozenset(
    {".git", ".venv", "venv", "target", "__pycache__", "node_modules", ".adk"}
)
_PROTECTED_READ_NAMES = frozenset({".env"})
_PROTECTED_WRITE_NAMES = frozenset({".env", ".git", ".venv", "venv", "dev_team"})
_CARGO_ALLOWLIST = frozenset({"check", "test", "clippy", "fmt", "build"})
_DISALLOWED_SHELL_CHARS = re.compile(r"[;|&><`$\n\r]")

_MAX_READ_LINES = 400
_MAX_OUTPUT_CHARS = 8000
_CARGO_TIMEOUT_SECS = 120


def _get_workspace_root() -> Path:
    """Return the resolved workspace root, honoring optional test/env override."""
    override = os.environ.get("NOTEF_WORKSPACE_ROOT")
    if override:
        return Path(override).resolve()
    return PROJECT_ROOT.resolve()


def _is_ignored_parts(parts: tuple[str, ...]) -> bool:
    """Return True if any path segment belongs to ignored build/env directories."""
    return any(part.lower() in _IGNORED_DIRS for part in parts)


def _resolve_safe_path(rel_path: str, *, for_write: bool = False) -> tuple[Path, Path]:
    """Resolve a relative workspace path and enforce sandbox boundaries.

    Returns:
        Tuple of ``(workspace_root, resolved_target_path)``.
    """
    cleaned = (rel_path or ".").strip()
    candidate = Path(cleaned)
    if candidate.is_absolute():
        raise ValueError(f"Absolute paths are not allowed: {rel_path!r}")

    root = _get_workspace_root()
    resolved = (root / candidate).resolve()

    if not resolved.is_relative_to(root):
        raise ValueError(f"Path escapes workspace root: {rel_path!r}")

    rel_parts = resolved.relative_to(root).parts
    if rel_parts:
        top_lower = rel_parts[0].lower()
        if any(p.lower() in _PROTECTED_READ_NAMES for p in rel_parts):
            raise PermissionError(f"Access to protected file is blocked: {rel_path!r}")
        if for_write and (
            top_lower in _PROTECTED_WRITE_NAMES
            and not (top_lower == "dev_team" and os.environ.get("NOTEF_ALLOW_SELF_EDIT") == "1")
        ):
            raise PermissionError(f"Writing to protected path is blocked: {rel_path!r}")

    return root, resolved


def _truncate_text(text: str, limit: int = _MAX_OUTPUT_CHARS) -> str:
    """Truncate long command output while keeping head and tail context."""
    if len(text) <= limit:
        return text
    half = limit // 2 - 40
    return f"{text[:half]}\n... [truncated {len(text) - limit} chars] ...\n{text[-half:]}"


def list_workspace_files(subpath: str = ".", max_depth: int = 3) -> dict[str, Any]:
    """List files and directories under a relative workspace path.

    Args:
        subpath: Relative directory path inside the workspace (defaults to ".").
        max_depth: Maximum folder recursion depth (clamped between 1 and 6).
    """
    try:
        root, target = _resolve_safe_path(subpath, for_write=False)
        if not target.exists():
            return {"status": "error", "error": f"Path does not exist: {subpath}"}
        if not target.is_dir():
            return {"status": "error", "error": f"Path is not a directory: {subpath}"}

        depth_limit = max(1, min(int(max_depth), 6))
        base_depth = len(target.relative_to(root).parts)
        entries: list[dict[str, Any]] = []

        for current_root, dirs, files in os.walk(target):
            current_path = Path(current_root)
            rel_dir_parts = current_path.relative_to(root).parts
            current_depth = len(rel_dir_parts) - base_depth

            # Prune ignored directories and stop descending past depth_limit
            dirs[:] = sorted(
                d for d in dirs if d.lower() not in _IGNORED_DIRS and current_depth < depth_limit
            )

            for dirname in dirs:
                rel = (current_path / dirname).relative_to(root).as_posix()
                entries.append({"path": rel, "type": "dir"})

            for filename in sorted(files):
                if filename.lower() in _PROTECTED_READ_NAMES:
                    continue
                file_path = current_path / filename
                rel = file_path.relative_to(root).as_posix()
                entries.append(
                    {"path": rel, "type": "file", "bytes": file_path.stat().st_size}
                )

            if len(entries) >= 500:
                break

        return {
            "status": "ok",
            "subpath": target.relative_to(root).as_posix() or ".",
            "count": len(entries),
            "truncated": len(entries) >= 500,
            "entries": entries[:500],
        }
    except Exception as exc:
        return {"status": "error", "error": str(exc)}


def read_workspace_file(
    path: str, start_line: int = 1, end_line: int = 250
) -> dict[str, Any]:
    """Read a bounded range of lines (1-indexed, inclusive) from a workspace file.

    Args:
        path: Relative file path inside the workspace.
        start_line: First line number to return (1-indexed).
        end_line: Last line number to return (clamped to at most 400 lines per call).
    """
    try:
        root, target = _resolve_safe_path(path, for_write=False)
        if not target.is_file():
            return {"status": "error", "error": f"File not found: {path}"}

        lines = target.read_text(encoding="utf-8", errors="replace").splitlines()
        total = len(lines)
        start = max(1, int(start_line))
        end = min(total, max(start, min(int(end_line), start + _MAX_READ_LINES - 1)))

        numbered = [f"{idx}: {lines[idx - 1]}" for idx in range(start, end + 1)]
        return {
            "status": "ok",
            "path": target.relative_to(root).as_posix(),
            "start_line": start,
            "end_line": end,
            "total_lines": total,
            "truncated": end < total,
            "content": "\n".join(numbered),
        }
    except Exception as exc:
        return {"status": "error", "error": str(exc)}


def search_workspace(
    pattern: str,
    subpath: str = ".",
    max_results: int = 50,
    case_sensitive: bool = False,
) -> dict[str, Any]:
    """Search UTF-8 workspace files for a regex pattern.

    Args:
        pattern: Regular expression pattern to match line-by-line.
        subpath: Relative directory or file path to search within.
        max_results: Maximum matching lines to return (clamped 1..200).
        case_sensitive: Whether regex matching is case-sensitive.
    """
    try:
        if not pattern:
            return {"status": "error", "error": "Search pattern must not be empty."}

        flags = 0 if case_sensitive else re.IGNORECASE
        regex = re.compile(pattern, flags)
        root, target = _resolve_safe_path(subpath, for_write=False)
        if not target.exists():
            return {"status": "error", "error": f"Path does not exist: {subpath}"}

        limit = max(1, min(int(max_results), 200))
        matches: list[dict[str, Any]] = []

        files_to_scan: list[Path] = []
        if target.is_file():
            files_to_scan.append(target)
        else:
            for current_root, dirs, files in os.walk(target):
                dirs[:] = sorted(d for d in dirs if d.lower() not in _IGNORED_DIRS)
                for filename in sorted(files):
                    if filename.lower() in _PROTECTED_READ_NAMES:
                        continue
                    files_to_scan.append(Path(current_root) / filename)

        for file_path in files_to_scan:
            rel_parts = file_path.relative_to(root).parts
            if _is_ignored_parts(rel_parts):
                continue
            if file_path.stat().st_size > 2 * 1024 * 1024:
                continue
            try:
                text = file_path.read_text(encoding="utf-8")
            except UnicodeDecodeError:
                continue

            rel_str = file_path.relative_to(root).as_posix()
            for line_no, line in enumerate(text.splitlines(), start=1):
                if regex.search(line):
                    matches.append(
                        {"path": rel_str, "line": line_no, "text": line[:300]}
                    )
                    if len(matches) >= limit:
                        return {
                            "status": "ok",
                            "pattern": pattern,
                            "count": len(matches),
                            "truncated": True,
                            "matches": matches,
                        }

        return {
            "status": "ok",
            "pattern": pattern,
            "count": len(matches),
            "truncated": False,
            "matches": matches,
        }
    except re.error as exc:
        return {"status": "error", "error": f"Invalid regex pattern: {exc}"}
    except Exception as exc:
        return {"status": "error", "error": str(exc)}


def write_workspace_file(
    path: str, content: str, overwrite: bool = True
) -> dict[str, Any]:
    """Create or overwrite a UTF-8 file inside the sandboxed workspace.

    Args:
        path: Relative file path to write.
        content: Full UTF-8 text content to write.
        overwrite: Whether replacing an existing file is permitted.
    """
    try:
        root, target = _resolve_safe_path(path, for_write=True)
        if target.exists() and not overwrite:
            return {
                "status": "error",
                "error": f"File already exists and overwrite=False: {path}",
            }

        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf-8", newline="\n")
        return {
            "status": "ok",
            "path": target.relative_to(root).as_posix(),
            "bytes_written": len(content.encode("utf-8")),
            "lines": len(content.splitlines()),
        }
    except Exception as exc:
        return {"status": "error", "error": str(exc)}


def edit_workspace_file(path: str, target: str, replacement: str) -> dict[str, Any]:
    """Replace one exact text block inside an existing workspace file.

    Args:
        path: Relative file path to edit.
        target: Exact existing text to replace (must occur exactly once).
        replacement: Replacement text.
    """
    try:
        if not target:
            return {"status": "error", "error": "Target text must not be empty."}

        root, file_path = _resolve_safe_path(path, for_write=True)
        if not file_path.is_file():
            return {"status": "error", "error": f"File not found: {path}"}

        original = file_path.read_text(encoding="utf-8")
        occurrences = original.count(target)
        if occurrences == 0:
            return {"status": "error", "error": f"Target text not found in {path}."}
        if occurrences > 1:
            return {
                "status": "error",
                "error": (
                    f"Target text appears {occurrences} times in {path}; "
                    "provide more surrounding context so it matches once."
                ),
            }

        updated = original.replace(target, replacement, 1)
        file_path.write_text(updated, encoding="utf-8", newline="\n")
        return {
            "status": "ok",
            "path": file_path.relative_to(root).as_posix(),
            "lines": len(updated.splitlines()),
        }
    except Exception as exc:
        return {"status": "error", "error": str(exc)}


def run_cargo_check(subcommand: str = "check", extra_args: str = "") -> dict[str, Any]:
    """Run an allowlisted Cargo verification command in the workspace root.

    Args:
        subcommand: One of ``check``, ``test``, ``clippy``, ``fmt``, or ``build``.
        extra_args: Optional additional flags (no shell metacharacters allowed).
    """
    try:
        cmd_name = (subcommand or "").strip().lower()
        if cmd_name not in _CARGO_ALLOWLIST:
            return {
                "status": "error",
                "error": (
                    f"Subcommand {subcommand!r} is not allowlisted. "
                    f"Allowed: {sorted(_CARGO_ALLOWLIST)}"
                ),
            }

        if _DISALLOWED_SHELL_CHARS.search(extra_args or ""):
            return {
                "status": "error",
                "error": "Shell metacharacters are not allowed in extra_args.",
            }

        cargo_bin = shutil.which("cargo")
        if not cargo_bin:
            return {
                "status": "unavailable",
                "returncode": None,
                "error": (
                    "cargo is not installed or not on PATH. "
                    "Install rustup and MSVC C++ Build Tools to run Rust checks."
                ),
            }

        root = _get_workspace_root()
        if not (root / "Cargo.toml").is_file():
            return {
                "status": "unavailable",
                "returncode": None,
                "error": "No Cargo.toml found in workspace root yet.",
            }

        parsed_args = shlex.split(extra_args) if extra_args.strip() else []
        if cmd_name == "fmt" and "--check" not in parsed_args:
            parsed_args.insert(0, "--check")

        argv = [cargo_bin, cmd_name, *parsed_args]
        proc = subprocess.run(
            argv,
            cwd=str(root),
            capture_output=True,
            text=True,
            timeout=_CARGO_TIMEOUT_SECS,
            shell=False,
        )
        return {
            "status": "ok" if proc.returncode == 0 else "failed",
            "command": " ".join(argv),
            "returncode": proc.returncode,
            "stdout": _truncate_text(proc.stdout),
            "stderr": _truncate_text(proc.stderr),
        }
    except subprocess.TimeoutExpired:
        return {
            "status": "error",
            "error": f"cargo {subcommand} timed out after {_CARGO_TIMEOUT_SECS}s.",
        }
    except Exception as exc:
        return {"status": "error", "error": str(exc)}
