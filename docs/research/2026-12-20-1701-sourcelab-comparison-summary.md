# SourceLab comparison: research summary

Date: 2026-12-20

Status: research only. **Nothing is decided, planned or built.** SourceLab (https://github.com/Open-VCS/SourceLab) is a
self-hosted forge built around Lore, so a direct competitor of LoreHub. Their side: README, `Docs/` and a code read by
three read-only agents of a shallow clone taken 2026-12-20 (`G:/References/SourceLab`, `main`); nothing was built or
run. Our side: `docs/reference/lorehub.md`, `docs/reference/lore-portal.md`, `docs/todo/` and scoped greps, which are
lower bounds.

## What SourceLab is

- Go backend, SvelteKit frontend, GPL-3.0 (ideas may be taken, code may not). SQLite, PostgreSQL, MySQL or MariaDB.
- One process that supervises the official, unmodified `loreserver` as a child. Lore asks SourceLab for permissions
  through its auth callbacks; most repository work shells out to the `lore` CLI in scratch clones (merge, suggestion
  apply, locks, mirrors).
- Created 2026-07-21, v0.1.0 released, pull request #609 merged 2026-12-20; 2 stars, 0 forks.
- Pace: their own `Docs/FORGEJO_GAP_AUDIT.md` (baseline 2026-12-06) lists pull requests, branches, locks, webhooks and
  CI as absent; two weeks later all are in the code, with over 500 Go test files.
- Features are real but tightly capped (asset inspector 4 MiB per file, code search 300 files, one board with three
  fixed lanes). The "plugin" system only maps file suffixes to a Markdown preview.
- Same Lore ceiling as ours: a direct native push bypasses the web merge policies; only Lore's per-branch protection
  holds, and locks are advisory.

## Both have

Lore hosting with device-flow CLI login; file, history, revision and branch browsing with diff and compare; merge
requests with line comments, verdicts, reviewers and drafts; branch protection and locks; per-repository roles, public
repositories and anonymous browsing; issues, milestones, notifications, activity; personal tokens; an audit log.

## We lack: candidates to copy

| # | Feature | What it is there |
| --- | --- | --- |
| 1 | CI status per revision | `POST /api/v1/ci/revision-status`: state per (revision, context), one token per context, revision checked against the branch history |
| 2 | Required checks | Up to 20 contexts per repository as a merge blocker |
| 3 | CODEOWNERS | Root file read from the pinned target revision, review requests from it, owner approval required; `@user` owners only |
| 4 | Suggested changes | A reviewer proposes replacement lines, the author applies them as one commit |
| 5 | Pending review comments | Comments private until the whole review is submitted |
| 6 | Image comparison | PNG/JPEG side by side and with a slider, in the pull request diff |
| 7 | Unreal asset inspection | Blueprint graph with a diff by node GUID, UMG tree, package dependencies; see the Unreal preview summary |
| 8 | Audio, video and 3D preview | WAV, WebM, GLB/glTF/OBJ (geometry only, no materials) |
| 9 | Code search | Literal text search at a revision |
| 10 | Releases | A version pinned to a revision, notes, source ZIP |
| 11 | Passkeys and TOTP | For web sign-in (none found in `modules/accounts`, `api/accounts`, `core`) |
| 12 | Backup and restore | One command over the database and the Lore data, with a verified manifest |

Proposed order: 1-2 unlock CI, 3-5 complete review, 6-8 are the argument for game studios.

Not in the table because already ours to do: outbound webhooks (plan `docs/plans/2026-12-20-0950-outbound-webhooks-plan.md`,
in progress; theirs has no push event beyond a branch poll about once a minute and at most five attempts) and
server-side merge (their way: a worker clones, runs `lore branch merge start` and pushes; the queue is off by default).

## We lack: not worth copying now

- Their own CI runner (large; statuses plus webhooks let an existing CI attach).
- Git mirrors (by default they copy a snapshot without history).
- Generic packages and the OCI token broker.
- Wiki as a companion Lore repository (tracker documents cover part of it).
- Kanban boards, issue templates, label bots (small; with tracker work).
- The signed preview-package catalog.
- SQLite and MySQL (one Postgres is our model).

## Only we have

- Agent accounts, claims, provenance (`model`, `agent_type`) on reviews and commits.
- Plans as tracker documents with steps, duplicate detection, the roadmap.
- The `tracker` CLI with writes; their API tokens and their MCP server (one tool) are read-only.
- Durable push events with the verified pusher.
- A draft merge request opened on a branch's first push, merge detection from a native push, round limit and override.
- Editable roles in authz and the split into processes.

## Ideas worth taking

- Everything pinned to exact revisions: drafts, approvals, checks and suggestions bind to base and head; a refresh is
  explicit and drops approvals by default.
- CODEOWNERS read from the target revision, so a merge request cannot edit its own rules.
- A per-stage, per-repository short-lived token for the merge worker and the runner checkout.
- Untrusted assets parsed in a browser WASM worker with hard caps; the server only gates access at the pinned revision.

## Not checked

- Their Svelte UI and the separate runner repository (`Open-VCS/sourcelab-runner`).
- Whether they use Lore gRPC anywhere; the code read found CLI shell-outs only.
- Our code for each "both have" item; those come from the reference docs.
