"""Subprocess tests for .claude/hooks/slot_edit_guard.py.

Run from the repo root: python -B -m unittest discover .claude/hooks/tests
"""
import json
import os
import subprocess
import sys
import tempfile
import unittest

HOOKS = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
HOOK = os.path.join(HOOKS, "slot_edit_guard.py")


class SlotEditGuard(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.project = os.path.join(self.tmp.name, "main")
        self.slot = os.path.join(self.tmp.name, "slot-1")
        self.config = os.path.join(self.tmp.name, "cfg")
        os.makedirs(os.path.join(self.config, "slots"))
        os.makedirs(self.project)

    def lease(self, session="s1", task="SWG-1"):
        body = {"slot": 1, "path": self.slot, "session": session, "task": task,
                "profile": "implementer", "since": "", "state": "ready"}
        with open(os.path.join(self.config, "slots", "slot-1.json"), "w", encoding="utf-8") as f:
            json.dump(body, f)

    def decide(self, path=None, tool="Edit", agent_type="core-implementer", agent_id="a1",
               session="s1"):
        payload = {"tool_name": tool, "session_id": session, "agent_type": agent_type,
                   "tool_input": {"notebook_path" if tool == "NotebookEdit" else "file_path":
                                  path or os.path.join(self.project, "core", "x.rs")}}
        if agent_id:
            payload["agent_id"] = agent_id
        env = dict(os.environ, PYTHONDONTWRITEBYTECODE="1", CLAUDE_PROJECT_DIR=self.project,
                   TRACKER_CONFIG_DIR=self.config)
        out = subprocess.run([sys.executable, "-I", HOOK], input=json.dumps(payload),
                             capture_output=True, text=True, env=env, timeout=60)
        self.assertEqual(out.returncode, 0, out.stderr)
        if not out.stdout.strip():
            return "allow", ""
        o = json.loads(out.stdout)["hookSpecificOutput"]
        self.assertEqual(o["hookEventName"], "PreToolUse")
        return o["permissionDecision"], o["permissionDecisionReason"]

    def test_denies_with_matching_lease(self):
        self.lease()
        for tool in ("Edit", "Write", "NotebookEdit"):
            for lane in ("core-implementer", "test-author", "docs-writer", "mockup-implementer"):
                decision, reason = self.decide(tool=tool, agent_type=lane)
                self.assertEqual(decision, "deny", (tool, lane))
        self.assertIn(self.slot, reason)
        self.assertIn(os.path.join(self.slot, "core", "x.rs"), reason)

    def test_suggested_path_keeps_case(self):
        self.lease()
        path = os.path.join(self.project, ".agents", "skills", "X", "SKILL.md")
        decision, reason = self.decide(path=path)
        self.assertEqual(decision, "deny")
        self.assertIn(os.path.join(self.slot, ".agents", "skills", "X", "SKILL.md"), reason)

    def test_allows_without_lease_or_other_session_or_empty_task(self):
        self.assertEqual(self.decide()[0], "allow")
        self.lease(session="other")
        self.assertEqual(self.decide()[0], "allow")
        self.lease(task="")
        self.assertEqual(self.decide()[0], "allow")

    def test_allows_main_session_read_only_agents_and_slot_paths(self):
        self.lease()
        self.assertEqual(self.decide(agent_id=None)[0], "allow")
        self.assertEqual(self.decide(agent_type="code-scout")[0], "allow")
        self.assertEqual(self.decide(path=os.path.join(self.slot, "core", "x.rs"))[0], "allow")
        self.assertEqual(self.decide(path=os.path.join(self.tmp.name, "elsewhere.txt"))[0], "allow")
        self.assertEqual(self.decide(tool="Read")[0], "allow")


if __name__ == "__main__":
    unittest.main()
