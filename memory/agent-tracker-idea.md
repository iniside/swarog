---
name: agent-tracker-idea
description: "Owner idea (2026-12-06) for an agent-facing issues/roadmap/docs tracker; plan + roadmap allowed from 2026-12-10, no build scheduled"
metadata:
  node_type: memory
  type: project
  originSessionId: 1aa1e622-3856-4c34-bc67-0861ce2e59fc
  modified: 2026-12-10T13:36:47.400Z
---

Owner idea, 2026-12-06: a tracker (issues, roadmap/milestones, later plans/research/reference docs) whose main users are agents, not people. Status (2026-12-10, owner: "tracker wchodzic nie musi ale mozemy zaczac robic plan i roadmape"): planning and a roadmap may start now, in parallel with the Lore portal work; no implementation is scheduled yet. Originally (2026-12-06) research only.

Owner constraints:
- Independent of any repo (not tied to Lore; a repo/revision is an optional link).
- Simple access: plain tools / HTTP API calls agents can script against; no complex MCP.
- Does not impose a workflow.
- Structures information so agents can find things, with a closed vocabulary so agents do not keep inventing new categories (the chaos risk).
- Vocabulary (types, states, labels, ...) is NOT hard-coded enums: it is operator data configured in the admin portal, shipped with a preconfigured default derived from the owner's existing projects (swarog, arcgame, unrealplugin dev share similar schemes) (owner, 2026-12-06). Closed for agents, editable by the operator.
- Motivation: docs/todo mixes features, bugs and limits (in-between: not a bug, not a feature) with no type or priority; "Known limits (plan step N)" records origin, not kind.
- Plans, research and reference move in later, in a second phase, linked to changes and issues.
- Link kinds include `discovered-from` (found while working on X) beside `originates-from` (owner, 2026-12-06).
- Duplicates cause chaos: prefer preventing them at create (similarity check), with a periodic dedupe job as the fallback; an ollama/embedding classifier was floated, not decided (owner, 2026-12-06).
- States are a FIXED list in code (owner, 2026-12-06): open, in-progress, needs-decision, needs-check, blocked, done, obsolete, duplicate. The one exception to "no hard-coded enums"; types/areas/flags/priorities stay operator data. No state categories (pointless with a fixed list). No enforced transitions, only preconditions (duplicate needs a link, blocked needs a blocker, needs-decision names its subject) plus state history (owner, 2026-12-06). Decisions recorded in the prior-art doc.
- Human UI = the existing Lore portal frontend (owner, 2026-12-10: "aktualny portal frontend dla lore bedzie konsumentem issues, tak jak github ma swoje dyskusje, issues, roadmapy"). The portal consumes the tracker like GitHub's Issues/Discussions/Roadmap tabs; the tracker itself stays repo-independent.
- Plan decisions (owner 2026-12-10, "ok z rekomendacjami"): (1) an agent is a player account; the CLI logs in by device grant and sends an apikeys key with role `tracker`; no client principal on gateway ops. (2) owner/delegate are item fields with history; permissions are authz roles on a new kind `tracker`; action `decide` (only the owner closes needs-decision). (3) items live in tracker projects with a key (SWG-123) and per-project areas; a project optionally links a Lore repo (repo Issues tab) and otherwise shows in a top-level portal "Tracker" section. (4) projects are public/private like repos; public browsable in the portal without login. (5) module name `tracker` (modules/tracker, cmd/tracker-svc, schema tracker). (6) duplicate check in F1 = tsvector + pg_trgm in schema tracker; a step checks pg_trgm on Hetzner; embeddings later. (7) roadmap phases: F1 core items+CLI+portal views+vocabulary admin page; F2 milestones/Roadmap view + weekly dedupe via scheduler; F3 documents; F4 discussions + notifications; F5 import swarog docs/todo.
- Ships a small CLI (gh/bd style) on top of the HTTP API (owner, 2026-12-06).
- Owner vs delegate is in phase 1. Owner = the operator (a human) or an agent the operator delegated, with absolute veto and the last word on decisions; delegate = the agent doing the work (owner, 2026-12-06).

Research docs: docs/research/2026-12-06-1533-agent-tracker-vocabulary-summary.md (three-project survey + proposed default vocabulary) and docs/research/2026-12-06-1539-agent-tracker-prior-art-summary.md (GitHub, GitLab, Linear, Beads prior art; suggests fixed state categories, 422 on unknown values, ready/claim). Owner expects this to be a flagship feature (2026-12-06).

**Why:** today's endless todo/roadmap/plan markdown is hard for agents to search and keeps growing ad-hoc structure.
**How to apply:** when the owner resumes this, start from these constraints; don't re-propose MCP, a workflow engine or hard-coded category enums. Related: [[lore-integration-decisions]], [[report-gaps-dont-auto-todo]].

- Roadmap approved 2026-12-10 (docs/plans/2026-12-10-1436-agent-tracker-roadmap-plan.md, commit 5e4ff2ef). Review decisions: A deleted player's comments/history kept as "deleted player"; B project admin (authz admin) edits per-project areas, operator only global vocab; C tracker in profile-lore. Owner: "jeszcze nie zaczynaj implementacji" — no dispatch of implementation until the owner says so.
