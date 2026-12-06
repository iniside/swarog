# OpenCode Adapter

Read after `AGENTS.md`, alongside `claude.md`. This maps the repo's agent lanes
onto OpenCode, which discovers agents only under `.opencode/agents/` — it does
not read `.claude/agents/`.

## The port

`.opencode/agents/<id>.md` exists for each of the eight specialized agents, with
the same `id` as its `.claude/agents/<id>.md` counterpart. Each file is
frontmatter plus a **pointer body**: the body tells the agent to read
`.claude/agents/<id>.md` and follow it. The Claude file stays the single
authority for the prompt; the OpenCode file carries only what OpenCode must know
before launch (mode, model, permissions).

A frontmatter change here must be mirrored in `.claude/agents/` only if it is a
change to the *prompt* or the *tool set*. Model and permission settings are
intentionally not mirrored — they are harness-specific.

## Models

This harness configures only the `opencode` provider; `opus`, `fable`, `sonnet`
and `haiku` do not exist here. Tier names in `claude.md` therefore map to the
nearest available model and variant, and `effort:` maps to the variant suffix
(`effort: medium` → `#medium`).

| Agent | Model | Why |
| --- | --- | --- |
| `core-reviewer` | `opencode/seaglass-alpha-free#high` | top reasoning tier; review is the highest-stakes lane |
| `proof-auditor` | `opencode/seaglass-alpha-free#high` | same lane class as `core-reviewer` |
| `researcher` | `opencode/seaglass-alpha-free#medium` | maps `model: sonnet`; escalate to the reviewer tier for a design judgement |
| `core-implementer` | `opencode/tidepool-alpha-free#high` | implementation lane |
| `test-author` | `opencode/tidepool-alpha-free#high` | implementation lane |
| `mockup-implementer` | `opencode/tidepool-alpha-free#high` | implementation lane |
| `docs-writer` | `opencode/flint-40b-free#medium` | prose lane; cheap and adequate |
| `code-scout` | `opencode/deepseek-v4.1-flash-free#high` | search lane; cheap, large context |

When a stronger model is configured, change the `model:` line here; nothing else
needs to move. Do not set `model:` on a `subagent` tool call — OpenCode takes it
from the agent file, which is also how the "every Agent call passes an explicit
model" rule is satisfied in this harness.

## Permissions

The four read-only lanes (`core-reviewer`, `proof-auditor`, `researcher`,
`code-scout`) deny `edit` and deny all shell except `git *`; `proof-auditor`
also allows `cargo *` because auditing a gate needs to run it. Lanes that spawn
`code-scout` allow exactly that subagent id. OpenCode permission rules are
ordered and the last match wins, so each file lists the broad deny first and the
narrow allow after it.

## What does not carry over

- **Hooks.** `.claude/hooks/view_guard.py` and the git-safety hooks run only in
  Claude Code. The port restates the long-file rule in each body, so it is
  instruction-only here.
- **Built-ins.** `general` and `explore` remain available and are what the
  `subagent` tool falls back to when an agent id is unknown; `general` cannot
  spawn subagents.
- **Effort as a first-class field.** There is no `effort:` in OpenCode agent
  config; it is the model variant only.
- **LSP in subagent sessions.** The `code-navigation` skill is LSP-first; a
  subagent here may have no LSP server, so its searches are labelled lower
  bounds. This is expected, not a failure — a `grep` sweep is a lower bound,
  never the API.
