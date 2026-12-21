---
paths:
  - "modules/review/**"
  - "api/review/**"
  - "cmd/review-svc/**"
---

# review

- **review** — merge requests between two branches of a Lore repository (`modules/review`, `cmd/review-svc`,
  schema `review`; contracts `reviewapi`, `reviewevents`). Twenty-two `#[http]` user ops (`api/review/api/src/lib.rs`) and three `auth = "none"` public twins: under
  `/review/merge-requests` list, open_counts, get, create, ready, edit, set_reviewers,
  comment, resolve, review, viewed, viewed_files, close, reopen, override_review (author only, and the author must hold `write`, at the current source head,
  with the rules' `override_allowed`; posts the reason as a comment and passes the gate until the next push); under `/review/repositories/{id}/rules` rules (`read`)
  and set_rules (lorehub `admin` or `owner`, compare-and-set on `revision`), one `review.repository_rules` row per
  repository (defaults without one: review required, round limit 2, one approval, override allowed), which `get`
  turns into `merge_allowed` and `merge_blockers`, counting only the verdicts of reviewers who hold `write` or `review` now; the repository purge deletes the row. `list` takes `with_review_state` (false when absent), which fills `review_states` beside `items` with each row's reviewers, `approvals` and `merge_allowed` as `get` computes them (one shared gate function), at the cost of the reviewer reads and the per-reviewer authz checks; without it `list` asks authz only for `read`, and `publicList` never fills it. `activity` (`/review/activity`) pages the lifecycle events (opened, ready, reviewed, merged, closed, reopened, overridden) of merge requests in the repositories the caller reads, newest first by keyset cursor (`limit` 0 is 50, more is clamped to 50, negative is Invalid), leaves out a repository with a purge tombstone, and labels each actor like lorehub's `activity`. `list` takes `state` `open` (open and not a draft), `draft` (open drafts), `closed`, `merged` or
  empty, and its `counts` carry `draft` beside `open`. `open_counts` answers the open merge requests, drafts included, of up to
  `MAX_COUNTED_REPOSITORIES` repositories in one call and leaves out those the caller cannot read. `list` with an empty `repository` reads every repository the caller may read, filtered by `author_id` and `reviewer_id` (user ids). `review` and `comment` take an optional `model` (at most `reviewapi::MAX_MODEL_BYTES` = 64) and `agent_type` (at most `MAX_AGENT_TYPE_BYTES` = 256), control characters Invalid, declared and not verified; they are stored create-only in `review.verdict_provenance` (per reviewed timeline row) and `review.comment_provenance` (per comment), both cascading, in the op's transaction, and read back on `ReviewComment`, `TimelineEvent` (reviewed rows) and `Reviewer` (latest reviewed row while the state is a verdict), public twins too. `edit` (author only, open only) replaces the title and description and emits `review.updated`; a comment on a line names its `side` (`old` or `new`). Every user op asks `AuthzQuery` for `read` on the repository (authz kind
  `lorehub`); a merge request in a repository the caller cannot read is NotFound. `create` also needs `write` and `review` needs `write` or `review`, `close` and `reopen` the author or `write`, `resolve` the author, the thread's author or `write`, `set_reviewers` and `override_review` the author holding `write`, else Forbidden; `comment` and `viewed` need only `read`. The public twins `publicList`, `publicGet`, `publicTimeline` (`/review/public/merge-requests/...`, read only; only `publicGet` asks `AuthzQuery`, for `write` or `review` of each reviewer, to count their verdicts) read a repository the anonymous client `LOREHUB_PUBLIC_CLIENT_ID` reads (`Revisions::public_read`, else NotFound), clear every user id and show an unknown user as "unknown user"; `publicList` takes one `repository` (an empty one is Invalid) and has no user filters. `requires` authz, lorehub and accounts (`init` takes `accountsapi::Directory` and `Agents` from it):
  `create` reads both branch heads over `lorehubapi::Revisions` and resolves reviewer handles through
  `accountsapi::Directory` before its transaction opens; `create` and `set_reviewers` refuse a reviewer who holds neither
  `write` nor `review` (Invalid, as for an unknown handle). `comment` and `review` resolve `@Name#1234` mentions in the body (at most
  10 handles, readers only, never the actor) before the transaction, and the events carry the recipients
  (`reviewer_ids`, `mentioned_ids`) for `notifications`. Each write and its durable `review.*` event
  (`opened/updated/commented/reviewed/closed/reopened/merged`, `MinRetention{30}`; `opened`, `updated` and `merged` carry the description, `merged` also `source_branch` and `into_default_branch`) commit in one transaction under the
  repository's advisory lock. A merge request's `number` (`!1`, `!2`…) comes from one identity sequence for every repository,
  never reused (a purged merge request's number included), and rides every `review.*` event; ops still address it by id. `lorehub.branch_pushed` keeps the source head of open and closed merge requests and queues
  `review.merge_checks` rows; a worker started in `start` (5 s poll, `/readyz` check `review-merge-checks`, red only
  when the loop died) drains them through `lorehubapi::Revisions::merged_heads` and marks matches merged.
  A draft opens on the first push of a new branch, as lorehub marks it: `lorehub.branch_created` naming a pusher with
  `seeded` false, or `lorehub.branch_pushed` with `first_push` naming a pusher, queues a `review.auto_opens` row (none
  for a purged repository or a branch that ever had a merge request); the same worker opens a draft from it into the default branch
  (`Revisions::default_branch`), titled with the branch name and authored by the pusher if they read the repository,
  and drops it for no default branch, the default branch itself or a deleted branch. Purge:
  `user.deleted` and `lorehub.repository_changed` plant tombstones, the `user-purge` fire drains them (64 merge
  requests per fire). The `tracker mr` commands call these ops (`docs/reference/tracker-cli.md`). Limits: `docs/todo/review.md`, detection: `docs/reference/lorehub.md`.
