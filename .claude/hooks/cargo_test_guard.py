#!/usr/bin/env python
"""PreToolUse(Bash|PowerShell) guard: denies a bare `cargo test` / `cargo nextest`.
Postgres-backed tests share one machine, so they run through
`verifyctl test -- <args>`, which compiles without the rollout lock and runs the tests
under it. `--no-run` (build only) stays allowed. The command word is found past
assignments, wrappers (env, xargs, time, if/then, ...) and cargo's global options, and
the script of a nested shell (`bash -c`, `cmd /c`, `pwsh -Command`) is checked too.
Override: the word `force-cargo-test` in the command. Any internal error exits 0 with
no output.
"""
import json
import os
import re
import shlex
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
try:
    import shell_data
except Exception:
    shell_data = None

SHELL_TOOLS = {"Bash", "PowerShell"}

# Command-position prefixes that run the next word as the command.
PREFIXES = {"time", "command", "exec", "nohup", "if", "then", "else", "elif",
            "while", "until", "do", "!", "{", "(", "&"}
# Shells whose script argument is itself a command line.
SHELLS = {"bash", "sh", "zsh", "dash", "cmd", "pwsh", "powershell"}
SHELL_SCRIPT_FLAGS = {"-c", "/c", "/k", "-command"}
# Options of env/xargs and of cargo itself (before the subcommand) that take a value.
ENV_VALUE_OPTS = {"-u", "--unset", "-C", "--chdir", "-S", "--split-string"}
XARGS_VALUE_OPTS = {"-I", "-n", "-P", "-L", "-d", "-E", "-s", "-a"}
SUDO_VALUE_OPTS = {"-u", "--user", "-g", "--group", "-C", "--close-from", "-D", "--chdir",
                   "-p", "--prompt", "-r", "--role", "-t", "--type", "-U", "--other-user",
                   "-T", "--command-timeout", "-h", "--host"}
NICE_VALUE_OPTS = {"-n", "--adjustment"}
# Wrappers whose options come before the command they run.
WRAPPER_VALUE_OPTS = {"env": ENV_VALUE_OPTS, "xargs": XARGS_VALUE_OPTS,
                      "sudo": SUDO_VALUE_OPTS, "nice": NICE_VALUE_OPTS}
CARGO_VALUE_OPTS = {"--color", "--config", "-Z", "-C", "--explain"}
CARGO_TEST = {"test", "t", "nextest"}
ASSIGNMENT = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*=")
OVERRIDE = re.compile(r"(?<![\w-])force-cargo-test(?![\w-])", re.I)
REASON = (
    "A bare cargo test runs Postgres-backed tests outside the machine rollout lock and "
    "collides with other sessions. Run `verifyctl test -- <cargo test args>` instead: it "
    "builds without the lock, waits for the lock, then runs the tests under it "
    "(.agents/skills/safe-verification/SKILL.md). Build only: `cargo test --no-run`. "
    "Owner-approved exception? Re-send with `force-cargo-test` in the command."
)


def words(segment):
    """Shell words with quotes removed and backslashes kept (Windows paths)."""
    lexer = shlex.shlex(segment, posix=True)
    lexer.whitespace_split = True
    lexer.escape = ""
    lexer.commenters = ""
    try:
        return list(lexer)
    except ValueError:
        return segment.split()


def program(word):
    name = re.split(r"[/\\]", word)[-1].lower()
    return name[:-4] if name.endswith(".exe") else name


def skip_options(tokens, i, value_opts):
    while i < len(tokens) and tokens[i].startswith("-"):
        i += 2 if tokens[i] in value_opts else 1
    return i


def denies(tokens, depth):
    i = 0
    while i < len(tokens):
        word = tokens[i].lstrip("({&")
        if not word or word.lower() in PREFIXES or ASSIGNMENT.match(word):
            i += 1
            continue
        name = program(word)
        if name in WRAPPER_VALUE_OPTS:
            i = skip_options(tokens, i + 1, WRAPPER_VALUE_OPTS[name])
            continue
        break
    if i >= len(tokens):
        return False
    name = program(tokens[i].lstrip("({&"))
    if name in SHELLS:
        rest = tokens[i + 1:]
        for k, flag in enumerate(rest):
            if flag.lower() in SHELL_SCRIPT_FLAGS:
                return depth < 4 and verdict_at(" ".join(rest[k + 1:]), depth + 1)
        return False
    if name != "cargo":
        return False
    i += 1
    while i < len(tokens) and (tokens[i].startswith("+") or tokens[i].startswith("-")):
        i += 2 if tokens[i] in CARGO_VALUE_OPTS else 1
    if i >= len(tokens) or tokens[i].rstrip(")}").lower() not in CARGO_TEST:
        return False
    args = tokens[i + 1:]
    if "--" in args:
        args = args[:args.index("--")]
    return "--no-run" not in args


def verdict_at(command, depth):
    return any(denies(words(segment), depth) for segment, _ in shell_data.split_commands(command))


def verdict(command):
    if OVERRIDE.search(command):
        return None
    return REASON if verdict_at(command, 0) else None


def main():
    try:
        data = json.load(sys.stdin)
        tool = data.get("tool_name") or ""
        if tool and tool not in SHELL_TOOLS:
            return
        command = (data.get("tool_input") or {}).get("command") or ""
        if shell_data is None or not isinstance(command, str):
            return
        reason = verdict(command)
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
