#!/usr/bin/env python
"""Antigravity PreToolUse(run_command) guard.

Reuses the pure check logic from `.claude/hooks/` (git safety, private cargo
target dir guard, and build-artifact grep sweep guard) and translates between
Antigravity's protojson hook contract and those checks.
"""
import json
import os
import re
import sys

sys.dont_write_bytecode = True

REPO_ROOT = os.path.dirname(
    os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
)
CLAUDE_HOOKS = os.path.join(REPO_ROOT, ".claude", "hooks")
if CLAUDE_HOOKS not in sys.path:
    sys.path.insert(0, CLAUDE_HOOKS)

GENERIC_TRAILER = re.compile(
    r"Co-Authored-By:[ \t]+[^\s<>]+(?:[ \t]+[^\s<>]+)+[ \t]+<[^>\s]+@[^>\s]+>",
    re.I,
)


def emit(decision, reason=None):
    payload = {"decision": decision}
    if reason:
        payload["reason"] = reason
    print(json.dumps(payload))
    sys.exit(0)


def main():
    try:
        data = json.load(sys.stdin)
    except Exception:
        emit("allow")

    tool_call = data.get("toolCall") or {}
    if (tool_call.get("name") or "") != "run_command":
        emit("allow")

    args = tool_call.get("args") or {}
    command = args.get("CommandLine") or args.get("command") or ""
    if not isinstance(command, str) or not command.strip():
        emit("allow")

    cwd = data.get("cwd")
    if not isinstance(cwd, str) or not cwd:
        cwd = REPO_ROOT

    try:
        import git_safety_hook
        import grep_sweep_guard
        import target_dir_guard

        git_safety_hook.TRAILER = GENERIC_TRAILER

        parsed = list(git_safety_hook.commands(command))
        for flat, code in parsed:
            reason = git_safety_hook.deny_reason(flat, code, command, cwd)
            if reason:
                if "Co-Authored-By: Claude" in reason:
                    reason = (
                        "core-rules.md Commit Message Format: every commit message ends with "
                        "`Co-Authored-By: <Family> <Version/Variant> <email>` naming the exact "
                        "executing model (not bare `Gemini` or placeholders; see "
                        ".agents/adapters/antigravity.md -> Commit trailers)."
                    )
                emit("deny", reason)

        reason = target_dir_guard.verdict(command)
        if reason:
            emit("deny", reason)

        reason = grep_sweep_guard.verdict(command)
        if reason:
            emit("deny", reason)

        if any(git_safety_hook.force_pushes(code) for _, code in parsed):
            emit(
                "ask",
                git_safety_hook.GIT_PREFIX
                + "force-push rewrites published history; approve only if the owner asked for it.",
            )

        if any(git_safety_hook.creates_branch(code) for _, code in parsed):
            emit(
                "ask",
                git_safety_hook.GIT_PREFIX
                + "work happens directly on master; a new branch needs the owner's explicit request.",
            )
    except Exception:
        emit("allow")

    emit("allow")


if __name__ == "__main__":
    main()
