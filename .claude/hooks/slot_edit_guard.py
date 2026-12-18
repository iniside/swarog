#!/usr/bin/env python
"""PreToolUse(Edit|Write|NotebookEdit) guard: a lane subagent (core-implementer, test-author,
docs-writer, mockup-implementer) whose session holds a slot lease may not edit a file inside
$CLAUDE_PROJECT_DIR (the main folder); the same path in its slot is the place to edit.
The lease is <TRACKER_CONFIG_DIR or %APPDATA%/swarog-tracker>/slots/slot-*.json with a
non-empty task and "session" equal to the payload's session_id. Limit: leases store the raw
session key, so a session keyed by TRACKER_SESSION_ID is not matched. Any internal error
exits 0 with no output.
"""
import glob
import json
import os
import sys

sys.dont_write_bytecode = True

LANES = {"core-implementer", "test-author", "docs-writer", "mockup-implementer"}
EDIT_TOOLS = {"Edit", "Write", "NotebookEdit"}


def norm(path):
    return os.path.normcase(os.path.normpath(os.path.abspath(path)))


def inside(path, root):
    return path == root or path.startswith(root.rstrip("\\/") + os.sep)


def config_root():
    explicit = os.environ.get("TRACKER_CONFIG_DIR")
    if explicit:
        return explicit
    if os.name == "nt" and os.environ.get("APPDATA"):
        base = os.environ["APPDATA"]
    elif os.environ.get("XDG_CONFIG_HOME"):
        base = os.environ["XDG_CONFIG_HOME"]
    else:
        base = os.path.join(os.path.expanduser("~"), ".config")
    return os.path.join(base, "swarog-tracker")


def leases(session):
    found = []
    for name in sorted(glob.glob(os.path.join(config_root(), "slots", "slot-*.json"))):
        try:
            with open(name, encoding="utf-8") as handle:
                lease = json.load(handle)
        except Exception:
            continue
        if lease.get("task") and lease.get("session") == session and lease.get("path"):
            found.append(lease)
    return found


def verdict(data):
    if data.get("tool_name") not in EDIT_TOOLS or not data.get("agent_id"):
        return None
    if data.get("agent_type") not in LANES or not data.get("session_id"):
        return None
    tool_input = data.get("tool_input") or {}
    target = tool_input.get("file_path") or tool_input.get("notebook_path")
    project = os.environ.get("CLAUDE_PROJECT_DIR")
    if not target or not project:
        return None
    raw = target if os.path.isabs(target) else os.path.join(data.get("cwd") or project, target)
    full = norm(raw)
    held = leases(data["session_id"])
    if not held or not inside(full, norm(project)):
        return None
    if any(inside(full, norm(lease["path"])) for lease in held):
        return None
    rel = os.path.relpath(os.path.normpath(os.path.abspath(raw)), os.path.abspath(project))
    slot = held[0]["path"]
    return (
        "This session holds the slot %s for task %s: edit there, not in the main folder. "
        "Use %s instead of %s."
        % (slot, held[0]["task"], os.path.join(slot, rel), target)
    )


def main():
    try:
        reason = verdict(json.load(sys.stdin))
        if not reason:
            return
        print(json.dumps({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": reason,
            }
        }))
    except Exception:
        return


if __name__ == "__main__":
    main()
    sys.exit(0)
