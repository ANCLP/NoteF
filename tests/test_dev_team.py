"""Unit tests for the NoteF Google ADK dev_team pipeline and sandboxed tools."""

from __future__ import annotations

import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from google.adk.agents import LoopAgent, SequentialAgent
from google.adk.cli.utils.agent_loader import AgentLoader

from dev_team import agent as dev_team_agent
from dev_team import tools as dev_tools


class TestDevTeamAgentStructure(unittest.TestCase):
    """Verify ADK agent hierarchy, retry configuration, and AgentLoader discovery."""

    def test_root_agent_hierarchy(self) -> None:
        root = dev_team_agent.root_agent
        self.assertIsInstance(root, SequentialAgent)
        self.assertEqual(root.name, "NoteFDevTeam")
        self.assertEqual([a.name for a in root.sub_agents], ["Architect", "DevReviewLoop"])

        architect = root.sub_agents[0]
        loop = root.sub_agents[1]
        self.assertIsInstance(loop, LoopAgent)
        self.assertEqual(loop.max_iterations, 3)
        self.assertEqual([a.name for a in loop.sub_agents], ["Coder", "Reviewer"])

        for llm_agent in (architect, loop.sub_agents[0], loop.sub_agents[1]):
            self.assertIsNotNone(llm_agent.retry_config)
            self.assertGreaterEqual(llm_agent.retry_config.max_attempts or 0, 3)

    def test_adk_agent_loader_discovers_dev_team(self) -> None:
        repo_root = str(Path(__file__).resolve().parent.parent)
        loader = AgentLoader(repo_root)
        loaded = loader.load_agent("dev_team")
        self.assertEqual(loaded.name, "NoteFDevTeam")


class TestDevTeamSandboxTools(unittest.TestCase):
    """Verify workspace sandboxing, file tools, and cargo verification safety."""

    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        (self.root / ".env").write_text("GOOGLE_API_KEY=secret\n", encoding="utf-8")
        (self.root / "dev_team").mkdir()
        (self.root / "dev_team" / "agent.py").write_text("# protected\n", encoding="utf-8")
        self._env_patch = mock.patch.dict(
            os.environ, {"NOTEF_WORKSPACE_ROOT": str(self.root)}
        )
        self._env_patch.start()

    def tearDown(self) -> None:
        self._env_patch.stop()
        self._tmp.cleanup()

    def test_blocks_path_traversal_and_protected_files(self) -> None:
        self.assertEqual(
            dev_tools.read_workspace_file("../outside.txt")["status"], "error"
        )
        self.assertEqual(
            dev_tools.write_workspace_file("../outside.txt", "x")["status"], "error"
        )
        self.assertEqual(
            dev_tools.read_workspace_file(str(self.root / "foo.txt"))["status"], "error"
        )
        self.assertEqual(dev_tools.read_workspace_file(".env")["status"], "error")
        self.assertEqual(dev_tools.read_workspace_file(".ENV")["status"], "error")
        self.assertEqual(
            dev_tools.write_workspace_file(".env", "HACK=1")["status"], "error"
        )
        self.assertEqual(
            dev_tools.write_workspace_file("Dev_Team/agent.py", "x")["status"], "error"
        )

    def test_write_read_edit_search_and_list(self) -> None:
        write_res = dev_tools.write_workspace_file(
            "crates/notef-core/src/lib.rs",
            "pub fn hello() -> &'static str {\n    \"notef\"\n}\n",
        )
        self.assertEqual(write_res["status"], "ok")

        # Duplicate guard on overwrite=False
        no_overwrite = dev_tools.write_workspace_file(
            "crates/notef-core/src/lib.rs", "other", overwrite=False
        )
        self.assertEqual(no_overwrite["status"], "error")

        read_res = dev_tools.read_workspace_file(
            "crates/notef-core/src/lib.rs", start_line=1, end_line=2
        )
        self.assertEqual(read_res["status"], "ok")
        self.assertTrue(read_res["truncated"])
        self.assertIn("1: pub fn hello()", read_res["content"])

        edit_res = dev_tools.edit_workspace_file(
            "crates/notef-core/src/lib.rs", '"notef"', '"NoteF"'
        )
        self.assertEqual(edit_res["status"], "ok")

        search_res = dev_tools.search_workspace("NoteF", case_sensitive=True)
        self.assertEqual(search_res["status"], "ok")
        self.assertEqual(search_res["count"], 1)
        self.assertEqual(search_res["matches"][0]["path"], "crates/notef-core/src/lib.rs")

        list_res = dev_tools.list_workspace_files(".", max_depth=4)
        self.assertEqual(list_res["status"], "ok")
        paths = {entry["path"] for entry in list_res["entries"]}
        self.assertIn("crates/notef-core/src/lib.rs", paths)
        self.assertNotIn(".env", paths)

    def test_run_cargo_check_allowlist_and_missing_cargo(self) -> None:
        self.assertEqual(dev_tools.run_cargo_check("install")["status"], "error")
        self.assertEqual(
            dev_tools.run_cargo_check("check", "--all-targets; whoami")["status"],
            "error",
        )

        with mock.patch("shutil.which", return_value=None):
            missing = dev_tools.run_cargo_check("check")
            self.assertEqual(missing["status"], "unavailable")

        with mock.patch("shutil.which", return_value="cargo"):
            no_manifest = dev_tools.run_cargo_check("check")
            self.assertEqual(no_manifest["status"], "unavailable")


if __name__ == "__main__":
    unittest.main()
