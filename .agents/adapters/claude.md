# Claude Adapter

Runtime mapping for Claude Code sessions, read after `AGENTS.md`. Every
`Agent` call passes an explicit `model:`; do not invent a model slug this
harness does not expose.

## Runtime Artifacts

During plan mode, edit only `C:\Users\lukas\.claude\plans\<slug>.md`. After
user approval, copy the plan into
`docs/plans/YYYY-MM-DD-HHMM-<topic>-plan.md`.

Shared skills live in `.agents/skills/`; `.claude/skills/` holds Claude
pointer stubs.

## Dispatch Mapping

| Work | `subagent_type` | `model` |
| --- | --- | --- |
| A plan step or fix | `core-implementer` | `sonnet`; `opus` for migrations, concurrency, security, new contracts, cross-module seams |
| Portal and admin views from a mockup | `mockup-implementer` | `sonnet` |
| Verify gates, splitproof, new test harness | `test-author` | `opus` |
| A docs-only step | `docs-writer` | `sonnet` |
| Review of a merge request | `core-reviewer` | `opus` |
| A changed gate or golden | `proof-auditor` | `opus` |
| Mapping a wide area before a plan | `researcher` | `sonnet` |
| One noisy search | `code-scout` or `Explore` | `haiku`, `sonnet` for multi-hop |

Effort is `medium` (`low` for search), pinned in `.claude/agents/*.md`; pass
`effort:` for a built-in agent type. `explicit_model_guard.py` denies more than
`medium` unless the owner starts Claude Code with `SWAROG_MAX_AGENT_EFFORT`.
`fable` only when the owner or an approved plan names it.

## Commit Trailers

Use the executing model. A tag selects a tier; the subagent writes whatever
that tier currently is. Do not hardcode a version per lane.

```text
Co-Authored-By: Claude <Family> <Version> <noreply@anthropic.com>
```

Fill `<Family> <Version>` from the executing session's own model identity,
never from an example or another lane.

Subject template: `<type>(<scope>): <imperative> (<plan-slug> step <id>)`. A
commit fixing review findings adds `Kind: review-fix` above the
`Co-Authored-By` line, in one `-m` (see `docs/reference/commit-format.md`):

```text
fix(match): require a ReportId on match.report (trackable-commit-format step 1)

Kind: review-fix
Co-Authored-By: Claude <Family> <Version> <noreply@anthropic.com>
```

## Measuring agent cost

`python .claude/scripts/agent_token_report.py [--days N | --session ID] [--json]` — read-only token report over this repo's Claude transcripts (totals, per-agentType cost, calls per turn, context share, navigation discipline, baseline; `--session` adds a per-dispatch table for one session).
