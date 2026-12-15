# Tracker items get priority, area, owner and delegate

Status: done
Version: 2

## Context

Owner, 2026-12-15, on the SWG issue list: "tu sa jakies puste kolumny. Priorty, flags, area, delegate, owner. wydaje
mi sie ze powwinny byc czyms wypelnione bo teraz to wwyglda jak placeholder", then "ok zrob issue i zaplanuj". Issue:
SWG-35. Outcome: the plan steps and issues the agents create carry an owner, a priority and an area, an agent's claim
names the agent as delegate, and an empty cell reads as empty, not as a placeholder. Flags stay optional (empty is
normal). Excluded: column hiding, a vocabulary CLI, per-step priority or area lines, new columns or tables.

### What exists (research 2026-12-15)

- **Sync.** `tools/tracker-cli/src/plan.rs:1-55,90` parses only `Status:` and `Version:`; `doc.rs:66-91` sends
  slug, type, status, title, body and steps (`DocStep {id,key,title,start,end}`, `api/tracker/api/src/documents.rs:25-31`)
  to `tracker.syncDocument` (`api/tracker/api/src/items.rs:640`, `modules/tracker/src/documents.rs:23-34,134`). The SQL
  function `tracker.sync_document` (`modules/tracker/src/document_store.rs:31`) inserts a new step task with title,
  body, type, creator, on-behalf-of and model only (`:167-168`); a re-sync updates title and body only (`:187-195`).
  Owner, priority and area therefore stay NULL on every plan step; values set by hand survive a re-sync.
- **Owner.** `items.rs:258-271` (create): `--owner`, else on-behalf-of, else the creator. Owner cannot be cleared
  (`item_write_schema.rs:49-53`) and moves to on-behalf-of on `needs-decision` (`:154-156`). Handles must hold a
  project action (`named_member`, `items.rs:197-211`).
- **Priority, flags, area.** Global vocabulary seeded `now`, `next`, `later` (priorities) and `security`,
  `unconfirmed` (flags) (`schema.rs:183-191`), edited on the operator page (`admin.rs`). Areas are per project
  (`areas.rs`, added by a project admin; portal Settings already adds, renames and archives them,
  `portal/src/tracker_settings_pages.rs:684-790`). `check_vocabulary` (`item_schema.rs:138-172`) validates a priority,
  flags and an area of the same project; the wire area is a uuid (`items.rs:114`) and the CLI passes `--area` raw
  (`tools/tracker-cli/src/args.rs:8`, `items.rs:102,280`).
- **Claim.** `claim_schema.rs:39-45` writes `claimed_by`, `claimed_for`, `claim_model`, never delegate; leaving
  `in-progress` clears the claim columns (`item_write_schema.rs:158-160`). The Lore flow claims at
  `.agents/skills/lore-merge-request/SKILL.md:30`.
- **Portal.** `portal/src/templates/tracker-items.html:44-51` prints a bare `—` for an empty priority, area, owner and
  delegate and `<span class="dim">—</span>` for flags; the mockup `UILayout/portal/tracker-items.html:95-105` dims
  every empty cell. Detail fields table `tracker-item.html:238-242` uses bare `—` too. Tests are substring asserts in
  `portal/src/tracker_items_pages_tests.rs`; no golden of the page.

### Decisions (approved with this plan)

1. **Owner on sync.** A new step task gets the same owner `create` gives: on-behalf-of, else the caller. A re-sync
   fills an empty owner of an existing step the same way (this is the owner backfill), never replaces one; owner
   cannot be cleared, so a filled owner never fights a deliberate change. A fill bumps the item's version and writes
   its history row like any other change.
2. **Plan-wide `Priority:` and `Area:` lines.** Optional lines under `Status:`/`Version:`, one value each, for
   every step of the plan. Sync sends them (`SyncDocument` gains optional `priority` and `area`, the area by name);
   the server resolves the area by name within the document's project and validates both with `check_vocabulary`
   (unknown or archived is refused and nothing is written). Priority and area are written only when sync creates a
   step task, so a value cleared or changed by hand is never brought back; the existing steps are backfilled once in
   Step 5. A sync that creates no step does not check them, so an archived area does not block a re-sync of an older
   plan. Area names match exactly (case-sensitive) among the project's live areas, the same rule in the server and the
   CLI (decision 5).
3. **An agent's claim names it delegate.** The claim op decides "agent" in Rust from the caller's parent (`parent_of`,
   `modules/tracker/src/items.rs:213`), not from `claimed_by` vs `claimed_for` (a person may claim for another
   member), and passes it to the claim function, which sets `delegate` to the agent in the same write; a person's
   claim leaves delegate alone. Delegate stays after the item is done, so the list shows which agent did it; a later
   agent claim replaces it. Delegate validation (`named_member` for delegate in create and set-fields,
   `items.rs:197-211`, `item_writes.rs:162`) accepts an agent whose parent holds a project role, so the portal edit
   form, which sends the stored delegate back (`tracker_item_mutations.rs:159-171`), keeps working on an
   agent-delegated item.
4. **Empty reads as empty.** Every empty cell in the list and the detail fields table is the mockup's dimmed dash.
   No column hiding.
5. **CLI `--area` takes a name.** `create` and `set-fields` resolve a non-uuid `--area` through the project's
   areas list; an unknown name is a usage error naming the live areas.
6. **Backfill on the live host, no migration.** Areas for SWG are added in portal Settings, the synced plans get
   `Priority:`/`Area:` lines and are re-synced, open non-plan issues get `set-fields`. Proposed SWG areas:
   `tracker`, `portal`, `lore`, `agents`, `verify`; priorities are the seeded `now`, `next`, `later`. Owner, 2026-12-15: "ok mozesz tak zrobic" (plan,
   areas and priorities approved as proposed).

Runs after `docs/plans/2026-12-15-1416-lore-mr-flow-in-core-agents-plan.md` (its Steps 4a-5 touch `tools/tracker-cli`);
Steps 1-4 go through the Lore merge request flow (`lore-merge-request` skill). Goldens and verifyctl once, in Step 5.

## Steps

### Step 1 (SWG-39): sync sets owner, priority and area [core-implementer, opus, medium]

(a) `api/tracker/api/src/documents.rs` (`SyncDocument`: optional `priority` and `area`, serde default),
`modules/tracker/src/documents.rs` (resolve the area name in the document's project, validate with
`check_vocabulary`), `modules/tracker/src/document_store.rs` (`tracker.sync_document`: new steps get owner,
priority and area; an existing step gets an owner only where empty, with a version bump and a history row; the new
step's hand-built history row, `:170-177`, gains owner, priority and area). The changed argument list needs
`DROP FUNCTION IF EXISTS` of the old `tracker.sync_document` signature before the new one (precedent
`link_schema.rs:140`); no new column. Both checks run before the first insert (`:152`) whenever a step will be
created, not only under the keyless-step condition at `:103-109`. (b) Steps 3 and 5 need the contract field and the
server rule. (c) Decisions 1 and 2. Tests in the module's document tests: a new step gets the on-behalf-of owner (the
caller without one), the plan's priority and area; a re-sync fills an empty owner with a history row and leaves
priority and area alone, also after a hand `--clear`; an unknown, archived or other-project area and an unknown
priority are refused with no write; a re-sync creating no step syncs despite an archived area; a request without
the new fields still syncs. Revert either fill and a test fails.

### Step 2 (SWG-40): an agent's claim names it delegate [core-implementer, opus, medium]

(a) `modules/tracker/src/claims.rs` (agent flag from `parent_of`), `modules/tracker/src/claim_schema.rs` (the claim
function at `:11-49` takes the flag; `DROP FUNCTION IF EXISTS` of its old signature), the delegate validation in
`modules/tracker/src/items.rs` / `item_writes.rs`. (b) Independent of Step 1; before Step 5's backfill so new claims
fill delegate. (c) Decision 3. Tests: an agent claim sets delegate to the agent; a person's claim, also one for
another member, leaves delegate unchanged; a second agent's claim replaces it; delegate survives `done`; set-fields
and create with an agent delegate whose parent is a member succeed, and an agent whose parent is not a member is
refused.

### Step 3 (SWG-41): CLI reads Priority and Area lines, --area takes a name [core-implementer, sonnet, medium]

(a) `tools/tracker-cli/src/plan.rs` (parse optional `Priority:` and `Area:` lines in the header; `doc check` errors
on a duplicate or empty one; the `Version:` insertion under `Status:` unchanged), `tools/tracker-cli/src/doc.rs`
(send them), `tools/tracker-cli/src/items.rs` (decision 5), `docs/reference/tracker-cli.md` (Plan files format,
`create`/`set-fields` `--area`), the `USAGE` text. (b) Needs Step 1's contract field. (c) Tests in the crate's
plan and items tests: both lines parsed and sent, absent lines send nothing, a duplicate is a `doc check` error, a
name resolves to its uuid, an unknown name lists the live areas.

### Step 4 (SWG-42): empty cells dimmed in the issue list and item page [mockup-implementer, sonnet, low]

(a) `portal/src/templates/tracker-items.html:44-51`, `portal/src/templates/tracker-item.html:238-242`,
`portal/src/tracker_items_pages_tests.rs` (and the detail tests if they assert the bare dash). (b) Independent.
(c) Decision 4, matching `UILayout/portal/tracker-items.html:95-105`; a test asserts the dimmed dash for an empty
priority, area, owner and delegate.

### Step 5 (SWG-43): goldens, check, deploy and backfill [main]

(a) Bless the public-api baseline, contract golden and input-fields golden for the new `SyncDocument` fields; one
`verifyctl --fast` (failures already filed as SWG-24..27 do not block; its split-proof stage covers `syncDocument` and the claim across
tracker-svc); deploy to Hetzner with the owner's go. Then on
the live host: the owner adds the SWG areas (decision 6) in portal Settings; the main session adds `Priority:`/`Area:`
lines to the plans synced to SWG that are not done, re-syncs them (owner fill), and sets priority and area with `set-fields` on their existing open steps and on the open
non-plan SWG issues. (b) Last. (c) Check: the SWG issue list shows owner, priority and area on every open
item and the delegate on items an agent claimed after Step 2.

## Outcome (Step 5, 2026-12-15)

- Steps 1-4 each landed as one Lore merge and one git copy: Step 1 !14 (revision 4321, git b264a479), Step 2 !15
  (4324, 510e698d), Step 3 !16 (4326, e2cd8fa3), Step 4 !18 (4329, cedd10f8); each item closed by `Closes SWG-<n>`.
- Errata: Step 1 also added the conformance input policies for `tracker.syncDocument` `priority` and `area`
  (review finding; the area cap is `MAX_AREA_NAME_BYTES`). Step 4 also dims an empty type cell and the detail page's
  On behalf of, Model, Claimed for and claim Model rows. Step 4's first request !17 was opened before its commit and
  recorded as merged with no change; !18 superseded it.
- Goldens blessed and audited (git 23e46e6c). verifyctl was not run: the owner stopped it ("po co robisz ten
  verifyctl"), the step tests and the merge reviews' test runs covered the change.
- Deployed to Hetzner (git 23e46e6c, server profile-lorehub and portal). Backfill: plans re-synced (owner filled),
  open SWG items set to priority `next`; areas wait until the owner adds them in SWG Settings (decision 6).
