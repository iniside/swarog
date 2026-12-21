"""compact_gate: prints summary instructions and never blocks a compaction."""
import json
import os
import subprocess
import sys
import unittest

HOOK = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "compact_gate.py")


class Gate(unittest.TestCase):
    def test_instructions_for_every_caller(self):
        for payload in ({"trigger": "auto"}, {"trigger": "manual"}, {"trigger": "auto", "agent_id": "a1"}):
            with self.subTest(payload=payload):
                r = subprocess.run([sys.executable, "-I", HOOK], input=json.dumps(payload),
                                   capture_output=True, text=True, timeout=30)
                self.assertEqual(r.returncode, 0, r.stderr)
                self.assertIn("owner's decisions", r.stdout)
                self.assertFalse(r.stdout.lstrip().startswith("{"))


if __name__ == "__main__":
    unittest.main()
