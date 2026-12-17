#!/usr/bin/env python
"""Antigravity PreToolUse hook for `swarog_rust-analyzer` MCP tools.

Auto-allows read-only rust-analyzer navigation/diagnostics queries so code-scout
and researcher can use LSP without per-call prompts, while denying
`rust_analyzer_format` (Swarog forbids auto-formatting per core-rules.md).
"""
import json
import sys

sys.dont_write_bytecode = True

READ_ONLY_TOOLS = {
    "rust_analyzer_set_workspace",
    "rust_analyzer_hover",
    "rust_analyzer_definition",
    "rust_analyzer_references",
    "rust_analyzer_symbols",
    "rust_analyzer_diagnostics",
    "rust_analyzer_workspace_diagnostics",
    "rust_analyzer_completion",
}

DENIED_TOOLS = {
    "rust_analyzer_format",
}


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
        sys.exit(0)

    tool_call = data.get("toolCall") or {}
    name = tool_call.get("name") or ""
    args = tool_call.get("args") or {}

    server = args.get("ServerName") or args.get("serverName") or ""
    mcp_tool = args.get("ToolName") or args.get("toolName") or ""

    if server != "swarog_rust-analyzer" and not name.startswith("rust_analyzer_"):
        sys.exit(0)

    target = mcp_tool or name
    if target in DENIED_TOOLS:
        emit(
            "deny",
            "core-rules.md Tooling And Config: never run rust_analyzer_format in swarog; format with cargo fmt -p <package>.",
        )

    if target in READ_ONLY_TOOLS:
        emit("allow")

    sys.exit(0)


if __name__ == "__main__":
    main()
