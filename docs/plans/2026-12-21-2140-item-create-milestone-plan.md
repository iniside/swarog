# Create an item on a milestone in one step
Version: 1

Priority: next
Area: tracker

## Context

Owner, 2026-12-21, after 62 Shop items each needed `create` and then `set-fields --milestone`: "czy da sie jakos poprawic ten
tracker-cli zeby uniknac takich niepowodzen"; on filing the four improvements: "ok to mozna zrobic"; on planning this one
(SWG-635): "ok zbadaj".

Outcome: `tracker create ... --milestone <title|id>` creates the item on that milestone, or creates nothing. The item is on it
from version 1; there is no moment, and no failure, that leaves it on none.

Excluded: `tracker import` (SWG-636), the duplicate check (SWG-637), a milestone picker on the portal's new-issue form (it has
none today; it can use the new field later), changing `setItemMilestone`, a milestone named by title in the contract.

### What exists

- `tracker.create_item` (`modules/tracker/src/item_schema.rs:206`) is one transaction: users, the project row `FOR NO KEY
  UPDATE`, vocabulary, the claimed item, the duplicate check, then the item, its links and history row 1. It knows no milestone.
- `tracker.set_item_milestone` (`milestone_schema.rs:90`) is the writer of an item's milestone link; the merge moves an existing
  link. It needs the item's version and bumps it, so it cannot be part of a create.
- `createMilestone` already takes an optional `roadmap: Option<String>` (id only, a missing key on the wire is none). That is the
  shape to copy.
- The CLI resolves a milestone title for `set-fields` (`tools/tracker-cli/src/milestones.rs:33`, `row` for its state).
- History already renders a `milestone` change in any row, row 1 included (`history_store.rs:343`).

### Overlap: plan-milestone-header (waiting for approval)

That plan puts the step tasks a **plan file sync** creates on a milestone. It touches `syncDocument` and `editPlan`, needs a new
column on the live host and does not touch `createItem`, so it does not cover this. Both need one shared SQL function that writes
the milestone link. This plan adds it (D4), so that plan's step 2b shrinks to the by-title lookup and lock, and is corrected
before its approval; the merge keeps its own `UPDATE`, which moves an existing row (`dedupe_schema.rs:282`). This plan goes first: it is smaller and needs no data migration.

## Decisions

- **D1 Contract.** `Items::create_item` gains a last argument `milestone: Option<String>`: the canonical lowercase uuid of a
  milestone of the project. None, or a missing key on the wire, is no milestone, so older clients and the portal keep working.
- **D2 Refusals, with nothing written.** Malformed or empty: Invalid before any I/O (`MALFORMED_MILESTONE`). Not a milestone of
  the project: NotFound (`UNKNOWN_MILESTONE`). Closed: Invalid (`MILESTONE_CLOSED`). The same answers as `setItemMilestone`.
  They come before the duplicate check, as an unknown area does.
- **D3 Lock order.** The milestone row is taken `FOR SHARE` right after the project row and before the claimed item, the order
  every milestone writer follows (users, project, milestone, items), and its state is read under that lock. So a concurrent
  close or delete either finishes first and the create is refused, or waits and sees the new item.
- **D4 One writer of the link row.** A SQL function in `milestone_schema.rs` inserts an item's milestone link with a given source
  and answers its `milestone_ref`. `set_item_milestone` and `create_item` both call it, with source `manual`.
- **D5 What a create records.** History row 1 carries `"milestone": [null, ref]`; the version stays 1; the `Item` answered names
  the milestone. No separate `set-milestone` entry.
- **D6 No data migration.** The link table already holds these rows. Only functions change: the new argument makes a new
  `create_item` signature, so the old one is dropped with `DROP FUNCTION IF EXISTS`, as `create_milestone` did.
- **D7 CLI.** `create --milestone <title|id>` uses the resolver of `set-fields`: a title ignoring case, a usage error naming the
  known titles, a closed one refused before the call. Without the flag the field is sent as null and no lookup is made. The
  output names the milestone. When the answered item is not on the asked milestone (a server older than the CLI ignores the
  field), the command exits non-zero with the created key and the `set-fields` command that finishes the job.

## Steps

### Step 1 (SWG-655): createItem takes a milestone, and the CLI sends it [core-implementer, opus, medium]

One merge request: `api/tracker` (D1 and the docs that name the writers of a milestone link), `modules/tracker` (D2 to D6), the
conformance policy entry with the other `createItem` rows (`tools/conformance/src/policy.rs`), `tools/tracker-cli` (D7; new tests go to a new file,
`items_tests.rs` is at 975 lines), `docs/reference/tracker-cli.md` and `.claude/rules/modules/tracker.md`. Texts that say only
`setItemMilestone` and the merge write the link become false and change with it: `modules/tracker/src/links.rs` (module doc and
`MILESTONE_LINK`), its copy in `portal/src/fake_gateway/tracker_ops.rs`, and the `kind` rationales of `tracker.link` and
`tracker.unlink` in `policy.rs`. The description closes SWG-635.

Tests:

- An item created on a milestone is on it at version 1, with one `manual` link, `milestone` in history row 1 and in the answer,
  and is counted by `listMilestones`.
- An unknown, a foreign project's, a closed and a malformed milestone each answer D2 and write no item and use no item number.
- Similar titles with a milestone answer the candidates and write nothing; with `distinct_because` the item is on the milestone.
- A request without the key creates as before.
- While another transaction holds the milestone `FOR UPDATE`, a create with a claim token waits holding no lock on the claimed
  item; when that transaction closes or deletes the milestone, the create is refused with nothing written.
- The raw SQL calls of `tracker.create_item` in `links_tests.rs` and `duplicates_tests.rs` take the new argument.
- The old `create_item` signature is gone after `migrate` over a database that had it.
- `set_item_milestone` and merge tests pass unchanged.
- CLI: title in another case, id, unknown, closed, no flag means no lookup, and the answer without the milestone.
- The run in `cmd/server/tests/tracker_cli.rs` creates an item with `--milestone`; `tracker_milestone_checks.rs` in splitproof
  creates one through gateway-svc and finds it on the milestone.

Done when `verifyctl test` is green for `tracker`, `tracker-cli`, `portal` and `apikeysctl`, `archcheck` is clean, and
`conformance` is green except its input golden, which is blessed in step 2.

### Step 2 (SWG-656): Deploy, live test, gates [main, opus, medium]

Redeploy the host with its profile (server first, then rebuild the local `tracker`); no migration to run. The owner creates one
real item with `--milestone`. After that, once: bless the public-api, contract and conformance goldens after reading their diff,
then `conformancecheck` and one `verifyctl --fast`.

The goldens on `master` do not hold the roadmap ops yet; their bless is SWG-569 of the tracker-roadmaps plan. If it has landed,
this diff is one added argument. If not, one bless covers both plans, and every other line of the diff must be a roadmap line of
that plan.

Done when the owner's item shows its milestone and the run is green.
