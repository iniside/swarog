#!/usr/bin/env python
"""Antigravity PreToolUse(read_file) guard.

1. Reuses `.claude/hooks/view_guard.py` (`long_file` + `outline`) to deny
   whole-file reads of source/text files over 300 lines without `StartLine`/`EndLine`
   (returning the file's outline so the caller reads only the needed range).
2. Tracks direct `read_file` calls per conversation since the last `code-scout` /
   `researcher` dispatch (reset by `pre_invoke_subagent.py`) and denies at the
   budget threshold so agents delegate broad exploration to `code-scout` (`flash_lite`).
"""
import json
import os
import sys
import tempfile
import time

sys.dont_write_bytecode = True

REPO_ROOT = os.path.dirname(
    os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
)
CLAUDE_HOOKS = os.path.join(REPO_ROOT, ".claude", "hooks")
if CLAUDE_HOOKS not in sys.path:
    sys.path.insert(0, CLAUDE_HOOKS)

STATE_PATH = os.path.join(tempfile.gettempdir(), "swarog_read_budget.json")
WINDOW_SECONDS = 7200
FIRST_NUDGE = 12
REPEAT_NUDGE = 10
RANGE_CAP = 300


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
    return {
        cid: entry
        for cid, entry in raw.items()
        if isinstance(entry, dict) and now - float(entry.get("ts", 0)) < WINDOW_SECONDS
    }


def save_state(state):
    try:
        tmp = f"{STATE_PATH}.{os.getpid()}.tmp"
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(state, f)
        os.replace(tmp, STATE_PATH)
    except Exception:
        pass


def is_rule_or_skill(path):
    norm = (path or "").replace("\\", "/").lower()
    return "/.agents/" in norm or "/.claude/" in norm or "/builtin/skills/" in norm


def main():
    try:
        data = json.load(sys.stdin)
    except Exception:
        emit("allow")

    tool_call = data.get("toolCall") or {}
    if (tool_call.get("name") or "") != "read_file":
        emit("allow")

    args = tool_call.get("args") or {}
    path = args.get("Path") or args.get("path") or ""
    if not isinstance(path, str) or not path.strip():
        emit("allow")

    cwd = data.get("cwd") or REPO_ROOT
    start = args.get("StartLine")
    end = args.get("EndLine")

    # 1. Whole long file check (reusing view_guard.py outline)
    try:
        import view_guard

        info = view_guard.long_file(path, cwd)
        if info:
            resolved, total = info
            too_wide = False
            if end is None:
                if start is None or (total - int(start) + 1) > RANGE_CAP:
                    too_wide = True
            else:
                lo = int(start) if start is not None else 1
                if (int(end) - lo + 1) > RANGE_CAP:
                    too_wide = True
            if too_wide:
                outline = view_guard.outline(resolved)
                emit(
                    "deny",
                    f"{path} has {total} lines; reading >{RANGE_CAP} lines bloats context "
                    "for every later turn. Read only the range you need with `StartLine` and "
                    "`EndLine` (<= 300 lines), or use `rust-analyzer` MCP / `code-scout` "
                    f"(`flash_lite`). Outline:\n{outline}",
                )
    except Exception:
        pass

    # 2. Direct read_file budget without code-scout (skip flash_lite / rule files)
    model_name = str(data.get("modelName") or "").lower()
    conv_id = str(data.get("conversationId") or "").strip()
    if conv_id and "flash-lite" not in model_name and "flash_lite" not in model_name and not is_rule_or_skill(path):
        now = time.time()
        state = load_state(now)
        entry = state.get(conv_id) or {"count": 0, "ts": now}
        count = int(entry.get("count", 0)) + 1
        entry["count"] = count
        entry["ts"] = now
        state[conv_id] = entry
        save_state(state)

        if count == FIRST_NUDGE or (count > FIRST_NUDGE and (count - FIRST_NUDGE) % REPEAT_NUDGE == 0):
            emit(
                "deny",
                f"You have made {count} direct `read_file` calls without dispatching `code-scout` "
                "(`flash_lite`). Delegate open codebase exploration/lookups to `code-scout` "
                "(`Model: \"flash_lite\"`) or `run_workflow` so raw file reads stay out of your "
                "context, then read only the returned `path:line` anchors.",
            )

    emit("allow")


if __name__ == "__main__":
    main()
