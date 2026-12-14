#!/usr/bin/env python
"""Antigravity PreToolUse(invoke_subagent) guard.

Blocks coordinators from pre-filling a concrete `Co-Authored-By: <model> <email>`
trailer in a subagent prompt so the executing subagent always signs commits with
its own real runtime model identity.
"""
import json
import re
import sys

sys.dont_write_bytecode = True

PREFILLED_TRAILER = re.compile(
    r"Co-Authored-By:[ \t]+[^\n<>]+<[^>\s]+@[^>\s]+>",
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
    if (tool_call.get("name") or "") != "invoke_subagent":
        emit("allow")

    args = tool_call.get("args") or {}
    prompt = args.get("Prompt") or args.get("prompt") or ""
    if not isinstance(prompt, str) or not prompt:
        emit("allow")

    if PREFILLED_TRAILER.search(prompt):
        emit(
            "deny",
            "antigravity.md Commit trailers: do not pre-fill a concrete "
            "`Co-Authored-By: <model> <email>` trailer in a subagent prompt. "
            "Let the executing subagent sign with its own runtime model identity.",
        )

    emit("allow")


if __name__ == "__main__":
    main()
