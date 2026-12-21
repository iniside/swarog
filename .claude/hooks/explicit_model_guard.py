#!/usr/bin/env python
"""PreToolUse(Agent) guard: denies an Agent call with no explicit `model` and an effort above the
owner's ceiling (.agents/adapters/claude.md Dispatch Mapping). Any internal error exits 0 with no
output, so a hook bug never blocks every dispatch.
"""
import json
import os
import sys

REASON = (
    "Every Agent call passes an explicit `model`; which one: .agents/adapters/claude.md Dispatch "
    "Mapping (sonnet implements by default, opus for risky work and reviews). Add the model field and retry."
)

EFFORT_REASON = (
    "Agent Effort: a built-in agent type has no frontmatter effort, so the call "
    "must carry one - set effort: \"medium\" (or \"low\" for listing/search) and retry."
)

EFFORT_RANK = {"low": 0, "medium": 1, "high": 2, "xhigh": 3, "max": 4}
CEILING_ENV = "SWAROG_MAX_AGENT_EFFORT"
CEILING_REASON = (
    ".agents/adapters/claude.md Dispatch Mapping: subagents run at \"medium\" "
    "(\"low\" for the search lane). effort: \"{effort}\" is above the ceiling \"{ceiling}\". "
    "Only the owner raises it, by starting Claude Code with {env}=<effort>; "
    "set effort: \"medium\" and retry, or ask the owner."
)


def effort_ceiling():
    value = str(os.environ.get(CEILING_ENV) or "").strip().lower()
    return value if value in EFFORT_RANK else "medium"


def over_ceiling(effort):
    value = str(effort or "").strip().lower()
    ceiling = effort_ceiling()
    if value in EFFORT_RANK and EFFORT_RANK[value] > EFFORT_RANK[ceiling]:
        return ceiling
    return None


def has_repo_agent(subagent_type):
    name = str(subagent_type or "").strip()
    if not name or "/" in name or "\\" in name or ".." in name:
        return False
    root = os.environ.get("CLAUDE_PROJECT_DIR") or os.getcwd()
    return os.path.isfile(os.path.join(root, ".claude", "agents", name + ".md"))


def deny(reason):
    print(json.dumps({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }
    }))


def main():
    try:
        data = json.load(sys.stdin)
        if (data.get("tool_name") or "") != "Agent":
            return
        tool_input = data.get("tool_input") or {}
        model = tool_input.get("model")
        if model is None or not str(model).strip():
            deny(REASON)
            return
        effort = tool_input.get("effort")
        if (effort is None or not str(effort).strip()) and not has_repo_agent(tool_input.get("subagent_type")):
            deny(EFFORT_REASON)
            return
        ceiling = over_ceiling(effort)
        if ceiling:
            deny(CEILING_REASON.format(effort=str(effort).strip(), ceiling=ceiling, env=CEILING_ENV))
            return
    except Exception:
        return


if __name__ == "__main__":
    main()
    sys.exit(0)
