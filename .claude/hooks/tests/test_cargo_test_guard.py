"""Subprocess tests for .claude/hooks/cargo_test_guard.py.

Run from the repo root: python -B -m unittest discover .claude/hooks/tests
"""
import json
import os
import subprocess
import sys
import unittest

HOOKS = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
HOOK = os.path.join(HOOKS, "cargo_test_guard.py")
ENV = dict(os.environ, PYTHONDONTWRITEBYTECODE="1")


def decide(command, tool="Bash"):
    payload = json.dumps({"tool_name": tool, "tool_input": {"command": command}})
    out = subprocess.run([sys.executable, "-I", HOOK], input=payload, capture_output=True,
                         text=True, env=ENV, timeout=60)
    assert out.returncode == 0, out.stderr
    if not out.stdout.strip():
        return "allow"
    return json.loads(out.stdout)["hookSpecificOutput"]["permissionDecision"]


class CargoTestGuard(unittest.TestCase):
    def test_denies_plain_and_wrapped_cargo_test(self):
        for tool in ("Bash", "PowerShell"):
            for command in (
                "cargo test -p processctl",
                "cargo +nightly test",
                "cargo nextest run",
                "FOO=1 cargo test",
                "time cargo test",
                "cd x && cargo test -p a; echo done",
                "echo hi | cargo.exe test",
                "env RUST_LOG=debug cargo test",
                "& cargo test --workspace",
                "(cargo test)",
                "cargo t -p x",
                "cargo -q test",
                "cargo --locked test -p x",
                "cargo --offline test",
                "cargo --config k=v test",
                "cargo --config=k=v test",
                "cargo -Z unstable-options test",
                "cargo --color always test",
                "cargo +nightly -q test",
                "bash -c 'cargo test -p x'",
                "sh -c \"cd a && cargo test\"",
                "cmd /c cargo test",
                "cmd.exe /C cargo test -p x",
                "pwsh -Command cargo test",
                "powershell -Command \"cd x; cargo test\"",
                "if true; then cargo test; fi",
                "ls | xargs cargo test",
                "ls | xargs -I {} cargo test -p {}",
                "env -u X FOO=1 cargo test",
                "sudo cargo test",
                "sudo -u builder cargo test -p x",
                "sudo -E -u builder FOO=1 cargo test",
                "nice cargo test",
                "nice -n 10 cargo test",
                "nice -5 cargo test",
                "sudo nice -n 5 cargo test",
                "cargo test -- --no-run",
            ):
                with self.subTest(tool=tool, command=command):
                    self.assertEqual(decide(command, tool), "deny")

    def test_reason_points_to_verifyctl(self):
        payload = json.dumps({"tool_name": "Bash", "tool_input": {"command": "cargo test"}})
        out = subprocess.run([sys.executable, "-I", HOOK], input=payload, capture_output=True,
                             text=True, env=ENV, timeout=60)
        self.assertIn("verifyctl test --", out.stdout)

    def test_override_token_allows(self):
        self.assertEqual(decide("cargo test -p x # force-cargo-test"), "allow")

    def test_override_token_must_be_a_whole_word(self):
        for command in ("cargo test # xforce-cargo-testsx", "cargo test # force-cargo-tests",
                        "cargo test # no-force-cargo-test"):
            with self.subTest(command=command):
                self.assertEqual(decide(command), "deny")

    def test_allows_builds_and_verifyctl(self):
        for command in (
            "cargo build -p processctl",
            "cargo clippy --all-targets",
            "cargo --color always build",
            "cargo -q build -p x",
            "bash -c 'cargo build'",
            "cmd /c echo cargo test",
            "if cargo build; then echo ok; fi",
            "cargo test --no-run -p x",
            "sudo -u builder cargo build",
            "nice -n 10 cargo test --no-run",
            "verifyctl test -- -p processctl",
            "cargo run -p verifyctl -- test -- -p x",
            "echo cargo test",
            "git log --grep='cargo test'",
        ):
            with self.subTest(command=command):
                self.assertEqual(decide(command), "allow")

    def test_ignores_other_tools_and_garbage(self):
        self.assertEqual(decide("cargo test", tool="Read"), "allow")
        out = subprocess.run([sys.executable, "-I", HOOK], input="not json", capture_output=True,
                             text=True, env=ENV, timeout=60)
        self.assertEqual((out.returncode, out.stdout), (0, ""))


if __name__ == "__main__":
    unittest.main()
