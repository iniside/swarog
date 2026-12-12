# Tracker F1.2: item operations

Status: done 2026-12-12 (steps 1-10 landed; step 11 dropped by the owner)

Approved 2026-12-11 ("zaczynaj")

## Context

Phase F1.2 of the [agent tracker roadmap](2026-12-10-1436-agent-tracker-roadmap-plan.md),
after [F1.1](2026-12-10-2230-tracker-f1-1-skeleton-plan.md) (done 2026-12-11). Research:
three researchers on 2026-12-11 (tracker as it stands, the op grammar, and patterns from
review, config, notifications and friends); their anchors are cited below.

Outcome: a project holds items `KEY-n` with fields, state, owner and delegate, write
provenance (`on_behalf_of`, `model`), history, comments, typed links, a duplicate check
at create, list and search, a TTL claim lease, decision records and public reads. The
caller is an agent through the API (CLI in F1.4) or a person through the portal (F1.7).
Tracker mockups for the F1.1 and F1.2 surface are added to `UILayout/portal` (step 10).

Owner decisions this plan builds on (2026-12-11, "ok" to the research summary):
1. Public reads use tracker's own `projects.public` column (`readable = (granted && public) || holds(READ)`,
   `modules/tracker/src/service.rs:89-91`), not lore's public-viewer grant.
2. History rows are written by Rust in the writing transaction, not by a trigger (a
   trigger cannot see `on_behalf_of` or `model`; config's trigger at
   `modules/config/src/lib.rs:85-193` is not the model).
3. A claim holder may renew an expired claim until someone else takes it over.
4. A manual link and an automatic link on the same (from, kind, to) are one row.
5. A purged user's claim is released and the item goes back to the ready pool.
6. Rollout is `DROP SCHEMA tracker CASCADE` + fresh boot; no migration of F1.1 rows.
7. Where the UI lives: items and project settings are Lore portal pages (F1.7); only the
   global vocabulary (types, flags, priorities) is a Swarog admin page (F1.3), as the
   roadmap already splits it.
8. Plans update or add the mockups of what they make visible (step 10); the owner
   restyles them later.

Exclusions: the vocabulary admin page (F1.3); CLI (F1.4); Lore commit links and
`originates-from` written by an event consumer (F1.5); splitproof assertions (F1.6);
portal code (F1.7, which starts from the step 10 mockups); durable `tracker.*`
events (F4). No `loreapi` or `reviewapi` import; every pattern below is copied, not
called.

## Patterns to follow (read, not copied as code)

- Optimistic concurrency: `UPDATE … WHERE id = $1 AND version = $2 RETURNING`, on 0 rows
  re-read to tell NotFound from Conflict: `modules/config/src/admin.rs:159-176, 223-245`;
  tracker's own `set_public` (`modules/tracker/src/store.rs:141-150`, Conflict at
  `service.rs:29, 325`).
- Mentions: `modules/review/src/checks.rs:259-281` (`mentioned_handles`, `MAX_MENTIONS`)
  and `modules/review/src/service.rs:141-157` (resolve before the transaction, dedup by id).
- Cursor: `modules/review/src/checks.rs:144-221` (encode at the top of the range, cap check
  at `:170-171`, base64url, `limit + 1`, `MAX_CURSOR_BYTES` 256); `modules/notifications/src/service.rs:155-190`.
- Claim lease: `modules/review/src/store_auto_open.rs:68-110` and
  `modules/review/src/merge_checks.rs:41, 98, 110-115` (token minted by
  `gen_random_uuid()` in the database, renew/release `WHERE id AND claim = $token`,
  expiry read at query time, no sweep).
- Idempotent edges: `INSERT … ON CONFLICT DO NOTHING RETURNING`, friends
  `modules/friends/src/store.rs:136`.
- User lock and tombstone in the same transaction: tracker's `insert_project()` and
  `sweep_purged_users()` (`modules/tracker/src/schema.rs`, lock namespace `0x74726b75`
  keyed by `hashtext(user_id)`), review's `lock_users_tx` (`modules/review/src/store.rs:228-244`),
  the purge tests `modules/review/src/purge_tests.rs:48, 57`.
- Visibility answers NotFound, never Forbidden: `modules/tracker/src/service.rs:112-148` (`visible()`).
- An `auth = "none"` op takes no `Identity`: `api/lore/api/src/lib.rs:272` (`public_list`).
- Handles through `accountsapi::Directory` (`users_by_id`, `find_by_handle`,
  `api/accounts/api/src/lib.rs:280-295`), chunked by `MAX_LOOKUP_IDS` as
  `modules/tracker/src/members.rs` `handles` does.
- New trait wiring: `modules/tracker/src/lib.rs:83-137` (operations, `register_server`,
  `describe`) plus one glue line in `api/tracker/rpc`.

## Shared rules for every step

- Every op is `POST` with body arguments and a fixed success status. Paths: item ops
  `/tracker/items/{key}/<op>`, project-scoped ops `/tracker/projects/{id}/items/<op>`,
  cross-project ops `/tracker/<op>`. Request arguments are `Default` types and the
  grammar has no `Option` argument: an empty value means "not given", and a write that
  must clear a field names it in `clear: Vec<String>` (field names; a name not clearable
  is Invalid); errors are `opsapi::Error` with no payload, so a closed
  vocabulary refusal is `Invalid` naming the allowed set (F1.0 answer 3).
- Access: an item is readable iff its project is (`visible()`); otherwise NotFound.
  Writing an item, a comment or a link needs `write` on the project; authz down is
  Unavailable.
- Provenance on every write: the JWT actor, `on_behalf_of` (a handle, resolved before
  the transaction, must hold a role on the project, else Invalid; the same rule for every
  other asserted user: owner, delegate, `claimed_for`, `decided_by`) and `model` (free text,
  at most `MAX_MODEL_BYTES` = 64, else Invalid).
- Lock order in every item write: user locks (namespace `0x74726b75`) for every user the
  write stores, ascending by `hashtext`, each followed by its tombstone check (a purged
  user is Invalid), then the item or project row `FOR UPDATE`. No new lock namespace.
- Every step that adds a column holding a user id indexes it and extends the purge sweep
  in that step (F1.1 decision A). A sweep change to an item bumps its `version` and writes
  a history row with a NULL actor and `purge` as the reason, like any other change.
- A deleted user is never shown as "none": every nullable provenance column (`on_behalf_of`,
  creator or author columns that may be NULL, in items, history, comments, links,
  decisions) has a `<col>_deleted` boolean that its purge entry sets with the NULL
  (a `clear-*-deleted` action, as `items.on_behalf_of_deleted` in step 1), and reads show
  "deleted user" from that mark. Step 2 extends it to `item_history.on_behalf_of`.
- History `jsonb` stores users only as ids under the fixed keys `owner`, `delegate`,
  `claimed_by`, `claimed_for` (never handles); the sweep has an entry that nulls those keys.
- Every step that adds an op adds its conformance entries (`tools/conformance/src/policy.rs`
  tracker section) and its probes (`modules/tracker/src/conformance.rs`, as the existing
  tracker probes run an op against unreachable capabilities) and runs `conformance`'s own
  tests. `input-fields.golden.tsv` is a golden: not rewritten in F1.2 (step 11 dropped), red
  until a later bless (roadmap decision E).
- Tests in the same step, to the bar "revert the change and the test fails"; `cargo test`
  only for the crates the step touches (safe-verification, one rollout at a time); gates
  may stay red between steps (roadmap decision E). No goldens and no `verifyctl` in
  F1.2 (step 11 dropped by the owner 2026-12-11).

## Steps

### Step 1: item schema, contracts, create and get [core-implementer, opus]
- (a) `api/tracker/api/src/lib.rs`, `api/tracker/rpc`, `modules/tracker/src/{schema,store,service,lib,conformance}.rs`,
  a new `modules/tracker/src/items.rs`, `modules/tracker/tests/*`, conformance policy.
- (b) Every later step writes or reads items.
- (c) Contracts: the state code list (`open`, `in-progress`, `needs-decision`,
  `needs-check`, `blocked`, `done`, `obsolete`, `duplicate`) as constants; `Item`
  (id uuid, `key` `KEY-n`, title, body, type, priority, flags, area, state, owner,
  delegate as handles, version, created by / on behalf of / model, created and updated
  times); caps `MAX_TITLE_BYTES` 255, `MAX_BODY_BYTES` 65536, `MAX_MODEL_BYTES` 64,
  at most 16 flags. A new `#[rpc(prefix = "tracker")] trait Items` holds item ops;
  `create(project, title, body, type, priority, flags, area, owner, delegate, on_behalf_of, model)`
  (`write`; empty owner means the default below) and `get(key)` (`#[retry_safe]`), paths
  `/tracker/projects/{id}/items` and `/tracker/items/{key}/get`.
  Schema: `projects.next_n` counter; `items` (unique `(project, n)`, FK to the project
  with `ON DELETE CASCADE`, area FK); `item_history` (item, version, actor,
  on_behalf_of, model, at, reason, field changes as `jsonb`; NULL actor = deleted user or purge). `n` comes from
  `UPDATE projects SET next_n = next_n + 1 … RETURNING` under the project row lock.
  Purge: rewrite `sweep_purged_users` as a row-batched sweep over a list of
  (table, column, action) entries, so later steps add one entry each; items: owner and
  delegate cleared, created by / on behalf of set to NULL (shown "deleted user" by the
  `_deleted` mark rule in Shared rules); history
  `jsonb` user keys nulled. A tombstone gets `swept_at` only when no entry has a row left
  for that user, so a user with more rows than `PER_FIRE` is finished over later fires.
  Project delete also deletes the `links` rows (step 4) whose from or to is one of its
  items, in the delete transaction; step 4 adds that line and its test.
- Invariants: type, priority, flags and area are checked against live rows in the writing
  transaction (unknown or archived is Invalid with the allowed set; an archived area is
  refused, roadmap line ~269); owner defaults to `on_behalf_of` when omitted, else to the
  actor; history row 1 written in the same transaction; a pending project takes no items.
- Tests: numbering is gapless and per project; unknown and archived vocabulary refused;
  archived area refused; owner default both ways; non-member `on_behalf_of` refused;
  get of an item in an unreadable project is NotFound; a purged user as owner refused;
  sweep clears owner and anonymises the creator, bumping `version` with a purge history row;
  a user with more rows than `PER_FIRE` is fully swept over two fires and only then marked.

### Step 2: set fields and set state [core-implementer, opus]
- (a) `api/tracker/api`, `modules/tracker/src/{items,store,conformance}.rs`, tests, conformance policy.
- (b) Needed before links (step 4) can satisfy the state preconditions.
- (c) `set_fields(key, expected_version, <fields, empty = unchanged>, clear, on_behalf_of, model)`
  (clearable: delegate, area, flags, body) and
  `set_state(key, expected_version, state, subject, on_behalf_of, model)`; each bumps
  `version` and writes one history row with the before/after of every changed field.
- Invariants: stale `expected_version` is Conflict; an unchanged write is Invalid
  (nothing to change); entering `needs-decision` needs a non-empty `subject` (the
  question to decide, stored in `items.decision_subject`, cleared on leaving) and sets owner to `on_behalf_of` when given; leaving
  `needs-decision` needs `decide` held by the JWT actor, never by `on_behalf_of`;
  `duplicate` needs an outgoing `duplicates` link and `blocked` an incoming `blocks`
  link, both refused here as Invalid until step 4 makes them satisfiable; moving to an
  archived area refused. No transition graph otherwise.
- Tests: Conflict on stale version; history row per change with actor, on_behalf_of and
  model; clearing the delegate through `clear`; a `write`-only caller cannot leave `needs-decision`; `decide` via
  `on_behalf_of` alone refused; `duplicate`/`blocked` refused without links.
- Errata (2026-12-12, lead decision): `priority` is clearable too (optional at create, so
  "no priority" must be reachable), and `set_fields` checks only the flags it adds against
  the live vocabulary, so a flag archived while on the item may stay.
- Errata (2026-12-12, lead decision): `set_state` to `needs-decision` on an item already there
  with another `subject` is a change (it replaces `decision_subject`, writes a history row and
  needs no `decide`, as it leaves nothing); the same subject stays nothing to change.
- Errata (2026-12-12, lead decision): `flags` are a set, stored sorted at create and at
  `set_fields`, so the same flags in another order are nothing to change.
- Errata (2026-12-12, lead decision): the paths `/tracker/items/{key}/fields` and
  `/tracker/items/{key}/state` stay.

### Step 3: duplicate check at create [core-implementer, opus]
- (a) `api/tracker/api`, `modules/tracker/src/{schema,items,store,conformance}.rs`, tests.
- (b) Agents file the same bug repeatedly; the check must exist before the CLI (F1.4).
- (c) `items.search` generated `tsvector` (`'simple'` config, title + body) with a GIN
  index, and a GIN `tracker.gin_trgm_ops` index on title, both through `Ddl::index`.
  Before the trigram index, a `.sql` `DO` block placed right after `CREATE EXTENSION` in
  `SCHEMA_DDL` raises when `pg_trgm` sits outside schema `tracker` (`pg_extension.extnamespace`,
  as `schema_tests.rs:26-28` reads it), so boot fails with that message and not with
  "operator class does not exist".
  The candidate query runs inside the create transaction after the project row lock
  (`UPDATE projects SET next_n …`), so two concurrent creates of the same title serialize
  and the second sees the first.
  `create` gains `distinct_because`. Without it, the open items (not `done`,
  `obsolete`, `duplicate`) of the project matching `title OPERATOR(tracker.%) $title`
  or `search @@ plainto_tsquery('simple', $title)` are ranked by `tracker.similarity()`;
  any hit returns `CreateResult { created: None, candidates }` (at most 5: key, title,
  state, score) with 200 and writes nothing. With it, the item is created
  (`created: Some(item)`) and the reason goes into history row 1.
  The answer is a struct, not an enum: a data-bearing enum on an `#[http]` response is
  unproven in this grammar.
- Invariants: names are schema-qualified and `search_path` is never changed; candidates
  are only items the caller can read (same project, so readable by construction).
- Tests: the extension in `public` (scratch database) fails boot with the refusal message;
  two creates of one title in sequence on held transactions, the second gets candidates;
  near-duplicate title found; a reworded body match found; `done` items ignored;
  override creates and records the reason; the trigram index is used (EXPLAIN in a test is
  not required; the operator form is the check).
- Errata (2026-12-12, implementation): `distinct_because` is capped at `MAX_REASON_BYTES`
  (1024, Invalid over it, with its conformance entry and probe) and is stored in history row
  1's `changes` as `"distinct_because": [null, reason]`, the reason staying `create` (lead
  decision, review round 1: `reason` is the server's closed tag set); `create_item` answers 200 (was 201) for both outcomes,
  as one op has one success status. The closed states (`CLOSED_STATES`), the trigram threshold
  (`SIMILARITY_THRESHOLD`, 0.3, set local to the create's transaction so no database or role
  setting moves it) and the cap (`MAX_CANDIDATES`) are parameters of `tracker.create_item`.
- Errata (2026-12-12, lead request in step 3): `members::covers` asks of the granter only a
  role's project actions (`service::is_project_action`), not every action but `create-project`.

### Step 4: comments and links [core-implementer, opus]
- (a) `api/tracker/api`, `modules/tracker/src/{schema,items,store,service,conformance}.rs`, a new
  `modules/tracker/src/links.rs`, tests, conformance policy.
- (b) States `duplicate` and `blocked` and the auto links of steps 6 and F1.5 need it.
- (c) `comments` (item, author, on_behalf_of, model, body ≤ 16384, at) with
  `comment(key, body, on_behalf_of, model)` and comments in `get` (newest last, capped at
  200 with a "more" flag; paging comments waits until an item needs it).
  One `links` table: (from kind, from id, link kind, to kind, to id, source `manual` |
  `mention` | `discovered`, source ref, created by, on_behalf_of, model, at), unique on
  (from, kind, to). Object kinds: `item` (uuid) and the external refs `lore-revision`,
  `lore-review`, `git-commit` (plain values ≤ 128 bytes, never resolved). Allowed pairs:
  item→item for `duplicates`, `blocks`, `mentions`, `discovered-from`; item→external
  for `originates-from` and `mentions`; any other pair is Invalid with the allowed set.
  `link(key, kind, to, …)` / `unlink(…)` need `write` on the from item and, for an
  item target, read on it (else NotFound). Automatic `mentions`: item keys
  (`[A-Z]{2,10}-[0-9]+`, at most 20 per text) in a body or comment, linked with source
  `mention` and the comment id as source ref, only to items the writer can read, in the
  writing transaction; `ON CONFLICT DO NOTHING` (decision 4: a manual link already there
  stays the row). Unlinking an automatic link removes it; the next save of that text adds
  it again (owner question 3). Every link change, manual or automatic, writes a history
  row on the from item naming the source and source ref, in the same transaction.
  `get` returns at most 200 links with a "more" flag and checks readability once per
  distinct far-end project (`read_grants`, `service.rs:151-171`). Project delete removes
  the links touching its items (step 1's note).
- Invariants (link visibility): in both directions, outgoing and incoming, `get` shows a
  link only when the caller can read its other end; counts never include hidden ends.
- Tests: a private project's item linked from a public one is invisible to a non-member
  (no key, no count), and a private item that `mentions` or `blocks` a public item does
  not appear as that public item's incoming link; history rows for link, unlink and an
  automatic mention; project delete leaves no link rows; a create or link racing
  `delete_project` waits on its project row lock and leaves no orphan (proves step 1's
  `FOR UPDATE`); unlisted pair refused; mention idempotent across two saves; mention
  of an unreadable item not stored; `duplicate` and `blocked` now accepted with links;
  purge sweep anonymises comment authors and link creators.
- Errata (2026-12-12, implementation): `create_item` locks its project `FOR NO KEY UPDATE`, not
  `FOR UPDATE`, so two creates whose bodies mention items of each other's projects cannot
  deadlock; `delete_project`'s `FOR UPDATE` still waits for it. Link writes, `set_fields` and
  `set_state` take their project `FOR KEY SHARE`, which that `FOR UPDATE` also waits for.
- Errata (2026-12-12, implementation): a comment that adds mentions bumps the item's version
  (history reason `mention`), as every link change does; the mentions of a body go in the
  history row of the write that saved it (create's row 1, the `set_fields` row), not a row of
  their own. `get_item` answers `ItemDetail` (the item, its comments and links, each list
  with its "more" flag). Linking a pair already linked is Invalid, not a no-op.
- Errata (2026-12-12, implementation): comment authors and link creators get no `_deleted`
  mark: the purge sweep sets them NULL, and NULL in an always-set column already means a
  deleted user; `on_behalf_of` keeps its mark as elsewhere.
- Errata (2026-12-12, lead decision): unlinking the `duplicates` link of an item already in
  `duplicate` leaves its state, and `blocked` counts only a `blocks` link from an item the
  caller reads; both are checked at the transition only.
- Errata (2026-12-12, lead accepted): project delete removes incoming links from other
  projects' items without a history row on those items, since writing one would lock their
  projects after this one and invert the lock order. History link entries store the far
  item's uuid, not its key.
- Errata (2026-12-12, lead decision): the purge sweep clearing comment authors and link
  creators does not bump the item's version or write a purge history row: comments and links
  are not item fields, and the version guards the item's own fields.
- Errata (2026-12-12, lead decision): re-saving an identical body is a no-op (nothing to
  change), so it does not bring back a mention removed by hand; the next save that changes the
  body does.
- Errata (2026-12-12, review fix): who reads a project's items is one SQL function,
  `tracker.project_readable`, used by every SQL call site (the link reads, the mentions, the
  `blocked` check); a test holds it to the same answers as `service::readable`.
- Errata (2026-12-12, review fix): `delete_project` locks the link rows it deletes in id order
  before deleting them, so two deletes of projects linked to each other cannot deadlock (no
  test: the interleaving is not reproducible cheaply).

### Step 5: list and search [core-implementer, opus]
- (a) `api/tracker/api`, `modules/tracker/src/{items,store,conformance}.rs`, a new
  `modules/tracker/src/query.rs` (filter parser), tests, conformance policy.
- (b) Agents and the portal need the work queue before claim (step 6) builds on it.
- (c) `list(project, query, fields, cursor, limit)` at `POST /tracker/projects/{id}/items/list`,
  `#[retry_safe]`. `query` tokens: `field:value` for state, type, priority, flag, area,
  owner, delegate, claimed_for, on_behalf_of (handles), model; `no:field` / `has:field`;
  `linked:KEY-n`; other words are text (tsvector + trigram, step 3's indexes); at most
  16 tokens, query ≤ 512 bytes, an unknown field Invalid with the allowed set, an unknown
  handle Invalid naming it.
  Values are bind parameters, never SQL text. `fields` selects the returned fields of an
  `ItemSummary` whose fields are `Option` and skipped when absent (key always); empty
  means a default set. Order newest first by `n`; cursor base64url of `{project_id}|{n}`
  (notifications' shape, `modules/notifications/src/service.rs:155`), ≤ 256 bytes; default
  50, max 100. The `decisions` and `my_claims` cursors carry their scope the same way.
- Invariants: `linked:` never matches through an end the caller cannot read; a cursor
  from another project or a malformed one is Invalid.
- Tests: each filter kind, `no:`/`has:`, text, `linked:` across a private project,
  field selection, pagination across a page boundary, the caps.
- Errata (2026-12-12, implementation): the op is `list_items` (wire `tracker.listItems`),
  since `list` is taken by `User::list`. The service and its SQL live in `item_list.rs`,
  `item_store::list` and `list_schema.rs` rather than `items.rs`/`store.rs`.
- Errata (2026-12-12, implementation): `claimed_for` joins `QUERY_FIELDS` and
  `PRESENCE_FIELDS` with its column in step 6, and `tracker.item_has` gains its case then.
- Errata (2026-12-12, implementation): repeated tokens are ANDed; `area:` takes an area id
  or name; `type`, `priority`, `flag` and `model` values are not checked against the
  vocabulary (an unknown one matches nothing); a token is a field only when its prefix is
  lowercase letters and underscores, else it is a word.
- Errata (2026-12-12, implementation): a limit over 100 is clamped as `User::list` does; a
  pending project is Unavailable; only the cursor's cap is checked before I/O, and it is
  decoded after the visibility check.

### Step 6: ready and the claim lease [core-implementer, opus]
- (a) `api/tracker/api`, `modules/tracker/src/{schema,items,store,conformance}.rs`, a new
  `modules/tracker/src/claims.rs`, tests, conformance policy.
- (b) Parallel agents need an atomic take before the CLI's `claim` (F1.4).
- (c) Item columns `claimed_by`, `claimed_for`, `claim_model`, `claim_token`
  (`gen_random_uuid()`), `claim_expires_at`. Ops: `ready(project, limit)` (state
  `open`, or `in-progress` with no active lease, i.e. no token or an expired one; by
  priority order then `n`); `claim(key, claimed_for, model, ttl_secs)` (`write`; TTL
  60-3600 s, default 900; one `UPDATE … WHERE state IN ('open','in-progress') AND
  (claim_token IS NULL OR claim_expires_at < now()) RETURNING`, exactly the `ready`
  set, any other state Invalid; sets `in-progress`, bumps `version`, history row)
  returning the token; `renew(key, token, ttl_secs)`
  (`WHERE claim_token = $token`, valid after expiry until a takeover, decision 3);
  `unclaim(key, token)` by the holder, or without token by `claimed_for` or a project
  `admin` (state back to `open`); `my_claims(cursor, limit)` across projects for
  `claimed_by` or `claimed_for` = caller: not in the roadmap list, it is how a
  `claimed_for` user finds the claims they may release and the source of F1.7's "My
  active agents" view. `set_state` leaving `in-progress` clears the claim columns.
  `ready` is per project; a cross-project `ready` (roadmap Not checked) is not in F1.2,
  since an agent works one project at a time. The roadmap's "renewed on activity/heartbeat"
  is the explicit `renew` only: an item write carries no token, so it cannot renew.
  `create` gains `claim_token`: when it names an active claim held by the caller, the
  new item gets `discovered-from` to the claimed item (source `discovered`); a token
  matching nothing active is Invalid; nothing is guessed.
- Invariants: two claims on one item, one wins and the other is Conflict; a takeover of an
  expired lease mints a new token and the old token's renew is Conflict; purge releases a
  purged user's claims and returns the items to `open` (decision 5).
- Tests: the sequential race (two claims), claim of a `done` item refused, `set_state` to
  `done` clears the claim, a non-member `claimed_for` refused, expiry then takeover, renew after expiry
  without takeover, release by `claimed_for` and by admin, foreign release refused,
  `discovered-from` with and without a token, purge release.
- Errata (2026-12-12, implementation): `claimed_for` has no `_deleted` mark, since the purge
  releases a purged user's claim rather than nulling the column alone (entries 14-17,
  `release-claim`); `renew` bumps no `version` and writes no history, so a heartbeat never
  makes a concurrent write stale; a claim's history row names `claimed_for` as its
  `on_behalf_of`; `ready` and `my_claims` answer `CLAIM_SUMMARY_FIELDS` and `ready`'s `next`
  is always empty. `create` with a `claim_token` locks the claimed item's project `FOR KEY
  SHARE` and the item `FOR SHARE` before `add_mentions` locks far projects; the token must
  name an unlapsed claim the caller holds. `unclaim` with a token needs `write` and the
  lease's token (else Conflict); without one it needs `claimed_for` or project `admin` (else
  Forbidden), and an item with no claim is Invalid. `my_claims` reads the caller's grants
  before it decodes the cursor; its cursor is `<caller>|<project>|<n>` and every cursor now
  splits on its last `|`, so a list cursor given to `my_claims` is malformed and no list test
  depended on the old split. `claimed_for` is also a list query and presence field.
- Errata (2026-12-12, review fix): a non-empty token (`create`'s `claim_token`, `renew`,
  `unclaim`) must be a canonical lowercase uuid, else Invalid before any I/O
  (`claims::check_token`); SQL takes it as `uuid` and compares `claim_token = p_token`, so
  `items_claim_token_idx` serves it. `tracker.lease_live(claim_token, claim_expires_at)` (STABLE)
  is the single liveness rule, used by `claim_item`, `create_item`'s token check and `ready`.
  The purge `release-claim` history names the previous `claimed_by`, `claimed_for` and
  `claim_model` (old value to null/empty), a purged user as JSON null. `claim` is deliberately
  not `#[retry_safe]`: a lost answer loses the token until the lease lapses or `claimed_for` or
  an admin releases it.

### Step 7: decision records [core-implementer, opus]
- Dispatch split (lead, 2026-12-12): part 1 = the `decisions` table, its purge entries,
  `record_decision` and the `set_state` gate with tests; part 2 = the `decisions` list op,
  `get` listing them, conformance rows and probes, errata. One agent per part.
- (a) `api/tracker/api`, `modules/tracker/src/{schema,items,store,conformance}.rs`, a new
  `modules/tracker/src/decisions.rs`, tests, conformance policy.
- (b) Needs step 2's state rules; one mechanism after them, as the roadmap split it.
- (c) `decisions` (id, project, item, recorded by = actor, on_behalf_of, model, decided by
  = a handle holding a role on the project, decided at, `what` ≤ 4096, `quote` ≤ 4096).
  `record_decision(key, decided_by, what, quote, …)` needs `write`. `set_state`
  leaving `needs-decision` now requires a decision in the same call and writes the record
  in its transaction (`decide` on the actor stays the gate). `get` lists the item's
  decisions; `decisions(project, query, cursor, limit)` lists them by project with
  `item:`, `decided_by:` filters, same cursor rules. A separate list op instead of
  roadmap step 4's list: the answer type differs.
- Tests: a `write`-only caller records but cannot close; closing without a decision
  Invalid; a non-member `decided_by` Invalid; the record and the state change land
  together or not at all; purge anonymises recorder and decider.
- Errata (2026-12-12, part 1): an empty `decided_by` is the caller. `record_decision` bumps no
  `version` and writes no history; the history entry of a closing `set_state` carries
  `"decision": [null, <id>]`. Codes: `DECISION_NEEDED` (leaving `needs-decision` without `what`),
  `DECISION_UNUSED` (`what` with any other move), `DECISION_PARTS` (`decided_by` or `quote` without
  `what`), all Invalid.
- Errata (2026-12-12, part 2): a decision carries `n` (`bigint` identity, in `ADDED_COLUMNS`), which
  orders both reads; the indexes are `(project_id, n)` and `(item_id, n)`, not `decided_at`.
  `decisions(project, query, cursor, limit)` answers `DecisionPage` newest first; its query takes only
  `item:KEY-n` and `decided_by:handle` and every token must hold (two `item:` tokens match nothing);
  any other token is `UNKNOWN_TOKEN`, a key of another project `FOREIGN_ITEM`, an unknown handle
  Invalid naming it. An unreadable project is NotFound and a pending one Unavailable, as at
  `list_items`. Its cursor scope is `<project>|decisions`: a `list_items` cursor is malformed, one of
  another project's decisions `FOREIGN_CURSOR`. `ItemDetail` gains `decisions` (the newest
  `MAX_SHOWN`, oldest first) and `more_decisions`. `query::page_limit` is now the one limit rule of
  `list_items`, `my_claims` and `decisions`.
- Errata (2026-12-12, review-fix round 1): both decision writers (`record_decision`, and `set_state`
  when it carries a decision) hold the project row FOR NO KEY UPDATE, through
  `tracker.lock_item_write`'s `p_numbers` variant, so a project's decision `n` order is its commit order
  and a reader paging by `n` never misses a lower `n` committed later. Decisions and item creates in one
  project serialise; comments, links, claims and moves without a decision keep FOR KEY SHARE.

### Step 8: public reads [core-implementer, opus]
- Dispatch split (lead, 2026-12-12): part 1 = `public_projects` and `public_project`;
  part 2 = `public_item` and `public_items`; each with its tests and conformance rows.
- (a) `api/tracker/api`, `modules/tracker/src/{service,items,lib,conformance}.rs`, tests,
  conformance policy. No loadgen change (its test checks only the ops loadgen calls,
  `tools/loadgen/src/mix_tests.rs:26-35`); no gateway change (routes come through
  `__describe`, `cmd/gateway-svc/src/addrs.rs:253-255`).
- (b) F1.7 anonymous browsing needs it; it reuses every read above.
- (c) `auth = "none"` ops with no `Identity`: `public_projects(cursor, limit)`,
  `public_project(project)`, `public_item(key)`, `public_items(project, query, fields,
  cursor, limit)`, reading through the same functions with an anonymous caller for whom
  `readable = granted && public`.
- Invariants: a private project or its items is NotFound; a link from a public item to a
  private one shows nothing of the far end; `linked:` behaves the same.
- Tests: private project NotFound on all four; the public→private link hidden; a pending
  project is not listed.
- Errata (2026-12-12, part 1): `public_projects` and `public_project` (paths
  `/tracker/public/projects/list` and `/tracker/public/projects/{id}/get`) answer the identified
  `ProjectPage` and `Project` with `actions` empty, the anonymous caller holding no action, so no
  public subset type. The anonymous caller is `None` in `Projects::visible_to` and the shared page
  and get bodies; it holds no action and no read grant without asking authz, so a public read
  answers while authz is down.
- Errata (2026-12-12, part 2): `public_item` and `public_items` (paths
  `/tracker/public/items/{key}/get` and `/tracker/public/projects/{id}/items/list`) sit on
  `Items` and answer the identified `ItemDetail` and `ItemPage` (no caller-specific field
  exists in either). `None` runs `item_get`, `item_list` and `readable_item_to`, and
  `read_scope_to(None)` is the empty `Scope` (`p_all` false, `p_readable` empty), so the far end of
  a link and `linked:` are kept to granted public projects by `tracker.project_readable` with no new
  query. The handles still come from the accounts directory, so a public item read is Unavailable
  while the directory is down.

### Step 9: purge sweep review pass and docs [core-implementer, sonnet]
- (a) `modules/tracker/src/{schema,purge}.rs` tests only, `docs/reference` tracker entry
  if one exists (not checked), `docs/todo/tracker.md`.
- (b) Steps 1-7 each added their sweep entry; one test now proves the whole list.
- (c) One test plants a user in every user column of every table, sweeps, and checks each
  column was cleared or anonymised as its entry says, and that a second sweep changes
  nothing; the user also planted in history `jsonb` keys, and in more rows than `PER_FIRE`;
  a test that fails when a user column has no sweep entry (read the column list
  from `information_schema` filtered by name or a marker comment, the implementer picks).

### Step 10: tracker mockups [mockup-implementer, sonnet]
- (a) `UILayout/portal/tracker-*.html`, `UILayout/portal/README.md` (Screens rows, Fake data).
- (b) The owner sees and restyles them before F1.7; can run in parallel with steps 2-9
  once step 1's contracts landed (it edits no Rust and runs no cargo).
- (c) Static pages from `../design-system`, existing Lore portal look, only what F1.1 and
  F1.2 serve: projects list (`tracker-projects.html`, with New project); new project
  (`tracker-project-new.html`); item list with the filter box, field chips and cursor
  paging (`tracker-items.html`); item detail with fields, state, owner, delegate,
  provenance (`model`, on behalf of), claim box, decisions, history, links grouped by
  kind, comments and the edit/state/decide forms showing `expected_version` Conflict text
  (`tracker-item.html`); new item with the DuplicatesFound state and the "distinct because"
  field (`tracker-item-new.html`); my active agents (`tracker-my-agents.html`, model,
  lease expiry, release); project settings: members, areas with archive, visibility,
  danger zone (`tracker-project-settings.html`); signed-out public views
  (`tracker-items-anon.html`). Fake data: projects `ASH` (public) and `TOOLS`
  (private) in tenant emberline-prod, user Aiko Tanaka, agents shown by model.
- F1.7 step 1 then updates these pages instead of drawing new ones.

### Step 11: goldens and one verification [main session] — dropped by the owner 2026-12-11
- Owner 2026-12-11: no bless and no `verifyctl` in F1.2 ("odpusc"); the goldens stay red for
  tracker until a later plan blesses them.
- Was: bless the goldens once (public-api for `api/tracker`, contracts, conformance
  `input-fields.golden.tsv`, topiccheck if it moved),
  then `verifyctl` once with `weles/fleet.split.toml` under safe-verification.

## Review

core-reviewer (opus) after each code step commit (that commit plus the cumulative diff);
proof-auditor with step 9 (a gate over the sweep list); architecture-review once after
step 8 (new traits and public ops). No review for step 10 beyond the owner's look.

## Owner questions

All decided 2026-12-11:
1. Step 11 dropped ("odpusc"): no goldens bless and no `verifyctl` in F1.2.
2. The step 4 link pairs stand; a pair found missing later is added to the code list in
   `api/tracker/api` (no schema change: the links table stores kinds as text).
3. A hand-removed automatic `mentions` link comes back on the next save ("zostaw").
4. No demoseed coverage of tracker ops in F1.2 ("tak").

## Not checked

- Whether an `Option`-field `ItemSummary` with `skip_serializing_if` passes the
  contract describe and conformance tools unchanged.
- The membership check for `on_behalf_of` and `decided_by` costs one authz holder
  lookup per write; no measurement.
