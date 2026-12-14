#!/usr/bin/env python
"""Antigravity PreToolUse(manage_task) guard.

Stops agents from polling `manage_task(Action="status")` in a loop while
holding a huge context window. Allows up to MAX_STATUS_CHECKS per TaskId
within WINDOW_SECONDS, then denies with a reminder to wait for reactive
completion notifications.
"""
import json
import os
import sys
import tempfile
import time

sys.dont_write_bytecode = True

MAX_STATUS_CHECKS = 2
WINDOW_SECONDS = 900
STATE_PATH = os.path.join(tempfile.gettempdir(), "swarog_manage_task_status.json")


def emit(decision, reason=None):
    payload = {"decision": decision}
    if reason:
        payload["reason"] = reason
    print(json.dumps(payload))
    sys.exit(0)


def load_state(now):
    try:
        with open(STATE_PATH, "r", encoding="utf-8") as f:
            raw = json.load(f)
        if not isinstance(raw, dict):
            return {}
    except Exception:
        return {}
    pruned = {}
    for task_id, stamps in raw.items():
        if isinstance(stamps, list):
            fresh = [t for t in stamps if isinstance(t, (int, float)) and now - t < WINDOW_SECONDS]
            if fresh:
                pruned[task_id] = fresh
    return pruned


def save_state(state):
    try:
        tmp = f"{STATE_PATH}.{os.getpid()}.tmp"
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(state, f)
        os.replace(tmp, STATE_PATH)
    except Exception:
        pass


def main():
    try:
        data = json.load(sys.stdin)
    except Exception:
        emit("allow")

    tool_call = data.get("toolCall") or {}
    if (tool_call.get("name") or "") != "manage_task":
        emit("allow")

    args = tool_call.get("args") or {}
    action = str(args.get("Action") or args.get("action") or "").strip().lower()
    if action != "status":
        emit("allow")

    task_id = str(args.get("TaskId") or args.get("taskId") or "unknown").strip()
    now = time.time()
    state = load_state(now)
    stamps = state.get(task_id, [])

    if len(stamps) >= MAX_STATUS_CHECKS:
        emit(
            "deny",
            "antigravity.md Turn & token discipline: do not poll `manage_task(Action='status')` "
            "in a loop — background tasks notify you automatically when they finish. "
            "End your turn and wait for the notification (or use `NotificationTimeoutSeconds` "
            "when starting the command).",
        )

    stamps.append(now)
    state[task_id] = stamps
    save_state(state)
    emit("allow")


if __name__ == "__main__":
    main()
