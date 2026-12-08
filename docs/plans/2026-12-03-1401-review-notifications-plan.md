# Review notifications (lore roadmap step 11)

Status: approved 2026-12-08 (owner: "ok zaczniejmy od aktualnego planu")

Parent: `docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md` (Step 11).

## Context

**Requested outcome (owner, 2026-12-03):** "mozesz tez zaplanowac kolejny punkt z roadmapy". This is roadmap
Step 11: a player's inbox gets a row when something happens on a merge request they take part in, with the
data screen 16 (`UILayout/portal/notifications.html`) shows.

**Owner decisions (2026-12-03, "ok, moga byc rekomendacje"):**
- N1 Mentions are in. `review` resolves `@Name#1234` handles in a comment body to player ids before its
  transaction and emits them in `review.commented` (additive field).
- N2 Recipients. The actor never gets a row for its own action. The full table is invariant 4.
  - `review.opened`: the reviewers, only when the MR is not a draft.
  - `review.updated` `ready`: every reviewer. `reviewers`: only `added_reviewer_ids`, and only when the MR is
    not a draft.
  - `review.commented`: the author, the reviewers (not on a draft) and the mentioned players.
  - `review.reviewed`: the author and the players mentioned in the review body.
  - `review.merged`, `review.closed`, `review.reopened`: the author.
- N3 `lore.lock_changed` is out of this step. It has no recipient: `owner` is the actor and the payload
  does not say who released the lock. Audit already logs it. It comes back with "release request" (R9 of the
  review plan).
- N4 One event yields one row per recipient. The dedup key is `"{event_id}:{player_id}"`, and the per-player
  locks are taken in sorted order.
- N5 The mockup's structured fields go into the schema and the `Notification` DTO, additively. The schema rolls
  out by DROP and a fresh boot. The csharp-client-gen freshness gate goes red for this change; the C# client
  stays untouched (owner, 2026-12-03).
- N6 A row carries the repository id only; the portal maps it to a name.
- N7 `profile-lore` gains `notifications`.

**Exclusions:** the portal views themselves (roadmap Step 13), the "Notify me about" preference toggles of
screen 16, lock rows ("asked you to release", "released the lock"), the merger's name on a merged row
(`review.merged` has no actor), the C# client, admin pages beyond the kind icon.

### Verified facts the plan rests on

- Inbox schema `modules/notifications/src/lib.rs:55-77`: `messages(id, player_id, kind, title, body,
  created_at, read_at, source_event_id)`, caps title 200, body 4000, kind 64 bytes. The UNIQUE partial index on
  `source_event_id` alone is at `lib.rs:143-146`.
- `Service::deliver_on` (`modules/notifications/src/service.rs:329-372`) validates, takes the player's
  advisory lock, refuses a purged player with Invalid, `insert_tx` (`store.rs`, `ON CONFLICT (source_event_id)
  DO NOTHING`) and nudges the push. `deliver_or_skip` (`projection.rs:124-145`) turns Invalid into `Ok(())` and
  drops a non-canonical player id without a statement.
- Operator keys are `admin-send-mail-` plus 32 hex (`service.rs:101-117`); a durable event id is a uuid, so
  `"{uuid}:{uuid}"` (73 bytes) stays disjoint and under `MAX_DEDUP_KEY_BYTES`.
- Existing subscriptions: one `on_tx` per topic, content ones `AfterRegistration` (`lib.rs:170-230`,
  `projection.rs:14-50`); handlers key on `delivery.event_id` (`projection.rs:198-281`).
- `Notification {id, kind, title, body, created_at, read_at}` and ops list, mark_read, delete
  (`api/notifications/api/src/lib.rs:55-104`); no map type exists in any `api/*/api` DTO.
- `reviewevents` payloads (`api/review/events/src/lib.rs:22-130`): every payload has `author_id`, `title`,
  `repository`; `Opened` has `draft`, `reviewer_ids`, `author_handle`; `Updated` has `change`, `draft`,
  `reviewer_ids`, `added_reviewer_ids`, actor; `Commented` has actor, `body`, `file`, `line`, `thread_root`
  but no reviewers and no draft; `Merged` has no actor. Additive fields need `#[serde(default)]` (header :13-14).
- `review` caps: title 200, body 8192, reviewers 16 (`api/review/api/src/lib.rs:36-54`). `comment` is
  `modules/review/src/service.rs:660-722`: it reads the MR and the actor handle before `begin_write`.
- `resolve_reviewers` (`service.rs:322-340`) resolves handles through `Directory::find_by_handle` but never checks
  that a reviewer can read the repository; `may_read` (`service.rs:310-319`) is the check.
- Audit already subscribes to all seven `review.*` topics (`modules/audit/src/lib.rs:64-75`): no audit edit.
- `profile-lore = ["lore", "review", "audit"]` (`cmd/server/Cargo.toml:38`); notifications `requires()` is empty
  (`lib.rs:113-115`).

### Overlap

- **notifications** owns the inbox and delivery; the new handlers reuse `deliver_or_skip`/`deliver_on`. No new
  "send to player" contract (roadmap line 117: consume topics).
- **review** owns who takes part in an MR, so it names the recipients in its payloads (reviewers, mentions);
  notifications never calls review or accounts in the delivery transaction.
- **audit** is untouched (already subscribed).

## Invariants

1. **Recipients are named by review and readable at emit time.** Every id review puts in `reviewer_ids` or
   `mentioned_ids` held `read` on the repository when it was named: `create` and `set_reviewers` refuse a
   reviewer without `read` (Invalid, the same answer as an unknown handle); a mention without `read` is dropped
   silently. Two known limits go to `docs/todo/review.md`: access revoked after naming, and the refusal telling
   the author whether a named player can read the repository.
2. **Mentions.** A mention is `@` at the start of the body or after whitespace, then a run of non-whitespace
   characters ending in `#` and four digits, taken as a handle and resolved by `find_by_handle` (accounts stays
   the only authority on what a handle is). A display name containing whitespace cannot be mentioned: a known
   limit in `docs/todo/review.md`. Matched in comment bodies and review bodies. At most `MAX_MENTIONS` = 10 distinct handles are resolved; more are ignored. An unknown
   handle and the actor's own are ignored. A Directory or authz outage fails the comment Unavailable (no silent
   loss); a body with no mention calls neither.
   *Erratum 2026-12-08 (owner, after the 11a review):* sentence punctuation around a mention does not hide it.
   The `@` may also follow one opening `(`, `[`, `{`, `"` or `'`, and ASCII punctuation trailing the four
   digits (`.`, `,`, `;`, `:`, `!`, `?`, `)`, `]`, `}`, `"`, `'`) is not part of the handle, so
   `@Bob#1234,` and `(@Bob#1234)` name Bob#1234. `a@b#1234` is still not a mention.
3. **Additive event fields**, each `#[serde(default)]`: `Commented.reviewer_ids`, `Commented.mentioned_ids`,
   `Commented.draft`, `Reviewed.mentioned_ids`. Version stays 1. `Commented.draft` and `reviewer_ids` are read
   from the store inside the write transaction, after `begin_write`'s lock (as `set_reviewers` reads
   `reviewers_tx`, `modules/review/src/service.rs:626`), never from the pre-transaction read at `:684-687`.
4. **One row per recipient per event.** Every id is lowercased first (review compares ids case-insensitively,
   `service.rs:328-334`; the inbox lock key folds case, `store.rs:13-21`); then the actor and duplicates are
   removed, recipients are sorted ascending (the purge sweep's uuid order, `projection.rs:415-435`, so no deadlock
   with it or another delivery) and each gets one `deliver_or_skip` in the handed transaction. The dedup key is
   `"{event_id}:{lowercased player_id}"`; a redelivery inserts nothing. A player in several roles gets one row, the
   first matching kind in this table:

   | Event | Role | Kind |
   | --- | --- | --- |
   | opened (not draft) | reviewer | `review.requested` |
   | updated ready | reviewer | `review.requested` |
   | updated reviewers (not draft) | added reviewer | `review.requested` |
   | commented | mentioned | `review.mentioned` |
   | commented | author; reviewer if not draft | `review.commented` |
   | reviewed | mentioned | `review.mentioned` |
   | reviewed | author | `review.approved` / `review.changes_requested` |
   | merged / closed / reopened | author | `review.merged` / `review.closed` / `review.reopened` |
5. **Kinds** are the stable strings of the table above; they are the `Reason` filter.
6. **Row fields.** New columns, also on `Notification`: `actor_handle`, `repository`, `subject` (the merge
   request id), `file`, `line`; empty string / 0 means none. `title` is the one-line rendered summary every kind
   and the admin page show (for review rows: the merge request title); `body` is the comment or review text, the
   screen's quote (empty for kinds without text). No field duplicates another. Every text field is cut to its
   cap on a UTF-8 character boundary before `deliver_on`, so `validate_new` (`service.rs:225-228`) never drops a
   row over length. `migrate` refuses a `messages` table without the new columns (DROP SCHEMA notifications CASCADE and
   reboot), the `lore.repositories` precedent.
7. **Inbox ops for the screen**, additive: `list` gains `unread_only: i64` (0/1), `repository` and `kind` filters
   (empty = all), each with `#[serde(default)]` so a request body without them still parses (11b verifies the
   `#[http]` body grammar honours it and stops if it does not); `Page` gains `unread: i64` (the caller's unread count, unfiltered); a new
   `mark_all_read` (`POST /notifications/read`, `#[retry_safe]`, keeps first read timestamps). Another player's
   rows are never touched.
8. **Purge** is unchanged: a purged recipient is skipped by `deliver_on`; a deleted actor's handle stays as the
   snapshot (empty if deleted before emit), as with `friend.*`.
9. **Both topologies.** Subscriptions are `AfterRegistration`, ids `notifications.review-<topic>.v1`. In the split
   notifications-svc consumes from the shared log; no new stub, no `requires`.

## Steps

### Step 11a: review names the recipients `[opus]` core-implementer
- (a) `api/review/events` fields (invariant 3); `modules/review`: reviewer `read` check in `create` and
  `set_reviewers` (invariant 1), mention parsing and resolution in `comment` and `review` (invariant 2),
  payload filling. Unit tests: mention parse (forms, cap, duplicates, own handle, `a@b#1234` not a mention),
  mentions in a review body, `Commented` reviewers read after the lock, non-reader reviewer refused,
  non-reader mention dropped, payload fields.
- (b) None. (c) Re-bless the public-api baseline for `reviewevents`; conformancecheck and archcheck run (api/*
  touched). (d) Verification: `cargo test -p review`, clippy `--no-deps` on review and reviewevents.

### Step 11b: inbox schema, DTO and ops `[opus]` core-implementer
- (a) `modules/notifications` schema columns and the old-table refusal (invariant 6); `NewNotification` and
  `insert_tx` take the new fields; `api/notifications/api` DTO and ops (invariant 7); conformance policy and
  goldens, contract golden, opscatalog, public-api baselines re-blessed. Unit tests for the filters, the
  unread count, `mark_all_read`, `migrate` refusing an old `messages` table, and a `list` body without the new
  fields.
- (b) None (parallel-safe with 11a only if the files are disjoint; run sequentially). (c) The csharp-client-gen
  freshness gate goes red (N5); nothing else may. (d) `cargo test -p notifications`, clippy, conformancecheck and
  archcheck.

### Step 11c: review subscriptions `[opus]` core-implementer
- (a) `modules/notifications`: `reviewevents` dependency; seven `SubscriptionSpec`s and `on_tx`s; handlers per
  N2 and invariants 4-5; kinds in the admin `kind_icon`; unit tests: fan-out with a duplicate role, actor
  skipped, draft rules, every row of the invariant 4 table, redelivery inserts nothing, purged recipient
  skipped, mixed-case ids (one row, actor still skipped), a 200-byte merge request title and a body over 4000
  bytes each cut on a character boundary and delivered.
- (b) Needs 11a and 11b. (c) topiccheck golden for the new subscriptions. (d) `cargo test -p notifications`,
  clippy, `cargo run -p topiccheck`.

### Step 11d: `profile-lore` hosts notifications `[sonnet]` core-implementer
- (a) `cmd/server/Cargo.toml` profile-lore; whatever `cmd/server/src/feature_tests.rs` and
  `scripts/lib/modules.sh` read. topiccheck sees only Monolith and Split (`tools/checkmodules/src/lib.rs:72-75`),
  so the proof for the profile is `cmd/server/src/feature_tests.rs`.
- (b) Needs 11c. (d) `cargo build -p server --no-default-features --features profile-lore`, `cargo test -p
  server feature`.

### Step 11e: split proof `[test-author]` opus
- (a) `tools/splitproof`: a review notification check through gateway-svc in the split: player A opens a
  non-draft MR naming B, B's `/notifications/list` holds one `review.requested` row with `subject` = the MR id and
  A's handle; A comments mentioning B, B gets one `review.mentioned` row and A none. Break run: a handler made a
  no-op turns the check red.
- (b) Needs 11a-11d. (d) standalone `cargo run -p splitproof` (owner-accepted gate); proof-auditor after.

### Step 11f: docs `[docs]` docs-writer
- (a) `.claude/rules/domain-modules.md` notifications and review entries, the `reviewevents` header, the
  feature-tracker row, `docs/todo/review.md` known limit (revoked access), `docs/todo/notifications.md` if it
  exists, lock rows and preferences as open items only if the owner says so.

## Risks

- **Mention false positives**: text like `a@b#1234` in code; invariant 2's start rule excludes it and 11a pins it.
- **Delivery transaction length**: up to 16 reviewers + 10 mentions + author = 27 locks and inserts in one
  transaction; well inside the handler timeout, and sorted locks rule out a deadlock between two deliveries.
- **Old databases**: notifications must DROP its schema; every inbox is lost on that deploy (owner rule: no
  data migration).
- **C# gate red** until the owner schedules the C# refactor.

## Errata

- 2026-12-03 plan review (core-reviewer): B1 title cut, B2 lowercased ids and sweep lock order, B3 recipients
  read after the lock, B4 the role/kind table, M1 mention grammar, M2 topiccheck premise, M3 tests, M4 the oracle
  limit, and the title/body/quote split, folded into invariants 1-6 and Steps 11a-11d.
- 2026-12-08 Step 11b: invariant 7's per-filter `#[serde(default)]` is not written anywhere. The `#[rpc]` macro
  already puts `#[serde(default)]` on the whole request struct of every `#[http]` method
  (`tools/rpc-macro/src/lib.rs` `gen_request_struct`), and it takes no attribute on a parameter, so a body
  without the new keys reads them as 0 or empty. The test `a_list_body_without_the_filter_fields_lists_everything`
  runs that path. Invariant 6's caps are `notificationsapi` constants with a column CHECK under each:
  `actor_handle` 256, `repository` 64, `subject` 64 and `file` 1024 bytes. `line` has no cap.
- 2026-12-08 Step 11b review fix (owner-approved): `mark_all_read` takes `up_to`, the `Page.newest` of the
  page the screen showed (the position of its first row, same codec as `next_cursor`, empty for an empty page),
  and stamps only the caller's unread rows at or older than it. Without the bound, a row that arrived after the
  click, or before a reconnect replay of the `#[retry_safe]` request, was marked read without ever being shown.
  An empty `up_to` is `Status::Invalid`, because the macro's `#[serde(default)]` reads an old `{}` body as
  empty. The old-table refusal also compares each column's `data_type`, and the messages column list moved to
  `MESSAGE_COLUMNS` so `message_columns` reads it without naming `SCHEMA_DDL` (archcheck rule 22).
- 2026-12-08 Step 11b second review fix (owner-approved): the bound held only if a later row sorts above `up_to`,
  and `DEFAULT now()` stamps a row with its transaction's START, so a delivery that began before a listed row but
  committed after the list sorted below `newest` and was marked read unseen (keyset paging skipped it too).
  `Store::insert_tx`, the one production insert, now stamps `created_at` itself under the player lock as
  `greatest(clock_timestamp(), the player's max(created_at) + 1 microsecond)`, so a player's rows sort in commit
  order; the column keeps `DEFAULT now()` for test fixtures. `mark_all_read` also takes the list's `repository`
  and `kind` filters (empty = no filter) and stamps only the rows they match, so a filtered screen no longer
  marks rows of other repositories; a screen passes the filters it listed with and its first page's `newest`.
- 2026-12-08 Step 11c: (c) asks for a topiccheck golden for the new subscriptions, but `tools/topiccheck/src/golden.rs`
  goldens only event samples and RPC shapes; subscriptions are checked by rules on every run, so there is no
  golden to write and the step adds none.
