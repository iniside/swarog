#!/usr/bin/env python
"""Antigravity PreToolUse(invoke_subagent) guard.

Blocks coordinators from pre-filling a concrete `Co-Authored-By: <model> <email>`
trailer in a subagent prompt so the executing subagent always signs commits with
its own real runtime model identity.
"""
import json
import os
import re
import sys
import tempfile

sys.dont_write_bytecode = True

READ_BUDGET_PATH = os.path.join(tempfile.gettempdir(), "swarog_read_budget.json")

PREFILLED_TRAILER = re.compile(
    r"Co-Authored-By:[ \t]+[^\n<>]+<[^>\s]+@[^>\s]+>",
    re.I,
)


def reset_read_budget(conv_id):
    if not conv_id:
        return
    try:
        with open(READ_BUDGET_PATH, "r", encoding="utf-8") as f:
            state = json.load(f)
        if isinstance(state, dict) and conv_id in state:
            del state[conv_id]
            tmp = f"{READ_BUDGET_PATH}.{os.getpid()}.tmp"
            with open(tmp, "w", encoding="utf-8") as f:
                json.dump(state, f)
            os.replace(tmp, READ_BUDGET_PATH)
    except Exception:
        pass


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

    type_name = str(args.get("TypeName") or args.get("typeName") or "").strip().lower()
    if type_name in ("code-scout", "researcher"):
        reset_read_budget(str(data.get("conversationId") or "").strip())

    emit("allow")


if __name__ == "__main__":
    main()
