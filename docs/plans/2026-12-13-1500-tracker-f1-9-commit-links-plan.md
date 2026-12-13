# Tracker F1.9: automatic commit links

Status: done (approved 2026-12-13, owner: "zaczynaj")

## Context

Roadmap F1.9 (`docs/plans/2026-12-10-1436-agent-tracker-roadmap-plan.md`, "F1.9 Automatic commit links"): item
keys in a pushed revision's message link the item to the revision; a closing keyword changes the item's state;
merge request titles and descriptions link the same way through `review` events, which gain a `description`
field (owner 2026-12-11). Owner, 2026-12-13, on the research questions: "ok mozna zrobic z rekomendacjami", which
settles decisions 1-4 below.

Review 2026-12-13 (core-reviewer, REVISE) is folded in: fragment decoding, a first-parent mode, one walk
budget per reconcile, closing intents, `close_item`, `AfterRegistration`.

Excluded: the portal views of the links (F1.10); the split proof (F1.11 covers F1.9); goldens, the public-api
re-bless and verifyctl (roadmap decision F: once after F1.11); swarog in Lore (F1.6); a backfill of revisions
pushed before this lands.

### What exists (research 2026-12-13, verified unless marked)

- **The roadmap's premise is wrong.** F1.0 answer 4 (roadmap :196-199) says the message comes through
  `GetMetadata`. In the vendored wire that call answers only the `Fragment` with an empty `payload`
  (`vendor/lore-wire/src/lore.storage.v1.rs:12-13, 556-587`); the reference Lore reads a metadata blob in full
  with `Get` (`:540-555`; `G:/References/lore/lore-revision/src/metadata.rs:483-505`). `modules/lore` has no
  storage client today.
- **Metadata blob (reference).** Header magic `0x6D657461` + version 1, then items `{key_len u32, value_len u32,
  type u32}` followed by key and value bytes, at most 1 MiB (`metadata.rs:48, 375-399`). Keys: `message`
  (string), `timestamp` (u64 LE), `created-by`, `committed-by`, `branch` (`:101-127`). A commit stamps
  `message` and `committed-by` (`lore-revision/src/commit.rs:8067-8087`).
- **Revisions.** `RevisionItem { number, signature, metadata (hash), state }`
  (`vendor/lore-wire/src/lore.model.v1.rs:133-146`); `client.rs:288-311` `revision_list` drops `metadata`
  at `:308`; `Revision { signature, state }` (`client.rs:97-100`). `ancestry.rs` walks breadth-first over both parents (`:4-8`)
  over RevisionList with `stop_at`, `MAX_WALK` 500, `MAX_CALLS` 32, `WALK_DEADLINE` 30 s.
- **Push events.** `BranchPushed` (`api/lore/events/src/lib.rs:34-46`) and `BranchCreated` (`:52-69`, the
  first push of a new branch emits only this, `modules/lore/src/reconcile.rs:220-246`), both v1, samples and
  back-compat tests at `:134-280`. `reconcile_listing` (`reconcile.rs:136-184`) reads Lore with no connection
  held, then `pool.begin()`, bumps the generation and runs `apply_branches`; known heads are read inside the
  transaction (`:198-202`); emits at `:229-236` and `:271-280`. `Branch { id, name, head }` (`:40-46`) and
  `branch_of` (`client.rs:433-447`) drop `Branch.stack`, whose `stack[0]` is the fork point
  (`lore.model.v1.rs:236-239`). `LoreReads` (`reconcile.rs:74-79`) has a test fake. `pushed_by` comes from the
  stream hint and is set only when the hint's revision is the new head (`streams.rs:219-228`,
  `reconcile.rs:166-168`). Lore knows each repository's default branch (`client.rs:244-247` `default_branch`).
- **Review events.** `Opened` (`api/review/events/src/lib.rs:29-41`), `Updated` (`:63-76`) and `Merged`
  (`:165-179`) carry `repository` and `title`, none carries `description`; `Merged` carries
  `merged_by_id: Option<String>`. A new `Change` variant is a new version (`:47-48`), a new field is not.
- **Tracker.** `LINK_KINDS` has no `implemented-by`; `OBJECT_LORE_REVISION`, `OBJECT_LORE_REVIEW` and the
  pairs at `api/tracker/api/src/items.rs:65-92`. `tracker.links` (`modules/tracker/src/link_schema.rs:24-38`):
  `source` CHECK `manual|mention|discovered` (`:31`), `source_ref`, nullable `created_by uuid` (`:33`), unique
  edge `links_edge_idx` (`schema.rs:292`) with `ON CONFLICT DO NOTHING` inserts (`link_schema.rs:71-79, 191`).
  `mentioned(text)` (`links.rs:36-60`) parses `[A-Z]{2,10}-n` keys, at most `MAX_MENTIONS` 20.
  `projects.repository` with a UNIQUE index (`schema.rs:63, 243`). `ADDED_COLUMNS` (`schema.rs:181-210`) refuses
  an old table that lacks a column, but not a changed CHECK. Subscriptions are `on_tx` (`lib.rs:218-220`),
  including `lore.repository_changed`; `requires()` is authz and accounts (`lib.rs:152-154`). `set_item_state`
  (`item_write_schema.rs:90-177`) requires `p_expected` (`:116-118`) and a decision to leave `needs-decision`
  (`:125-128`); claims bump `version` without an expected version (`claim_schema.rs:46`). The user purge clears
  `links.created_by` (`purge_schema.rs:35-36`). Tracker subscriptions today start at `Genesis` (`purge.rs:15,21`).
- **Split.** `lore.*` contracts are already defined for topiccheck (`tools/topiccheck/src/main.rs:216-227`);
  tracker-svc stubs only authz and accounts (`cmd/tracker-svc/src/lib.rs:14-31`) and needs no lore stub.

### Overlap

- The walk is a second walk mode in `ancestry.rs` over the same `Pages` and `parents()` (the existing one is breadth-first over both parents).
- Key parsing reuses `mentioned()`; inserts reuse the `add_mentions` idempotent pattern
  (`link_schema.rs:50-79`).
- Automatic state writes follow the claim precedent (no expected version, row lock, bump `version`) in a new `close_item`; `set_item_state` needs `p_expected` (`item_write_schema.rs:116-118`).

## Owner decisions

1. **Message source: `Get` + our own decode** of the metadata blob (owner 2026-12-13), not ThinClientService
   `RevisionInfo`, which may be off on a loreserver.
2. **First-parent only** (owner 2026-12-13): a push links the revisions on the branch's first-parent line
   between the old head and the new head (a new branch: from its fork point). Commits merged in were linked
   when their own branch was pushed.
3. **State changes need `pushed_by`** (owner 2026-12-13), never `committed-by` (the client writes it). With
   `pushed_by` unknown or lacking the right, only the link is made.
4. **New link sources `commit` and `review`** in `tracker.links.source`; the CHECK change is a DROP
   SCHEMA tracker CASCADE + fresh boot on every DB, Hetzner only at deploy and with the owner's go (owner
   2026-12-13). The boot refuses an old table (step 4).
5. **Closing (plan proposal, owner to confirm at approval).** Keywords, case-insensitive, then whitespace
   and/or `:`, then one key or a comma list of keys, each ending at a key boundary as in `mentioned()`:
   `fix`, `fixes`, `fixed`, `close`, `closes`, `closed`, `resolve`, `resolves`, `resolved`; target `done`.
   Negations are not parsed ("doesn't fix AB-1" closes; accepted). A keyword in a commit records a **closing
   intent** (item, revision signature, repository, branch). An intent is applied:
   - at once, when the push is to the repository's default branch, with `pushed_by` as the actor;
   - when `review.merged` arrives for that repository with `source_branch` equal to the intent's branch, with
     `merged_by_id` as the actor; keywords in the merge request's title or description close the same way.

   Why intents: `tracker mr merge` makes a merge revision whose first parent is the target; the source commits are
   on its second parent and Lore does not copy their messages into the merge (`RESERVED_STAMP`,
   `lore-revision/src/metadata.rs:134`), so a first-parent walk of main never sees "fixes KEY" (review 2026-12-13).
   Rejected: `mr merge` writing the keywords into the merge message (`lore branch merge start --message`), since a
   merge done in the portal or the Lore client would not close.

   The actor needs `write` on the project, checked as itself (an agent uses its own grants). An intent is
   applied once: an item a human reopens is not closed again by a redelivery or a re-walk. Skipped: an item
   `done`, `obsolete` or `duplicate`; an item `needs-decision` (link only, no automatic decision). Closing an
   `in-progress` item ends its live claim, as a manual `done` does.

## Invariants

- Links are idempotent under redelivery (unique edge); an unknown key, or a key of a project not linked to the
  pushing repository, makes no link and is not an error (no probing of private projects).
- The tracker never calls lore or review synchronously, does not `require` them and boots without them.
- A walk or metadata failure never fails the push event: the event carries the revisions read so far and
  `revisions_truncated = true`. One reconcile spends at most one walk budget in total.
- Bounded: at most 50 revisions per event, 200 per reconcile; a message cut to 1 KiB on a char boundary before
  parsing.
- Automatic state writes take the item row lock, bump `version` and write history, so a concurrent human edit
  gets `stale`.
- New subscriptions start `AfterRegistration`: retained `review.merged` and push events are not replayed.

## Steps

### Step 1a: lore storage client and fragment payloads [core-implementer, opus]

(a) `modules/lore/src/client.rs`: `Revision` (:97-100) keeps `metadata` (the hash) from `RevisionItem`
(:308); a StorageService client next to the existing ones and `fetch_blob(repository, hash) ->
Result<Option<Vec<u8>>>`: `Get` (`lore.storage.v1.rs:540-555`) with an `Address` whose `context` is empty (as
`G:/References/lore/lore-revision/src/metadata.rs:488-491`), same auth and partition as `revision_list`.
Fragment handling (`lore-base/src/types/fragment_flags.rs:9-19`): refuse `size_content` over 1 MiB before
anything else; a plain payload is returned; LZ4 and Zstd are decompressed (`lz4_flex`, `ruzstd`, workspace
deps, `Cargo.toml:373-374`) and the result checked against `size_content`; Oodle2, a fragment list or an
obliterated payload is `Ok(None)` with a log line. A method that reads many hashes over one `Get` stream (it is
bidirectional, `lore.storage.v1.rs:556-558`), answering in request order. (b) First. (c) Tests with built
fragments: plain, LZ4 and Zstd round-trip; oversize refused; Oodle2 and list are `None`; a short decompression is
an error. `cargo test -p lore`. (d) core-implementer, opus, effort medium.

### Step 1a2: one shared fragment decoder [core-implementer, opus]

Owner 2026-12-13 ("zrob wspolny crate"): the LZ4/Zstd fragment leaf decoder exists twice,
`portal/src/lore/content.rs` (:37-41 flags, :227-260 decode) and `modules/lore/src/fragment.rs` (step 1a,
fixed in 8dc189f2), and archcheck rule 24 (`tools/archcheck/src/main.rs:315-335, :960`) lets the portal depend
only on `lore-wire`, which stays byte-for-byte vendored (`vendor/lore-wire/src/lib.rs:1-15`).

(a) New workspace crate `shared/lore-fragment` (package `lorefragment`; owner 2026-12-13: small shared crates live in `shared/`, not under `api/`; no tokio, tonic or sqlx; deps `lz4_flex`,
`ruzstd`, `anyhow` or a small error enum): the fragment flag constants and one leaf `decode(flags,
size_content, payload, max)` with the stricter rules of both copies (size refused first, window capped at
`size_content`, bytes past a Zstd frame refused, plain checked against `size_content`, list/Oodle2/obliterated
reported as "not decodable here" for each caller to map). Both `portal/src/lore/content.rs` and
`modules/lore/src/fragment.rs` call it and keep only their own mapping; their duplicated tests move to the new
crate (the `single_segment` frame helper lives once, in the crate's tests). Archcheck: a `shared/<name>` crate shape whose crates depend on no workspace crate other than another
`shared/` crate and reach no tokio, tonic or sqlx crate (or a `tokio-`/`tonic-`/`sqlx-` one) through `Cargo.lock` from its normal or build dependencies; `PORTAL` allows `lore-wire` and `shared/`
crates; the rule-24
message at :563 and the tests at `tools/archcheck/src/tests.rs:2494-2640` updated, with a test that the portal
depending on `lorefragment` passes and on any other workspace crate still fails. (b) Needs 1a. (c) `cargo test
-p lorefragment -p lore -p portal -p archcheck`, then `cargo run -p archcheck`. archcheck is a verify gate: a
proof-auditor pass follows. (d) core-implementer, opus, effort medium.

### Step 1b: commit message decode, proven on the reference [core-implementer, opus]

(a) In the scratchpad (not the repo, not G:/References/lore), a throwaway cargo project with path dependencies on
`G:/References/lore/lore-revision` and `lore-base` writes a metadata with a multi-byte UTF-8 message,
`timestamp`, `created-by` and `committed-by` through the reference write path and dumps the stored fragment
(flags and payload) as hex; once uncompressed, once with the reference's default compression. The hex goes into
`modules/lore` test fixtures with a comment naming the reference commit. New `modules/lore/src/metadata.rs`
decodes the v1 blob (layout above) to the `message` string: bad magic, version or an item past the end is an
error, no `message` is `None`. `client.rs` gains `revision_messages(repository, &[hash]) ->
Vec<Option<String>>` over step 1a. (b) Needs 1a2. (c) Tests: both fixtures decode to the message through the
fragment path; the error cases. `cargo test -p lore`. (d) core-implementer, opus, effort medium.

### Step 2a: first-parent line walk [core-implementer, opus]

(a) `modules/lore/src/ancestry.rs` (today a breadth-first walk over both parents, `:4-8`; `merged()` at
`:104-111`) gains a second walk mode over the same `Pages` and hash-checked `parents()` (`:78-99`):
`first_parent_line(lore, repo, head, stop_at, max, budget) -> (Vec<Revision>, truncated)`, following only
`parent[0]`, never trusting page order, stopping at `stop_at` (exclusive), at `max`, or when the shared
`budget` (revisions, calls, deadline) runs out. `LoreReads` (`reconcile.rs:74-79`) gains the walk and the
message read; the test fake implements both. (b) Needs 1b (for `Revision.metadata` and messages). (c) Tests over
the fake: a merge revision's second parent is not walked; stop_at; max gives truncated; a spent budget gives
truncated. `cargo test -p lore`. (d) core-implementer, opus, effort medium.

### Step 2b: push events carry the new revisions [core-implementer, opus]

(a) `api/lore/events/src/lib.rs`: `pub struct PushedRevision { signature: String, message: String }`;
`BranchPushed` and `BranchCreated` gain `#[serde(default)] revisions: Vec<PushedRevision>` (newest first),
`#[serde(default)] revisions_truncated: bool` and `#[serde(default)] on_default_branch: bool`; both samples (full
and all-default) and the back-compat tests. `modules/lore/src/client.rs` `branch_of` (:433-447) keeps the fork
point `stack[0]` on `Branch` (`reconcile.rs:40-46`). `reconcile_listing` (`reconcile.rs:136-184`): in each try,
after the generation value that try uses (`:146`, retry `:169`), read the known heads (today inside the
transaction at `:198-202`; only reconcile writes `lore.branch_heads`, so a successful generation bump proves
the pre-read current), then for each branch whose head changed walk from the new head to the old head (a new
branch: to its fork point; no fork point: `max`), at most 50 per branch, with one budget per reconcile: 200
revisions, 16 calls, one `READ_DEADLINE`; messages read in one batch (step 1b), cut to 1 KiB on a char boundary.
Walk results are kept across `TRIES` by (branch, old head, new head). No walk on a `seeded` reconcile. The
default branch is read once, only when some head changed. `apply_branches` puts the result on the event of the
same (branch, head) (emits at `:220-246` and `:271-280`); a head the transaction sees differently from the
pre-read gets an empty list and `revisions_truncated = true` (defensive). Any walk or read error gives what was
read and truncated. (b) Needs 2a. (c) Additive (constraint 6): no v2, no DROP; `contracts.txt` and
`loreevents.txt` wait for decision F. Tests (fake): three revisions newest first; a new branch stops at its fork
point; 60 revisions give 50 and truncated; two branches share the budget; a seeded reconcile carries none; a
failing message read gives truncated and still emits; a push to the default branch sets `on_default_branch`;
the defensive head mismatch. `cargo test -p lore -p loreevents -p audit -p review` (every crate that builds
the changed event structs; re-check with `git grep -l BranchPushed`). (d) core-implementer, opus, effort medium.

### Step 3: review events carry the description and source branch [core-implementer, sonnet]

(a) `api/review/events/src/lib.rs`: `Opened` (:29-41), `Updated` (:63-76) and `Merged` (:165-179) gain
`#[serde(default)] description: String`; `Merged` also `#[serde(default)] source_branch: String`; samples and
back-compat tests. Emit sites set them from the merge request row: `modules/review/src/service.rs` opened
(:300-313, also the auto-open path, `auto_open.rs:112-199` opens through the service) and updated (:510-611),
and the merged emit with its row load in `merge_checks.rs` (:277-327), which must select `description` and the
source branch. (b) Independent of 1-2. (c) Additive, no v2. Tests: each emit carries the row's values; an edit's
`Updated` carries the new description. `cargo test -p review -p reviewevents`. (d) core-implementer, sonnet,
effort medium.

### Step 4: tracker link kind, sources, intents and the boot guard [core-implementer, opus]

(a) `api/tracker/api/src/items.rs`: `LINK_IMPLEMENTED_BY = "implemented-by"` in `LINK_KINDS`; pairs
`(implemented-by, lore-revision)` and `(implemented-by, lore-review)` (:65-92).
`modules/tracker/src/link_schema.rs:31`: the CHECK admits `commit` and `review`; manual link ops keep refusing
those sources. New table `tracker.close_intents (item uuid, project uuid, repository text, branch text,
source_ref text, created_at, applied_at timestamptz NULL, PRIMARY KEY (item, source_ref))`, in the purge of
items; `branch` is the Lore branch id (the push event's `branch`, the value review's `source_branch` holds), never
`branch_name`. A schema function `tracker.close_item(p_item, p_project, p_actor, p_ref, p_reason)`: takes the row lock
(`lock_item_write`), skips `done`, `obsolete`, `duplicate` and `needs-decision`, sets `done`, ends a live
claim as `set_item_state` does (`item_write_schema.rs:157-161`), bumps `version`, writes history with reason
`commit-close` or `review-close`; it takes no expected version (claim precedent, `claim_schema.rs:46`).
Erratum (step 4, 2026-12-13): the columns are `item_id` and `project_id`, the names
`purge_columns_tests.rs` reads as "not a user"; `branch` and `repository` are CHECKed as 32 lowercase hex.
A manual link of kind `implemented-by` is Invalid (`AUTOMATIC_LINK`, `links.rs`); unlink stays allowed, and
a redelivery may add the edge back.
Erratum (step 7 review, 2026-12-13): the `close_intents` key is `(item_id, source_ref, branch)`, so each branch
carrying the revision or merge request records its own row; applying marks every branch's row of that
`(item_id, source_ref)` (rows locked in `(item_id, source_ref, branch)` order), and a row recorded later takes
its siblings' `applied_at`.
`schema.rs`: the boot check beside `ADDED_COLUMNS` (:181-210) also refuses a `tracker.links` whose
`links_source_check` does not admit `commit` (from `pg_constraint`), with the DROP SCHEMA message. (b) First on
the tracker side; 5-7 need it. (c) DROP SCHEMA tracker CASCADE + fresh boot on the local DB in this step; Hetzner
at deploy with the owner's go (decision 4). Tests: an old CHECK is refused at boot; a manual `commit` link is
refused; the new pairs accepted; `close_item` skips, closes, ends the claim, and a racing human write gets
`stale`. `cargo test -p tracker -p trackerapi`. (d) core-implementer, opus, effort medium.

### Step 5: tracker links pushed revisions [core-implementer, opus]

(a) New `modules/tracker/src/commit_links.rs`: `on_tx` subscriptions registered in `init` (`lib.rs:218-220`),
start `AfterRegistration`, ids `tracker.commit-links-pushed.v1` and `tracker.commit-links-created.v1`, to
`lore.branch_pushed` and `lore.branch_created`. The handler finds the project by `projects.repository` (none:
done); for each revision, `mentioned(message)`; keys of items in that project make a link `implemented-by`
`lore-revision` (`to_id` in the format manual `lore-revision` links use), `source = 'commit'`, `source_ref` the
signature, `created_by` the `pushed_by` uuid or NULL (not a uuid: NULL); `add_mentions` pattern
(`link_schema.rs:50-79`), bumping the item's `version` and writing history once per new edge. No `requires`
change. (b) Needs 2b and 4. (c) Tests: a push links two keys; redelivery adds nothing and bumps nothing; an
unknown key and another project's key make nothing; a repository with no project makes nothing; truncated with
an empty list is fine; the user purge clears a commit link's `created_by` (`purge_schema.rs:35-36`).
`cargo test -p tracker`. (d) core-implementer, opus, effort medium.

### Step 6: closing intents from commits [core-implementer, opus]

(a) `commit_links.rs`: the decision 5 parser (unit-tested alone); each closing key in a revision inserts a
`close_intents` row (`ON CONFLICT DO NOTHING`). On a push with `on_default_branch`, a newly inserted intent is
applied at once: `pushed_by` must hold `write` on the project through the `AuthzQuery` that `init` resolves
(`lib.rs:180`), captured by the handler; then `close_item` and `applied_at` set. An authz error returns `Err`
(redelivery), never "no right". No `pushed_by` or no right: the intent stays unapplied. (b) Needs 5. (c) Tests:
"fixes AB-1" on the default branch by a writer closes; on a work branch only records; a reader or no
`pushed_by` records only; `needs-decision` stays; a redelivery after a human reopened leaves it open; authz down
means nothing committed. `cargo test -p tracker`. (d) core-implementer, opus, effort medium.

Erratum (review): a default-branch push, or the unseeded creation of the default branch, applies every unapplied
intent of its revisions, not only the ones it newly inserted, so a revision a work branch recorded first closes
when it reaches the default branch. A truncated rewind may then close items whose revisions had no intent yet
(accepted: the closing keyword is in the commit).

### Step 7: tracker links and closes through merge requests [core-implementer, opus]

Erratum (2026-12-13, owner): closes apply only on a `review.merged` with `into_default_branch` (review reads
the repository's default branch; a failed read is false). Any other merge only links, and carries the intents of
(repository, `source_branch`) and the request's own closing keys to `target_branch` unapplied, so the later
merge of that branch into the default closes them. `migrate` also refuses a `close_intents_pkey` without
`branch`.

(a) `modules/tracker/Cargo.toml` gains `reviewevents`. New `modules/tracker/src/review_links.rs`: `on_tx`
subscriptions, `AfterRegistration`, ids `tracker.review-links-opened.v1`, `-updated.v1`, `-merged.v1`. Keys in
title and description of a merge request whose `repository` is a project's make links `implemented-by`
`lore-review` (`to_id` the merge request id, `source = 'review'`, `created_by` the author or actor); an edit adds,
never removes. On `review.merged`, with `merged_by_id` holding `write`: unapplied intents of (repository,
`source_branch`) and the closing keys in title and description (as intents with `source_ref` the merge request
id) are applied through `close_item`. (b) Needs 3, 4 and 6. (c) Tests: opened links; edited adds; a work-branch
commit "fixes AB-1" then a merge by a writer closes AB-1 (the intent and `source_branch` match by branch id); a merge with no `merged_by_id` only links; redelivery
closes once. The intents lookup gets a partial index `tracker.close_intents_branch_idx` on (repository, branch)
WHERE applied_at IS NULL (additive, no DROP). `cargo test -p tracker`. (d) core-implementer, opus, effort medium.

### Step 8: docs [docs-writer, sonnet]

(a) `docs/reference/lore.md` (push event fields, walk bounds), the tracker reference doc on links (kind,
sources, closing keywords, intents and who may close), `.claude/rules/domain-modules.md` lines for lore, review
and tracker, `docs/roadmap/feature-tracker.md` F1.9 row, roadmap F1.9 heading "(done …)" and an erratum on F1.0
answer 4; a note that the new subscription ids join the topic and subscription goldens at F1.11. (b) Last. (c)
Prose only. (d) docs-writer, sonnet, effort medium.

## Verification

Per step `cargo test` of the touched crates (one rollout at a time). Goldens, public-api, verifyctl and the
split proof after F1.11 (roadmap decision F); tracker-svc needs no new stub (handlers read payloads, their own
schema and authz). Owner check: on a fleet, a commit "fixes KEY" pushed to a work branch links only; merged
through `tracker mr merge` it closes the item; reopened by hand, it stays open after a lore re-reconcile.
