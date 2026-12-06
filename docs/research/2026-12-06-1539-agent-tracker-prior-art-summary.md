# Agent tracker: prior art (GitHub, GitLab, Linear, Beads and others)

Date: 2026-12-06
Status: research only. The tracker is built after the Lore + portal implementation plan
(memory `agent-tracker-idea`). Companion to
`docs/research/2026-12-06-1533-agent-tracker-vocabulary-summary.md`, which surveys our own three
projects and proposes the default vocabulary.

## Question

How do existing trackers model kinds, states, priority, labels, links and docs, how do they keep
the vocabulary closed, and how do agents reach them? What should we copy, and what should we avoid,
for a repo-independent, agent-first tracker with an operator-edited closed vocabulary?

## Method and confidence

Three read-only web research passes (sonnet subagents) on 2026-12-06 against vendor docs:
docs.github.com and cli.github.com, docs.gitlab.com (pages up to GitLab 19.7), linear.app docs,
the Beads README and `docs/CLI_REFERENCE.md`, Plane, YouTrack and git-bug docs. Facts marked
**(memory)** were not checked against a page. Several Linear pages returned 404 to the fetcher,
so some Linear facts come from search summaries or a third-party mirror. The main session did not
re-open the sources; the URLs are below.

## Findings

### Model comparison

| Axis | GitHub | GitLab | Linear | Beads |
| --- | --- | --- | --- | --- |
| Kind | Org issue types, admin-only, max 25, can be disabled | Work item types, admin-defined from 19.0 (Premium+), max 40, archivable, 4 locked | No type field; labels such as "Bug" (memory) | Core types incl. `decision`; custom types only via `types.custom` config |
| State | open/closed + close reason (completed, not_planned, duplicate); workflow lives in Projects v2 Status | open/closed + Status (Premium+): 5 fixed categories (Triage, To do, In progress, Done, Canceled), custom statuses inside them | Per-team named states inside fixed categories (Backlog, Unstarted, Started, Completed, Canceled, optional Triage) | open, in_progress, blocked, deferred, closed; custom statuses must pick a category or drop out of `bd ready` |
| Priority | None built in; org issue fields (preview) ship Urgent/High/Medium/Low | None; scoped labels `priority::1` by convention (memory) | 0 none, 1 urgent … 4 low | 0–4, default 2 |
| Labels | Per-repo free text; create needs write access; archivable | Project/group/instance; scoped `key::value` exclusive per key (Premium+); archivable; **unknown label on API write is created** | Workspace or team; who may create is a team setting | Free; drifted into `kind/`, `priority/`, `status/` namespaces |
| Links | Sub-issues (100 per parent, 8 levels); blocked_by/blocking REST (version header) | Parent/child; relates_to, blocks, is_blocked_by (blocking is Premium); closing a blocked item only warns | blocks, duplicate, related; no `blocked_by` value, clients invert direction | blocks, tracks, related, parent-child, discovered-from, caused-by, validates, supersedes, … |
| IDs | `#number`, numeric `id`, GraphQL `node_id`; relation REST takes `id`, not number | `id` + per-project `iid`, `#123`, `&123`, `gid://` | `TEAM-123` alongside UUIDs | Hash `bd-a1b2`, hierarchical children `bd-a3f8.1.1` |
| Docs / decisions | Wiki and Discussions are separate surfaces; no decision object | Wiki is a git repo per project; no decision object | Documents attached to projects/teams; no decision object | `decision` type (aliases dec/adr); `bd remember` free text |

Others: Plane has per-project types, `WEB-143` IDs, mandatory custom properties and archiving
only from Completed/Cancelled. YouTrack makes everything a custom field, with per-project
attachment and permission matrices. git-bug has only open/closed, labels and a query language.
Jira (memory) is the standard example of scheme over-configuration. Fossil and Radicle were not
researched.

### Agent access

- **GitHub:** REST plus GraphQL (Projects v2 needs GraphQL and node IDs). 5,000 requests/h for a
  PAT; secondary limits around 80 creations/min. `gh` has `--json`, `--jq`, `-S` search syntax
  (`no:`, `has:`, `field.<name>:`) and relation flags (`--blocked-by`, `--parent`).
  github-mcp-server has 23 toolsets; Copilot coding agent takes assigned issues.
- **GitLab:** REST v4 (`PRIVATE-TOKEN`), GraphQL (complexity 250, 30 s timeout, unauthorised
  fields return null), an experimental work-items REST API. `glab --output json` now covers work
  items; `glab api` is the escape hatch; `glab mcp serve` exists. MCP server at `/api/v4/mcp`
  with work-item tools. Structured JSON errors in glab are "still in development".
- **Linear:** GraphQL only, structured JSON filters, 2,500 requests/h for an API key plus a
  complexity budget. No official CLI. Official MCP with a `/mcp/readonly` variant. Agents are
  OAuth apps; assigning an issue to an agent sets `delegate`, not `assignee`.
- **Beads:** CLI first. `bd ready` lists unblocked work; `bd update --claim` assigns and moves to
  in_progress atomically; a query language with relative dates; `bd prime` injects agent context;
  an HTTP backend with a bearer token that refuses plaintext off loopback.

### Failure modes the sources show

1. **Silent drops.** GitHub ignores type, label and milestone writes without push access and
   returns 200; issue forms skip unknown labels. An agent believes the write succeeded.
2. **Implicit creation.** GitLab creates an unknown label on an API write. That is the sprawl path
   we are trying to close.
3. **Free labels become pseudo-enums.** Beads' own tracker grew `kind/`, `priority/`, `status/`
   namespaces; GitLab `workflow::` scoped labels run beside the Status field, two state systems
   for one fact.
4. **Exclusivity by convention.** GitLab scoped-label exclusivity has had gaps (issues #454886,
   #13535, #32283, titles only); GitHub has none, so `status:*` labels need Actions workarounds.
5. **Several ID shapes and APIs for one object** (GitHub number vs id vs node_id; GitLab id vs iid
   vs gid, issue REST vs work-item GraphQL).
6. **Relation direction.** Linear has no `blocked_by` value and clients invert it.
7. **Vocabulary growth.** Beads' type list grew mechanics (gate, molecule, wisp, aliases); Jira and
   YouTrack per-project schemes need heavy configuration.
8. **Tier gating** of basics (GitLab statuses, scoped labels and blocking links are Premium+).

## Conclusions

1. Nobody ships what we want as a whole: a vocabulary that is closed for agents, edited by one
   operator in one place, and enforced with an error rather than a silent drop. GitHub and GitLab
   come closest for types; all of them leave labels open.
2. **State categories are the common answer to custom states.** GitLab, Linear and Beads all fix a
   small set of categories and let the operator name states inside them. Queries and automation
   target the category, so operator renames never break agents.
3. **Archive, don't delete,** is universal for vocabulary values: the value leaves pickers and
   validation for new writes, and old items keep it.
4. **A close reason separate from state** (GitHub) and a decision kind (Beads) both exist, but no
   tracker has a structured decision record (who, when, what, quote, target). That stays our own
   addition.
5. **Agents want "what next", not filters:** Beads' `ready` and `--claim` are the most
   agent-shaped features in the survey.
6. Docs as first-class tracker objects exist only in Linear (Documents), and none links them with
   typed links. Phase 2 (plans, research, reference) has no direct precedent.
7. Every vendor added MCP on top of an existing API. The CLI with `--json` plus a query language
   (gh, glab, bd) is what agents actually script against, which matches the owner's "simple tools
   or HTTP calls, no complex MCP".

## Recommendation: changes to the draft vocabulary

Against the default vocabulary in the 1533 summary:

- **state → categories plus operator-named states.** Fix the categories in code (they carry
  behaviour: open vs closed, `ready` membership) and make the state names operator data inside
  them. A candidate mapping for our draft states:

  | Category (fixed) | Default states (operator data) |
  | --- | --- |
  | open | open |
  | active | in-progress |
  | waiting | needs-decision, needs-check, blocked |
  | done | done |
  | dropped | obsolete, duplicate |

  Note: categories are a closed code-level set, which is the one deliberate exception to "no
  hard-coded enums"; the owner should confirm it.
- **Close reason:** fold into the done/dropped states above (done, obsolete, duplicate) rather than
  a second field, so there stays one state system. `duplicate` then requires a `duplicates` link.
- **Priority:** keep now/next/later as names; reject numeric scales.
- **No free labels at all.** Flags (security, unconfirmed) and area stay closed operator lists;
  every facet that is exclusive is a single-valued field enforced by the server.
- **Unknown or disabled value → 422** listing the allowed set with definitions; never create
  implicitly, never drop silently.
- **Archive/disable for every vocabulary value,** plus remap on merge (already in the draft) and an
  audit event on every vocabulary change.
- **Links:** store directed edges only and serve the inverse as a view (`blocks` →
  `blocked-by`); consider adding `discovered-from` (Beads) as a sibling of `originates-from`,
  or confirm that `originates-from` covers it.
- **Agent surface:** one ID shape (short `KEY-123`, accepted everywhere), a `ready` query, an
  atomic claim, list output as compact JSON with field selection, one query language
  (`no:`/`has:`/`field:value`), read-only tokens, and owner vs delegate (accountable person vs
  working agent), reusing authz principals.
- **Hard caps with documented numbers** (types, states, areas, options) as a cheap sprawl guard.
- **Closing a blocked item warns, does not block** (GitLab), consistent with "imposes no workflow".

## Open questions

1. Are fixed state categories acceptable as the one code-level enum, or should categories also be
   operator data?
2. Does a duplicate become a state (dropped category) or a close reason field?
3. Is `discovered-from` a separate link kind or covered by `originates-from`?
4. Should the tracker ship a small CLI (like `bd`/`gh`) in addition to the HTTP API, or is a
   documented HTTP API with JSON enough for agents?
5. Is "owner vs delegate" needed in phase 1, or does one assignee suffice?

## Owner decisions after this research (2026-12-06)

These replace the matching items in Recommendation and Open questions above.

1. **States are a fixed list in code**, the one exception to "no hard-coded enums": open,
   in-progress, needs-decision, needs-check, blocked, done, obsolete, duplicate. Types, areas, flags
   and priorities stay operator data edited in the portal. Owner: the state machines in other
   trackers are configurable but "always look the same".
2. **No state categories.** With a fixed list the server knows each state's meaning directly
   (closed or not, in `ready` or not), so categories add nothing.
3. **No enforced transitions.** Any state can move to any state; the tracker imposes no workflow.
   The server checks only preconditions that keep the data sound:
   - `duplicate` requires a `duplicates` link to the kept item;
   - `blocked` requires a `blocks` link from the blocker;
   - `needs-decision` must name what the decision is about;
   - every state change is recorded in history (who, when, from, to).
4. **Duplicates are prevented at create where possible.** Create runs a similarity search over open
   items; above a threshold it fails with the candidates, and the agent either adds to an existing
   item or confirms a distinct one with a written reason. Start with Postgres text search
   (`tsvector`, `pg_trgm`); embeddings (`pgvector` plus a small model on ollama) are an option,
   not decided. A periodic (e.g. weekly) job lists likely duplicate pairs for the owner to merge;
   nothing is merged or deleted automatically. Merge = state `duplicate` + link, moving links and
   comments to the kept item.
5. **Link kinds gain `discovered-from`** ("found while working on X") beside `originates-from`.
6. **A small CLI** (gh/bd style) ships on top of the HTTP API.
7. **Owner vs delegate is in phase 1.** The owner is the operator (a human) or an agent the operator
   delegated, with absolute veto and the last word on decisions. The delegate is the agent doing
   the work.

## Not checked

- GitHub issue fields GA status (docs say preview; some third-party posts claim GA).
- GitLab custom-field and type API shapes (the work-items REST page 404'd), GitLab Duo agents.
- Linear label groups and exclusivity, the exact Linear category list (third-party mirror).
- Beads `--json` output schema.
- Jira schemes and JQL, Fossil tickets, Radicle issues, Plane governance: memory or not researched.
- Nothing here was tried hands-on; all facts are from documentation pages.

## Sources

- GitHub: https://docs.github.com/en/issues/tracking-your-work-with-issues/using-issues/managing-issue-types-in-an-organization ,
  https://docs.github.com/en/rest/issues/issues ,
  https://docs.github.com/en/issues/tracking-your-work-with-issues/using-issues/adding-sub-issues ,
  https://docs.github.com/en/issues/tracking-your-work-with-issues/using-issues/managing-issue-fields-in-your-organization ,
  https://docs.github.com/en/rest/issues/issue-dependencies ,
  https://docs.github.com/en/issues/using-labels-and-milestones-to-track-work/managing-labels ,
  https://docs.github.com/en/communities/using-templates-to-encourage-useful-issues-and-pull-requests/syntax-for-issue-forms ,
  https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api ,
  https://cli.github.com/manual/gh_issue_list , https://github.com/github/github-mcp-server
- GitLab: https://docs.gitlab.com/user/work_items/ ,
  https://docs.gitlab.com/user/work_items/configurable_work_item_types/ ,
  https://docs.gitlab.com/user/work_items/status/ , https://docs.gitlab.com/user/work_items/custom_fields/ ,
  https://docs.gitlab.com/user/project/labels/ , https://docs.gitlab.com/user/work_items/linked_items/ ,
  https://docs.gitlab.com/api/issues/ , https://docs.gitlab.com/api/graphql/ ,
  https://docs.gitlab.com/user/gitlab_duo/model_context_protocol/mcp_server/ ,
  https://about.gitlab.com/blog/give-your-ai-agent-direct-structured-gitlab-access-with-glab-cli/
- Linear: https://linear.app/docs/parent-and-sub-issues , https://linear.app/developers/graphql ,
  https://linear.app/developers/filtering , https://linear.app/developers/rate-limiting ,
  https://linear.app/developers/agents , https://linear.app/docs/documents
- Beads: https://github.com/steveyegge/beads
- Others: https://docs.plane.so/core-concepts/issues/overview ,
  https://www.jetbrains.com/help/youtrack/server/Custom-Fields.html , https://github.com/git-bug/git-bug
