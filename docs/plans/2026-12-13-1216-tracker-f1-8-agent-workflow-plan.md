# Tracker F1.8: agent workflow through review (Lore repositories)

Status: approved 2026-12-13

## Context

Owner, 2026-12-10 (roadmap F1.8): an agent pushes to a branch and opens a merge request; a reviewer
agent reviews it and leaves the review on the merge request, where the portal shows it; the authoring
agent merges after approval or when the round limit runs out ("to jest raczej detal workflow dla
kazdego uzytkownika"); owner, 2026-12-13: "ustawienia powinny byc per repo jak sie da" (decision 1). Owner, 2026-12-11: each agent role is its own account with its own apikeys
role, `agent-implementer` (create MR, push, merge after approval or an exhausted round limit, tracker
ops) and `agent-reviewer` (read MR, comment, approve, request changes; no merge, no MR create); the
agent definition names a CLI profile; keys live in the CLI user config outside the repo. Owner,
2026-12-12: the agent merges locally (`lore branch merge`, then a push) and `review` detects the merge.
Owner, 2026-12-13 (decision I): "dobra zaczniemy od f1.8 i potem f1.9 i moze f1.10 deploy i mirror nie
sa az takie wazne." So F1.8 runs before swarog is in Lore and works on any repository `modules/lore`
hosts.

Excluded: the automatic links and findings-to-items (F1.9); the portal tracker views (F1.10); swarog in
Lore (F1.6); deploy (F1.7); a portal Merge button; a signing-key login (decision 3); goldens and
verifyctl (decision F: once after F1.11).

### What exists (research, verified)

- **Review ops.** `reviewapi::User` has 14 `auth = "user"` ops behind the gateway
  (`api/review/api/src/lib.rs:244-437`, routes `:257-435`). The only authz gate is `read` on the
  repository (`modules/review/src/service.rs:67-75`). `ready`, `edit` and `setReviewers` are
  author-only (`:476, 513, 551`). The author cannot be a reviewer (`:122-123`) and cannot review
  (`:696-697`, "the author cannot review their own merge request"). No test covers the
  self-review refusal (grep of `modules/review` finds only the service line). `close` and
  `reopen` need only `read`. There is no round limit on the server.
- **Approval survives pushes.** `set_reviewer_state_tx` (`modules/review/src/store.rs:339-362`)
  upserts `review.reviewers (merge_request_id, user_id, handle, state, ord)` with no head and no time.
  `track_push_tx` (`:837-880`) moves `source_head` and `source_pushes` and never touches reviewers.
  `reviewapi::Reviewer` is `{user_id, handle, state}` (`api/review/api/src/lib.rs:186-192`). So a CLI
  cannot tell whether an approval covers the current head, and cannot count rounds. `review` reads the
  merge request before `begin_write` takes the lock (`service.rs:686-705`), and `MergeRequestView.approvals`
  (`api/review/api/src/lib.rs:221-222`) counts every `approved` reviewer.
- **Auto-open race.** The first push of a new branch queues a draft merge request into the default branch,
  authored by the pusher; a worker opens it within about 5 s (`modules/review/src/merge_checks.rs:58`,
  `auto_open.rs`, `:189`). A `create` on the same open pair is Conflict `OPEN_EXISTS` (`service.rs:281`).
- **Merge detection.** A push to the target emits durable `lore.branch_pushed`
  (`api/lore/events/src/lib.rs:34-46`). Review queues a merge check (`modules/review/src/merge_checks.rs:50-66`),
  and a worker asks `loreapi::Revisions::merged_heads` and emits `review.merged` (`:277-327`). This
  works in both topologies; splitproof covers it (`tools/splitproof/src/review_checks.rs:8-31`). It
  needs the event bridge, and a squash is never detected (`docs/reference/lore.md:256-281`).
- **Rights.** Kind `lore` presets (`modules/lore/src/catalog.rs:16-60`): viewer (read), developer
  (adds write), lead (adds `push-protected`), admin (adds `set-protected`). Only lore can declare
  actions on its kind (`api/authz/api/src/lib.rs:325-371`).
- **apikeys.** A key points at one role with a wire-method list (`modules/apikeys/src/lib.rs:1-8`). The
  gateway matches the method exactly (`modules/gateway/src/keys.rs:159-160`). A key is not bound to an
  account (`api/apikeys/api/src/lib.rs:26-36`). A Lore push goes to loreserver, not through the
  gateway, so no key policy can stop a merge; only the account's lore role can. The tracker CLI's role
  policy is `SWAROG_TRACKER_API_POLICY` (`scripts/lib/tracker.sh:12`), created by
  `ensure_api_role` (`scripts/lore-install.sh:423`) and checked by `tools/apikeysctl/src/tests.rs:229-238`
  and `scripts/tests/lore_install_test.sh:280-305`. It lists no `review.*` op.
- **Agent sessions.** `accounts.issueAgentSession(agent_id, client_id)` mints a session for any public
  client that lists `refresh_token` (`api/accounts/api/src/lib.rs:650-656`,
  `modules/accounts/src/lib.rs:2078-2100`). The token's `aud` is the client row's audience
  (`modules/accounts/src/store.rs:987-1015`, `jwt.rs:162-166`). Lore's gRPC accepts
  `LORE_LOGIN_AUDIENCE` (`lore-cli`) (`modules/lore/src/lib.rs:377`, `grpc.rs:68-85`). So the parent
  can mint the agent a Lore CLI session with no server change.
- **Lore CLI tokens** (G:/References/lore, v0.15.0). `lore auth login --token-type lore --token` stores
  only the access token, with no refresh token (`lore-revision/src/auth/login.rs:206-250`), so it dies
  after 15 minutes (`lore-transport/src/auth/exchange.rs:166-236`). `LORE_IDENTITY_TOKEN` passes the
  login token to one process, held in memory (`lore-client/src/cli/cli.rs:90-99, 474-475`,
  `exchange.rs:252-285`). Merging: `lore branch switch <branch>` syncs to the remote latest (`lore-client/src/cli/commands/branch.rs:107-131`);
  `lore branch merge start <source>` merges into the current branch and commits when there are no conflicts
  (`:185-210, 1461-1475`); with conflicts it exits 0 without a commit (`lore-revision/src/branch/merge.rs:1118-1122`,
  `branch.rs:1256-1265`); it merges the local latest of the source when that is ahead (`merge.rs:586-660`).
  `lore branch info <b>` prints Latest and Remote Latest (`branch.rs:736-745`). `lore push` is top level
  (`cli.rs:359-360, 401`) and fails when the remote target moved, unless `--fast-forward-merge` (`branch.rs:101-102`).
- **tracker-cli.** Profiles under `%APPDATA%`/XDG `swarog-tracker` (`tools/tracker-cli/src/config.rs:47-80`);
  `select` takes `--profile`, then `TRACKER_PROFILE`, then the default, and refuses when none is set
  (`:199-213`). Hand-written `ROUTES` (`routes.rs:13-38`), word-pattern `dispatch` (`main.rs:122-157`),
  `Session::call` sends `X-Api-Key` and the bearer (`http.rs:55`), refresh through `refresh_grant`
  (`auth.rs:110`). `agent session <agent> --profile <p>` writes the agent's tokens to another profile and
  copies the parent's api key (`agent.rs:115-152`, `:146`). There is no `profile set-key`. `projects.rs` reads `tracker.get` as raw JSON (the
  typed `Project.repository` was dropped in 2771524f). Tests use `test_support::stub` (`test_support.rs:31`).
  `ROUTES` has no test against the contracts' route bindings.
- **Portal.** The Lore portal already shows the description, reviews, approvals and the merge box
  (`portal/src/templates/merge-request.html:43-57, 92-114, 145-147`, `portal/src/merge_box.rs`). Its typed
  client has its own `Reviewer` (`portal/src/gateway/review.rs:63`).
- **Agent definitions.** `.claude/agents/*.md` front matter is name, description, tools, effort, model;
  none names a profile.

### Overlap

- **Workflow settings per repository** would be a new review table beside `repository_generations`
  (`modules/review/src/lib.rs:149`). Not built: the owner made the rules a per-user detail (decision 1).
- **New lore actions** (`open-merge-request`, `review`) would let authz stop a reviewer account from
  opening merge requests. Not built (decision 2): lore presets already stop the reviewer from pushing
  and merging, and the key policy stops `review.create` per key.
- **Signing-key login** has nothing to extend in accounts: no `private_key_jwt`, no challenge login
  (`modules/accounts/src/discovery.rs:25,40-42`, `web/token.rs:183-215`). Decision 3.
- **The `mr` commands** extend tracker-cli (routes, dispatch, `Session`), not a new tool. The Lore CLI
  wrapper reuses `refresh_grant`.

## Owner decisions needed

1. **Workflow rules per repository, in review (owner, 2026-12-13).** Review keeps one row per repository:
   review required (on/off), round limit, approvals required; a repository without a row uses the
   defaults (on, round limit 2 per owner 2026-12-13, 1). Read with `read`; changed by a holder of lore `admin` or `owner` on the repository
   (global or on it, as tracker's link check, `modules/tracker/src/service.rs:253`). Review computes the
   gate itself: `MergeRequestView` gains `merge_allowed` and `merge_blockers`, so the portal merge box and
   `mr merge` read one answer. The gate is advisory: the merge is still a Lore push that review only
   observes; lore roles bound who can push the target.
   Override (owner, 2026-12-13): with the repository rule `override_allowed` (default on) the author may
   record "merge despite changes requested" with a reason at the current head; review stores it, posts the
   reason as a comment and then counts the gate as passed at that head. A later push voids it.
2. **An agent role is a per-repository authz role plus a per-key apikeys role.** Reviewer accounts get
   lore `viewer` on the repository, so they cannot push or merge (enforced by loreserver).
   Implementer accounts get `developer`, or `lead` for a protected target. Two apikeys roles,
   `agent-implementer` and `agent-reviewer`, bound the gateway ops per key. A key is not bound to an
   account, so "no MR create" for a reviewer holds only against mistakes. The server-side alternative
   is new lore actions read by review (+2 steps, DROP of stored roles).
3. **Signing-key login later.** Accounts has no such path; it gets its own plan. F1.8 uses agent
   sessions minted by the parent plus apikeys keys per profile.
4. **The tracker CLI runs the Lore CLI for agents.** The Lore CLI cannot keep a refresh token for a
   supplied token. `tracker lore -- <args>` refreshes the agent's Lore session and runs `lore` with
   `LORE_IDENTITY_TOKEN` in its environment (never in argv).
5. **Approval counts only at the current head, decided by review.** Review records the head, time and
   round of each verdict, returns `current` per reviewer, and `approvals` counts only current-head
   approvals (a meaning change of an existing field; the portal is its only reader). `review` takes the
   head the reviewer saw and refuses a different head. A round is one verdict (approve or request
   changes) by a reviewer; the limit is exhausted when any reviewer's round count reaches it.
6. **Merge request ids, not numbers, in the CLI.** `mr list` and `mr create` print both; commands take
   the id. No `number` filter on `review.list`.

## Steps

### Step 1: review records head, time and round of each verdict [core-implementer, opus]

(a) `modules/review/src/lib.rs`: DDL of `review.reviewers` (:65-153) gains `reviewed_head text NOT NULL
DEFAULT ''`, `reviewed_at timestamptz`, `rounds bigint NOT NULL DEFAULT 0`; `ADDED_COLUMNS` (:169-180) grows
from 8 to 11 with three `("reviewers", …)` entries. `modules/review/src/store.rs`: `set_reviewer_state_tx`
(:339-362) takes the head and sets `reviewed_head`, `reviewed_at = now()`, `rounds = rounds + 1`; the reads
at :360 and :716 return the new columns; `replace_reviewers_tx` (:545-570) needs no change (its ON CONFLICT
touches only handle and ord). `modules/review/src/service.rs` `review` (:686-720): reads `source_head`
inside the write transaction, after `begin_write`; when the new `head` argument is non-empty and differs,
returns Conflict ("the merge request moved on; review the new head"); records that `source_head`. The
`get` assembly sets each reviewer's `current` and counts `approvals` from current approvals only.
`api/review/api/src/lib.rs`: `Reviewer` (:186-192) gains `#[serde(default)] reviewed_head: String`,
`#[serde(default)] reviewed_at: String` (RFC3339, empty when never reviewed), `#[serde(default)] rounds: i64`,
`#[serde(default)] current: bool`; `review` (:385-388) gains a `head: String` argument, `#[serde(default)]`
when the `#[http]` macro passes the attribute through, otherwise required (its only callers are the
portal, step 2, and the CLI, step 8); `approvals` doc comment says "at the current head". (b) First: steps
2-4 and 10-12 read these. (c) Schema change rolls out as `DROP SCHEMA review CASCADE` + fresh boot. Additive
contract change; no event change; the public-api re-bless waits for decision F. Tests in `modules/review`:
the author's `review` is refused (no test today); a verdict records the head; a later push leaves
`reviewed_head` and turns `current` false and drops it from `approvals`; two verdicts give `rounds = 2`; a
`head` that differs from `source_head` is Conflict and records nothing; `setReviewers` keeps a kept
reviewer's fields. `cargo test -p review -p reviewapi`. (d) core-implementer, opus, effort medium.

### Step 2: review per-repository merge rules and the gate [core-implementer, opus]

(a) `modules/review/src/lib.rs`: new table `review.repository_rules (repository text PRIMARY KEY, review_required
boolean NOT NULL, round_limit bigint NOT NULL, approvals_required bigint NOT NULL, override_allowed boolean NOT NULL, revision bigint NOT NULL,
updated_by text NOT NULL, updated_at timestamptz NOT NULL)`. `api/review/api/src/lib.rs`: `RepositoryRules`
(`review_required`, `round_limit: i64` 1..=20, `approvals_required: i64` 0..=10, `override_allowed: bool`, `revision: i64`, 0 = defaults),
two `#[http]` user ops `rules(repository)` (`read`) and `set_rules(repository, rules, revision)` (lore `admin` or
`owner`, global or on the repository; compare-and-set on `revision`, a moved revision Conflict; not
`#[retry_safe]`). `MergeRequestView` gains `#[serde(default)] merge_allowed: bool` and `#[serde(default)]
merge_blockers: Vec<String>`, computed in `get` from the rules and step 1's `current`/`rounds`: open, not a
draft, and (`review_required` off, or current approvals >= `approvals_required`, or some reviewer's
`rounds >= round_limit`) with no current `changes_requested` below the limit. Purge: the repository purge
(`store_purge.rs:48-90`) deletes the row. No event (rules are not a fact others consume). (b) After step 1;
before 3-5 and 10-12. (c) Schema change rolls out with step 1's `DROP SCHEMA review CASCADE`. Tests: defaults
without a row; a non-admin's `set_rules` is Forbidden, a reader without `read` NotFound; stale revision
Conflict; bounds Invalid; the gate table (off; approvals at head; stale approval; changes requested under
and at the limit; `approvals_required = 2` with one; draft; closed); purge deletes the row.
`cargo test -p review -p reviewapi`. (d) core-implementer, opus, effort medium.

### Step 3: review override of changes requested [core-implementer, opus]

(a) `modules/review/src/lib.rs`: `review.merge_requests` gains `override_head text NOT NULL DEFAULT ''`,
`override_by text NOT NULL DEFAULT ''`, `override_reason text NOT NULL DEFAULT ''`, `override_at timestamptz`
(`ADDED_COLUMNS` +4). `api/review/api/src/lib.rs`: `#[http]` user op `override_review(id, head, reason)` (author
only, open and not a draft; the repository's `override_allowed` on, else Forbidden; `head` must equal
`source_head`, else Conflict; reason 1..=2000 chars via `check_text`); in one transaction under the
repository lock it writes the four columns and a comment "merged despite changes requested: <reason>" with
its `review.commented` event (no new topic). `MergeRequestView` gains `#[serde(default)] override_head`,
`override_reason`, `override_by`; step 2's gate also passes when `override_head == source_head`. A
repeat at the same head replaces the reason. (b) After step 2; before 4 and 10-12. (c) Rolls out with the
same `DROP SCHEMA review CASCADE`. Tests: author override at head passes the gate; a non-author Forbidden;
`override_allowed` off Forbidden; wrong head Conflict; a later push voids it; the comment and event are
written. `cargo test -p review -p reviewapi`. (d) core-implementer, opus, effort medium.

### Step 4: portal: stale approvals, rounds, review at a head [mockup-implementer, sonnet]

(a) `UILayout/portal/merge-request.html` reviewers side section: a reviewer with `approved` and not
`current` shows "approved an older revision"; each reviewer shows "round N" when N > 0; the merge box
mockup (`UILayout/portal/merge-box-states.html`) shows the stale case as "not approved at this revision".
`portal/src/gateway/review.rs` `Reviewer` (:63) gains the four fields with `#[serde(default)]`; the reviewer
view model behind `portal/src/templates/merge-request.html:145-147` gets `stale` and `rounds`;
`portal/src/merge_box.rs` (:387-408) shows `merge_allowed` and the `merge_blockers` from review instead of its own approval count, and an
override as "merged despite changes requested by <handle>: <reason>"; the review form posts
the page's `source_head` as `head`; `portal/src/merge_box_tests.rs:229-230` literals updated. (b) After
steps 1-3. (c) Mockup first, then the templates. Tests: stale and current approvals render and count
differently; the review post carries the head. The lead republishes the Lore Portal mockups artifact.
`cargo test -p portal`. (d) mockup-implementer, sonnet, effort medium.

### Step 5: portal: merge rules in repository settings [mockup-implementer, sonnet]

(a) `UILayout/portal/repo-settings.html` gains a "Merge rules" section: review required switch, round limit,
approvals required, allow override, Save (disabled without lore `admin`/`owner`), "defaults" note when no row is stored.
`portal/src/templates/repo-settings.html` and its handler: reads `review.rules`, posts `review.setRules` with
the revision the form showed; a Conflict asks to reload. `portal/src/gateway/review.rs` gains the two calls.
(b) After steps 2-3. (c) Mockup first. The lead republishes the Lore Portal mockups artifact. Tests: form shows
defaults and stored values; save posts the revision; Conflict and Forbidden render. `cargo test -p portal`.
(d) mockup-implementer, sonnet, effort medium.

### Step 6: apikeys roles for the two agent roles [core-implementer, sonnet]

(a) `scripts/lib/tracker.sh` gains `SWAROG_AGENT_IMPLEMENTER_API_POLICY` = `tracker.list, tracker.get,
tracker.areas, tracker.vocabulary, tracker.createItem, tracker.getItem, tracker.listItems, tracker.comment,
tracker.recordDecision, tracker.decisions, tracker.link, tracker.unlink, tracker.setFields, tracker.setState,
tracker.ready, tracker.claim, tracker.renew, tracker.unclaim, tracker.myClaims` plus `review.list,
review.openCounts, review.get, review.create, review.edit, review.ready, review.setReviewers, review.comment,
review.resolve, review.viewed, review.viewedFiles, review.close, review.reopen, review.rules, review.overrideReview`, and
`SWAROG_AGENT_REVIEWER_API_POLICY` = `tracker.list, tracker.get, tracker.areas, tracker.vocabulary,
tracker.getItem, tracker.listItems, tracker.decisions, tracker.comment` plus `review.list, review.openCounts,
review.get, review.comment, review.resolve, review.review, review.viewed, review.viewedFiles, review.rules`. Neither has `review.setRules`; the reviewer has no `review.overrideReview`. Neither has
tracker admin ops (`create, delete, setVisibility, setRepository`, members, area admin) or `accounts.*`.
`scripts/lore-install.sh` after :423: `ensure_api_role agent-implementer` and `ensure_api_role agent-reviewer`.
`tools/apikeysctl/src/tests.rs` next to :229-238 (`reviewapi`, `trackerapi` are already dependencies,
`Cargo.toml:24, 27`): both name only existing `auth = "user"` ops; the reviewer policy has none of
`review.create, review.edit, review.ready, review.setReviewers, review.close, review.reopen` and no tracker
write but `comment`; the implementer policy has no `review.review` and no tracker admin op.
`scripts/tests/lore_install_test.sh` (:305 pattern): both `ensure_api_role` lines present. (b) Independent;
before the docs. (c) Keys are created by the operator (`apikeysctl create-key --role`), one per profile.
`cargo test -p apikeysctl`; `bash scripts/tests/lore_install_test.sh`. (d) core-implementer, sonnet, effort
medium.

### Step 7: tracker-cli token slots and the agent Lore session [core-implementer, opus]

(a) `tools/tracker-cli/src/auth.rs`: `load`/`save`/`replace`/`bearer`/`refresh_grant` (:53-130) take a token
slot (`Main` or `Lore`; `Lore` is `tokens/<profile>.lore.json`) and refresh with the slot's client id
under the existing lock (`:145`). `tools/tracker-cli/src/config.rs` `Profile` gains `#[serde(default)]
lore_client_id: String`. `tools/tracker-cli/src/agent.rs` `session` (:115-152) gains `--lore-client <client-id>`:
it also calls `accounts.issueAgentSession` with that client id, saves the Lore slot and records
`lore_client_id`. (b) Before steps 9 and 12. (c) Existing callers use `Main`; behaviour without
`--lore-client` is unchanged, so the portal's printed session command stays valid. Tests: `--lore-client`
stores a second slot and leaves the main one; the Lore slot refreshes with `lore_client_id`; the main
slot still refreshes with `client_id`. `cargo test -p tracker-cli`. (d) core-implementer, opus, effort
medium.

### Step 8: tracker-cli profile own key [core-implementer, sonnet]

(a) `tools/tracker-cli/src/config.rs`: `Profile` gains `#[serde(default)] api_key_inherited: bool`. `agent.rs:146`
sets it when it copies the parent's key. New `profile set-key` reads one line from stdin into the selected
profile's `api_key` and clears the flag (no argv form). `main.rs` dispatch row. (b) Before steps 9-12, which
refuse an inherited key. (c) A shared helper `require_own_key(profile)` refuses with "set this profile's own
key: tracker profile set-key" when the flag is set. Tests: set-key reads stdin, rejects an argument, clears
the flag; `agent session` sets it. `cargo test -p tracker-cli`. (d) core-implementer, sonnet, effort medium.

### Step 9: tracker lore wrapper [core-implementer, opus]

(a) New `tools/tracker-cli/src/lore.rs`: `tracker lore [--profile p] -- <lore args...>` calls
`require_own_key`, takes a fresh access token from the Lore slot, runs the binary from `LORE_BIN` or `lore`
on PATH with the args, `LORE_IDENTITY_TOKEN=<token>` in its environment, inherited stdio, and returns its
exit code. It refuses without a Lore slot ("run tracker agent session --lore-client first"). A `Runner`
trait (`run(program, args, env) -> exit code`, `capture(program, args, env) -> (exit code, stdout)`) lets tests
record calls; step 12 uses `capture`. `main.rs` dispatch. (b) Before step 12. (c) The token goes only into
the child's environment. Tests with a recording runner: args verbatim, token in env and absent from args,
exit code returned, refusal without a slot and with an inherited key. `cargo test -p tracker-cli`. (d)
core-implementer, opus, effort medium.

### Step 10: mr routes, reads and rules [core-implementer, opus]

(a) `tools/tracker-cli/src/routes.rs` gains the 17 `review.*` routes (the 14 of `api/review/api/src/lib.rs:257-435`, step 2's two, step 3's one),
plus a test that every `ROUTES` entry's wire name, verb and path equals the contract's route binding
(tracker, accounts and review contract crates as dev-dependencies, as apikeysctl does). New
`tools/tracker-cli/src/mr.rs`: `mr list [--state open|merged|closed|all]` (id, number, branches, state,
current approvals) `mr show <id>` (source head, reviewers with state, round, current, open threads, `merge_allowed` and blockers),
`mr rules` and `mr set-rules [--review on|off] [--round-limit N] [--approvals N] [--override on|off]` (reads, then writes at the read revision).
The repository is `--repo <id>` or the selected project's `repository`, read from the raw `tracker.get`
JSON as `projects.rs` does; neither is a usage error. Text and `--json` via `emit` (`main.rs:160`). (b)
After step 3; before 11-12. (c) Pattern of `projects.rs`/`items.rs`. Tests with `test_support::stub`: route and
body per command; repository from the project and from `--repo`; a 403 is reported, not retried.
`cargo test -p tracker-cli`. (d) core-implementer, opus, effort medium.

### Step 11: mr writes [core-implementer, opus]

(a) `tools/tracker-cli/src/mr.rs`: `mr create --source <b> --target <b> --title <t> [--description-file <f>]
[--draft] [--reviewer <handle>]...`; `mr ready <id>`, `mr edit <id>`, `mr reviewers <id> <handle>...`,
`mr comment <id> [--file f --line l] <body>`, `mr resolve <id> <comment-id>`, `mr approve <id> --head <h> [body]`,
`mr request-changes <id> --head <h> <body>`, `mr close <id>`, `mr reopen <id>`. `create` first lists open
merge requests for the source; an open draft by the caller with the same source and target is adopted
(`edit` title and description, `setReviewers`, `ready` unless `--draft`) instead of a `create` that would
hit `OPEN_EXISTS`; a `create` that still returns `OPEN_EXISTS` (the worker won the race in between)
retries the adopt path once. Every command calls `require_own_key`. (b) After step 10. (c) `--head` is the
source head `mr show` printed (decision 5). Tests with `test_support::stub`: each command's route and body;
create adopts an existing draft; create racing the auto-open (`OPEN_EXISTS`) adopts; a Conflict on a moved
head is reported. `cargo test -p tracker-cli`. (d) core-implementer, opus, effort medium.

### Step 12: mr merge with the review gate [core-implementer, opus]

(a) `tools/tracker-cli/src/mr.rs` `mr merge <id>`: `require_own_key`; reads `review.get`; with `--override <reason>`
first calls `review.overrideReview` at the shown `source_head` and re-reads; refuses when `merge_allowed` is false,
printing `merge_blockers` (the gate is review's, steps 2-3). When allowed,
through the step 9 runner in the current directory: (1) `lore branch info <source>` (capture): its Latest
must equal `source_head`, else refuse ("local source has unreviewed revisions"); (2) `lore branch switch
<target>`; (3) `lore branch info <target>` (capture) records Latest; (4) `lore branch merge start <source>`;
(5) `lore branch info <target>` again: Latest must have changed, else refuse to push ("merge has conflicts:
resolve, commit, then tracker lore -- push"); (6) `lore push`. Any non-zero exit stops the sequence and
names the command. (b) Last code step: needs 1-3, 7-11. (c) Review marks the merge request merged when the push
arrives; the CLI does not wait. The Latest lines are parsed from `branch.rs:736-745` output (pinned to
v0.15.0); a missing line is a refusal. The working copy is left on the target. Tests (recording runner,
canned `branch info` output): `merge_allowed` → the six commands in order; not allowed → refused with the
blockers, no runner call; `--override` posts the override with the head, then runs; local source ahead → refused before the switch; merge exits 0
but Latest unchanged → no push; a failing `branch merge` → no push. `cargo test -p tracker-cli`. (d)
core-implementer, opus, effort medium.

### Step 13: agent definitions and docs [docs-writer, sonnet]

(a) `.claude/agents/lore-implementer.md`: through `tracker --profile implementer` only: `tracker lore -- push`,
`mr create` (adopts the auto-opened draft), `mr reviewers`, wait for the review, fix and push per round,
`mr merge`; fix blocking findings, and when only non-blocking ones remain, `mr merge --override "<reason>"`
instead of another round; on a push refused because the target moved, run `mr merge` again. `.claude/agents/lore-reviewer.md`:
through `tracker --profile reviewer` only: `tracker lore -- clone`/`branch switch <source>` to read the code at
the head `mr show` prints, `mr comment`, then `mr approve --head <h>` or `mr request-changes --head <h>`.
`docs/reference/tracker-cli.md`: sections "Merge requests" and "Agent roles" (runbook: two agent accounts,
lore `viewer` / `developer` or `lead` on the repository, one key per role with `apikeysctl create-key --role
agent-…`, `tracker agent session <agent> --profile <p> --lore-client <id>`, `profile set-key`, `mr set-rules` (repository admin); key not bound to an account; squash merges not detected; working copy left on the target).
`docs/reference/lore.md` review section: reviewer head, time, round, `current`, `approvals` at the current
head, repository rules and `merge_allowed`; `.claude/rules/domain-modules.md` review entry (17 ops, rules, override). Roadmap F1.8 done line; `docs/roadmap/feature-tracker.md` row. (b) After the code. (c) Prose against
the landed code only. (d) docs-writer, sonnet, effort medium.

## Verification

Per step only the step's `cargo test` (one rollout at a time). Goldens, the public-api re-bless and
verifyctl wait for decision F (after F1.11). Every database with a review schema needs `DROP SCHEMA review
CASCADE` + fresh boot after steps 1-3. Owner check on a running fleet: two agent accounts walk one merge
request from push to merged, one round with changes requested.

## Risks

- **Key not bound to an account.** A reviewer agent that uses the implementer's profile on purpose gets
  its ops; only lore roles bound pushes (decision 2).
- **Squash merges** stay open (merge detection); `mr merge` always does a parent-link merge.
- **Lore CLI output.** Step 9 parses `lore branch info` text from v0.15.0; a Lore upgrade that changes it
  makes `mr merge` refuse (fail closed), not merge blind.
- **Lore CLI behaviour** (`branch switch` with local changes, conflicts) is not run in tests; the owner check
  covers it.
- **Advisory gate.** A developer can still push a merge to the target with plain `lore`; protecting the
  target (lead only) narrows that to leads.
- **Removing a reviewer drops their verdict and rounds** (`replace_reviewers_tx`). An author can remove a
  reviewer who requested changes; the approvals rule still needs a current approval, so this reaches no further
  than the override, which the repository rule controls (step 1 review, 2026-12-13).
- **Round count is per reviewer.** The limit is reached when any one reviewer reaches it (decision 5).
