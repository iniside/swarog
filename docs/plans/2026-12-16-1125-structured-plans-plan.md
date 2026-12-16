# Structured plans: plan structure on the server, approval, edits after approval, step show
Version: 6

Priority: next
Area: tracker

## Context

Owner, 2026-12-15: "tak zatwierdzony plan na serwerze to zrodlo prawdy" (an approved plan on the server is the source of
truth); storage is a relational core plus JSONB for prose; a step is a task and the task owns its text; two plans,
this is plan B of decision 9 in `docs/design/2026-12-15-1902-agent-step-workflow-and-structured-plans-summary.md`
(decisions 5-8, 10). Owner, 2026-12-16: "ok claude mozemy przejsc do czesci B czyli ustrukuryzowane plany", then
"moze byc duzy, mozesz zaczynac", accepting the six recommendations below as one plan.

Outcome:
- `tracker doc sync` sends the plan's structure (header, ordered prose sections, ordered steps with tags); the server
  stores it, keeps the step text once (in the step task's `items.body`), and renders the markdown from it.
- Only a project admin moves a plan to `in progress` (the approval). After that `doc sync` is refused; the plan
  changes through `tracker plan` commands (sections, add, remove, move steps, tags) and the portal, a step's text
  through `tracker set-fields`, and `tracker doc export` writes `docs/plans/*.md` from the server for the git
  backup.
- The plan version changes on sync and on structural edits only; a step text edited after approval is marked on
  the plan page.
- `tracker step show SWG-n` prints the brief from the server: plan, step id, tags, area paths and the text.

Excluded (owner): the Lore -> git direction and a git backup off the host (deferred), MCP tools, typed per-project
custom fields (decision 6), a stored step phase. Also out: admindiff/admincheck, Weles, the C# client. Not in this
plan (not requested): gating `step start` on the plan's status.

### Owner decisions (2026-12-16)

1. Only a project admin sets a plan to `in progress`; the other status moves stay WRITE.
2. After approval `doc sync` is refused; changes go through the CLI and the portal; `doc export` writes the file.
3. Editing a step task's text does not bump the plan version; the plan page marks "edited after approval".
4. Prose sections are the `##` headings; everything but `## Steps` is a section `{title, body}`, `###` inside a
   section stays in its body.
5. The 5 live plans are structured by re-syncing their git files with the new CLI; old revisions stay markdown only.
6. `tracker step show` is part of this plan.

### What exists (research 2026-12-16)

- **Host, read-only count:** 5 plans, 18 revisions, 50 steps; every step task has a non-empty body. Revision
  deltas of -14 bytes (the removed `Status:` line, SWG-45) and one of 0 bytes show the stored body changes with
  header lines, not only with content.
- **Sync:** the CLI parses (`tools/tracker-cli/src/plan.rs:96-196`, heading grammar `:278-322`, caps `:9-22`) and
  sends the whole body plus per step `{id, key, title, start, end}` byte ranges (`doc.rs:69-141`); tags are checked
  against `.agents/shared/plan-tags.toml` and dropped. The server (`modules/tracker/src/documents.rs:56-192`
  `check_steps`: ids ascending, ranges in order; `document_store.rs:11-260` plpgsql `tracker.sync_document`)
  stores the body and a revision when doc_type, title or body changed, creates or updates one task per step (title
  `<id>: <title>`, body = the step's byte slice, overwritten on every sync whatever the task's state), makes a
  removed step's task `obsolete` and never reuses its id. Order is the step id; tags and prose are not stored.
- **Reads:** `DOCUMENT_SQL`/`STEPS_SQL` (`document_reads.rs:41-57`, steps ordered by id), `REVISIONS_SQL`
  (`:85-89`, `MAX_REVISION_PAGE = 4` at `:289`, `api/tracker/api/src/documents.rs:40`, copied in
  `portal/src/gateway/tracker_types.rs:10`); `search` is a generated column over `documents.body`;
  `addresses` links come from `mention_text(body)` (`documents.rs:135`). Rendering markdown to HTML is in the
  portal only (`portal/src/markdown.rs:17,23`); the module has no markdown code.
- **Status:** `set_document_status` (`document_status.rs:36-58`) needs WRITE, has no transition rules, writes
  `document_status_changes`, does not bump the version. Admin checks use `Projects::administered`
  (`service.rs:261-270`) or `holds(&held, ADMIN)`.
- **Item edits:** `set_fields` (`items.rs:762` -> `item_store.rs:248` -> `item_write_schema.rs:~20-80`) writes one
  `item_history` row per version with `reason` (`'set-fields'`, `'sync'`, ...) and field-level `changes` jsonb;
  "body edited after T, not by sync" is `changes ? 'body' AND reason <> 'sync' AND at > T`.
- **Schema on the live host:** a new table (even one with foreign keys to existing tables) is created by the
  boot's `CREATE TABLE IF NOT EXISTS`; a new column, CHECK value or constraint on an existing table is refused by
  `refuse_stale_tables` (`schema.rs:237`) and would need a forward migration. This plan adds tables only.
- **Step task -> plan:** `getItem` has no plan field (`item_types.rs:9-48`); `LinkedItem{plan, step}` exists only
  in `itemsLinkedTo` (`linked_items.rs:45-73`).
- **Frames:** internal edge `MAX_FRAME` 16 MiB (`core/edge/src/frame.rs:15`); a plan is at most 200 steps x 64 KiB.
- **Precedent for a new table plus op:** plan A (swg-69 `da09a447`, swg-70 `18f04551`) and swg-55 `8217f559`:
  `*_schema.rs` registered in `schema.rs` `.sql`/`.index` lists and `lib.rs`, `purge_schema.rs` +
  `purge_columns_tests.rs` for user columns, contract method + types, `service.rs`, conformance
  (`conformance_reads.rs`, `tools/conformance/src/policy.rs`, `input_inventory.rs`), `opscatalog/src/generated.rs`,
  key policies (`modules/apikeys/src/lib.rs:136-140`, `tools/apikeysctl/src/tests.rs`, `scripts/lib/tracker.sh`,
  `scripts/lib/portal.sh`), CLI `routes.rs`, portal gateway and fake gateway; goldens blessed once at the end.
- **Shared crate precedent:** `shared/lore-fragment` (crate `lorefragment`, archcheck rule 24: no workspace
  dependency but another shared crate, no tokio/tonic/sqlx), member and dependency lines in the root `Cargo.toml`.

### Why not extend

- **Keep the blob, add columns to `documents`/`document_steps`:** a new column on an existing table is a forward
  migration on the live host for every field; new tables keyed by the existing keys carry the same data with no
  migration code.
- **The parser stays in the CLI and the server gets its own renderer:** two implementations of one format drift; the
  server must render exactly what the CLI parses (export, revisions, `getDocument`). One shared crate holds both,
  with the round-trip test.
- **A document revision per step-text edit:** owner decision 3; the task's own history already records it.
- **A new trait for the plan ops:** `Items` is at 789 (api) and 962 (module) lines; the one new op goes on the
  `User` trait beside plan A's ops (`api/tracker/api/src/lib.rs` 447 lines), so no new edge or registry wiring.

### Decisions (proposed, for approval)

1. **Format crate.** New `shared/plan-markdown` (crate `planmarkdown`, std only): the parser moved from
   `tools/tracker-cli/src/plan.rs` and a renderer. The tracker CLI may depend on shared crates: archcheck rule 24's
   `TRACKER_CLI` entry (`tools/archcheck/src/isolation.rs:136-144`) changes to `shared: true` (owner, Q1). Types: `Plan { title, priority, area, version, sections: Vec<Section>, steps:
   Vec<Step> }`, `Section { title, body }` with one section titled `Steps` whose body is the text between `## Steps`
   and the first `### Step` (often empty) and whose place marks where the steps go, `Step { id, key, title, tags,
   body }`; `parse` also returns the spans `doc sync` rewrites (title, `Version:` and step heading lines), so the
   CLI keeps no second parser. Free text before the first `##` other than the title and the header lines is
   refused (it has no place in the structure). Step ids must be unique; the ascending rule goes (position is the
   order) in both the parser and the server. The renderer ends every section and step body with one newline and
   writes the step heading from the task title with a leading `<id>: ` removed. `render(parse(f)) == f` after
   normalising trailing whitespace and the final newline, for the 6 files named in Step 1; `parse(render(p)) == p`
   for generated plans.
2. **Tables** (all new, all cascade with their parent):
   - `tracker.plan_prose` (document_id PK -> documents, `priority` and `area` as the header carries them,
     `sections jsonb` array of `{title, body}` incl. the `Steps` section, CHECK array and <= 512 KiB, updated_at).
   - `tracker.plan_steps` (document_id, step_id) PK -> `document_steps` (document_id, step_id), `position int`
     (unique per document, deferrable), `tags text[]` (<= 8 tokens, each <= 32 bytes). A removed step loses its
     `plan_steps` row (its `document_steps` row stays, so the id is never reused) and is not rendered.
   - `tracker.plan_revisions` (document_id, version) PK -> `document_revisions`, `snapshot jsonb` (header,
     sections, ordered steps with keys, tags and text). Written with every plan version as design decision 8
     requires; no reader in this plan (a plan diff or restore is later work).
   A plan is structured when its `plan_prose` row exists. A legacy plan (no row) reads as today, steps ordered by
   id. `research`/`reference` documents stay a body blob.
3. **Sync** (`syncDocument` gains the parameters `sections` and per step `tags`; a missing parameter defaults, as
   `priority` and `area` did): for `doc_type = plan` empty `sections` is refused (422, "update the tracker CLI").
   The structure is the source: the module renders it and refuses a request whose `body` differs from the render
   after normalising whitespace and the `Version:` line (422, "client and server plan format differ"); step text
   still comes from the step ranges as today. Unchanged render (without the `Version:` line) means no new version,
   which ends the header-line inflation. A new version writes `documents.body` = the render with `Version: <new>`,
   a `document_revisions` row (that body) and a `plan_revisions` row; mentions come from the render. Step tasks
   are written as today. A structured plan in `in progress` or `done` is refused with 409 "plan approved: change
   it with tracker plan, then tracker doc export"; the first structured sync of a legacy plan is allowed in any
   status (owner decision 5). The old 17-argument `tracker.sync_document` is dropped by signature
   (`DROP FUNCTION IF EXISTS`, as `document_store.rs:32-35` does).
4. **Composed read and the size cap.** `getDocument`/`publicDocument` of a structured plan return `body` rendered
   from `plan_prose` + `plan_steps` (position order) + each step task's current title and body, with the current
   version; `Document` gains `structured: bool`, `DocumentStep` gains `position` (absent for a removed step,
   listed last), `tags` and `edited_after_approval` (an `item_history` row with `reason = 'set-fields'` and a
   `body` change after the latest `document_status_changes` to `in progress`; false when never approved).
   The composed plan stays under `MAX_DOC_BODY_BYTES` (512 KiB) always, so the frame budget is today's: `set_fields`
   on a step task of a structured plan refuses (422) a body that would push the composed size past it, and so do
   `editPlan` and sync. `set_fields` also refuses, for a step task, a title or text after which the composed plan
   no longer re-parses (`planmarkdown::parse`) to the same plan: same step ids, section titles and the edited step's
   title and text (review of !47, 2026-12-16; covers `#`/`##`/`###` lines, unclosed fences, newlines in a title);
   `AddStep` refuses the same. `documents.body` keeps the render
   of the current version (search, mentions); a later step-text edit is searchable through the task.
5. **Edits: one op** `tracker.editPlan(project, slug, expected_version, edit)` on `User`, WRITE, any status,
   structured plans only (else 409). `PlanEdit` is a struct with named fields (the conformance input inventory refuses an enum with data, review of
   !48): `op` (`section` | `remove_section` | `add_step` | `remove_step` | `move_step` | `tags`; a missing op is refused by name)
   and the optional `title`, `body`, `id`, `tags`, `after`; each op refuses a missing field it needs and a field it does
   not use. `section` sets a section (added at the end when absent; on `Steps` it sets the intro text);
   `remove_section` (`Steps` refused, 422); `add_step` (a task as sync makes it, priority and area from `plan_prose`,
   history reason `plan-edit`); `remove_step` (as sync does); `move_step`; `tags`. In one transaction the module locks
   in sync's order (project, document, step items, `FOR UPDATE`), renders, and calls one plpgsql function that
   checks `expected_version` (stale is 409), writes the structure, bumps the version and writes `documents.body` and
   both revision rows, so no concurrent `set-fields` lands between render and write. Step title and text edits stay
   `set-fields` on the task.
6. **Approval.** `set_document_status` to `in progress` needs ADMIN (`MAY_NOT_ADMINISTER`); the portal hides
   `in progress` from the status select when `!can_admin`; the fake gateway mirrors it. Moving a plan out of
   `in progress` or `done` also needs ADMIN (Q2).
7. **CLI.** `doc sync` sends sections and tags and has its own message for the approved 409 (not the "file is
   behind the server" wording of `doc.rs:93-98`); `tracker doc export <slug> --out <file>` writes the composed
   body atomically; `tracker plan section|remove-section|add-step|remove-step|move-step|tags <slug> ...` with
   `--expected-version N` (default: the current version, read first); `tracker step show SWG-n [--json]`.
   `ItemDetail` (the `getItem` result, `items.rs:402`) gains `plan_step: Option<{slug, step_id, version, tags}>`
   so `step show` needs `getItem` plus `stepScope`.
8. **Key policies.** `editPlan` goes to the CLI policy (`tracker` role, the main session) and the portal policy;
   not to the implementer or reviewer roles: changing the plan is the main session's and the owner's job.

### Owner answers (2026-12-16, "ok zaczynaj")

- **Q1. Tracker CLI and shared crates.** Archcheck rule 24 keeps the CLI free of every workspace crate. Allowing
  `shared/` crates (as the portal is) lets one crate hold the plan format for the CLI and the server. Recommended:
  allow. **Accepted.**
- **Q2. Agents and an approved plan.** The implementer key holds `setDocumentStatus` and `syncDocument`; with WRITE
  it could move an approved plan back to `draft` and sync over it. Recommended: moving a plan out of `in progress`
  or `done` also needs ADMIN (the main session's CLI key and the portal hold it). **Accepted.**

## Steps

### Step 1 (SWG-96): shared plan-markdown crate and the CLI on it [core-implementer, sonnet, medium]

(a) New `shared/plan-markdown/` (`Cargo.toml`, `src/lib.rs`, `src/parse.rs`, `src/render.rs`, `src/tests.rs`,
fixtures), root `Cargo.toml` member and `[workspace.dependencies]` lines, `tools/archcheck/src/isolation.rs`
(`TRACKER_CLI` `shared: true`) and `isolation_tests.rs`, `tools/tracker-cli/Cargo.toml`, `tools/tracker-cli/src/plan.rs`
reduced to the crate call plus the tags allowlist (its header comment updated), `doc.rs` rewrite on the crate's spans,
`plan_tests.rs`/`doc_tests.rs`. (b) Every later step uses the types. (c) Decision 1. Tests: round trip on fixtures
copied from `2026-12-15-1040`, `-1405`, `-1416`, `-1620`, `-2003` and this plan; `###` inside a prose section; a
fence holding `## `; tags parsed; free text before the first `##` refused; intro text under `## Steps` kept;
non-ascending unique ids accepted, a duplicate refused; other parser errors unchanged; archcheck accepts the CLI on a
shared crate and still refuses it on a module crate.

### Step 2 (SWG-97): tables and structured sync on the server [core-implementer, opus, high]

(a) New `modules/tracker/src/plan_schema.rs` (decision 2) registered in `schema.rs` and `lib.rs`;
`api/tracker/api/src/documents.rs` (`DocSection`, `DocStep.tags`, caps) and the `sync_document` parameters in
`api/tracker/api/src/items.rs:691-706`; `modules/tracker/src/items.rs:895` (builds the sync); `documents.rs` (unique
ids, sections and tags checks, render and compare, mentions from the render), `document_store.rs` (new
`sync_document` signature, old one dropped, positions, tags, header, the approved refusal, both revision rows);
`conformance_reads.rs:106-126`, `tools/conformance/src/policy.rs` and `input_inventory.rs` for the new inputs;
`modules/tracker/Cargo.toml`. Tests in `document_store_tests.rs`/`documents_tests.rs`. (b) The store every later step
reads. (c) Decision 3. Tests: a re-sync differing only in the `Version:` line makes no revision (revert the compare
and it fails); empty sections 422; body differing from the render 422; tags, positions and header stored; an
approved structured plan 409; an approved legacy plan accepted once and then structured; the old function signature
is gone after migrate.

### Step 3 (SWG-98): composed read and the new step fields [core-implementer, sonnet, medium]

(a) `modules/tracker/src/document_reads.rs` (`STEPS_SQL` by position with tags and the edited flag, removed steps last;
the composed body via `planmarkdown::render` built at `:178` and `:205`), `api/tracker/api/src/documents.rs`
(`Document.structured`, `DocumentStep.position`, `.tags`, `.edited_after_approval`, all `#[serde(default)]`),
`api/tracker/api/src/item_types.rs` (`ItemDetail.plan_step`) and its one constructor `modules/tracker/src/items.rs:437`,
`portal/src/gateway/tracker_types.rs` (`Document` `:379`, `DocumentStep` `:413`, `ItemDetail` `:333`: the new fields,
defaulted), `portal/src/fake_gateway/tracker_doc_ops.rs` (fills them), tests in `document_reads_tests.rs`. No other struct
literal of these types exists (grep 2026-12-16), so no other test file changes. (b) After 2; before the CLI and portal
read them. (c) Decision 4, read side only. Tests: a `set_fields` text edit shows in the composed body without a version
change; `edited_after_approval` false for a sync change, true for a `set-fields` change after the move to
`in progress`, false before approval; a removed step listed last without position and not rendered; a legacy plan
returns its stored body ordered by id; `plan_step` present for a step task only.

### Step 3b (SWG-107): set_fields guards for plan step tasks [core-implementer, sonnet, medium]

(a) The `set_fields` write path only: `modules/tracker/src/items.rs:762`, `item_store.rs:248`,
`item_write_schema.rs` (`~20-80`), tests in `item_writes_tests.rs`. (b) After 3 (uses the composed size). (c) Decision 4,
write side: for a step task of a structured plan, refuse (422) a body that would push the composed plan past
`MAX_DOC_BODY_BYTES` and a body with a `## `/`### ` line outside a fence; an ordinary item is unchanged. The check
runs under the document row lock so two edits cannot pass the cap together. Tests: each refusal on a step task, the
same text accepted on an ordinary item, a legacy plan's step task not checked.

### Step 4 (SWG-99): editPlan op: sections and tags [core-implementer, opus, high]

(a) `api/tracker/api/src/lib.rs` (`edit_plan` on `User`, `#[http]`), new `api/tracker/api/src/plan_edit.rs` (the whole
`PlanEdit` enum and `PlanEdited`), new `modules/tracker/src/plan_edit.rs` and `plan_edit_schema.rs`,
`modules/tracker/src/service.rs`, new `plan_edit_tests.rs`. (b) After 3b. (c) Decision 5 for `SetSection`,
`RemoveSection` and `SetTags`; `AddStep`, `RemoveStep`, `MoveStep` answer 422 "not yet" until 4b. The shared frame is
built here: one transaction that locks project, document and step items (`FOR UPDATE`), renders, and calls the
plpgsql function (`expected_version` check, structure write, version bump, `documents.body`, both revision rows,
`addresses` refresh). Tests: each of the three kinds (version +1, both revision rows, body re-rendered), stale version
409, legacy plan 409, `RemoveSection Steps` 422, size cap 422, a reader without WRITE refused.

### Step 4b (SWG-108): editPlan: add, remove and move steps [core-implementer, opus, medium]

(a) `modules/tracker/src/plan_edit.rs`, `plan_edit_schema.rs`, `plan_edit_tests.rs`, `document_store.rs` (448 lines) and
`document_store_tests.rs`. (b) After 4. (c) Decision 5 for `AddStep`, `RemoveStep`, `MoveStep` (op fields per step 4's
struct shape). Move sync's "new step task" block (`document_store.rs:238-262`: next number, item, `part-of` link,
`document_steps`, history) and its "removed step" block (`:296-320`) into plpgsql helpers that both `sync_document` and
`edit_plan` call; no second copy. `AddStep` takes priority and area from `plan_prose`, writes history reason
`plan-edit`; its `part-of` link keeps source `sync` (`links.source` CHECK, `link_schema.rs:35`, has no `plan-edit`).
`RemoveStep` behaves as sync: open task obsolete, a closed task keeps its state, a `needs-decision` task is kept.
`MoveStep` renumbers positions under the deferrable key. Tests: `AddStep` with a used or removed id refused, takes the
plan's priority and area, an archived plan area refused 422; `MoveStep` order; `RemoveStep` on open, closed and
needs-decision tasks; sync's existing tests stay green on the shared helpers; a `set_fields` racing an edit (the
edit's revision holds either the old or the new text, never a mix).

### Step 5 (SWG-100): editPlan registration [core-implementer, sonnet, medium]

(a) `modules/tracker/src/conformance_reads.rs` (a probe harness for a `User` op beside the `Items::sync_document` one at
`:106-126`), `tools/conformance/src/policy.rs`, `input_inventory.rs`, `opscatalog/src/generated.rs` regenerated with
`cargo run -p opscatalog-gen` (never edited), `modules/apikeys/src/lib.rs` (`DEV_CLIENT_POLICY` `:138-140`),
`tools/apikeysctl/src/tests.rs` (`tracker.editPlan` in `deny_implementer` and `deny_reviewer`), `scripts/lib/tracker.sh`
(CLI policy only), `scripts/lib/portal.sh`, `tools/tracker-cli/src/routes.rs` and `routes_tests.rs` (POST
`/tracker/projects/{id}/documents/plan-edit` or the path the op declares). (b) After 4b. (c) Decision 8, plan A's checklist.
Tests: `cargo test -p apikeys -p apikeysctl -p conformancecheck -p tracker-cli` (the conformance input golden stays
stale until step 11, nothing else may fail); conformance cap probes for each `editPlan` input.

### Step 6 (SWG-101): approval needs a project admin [core-implementer, sonnet, low]

(a) `modules/tracker/src/document_status.rs` (after `holds(&held, WRITE)` at `:51-53`), `document_status_tests.rs` (the
BOB `in progress`->`done` case at `:92` runs as ALICE), `api/tracker/api/src/items.rs:422-427` (doc comment),
`portal/src/fake_gateway/tracker_doc_ops.rs` (`:163-170`, check `admin` in the project's actions),
`portal/src/tracker_docs_pages.rs:529` (status options from `DOC_STATUSES` filtered by `can_admin`, `tracker_pages.rs:169`),
a new `portal/src/tracker_doc_status_tests.rs`. (b) Independent of 4-5. (c) Decision 6 and Q2: refuse 403
`MAY_NOT_ADMINISTER` when `status == "in progress"` or `from_status` is `in progress` or `done` and the caller lacks
ADMIN (the compare-and-set makes `from_status` the stored one). A writer on an `in progress` or `done` plan sees no
status form. Tests: each refused move for a writer, the allowed ones; the select for a writer and for an admin; the
fake refuses as the module does (a writer-only project).

### Step 7 (SWG-102): CLI: structured sync [core-implementer, sonnet, medium]

(a) `tools/tracker-cli/src/doc.rs` (`:82-96`: send `sections` and per-step `tags` from `planmarkdown::parse`; the approved
409 gets its own message, not the "file is behind the server" wording of `:93-98`), `doc_tests.rs`,
`tools/splitproof/src/tracker_checks.rs:723-750` (TR6 builds both syncs with `planmarkdown::render`; `planmarkdown` added
to `tools/splitproof/Cargo.toml`), `shared/plan-markdown/src/lib.rs` (one `PLAN_APPROVED` message prefix constant the
module and the CLI both use, so the CLI tells the approved 409 from a stale 409). (b) Next after 4b: the step-2 server
refuses the current CLI's plan syncs. (c) Decision 7, sync part. Tests: the request carries sections and tags; the
approved 409 message without the "behind the server" prefix; a stale 409 still says behind; archcheck still green with
splitproof on the shared crate.

### Step 7b (SWG-111): CLI: doc export and plan edits [core-implementer, sonnet, medium]

(a) New `tools/tracker-cli/src/plan_cmd.rs` and `doc_export.rs`, `main.rs` (USAGE and dispatch), `main_tests.rs` (`:58-70`
help text), `args.rs`, tests. (b) After 5 and 7. (c) Decision 7: `doc export <slug> --out <file>` writes the composed
body atomically; `tracker plan section|remove-section|add-step|remove-step|move-step|tags <slug> ...` with
`--expected-version N` (default: the current version, read first); `plan tags` and `plan add-step` check tags against
`.agents/shared/plan-tags.toml` at the git root of the current directory. Tests: each `plan` subcommand builds its
`PlanEdit`; export then `doc check` on the file passes and keeps the `(KEY)` in step headings.

### Step 7c (SWG-112): CLI: step show [core-implementer, sonnet, low]

(a) `tools/tracker-cli/src/step.rs`, `step_tests.rs`, `main.rs` (USAGE), `main_tests.rs`. (b) After 3 and 7b (`main.rs`).
(c) Decision 7: `tracker step show SWG-n [--json]` reads `getItem` (`plan_step`) and `stepScope`; prints plan slug and
version, step id, tags, area and its paths, task state, title and body; `--json` one object. Tests: a step task, an
ordinary item (usage error naming `tracker show`).

### Step 8 (SWG-103): mockups [mockup-implementer, sonnet, low]

(a) `UILayout/portal/tracker-doc.html` and `repo-doc.html` (Steps table: order, Tags column, an "edited after
approval" badge, removed steps last; status select without the admin-only options for a writer, no form for a writer on
an approved plan; an "Edit plan" panel: set or remove a section, add a step after, remove, move up/down, tags),
`UILayout/portal/README.md`. (b) Before 9. (c) Ugly is fine; the main session republishes the Lore Portal mockups
artifact after the commit.

### Step 9 (SWG-104): portal gateway: editPlan [core-implementer, sonnet, medium]

(a) `portal/src/gateway/tracker.rs` (`edit_plan`, `ROUTES` `:15-77`), `gateway/tracker_types.rs` (the `PlanEdit` request
type), `gateway/tracker_tests.rs` (`ROUTES.len()` `:199` and the exercise call), `fake_gateway/tracker_doc_ops.rs` (the
fake op mirrors the module's rules: version check, legacy 409, per-op fields; it renders with `planmarkdown`, added to
`portal/Cargo.toml` if absent), `fake_gateway/tracker.rs:314` (route), `scripts/lib/portal.sh` (`tracker.editPlan` into the portal policy) and
`tools/apikeysctl/src/tests.rs` (`CLI_ONLY_TRACKER_OPS` back to five), `portal/src/gateway/tracker.rs:4` comment (step 5 kept
`editPlan` CLI-only until the portal calls it, review of !50). (b) After 5. (c) The wire half of the portal edit.
Tests: the gateway call per op, the fake's refusals.

### Step 9b (SWG-113): portal: plan page structure and edit forms [core-implementer, sonnet, medium]

(a) New `portal/src/tracker_plan_edit_pages.rs` and `tracker_plan_edit_pages_tests.rs`, `tracker_docs_view.rs`,
`templates/tracker-doc.html`, `portal/src/main.rs:179-183` (register the module). `tracker_docs_pages.rs` (654) and its
tests (778) do not grow. (b) After 6, 8, 9. (c) Forms post with `expected_version`; a 409 shows the conflict banner as
the status form does; the edit panel shows only for a structured plan and `can_write`; Steps table with order, tags,
the edited badge. Tests: each form reaches `editPlan` with the right fields; the badge and tags render; a stale version
shows the banner.

### Step 10 (SWG-105): docs, skills and rules [docs-writer, sonnet, medium]

(a) `docs/reference/tracker-cli.md` (Plan files: sections, tags, ids unique not ascending, approval by an admin and the
moves out of `in progress`/`done`, refusal after approval, `plan` commands, `doc export`, `step show`; Agent roles
`:376-381`: the implementer holds neither `editPlan` nor approval; fix the stale "revision when status, title or body
changed" at `:152-153`), `.agents/skills/research-plan-present/SKILL.md` step 6 (after approval: `tracker plan` /
`set-fields`, then `doc export` and commit the file), `.agents/skills/implementation-dispatch/SKILL.md` (the brief names
the task key; the implementer runs `tracker step show`; the prompt no longer copies the step text),
`.agents/skills/lore-merge-request/SKILL.md` (`step show` first), `.claude/rules/status-docs.md` Plans,
`.claude/rules/domain-modules.md` tracker entry (`setDocumentStatus` rights, plan tables, `editPlan`), the design
summary's Status line. (b) After 6, 7c and 9b. (c) Against the landed code.

### Step 11 (SWG-106): goldens, verify, deploy and structure the live plans [main, opus, high]

(a) `docs/reference/contract-golden/contracts.txt`, `docs/reference/public-api-baseline/trackerapi.txt`,
`tools/conformance/input-fields.golden.tsv`. (b) Last. (c) Bless once: additions, plus the expected replacement of the
`sync_document` signature line in the public-api baseline; any other removal in any of the three stops the step.
`verifyctl` without the Weles and C# client stages; the stages already red on master (clippy portal lints SWG-85; tests
admindiff, asyncevents, csharp-client-gen, demoseed, edge; split-proof game admin 404; audit lettre SWG-27) are listed by
failing test name and any new name stops the step; `cargo clippy -p tracker -p trackerapi -p tracker-cli -p portal -p
planmarkdown --all-targets --no-deps -- -D warnings` for new lints the red stage would hide. With the owner's go:
read-only `tracker doc show` of the 5 live plans to confirm their versions equal the git files' `Version:` lines, host
DB backup, deploy as plan A step 13, re-apply the key policies, install the step-7 CLI on the main session's machine
before any live sync, `tracker doc sync` of the 5 live plan files and this plan (the first structured sync, allowed in
any status), `tracker doc export` of each and a diff against the git file (only whitespace may differ), a portal
click-through by the owner. Measure on the next plan: the main session dispatches with `step show` only.
