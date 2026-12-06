---
name: agent-tracker-idea
description: "Owner idea (2026-12-06) for an agent-facing issues/roadmap/docs tracker; research only, after the Lore portal implementation plan"
metadata:
  node_type: memory
  type: project
  originSessionId: 1aa1e622-3856-4c34-bc67-0861ce2e59fc
  modified: 2026-12-06T14:19:44.515Z
---

Owner idea, 2026-12-06: a tracker (issues, roadmap/milestones, later plans/research/reference docs) whose main users are agents, not people. Status: RESEARCH ONLY; it comes after the Lore + portal implementation plan is finished. Don't plan, todo or build it before that.

Owner constraints:
- Independent of any repo (not tied to Lore; a repo/revision is an optional link).
- Simple access: plain tools / HTTP API calls agents can script against; no complex MCP.
- Does not impose a workflow.
- Structures information so agents can find things, with a closed vocabulary so agents do not keep inventing new categories (the chaos risk).
- Motivation: docs/todo mixes features, bugs and limits (in-between: not a bug, not a feature) with no type or priority; "Known limits (plan step N)" records origin, not kind.
- Plans, research and reference move in later, in a second phase, linked to changes and issues.

**Why:** today's endless todo/roadmap/plan markdown is hard for agents to search and keeps growing ad-hoc structure.
**How to apply:** when the owner resumes this, start from these constraints; don't re-propose MCP or a workflow engine. Related: [[lore-integration-decisions]], [[report-gaps-dont-auto-todo]].
