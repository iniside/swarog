# Tracker F1.12: commit provenance

Status: done (approved 2026-12-13, owner: "zaczynaj"; landed 2026-12-13)

Review 2026-12-13 (core-reviewer, REVISE, 21 items) is folded in.

## Context

Roadmap F1.12 (`docs/plans/2026-12-10-1436-agent-tracker-roadmap-plan.md`): the tracker keeps, per commit, who
pushed it, which model and agent type wrote it, which task it belongs to and which session made it. Owner,
2026-12-13: "bez jaj, jak ty chcesz zrobic trakcer bez tych informacji ?" (F1.12 before F1.10), and "tu chodzi o
to, zeby agent mogl podpisac model per commity, i zeby te informacje per commit byly w bazie danych".

Excluded: plans as documents, `part-of` links and the `tracker plan` commands (F3); portal views (F1.10); the
split proof, goldens, the public-api re-bless and verifyctl (roadmap decision F: once after F1.11); a backfill
of commits pushed before this lands; any change to accounts; Task and Agent trailers in this repo's git hooks
(swarog moves to Lore in F1.6).

### What exists (research 2026-12-13, verified)

- **Push events.** `BranchPushed` and `BranchCreated` (`api/lore/events/src/lib.rs:36, 87`) carry
  `revisions: Vec<PushedRevision>`; `PushedRevision { signature, message }` (`:75`); a new field must be
  `#[serde(default)]` or `Option` (`:33`). `MAX_PUSHED_REVISIONS` 50 (`:66`), `MAX_MESSAGE_BYTES` 1024 (`:69`).
- **Metadata.** `modules/lore/src/metadata.rs` decodes only `message` from the revision metadata blob
  (`fn message`, first entry under a key wins, little-endian). The blob also holds `timestamp` (u64),
  `created-by` and `committed-by` (`G:/References/lore/lore-revision/src/metadata.rs:103-121`; the client
  stamps `committed-by`, `commit.rs:8087`). `LoreClient::revision_messages` (`modules/lore/src/client.rs:342`)
  calls it at `:358`; `LoreReads::revision_messages` has a test fake.
- **Cut.** `reconcile.rs:345` `cut` keeps the start of a message, so a long body loses its trailers. `walk`
  (`:283-342`) builds each `PushedRevision`.
- **pushed_by** is loreserver's push hint, trusted (`modules/lore/src/streams.rs:224`).
- **Commit links.** `modules/tracker/src/commit_links.rs`: handlers `:45-78`, `link_tx` `:345`, which passes
  the bare signature as the link value (`:360, 364`) to `tracker.add_ref_links` (`link_schema.rs:93`).
  `tracker.links.to_id` is 1-128 bytes (`link_schema.rs:30`) and holds no repository, so a signature does not
  name its repository.
- **Schema guards.** `schema.rs:182-208`: `ADDED_COLUMNS` (16), `ADDED_CHECK_VALUES`, `ADDED_KEY_COLUMNS`,
  enforced by `refuse_stale_tables` (`:213`). Vocabulary seed `VOCABULARY_SEED_DDL` (`:158-179`), types
  feature..content, insert-if-absent.
- **Items API.** `api/tracker/api/src/items.rs`: `MAX_MODEL_BYTES` 64 (`:43`), `LINK_KINDS`,
  `OBJECT_KINDS`, trait `Items` (`:399`), `my_claims` (`:678-680`) the paging pattern.
- **CLI.** `tools/tracker-cli/src/lore.rs:82` `lore` passes the words after `--` verbatim; `args.rs:7` already
  has `--model` and `--item`.
- **Accounts.** `accounts.agents (agent_id, parent_id)` (`modules/accounts/src/lib.rs:243`); no model or agent
  type is stored, and none will be (owner: different tasks use different models).

### Overlap

- `item_history`, comments and links already carry `model` per write (`link_schema.rs:19, 36`); this plan adds
  the same per commit. Nothing stores commit metadata today.
- `mentioned` (`links.rs:39`) parses keys in a message; the trailer parser reads only the last paragraph and does
  not replace it.

## Owner decisions (2026-12-13)

1. Model and agent type are declared per commit in trailers, not stored per account. No accounts change, no new
   event, no agents projection.
2. Trailers: model from `Co-Authored-By` (or `Model:`), agent type `Agent:`, task `Task:` (an item key),
   `Kind:`, session `Claude-Session:`. Stored as declared; nothing checks them against the account.
3. Lore adds `timestamp`, `committed_by` and `created_by` per revision from the metadata blob it already
   fetches; the cut keeps the final trailer paragraph. Tracker parses the trailers; the event carries the message.
4. `tracker.commits` is keyed on (repository, signature) and written in the same transaction as the links,
   `ON CONFLICT DO NOTHING`.
5. The `lore-revision` link value names its repository. Local `DROP SCHEMA tracker CASCADE`; Hetzner has no
   tracker yet.
6. Read op `tracker.commits` with filters and paging; CLI `tracker commits`.
7. `tracker lore --` adds `Task:`, `Agent:` and the model to a commit and refuses one with no `Task:` or an
   unknown key.
8. New item type `task`; each task is its own item. Plans stay md files until F3; then a step heading carries the
   task key and `part-of` ties a task to one plan.

## Invariants

- A commit row is written only for a repository linked to a project (`projects.repository`), in the delivery
  transaction; a redelivery or a rewind writes nothing new.
- Trailer values, `committed_by` and `created_by` are declared, never trusted for authz; `pushed_by` is the only
  verified actor.
- Reading commits needs read on the project, as reading its items; a project the caller cannot read is NotFound.
- Every new field of `PushedRevision` is `#[serde(default)]`; an old event decodes.
- A deleted user is cleared from `commits.pushed_by` by the purge sweep, as from `links.created_by`.

## Steps

### Step 1: Lore decodes commit metadata and keeps trailers [core-implementer, opus]

(a) `modules/lore/src/metadata.rs`: `fn message` becomes `fn decode(blob) -> Result<Option<Meta>, Error>` with
`Meta { message, timestamp, created_by, committed_by }` (all `Option`), first entry per key wins. Only a header or structure error, or a bad `message`, fails `decode`; a wrong type on
`timestamp`, `created-by` or `committed-by` (`created-by` is caller-set, reference `metadata.rs:105-107`) leaves
that field `None` with a warn. `client.rs:342` `revision_messages` becomes
`revision_metadata` answering `Vec<Option<Meta>>`, the `LoreReads` method and its fake too.
`api/lore/events/src/lib.rs:75` `PushedRevision` gains `#[serde(default)]` `committed_at: Option<i64>`
(microseconds since the epoch: the blob holds milliseconds, `lore-revision/src/util/time.rs:8-9`, times 1000), `committed_by: Option<String>` and
`created_by: Option<String>` (as Lore stores them; the doc comment says both are stamped by the Lore client,
`commit.rs:8083-8087`, so they are declared, never verified, and whether `committed_by` is a swarog user id).
`walk` (`reconcile.rs:329-337`) sets `truncated` only when a stored blob's metadata is `None`; a blob with no
`message` is not truncated, and each `PushedRevision` gains `#[serde(default)] metadata_read: bool` (true when the
blob was read, or the metadata hash is zero). `reconcile.rs:345` `cut`: a message over
`MAX_MESSAGE_BYTES` keeps its last paragraph (text after the last blank line, trailing whitespace trimmed first) when it is at most half the cap,
and cuts the body before it on a char boundary; otherwise as today. (b) First: the tracker reads these fields.
(c) Tests in `modules/lore`: decode of all four keys, a missing key, a wrong type; `cut` keeps a trailer paragraph
of a 3 KiB message, a message with no blank line cuts as today, trailing blank lines, a multi-byte boundary; a wrong-typed
`created-by` keeps the message; a blob without `message` is not truncated; the event back-compat test
(an old JSON with no new keys decodes) and a sample with them. `cargo test -p lore -p loreevents` plus every crate
that builds `PushedRevision` (`git grep -n "PushedRevision {"`). (d) core-implementer, opus, effort medium.

### Step 2: task type and repository-qualified revision links [core-implementer, opus]

(a) `schema.rs:159`: type `task` ("A unit of planned work; a plan step.", position 9). The `lore-revision` link
value becomes `<repository>:<signature>` (32 lowercase hex, a colon, 64 lowercase hex; `Signature = [u8; 32]`,
`modules/lore/src/ancestry.rs:50`; 97 bytes): only `commit_links::link_tx` (`:360`) builds it and checks its length;
`usable` (`:143-145`), `ref_links_tx`, `add_ref_links`, `closing_refs` and `review_links.rs:113` stay as they are.
`check_link` (`links.rs:95-112`, link and unlink) refuses another shape for `lore-revision` (Invalid), and
`tracker.links` gains CHECK `links_lore_revision_check` (`to_kind <> 'lore-revision' OR to_id ~ '^[0-9a-f]{32}:[0-9a-f]{64}$'`);
`refuse_stale_tables` refuses a `links` table without that constraint (a new `ADDED_CONSTRAINTS` list, as
`ADDED_KEY_COLUMNS`), so an old table fails `migrate` and needs `DROP SCHEMA tracker CASCADE`. The close
intents keep their bare-signature `source_ref` (`commit_links.rs:259`): their table has its own repository column,
so one revision has two spellings, on purpose (say so in the `close_schema.rs` header). (b) Before step 3, which joins commits to links. (c) Tests:
the seed has `task`; a pushed revision links as `repo:sig`; a manual `lore-revision` link or unlink with a bare signature
is Invalid; existing tests updated: `links_tests.rs:626-638` (`"rev1"`/`"rev2"` become `repo:sig`, `"rev2"` still fails
`links_source_check`) and the `link()` helper at `commit_links_tests.rs:107-108`; the guard refuses a table without the constraint (in `schema_tests.rs`). `cargo test -p tracker -p
trackerapi`. (d) core-implementer, opus, effort medium.

### Step 3: trailer parser [core-implementer, sonnet]

(a) New `modules/tracker/src/trailers.rs`: `parse(message) -> Provenance { subject, model, agent_type, task,
kind, session, plan, step, trailers }`. Subject: the first line. Trailers: the last paragraph when it is a
trailer block, kept in order as `(key, value)`, else none; the trailer grammar is the hook's TRAILER_LINE/trailer_block in
`.claude/hooks/commit_format.py` (continuations included), copied with a citation.
Model: `Model:` if present, else the name in the first `Co-Authored-By:` (text before ` <`); agent type
`Agent:`, task `Task:` (a key as `items::parse_key` reads it, else none), `Kind:`, session `Claude-Session:`.
Plan and step (text) from a subject ending `(<slug> step <id>)`, with the hook's grammar (`STEP_ID`,
`.claude/hooks/commit_format.py:16-18`: `7a`, `1.2`, `A`, `steps 3-4`); they are derived from the subject, not
trailers, and stay until F3.
Each value is cut to its column cap (model `MAX_MODEL_BYTES`, others 256 bytes) on a char boundary. (b) Pure, so
step 4 only stores. (c) Unit tests: a swarog-style commit, no trailers, a body paragraph that looks half like
trailers, `Model:` over `Co-Authored-By`, a bad `Task:`, the subject suffix with a step, `7a` and a range, a
multi-byte cut. `cargo test -p tracker trailers`. (d) core-implementer, sonnet, effort medium.

### Step 4: tracker.commits written with the links [core-implementer, opus]

(a) New `modules/tracker/src/commit_schema.rs`: `tracker.commits (project_id uuid NOT NULL REFERENCES
tracker.projects ON DELETE CASCADE, repository text, signature text, branch text, pushed_by uuid, committed_by
text, created_by text, committed_at timestamptz, subject text, model text, agent_type text, session text, kind
text, task_key text, task_item uuid REFERENCES tracker.items ON DELETE SET NULL, plan text, step text, trailers
jsonb NOT NULL, metadata_read boolean NOT NULL, ref text GENERATED ALWAYS AS (repository || ':' || signature) STORED,
seen_at timestamptz NOT NULL DEFAULT now(), seq bigint GENERATED ALWAYS AS IDENTITY, PRIMARY KEY (repository, signature))`
with byte CHECKs matching step 3's caps and indexes for the step 5 filters (in `schema.rs`: `(project_id, seq DESC)`, model, agent_type, task_item, pushed_by,
`ref`); added to `migrate`'s `.sql(...)` chain (`schema.rs:287-288`, after links and close). All trailer-sourced columns are declared values (column
comment). `commit_links.rs`: a `commits_tx` next to `link_tx`, called by both handlers in the same
transaction, taking, in this order: `tracker.lock_users(ARRAY[pushed_by])` (a purged pusher is stored NULL,
`purge_schema.rs:15-17`, as `link_schema.rs:113-118`), the project `WHERE repository = $1 FOR KEY SHARE` (also its id),
the resolved `task_item` rows `FOR KEY SHARE`, then the insert of one row per usable revision, oldest first (the
event lists them newest first), so a newer commit gets a higher `seq` (one push shares one `seen_at`, so `seen_at`
cannot order a page); a conflicting row keeps its `seq`. `ON CONFLICT
DO UPDATE` only where the stored row has `metadata_read` false and the new one true (fills a row whose read failed);
else nothing, so `branch` is the first branch seen. The lock order goes in the `commit_schema.rs` header and the
`link_schema.rs:8-10` text. `task_item` resolved from `task_key` in that project.
`purge_schema.rs`: entry `(21, 'commits', 'pushed_by', 'clear-row')` in `purge_entries`, as `links.created_by`
(`:35-36`); `purge_columns_tests.rs:12` `NOT_A_USER` gains `task_item`, and its plant-every-entry test plants
`commits` rows.
`lib.rs` header names the table. (b) After the parser and the link value. (c) Tests in `commit_links_tests.rs`:
a push writes rows with parsed fields and the Lore metadata; a redelivery adds none; a second branch keeps the
first; an unlinked repository writes none; `Task:` naming an item of another project leaves `task_item` NULL;
a push by a tombstoned user stores `pushed_by` NULL; a row first written with `metadata_read` false is filled
by a later delivery; the purge clears `pushed_by`. `cargo test -p tracker`.
(d) core-implementer, opus, effort medium.

### Step 5a: read op tracker.commits [core-implementer, opus]

(a) `api/tracker/api/src/items.rs`: method `commits` on `Items` (no new trait, so no new rpc wiring;
`POST /tracker/commits`, `auth = "user"`, `#[retry_safe]`) taking `project` (key prefix or id, required), filters
`pushed_by` (a user id), `model`, `agent_type`, `kind`, `task` (an item key: `task_item`), `item` (an item key:
commits its `implemented-by` links name, joined `links.to_id = commits.ref`), `repository`, and `cursor`/`limit`
as `my_claims`; newest first by `seq DESC`, the cursor carrying (project id, `seq`) and the keyset `seq < cursor`. `CommitSummary` carries every column but `project_id` and `ref`. Read
needs project read, as `list_items`; the impl in `modules/tracker/src/commits.rs`. Registration sites:
`modules/apikeys/src/lib.rs:134` (dev seed policy), `scripts/lib/tracker.sh:12, 17`, `tools/apikeysctl/src/tests.rs:291`
(and the reviewer deny list at `:300` stays without it, reviewers may read), `opscatalog/src/generated.rs`
regenerated with `cargo run -p opscatalog-gen` (checked by `tools/opscatalog-gen/src/tests.rs`), and one
`tools/conformance/src/policy.rs` entry per string input (project, pushed_by, model, agent_type, kind, task, item,
repository, cursor), each Validated one with a `conformance_*` probe in `modules/tracker/src/conformance.rs`
(`input_inventory.rs:652`). (b) After the table. (c) Service tests per filter, paging, NotFound for an unreadable
project. `cargo test -p tracker -p trackerapi -p apikeys -p apikeysctl -p opscatalog-gen -p conformancecheck`.
(d) core-implementer, opus, effort medium.

### Step 5b: CLI tracker commits [core-implementer, sonnet]

(a) `tools/tracker-cli/src/commits.rs` and `routes.rs:37`: `tracker commits --project P [--model M] [--agent A]
[--kind K] [--task KEY] [--item KEY] [--by USER] [--limit N] [--cursor C] [--json]`, a table by default;
`agent` and `task` added to `VALUE_FLAGS` (`args.rs:7`; `by` is there). (b) After 5a. (c) CLI tests with the
existing http fake. `cargo test -p tracker-cli`. (d) core-implementer, sonnet, effort medium.

### Step 6: tracker lore -- signs commits [core-implementer, sonnet]

(a) `tools/tracker-cli/src/lore.rs`: when the Lore words are `commit <message>`, `revision commit <message>` or
`revision amend <message>` (positional; `G:/References/lore/lore-client/src/cli/cli.rs:353`, `commands/revision.rs:166-168,
184-186, 459, 462`; found as the first positional after the command, skipping its value flags with their counts:
`--link`, `--layer`, two-value `--link-message`, `--layer-message`), the message gains a trailer paragraph, or lines in its
existing one: `Task: KEY` (`--task`, else the profile's one claimed item from `my_claims`; none or several
claims without `--task` is a usage error), `Agent: <type>` (`--agent`, else omitted) and `Model: <model>` (`--model`, else omitted, and
omitted when the message already has `Co-Authored-By` or `Model:`); the profile stays as it is (`config.rs:61-82`),
since the model changes per task. Merge, merge-into, cherry-pick, revert and the per-link and per-layer messages
pass through unsigned (`branch.rs:171, 267-268`, `revision.rs:311, 390`): a known limit in `docs/todo/tracker.md`. A key the tracker does not answer (`items` get NotFound) is
refused before Lore runs; a message already holding `Task:` is checked, not doubled. Flags before `--`;
`args.only` widened. Other Lore commands pass through verbatim as today. (b) After the op, so a commit made through
the CLI lands with its fields. (c) `lore_tests.rs` with the runner fake: trailers added, an existing paragraph
extended, amend signed, `--link-message` values skipped, no claim refused, unknown key refused, a non-commit command untouched. `cargo test -p tracker-cli`.
(d) core-implementer, sonnet, effort medium.

### Step 7: docs [docs-writer, sonnet]

(a) `docs/reference/tracker-cli.md` (trailers, the `repo:sig` form for `tracker link`, `tracker commits`, `tracker lore --` signing),
`docs/reference/lore.md` (the new revision fields, the cut), `.claude/rules/domain-modules.md` tracker and lore
bullets, the `modules/tracker/src/lib.rs` header, roadmap F1.12 marked done with the decisions above and the F3
note (task key in step headings, `part-of` one plan, `addresses` many-to-many), `docs/todo/tracker.md` known limits:
unsigned merge/cherry-pick/revert messages, and a repository relinked to another project keeps commits already
seen under the first one (the key is (repository, signature)). (b) Last. (c) Prose only; `git grep` that every named path exists. (d) docs-writer, sonnet, effort medium.

After step 7: local `DROP SCHEMA tracker CASCADE` before the next local fleet; goldens stay for F1.11.
