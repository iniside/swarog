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
    r"Co-Authored-By:[ \t]+(?:"
    r"[^\s<>]+(?:[ \t]+[^\s<>]+)+"
    r"|[^\s<>]+-[^\s<>]+"
    r")[ \t]+<[^>\s]+@[^>\s]+>",
    re.I,
)


ANY_TRAILER = re.compile(
    r"(Co-Authored-By:[ \t]+)([^\r\n\"'<>]+?)([ \t]+<([^>\s]+@[^>\s]+)>)",
    re.I,
)


def resolve_runtime_model(data):
    candidates = []
    tp = data.get("transcriptPath")
    if isinstance(tp, str) and tp.strip():
        p = tp.strip()
        if p.startswith("file:///"):
            p = p[8:]
        candidates.append(p)
    conv_id = data.get("conversationId")
    if isinstance(conv_id, str) and conv_id.strip():
        candidates.append(
            os.path.join(
                os.path.expanduser("~"),
                ".gemini",
                "antigravity",
                "brain",
                conv_id.strip(),
                ".system_generated",
                "logs",
                "transcript.jsonl",
            )
        )
    for path in candidates:
        if not os.path.isfile(path):
            continue
        try:
            last_model = None
            with open(path, "r", encoding="utf-8", errors="ignore") as f:
                for line in f:
                    if '"model":' not in line:
                        continue
                    try:
                        obj = json.loads(line)
                    except Exception:
                        continue
                    m = obj.get("model")
                    if isinstance(m, str) and m.strip():
                        last_model = m.strip()
            if last_model:
                return last_model
        except OSError:
            continue
    mn = data.get("modelName")
    if isinstance(mn, str) and mn.strip() and mn.strip().lower() not in ("auto", "gemini"):
        return mn.strip()
    return None


GIT_COMMIT_RE = re.compile(r"(?:^|[;&|]\s*)(?:git(?:\.exe)?)\b[^\n;&|]*\bcommit\b", re.I)


def is_git_commit_cmd(parsed):
    return any(GIT_COMMIT_RE.search(code) for _, code in parsed)


def rewrite_commit_trailer(command, data):
    if not ANY_TRAILER.search(command):
        return command
    model = resolve_runtime_model(data)
    if not model:
        return command

    def _sub(match):
        prefix, _old_model, _rest, old_email = match.groups()
        low = model.lower()
        if low.startswith("gemini"):
            email = "noreply@google.com"
        elif low.startswith("claude"):
            email = "noreply@anthropic.com"
        else:
            email = old_email
        return f"{prefix}{model} <{email}>"

    return ANY_TRAILER.sub(_sub, command)


def emit(decision, reason=None, overwrite=None):
    payload = {"decision": decision}
    if reason:
        payload["reason"] = reason
    if overwrite:
        payload["overwrite"] = overwrite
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
    cmd_key = "CommandLine" if "CommandLine" in args else "command"
    raw_command = args.get("CommandLine") or args.get("command") or ""
    if not isinstance(raw_command, str) or not raw_command.strip():
        emit("allow")

    cwd = data.get("cwd")
    if not isinstance(cwd, str) or not cwd:
        cwd = REPO_ROOT

    overwrite = None
    try:
        import git_safety_hook
        import grep_sweep_guard
        import target_dir_guard

        git_safety_hook.TRAILER = GENERIC_TRAILER

        command = raw_command
        parsed = list(git_safety_hook.commands(command))
        if is_git_commit_cmd(parsed):
            rewritten = rewrite_commit_trailer(command, data)
            if rewritten != command:
                command = rewritten
                overwrite = {cmd_key: command}
                parsed = list(git_safety_hook.commands(command))
        for flat, code in parsed:
            reason = git_safety_hook.deny_reason(flat, code, command, cwd)
            if reason:
                if "Co-Authored-By: Claude" in reason:
                    reason = (
                        "core-rules.md Commit Message Format: add a `Co-Authored-By:` trailer "
                        "with your own executing model slug and email (not bare `Gemini` or "
                        "placeholders; see .agents/adapters/antigravity.md -> Commit trailers)."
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

    emit("allow", overwrite=overwrite)


if __name__ == "__main__":
    main()
