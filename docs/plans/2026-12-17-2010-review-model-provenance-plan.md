# Reviews record the model and agent that wrote them
Version: 1

Priority: next
Area: lore

## Context

Owner, 2026-12-17 (on a screenshot of resolved review threads): "nie widac ktory model robil review. widac ze agent
reviwer ale nie widac jaki model." Asked to plan it: "tak". This is issue SWG-12 ("Reviews do not record the model
that wrote them", open since 2026-12-15).

Outcome (SWG-12's own words): review verdicts and review comments record the model slug and the agent type, the way
commits do (`--model` / `TRACKER_MODEL`, `--agent`), and the portal merge request page and `tracker mr show` show
them next to the reviewer. SWG-12 asks to tell "which model approved round 1 or round 2", so each verdict keeps its
own record, not only the latest.

Excluded: revision comments (`review.commentRevision`; no CLI command writes them, only the portal), the override
reason (`override_review`, an author action), the `review.*` events and the notifications they feed, the home
activity feed (`review.activity`), verifying the asserted model (it is declared, like commit trailers:
`modules/tracker/src/commit_schema.rs:56`), the C# client, Weles, admindiff and admincheck.

### Facts the plan rests on

- Nothing in review carries a model today. `reviewapi::User::review` (`api/review/api/src/lib.rs:677`) and
  `comment` (`:634`) take only `Identity` plus the verdict or comment fields. `Reviewer` (`:248`),
  `ReviewComment` (`:277`) and `TimelineEvent` (`:402`) have no model or agent field.
- A verdict is written in one transaction in `modules/review/src/service.rs:495-587`: the `review.reviewers` upsert
  (`store.rs:385`, one row per reviewer, overwritten by the next round), one `review.timeline_events` row of kind
  `reviewed` (`service.rs:543`, `detail` = the verdict, matched exactly by `portal/src/merge_request_timeline.rs:126`),
  and, with a body, one whole-request `review.comments` row (`service.rs:552-566`). So per-verdict history already
  exists as timeline rows; the reviewers row does not keep it.
- A new column on `review.reviewers`, `comments` or `timeline_events` would make `migrate` refuse the live host
  (`ADDED_COLUMNS` / `refuse_stale_tables`, `modules/review/src/lib.rs:231-285`), and archcheck bans
  `ALTER TABLE` in module source (`tools/archcheck/src/main.rs:208`). New `CREATE TABLE IF NOT EXISTS` tables
  through `lifecycle::Ddl` are create-only. Precedent: `tracker.step_extensions`
  (`modules/tracker/src/step_event_schema.rs:23`) and the home-activity plan's pins table. **This plan needs no
  forward migration.**
- A missing JSON key in an op body zero-fills (`core/opsapi/src/databind.rs:34`), so new op parameters are additive
  on the wire: an old CLI or the portal sends none and gets an empty model.
- The CLI: `mr approve` / `mr request-changes` go through `verdict()` and `give_verdict`
  (`tools/tracker-cli/src/mr.rs:693-748`), which `review pass|reject` reuses (`review_cmd.rs:86`); `mr comment` is
  `mr.rs:650-672`. `review start` saves the source head per merge request in the session file
  `reviews/<profile>/<session>.json` (`review_cmd.rs:16-57`). `--model` else `TRACKER_MODEL` is the CLI's rule
  (`items.rs:34-38`); `--agent` has no environment fallback.
- Tracker's provenance caps: model at most 64 bytes (`trackerapi::MAX_MODEL_BYTES`, `api/tracker/api/src/items.rs:48`),
  agent type 1 to 256 bytes (`commit_schema.rs:35`). Review cannot import `trackerapi` (archcheck rule 5b).
- The portal mirrors the review structs field by field (`portal/src/gateway/review.rs:114` `Reviewer`, `:137` `ReviewComment`, `:220` `TimelineEvent`) and renders the
  comment author line in `templates/merge-request.html:75` and `merge-request-files.html:23`, the Reviewers panel row
  at `merge-request.html:164` (`merge_request_pages.rs:379-395`) and timeline rows through
  `merge_request_timeline.rs:16-130`.

### Overlap (why not extend / depend on X)

- **`accountsapi::ActorLabel` / `ActorKind`** (`api/accounts/api/src/actor_labels.rs`): says whether an account is
  an agent and whose; it is derived from accounts and knows no model. SWG-12 wants the model and agent type the writer
  declares. The new fields sit beside it; it is not changed.
- **`timeline_events.detail`**: free text already holding the verdict, matched exactly by the portal. Packing a model
  into it would be a hidden encoding and break that match.
- **tracker step events** (`tracker.step_events.model`): record the author's step (start, submit, finish), not a
  reviewer's verdict; `review pass|reject` writes none (`review_cmd.rs:3`), and review cannot read tracker.
- **New columns on existing review tables**: rejected above (forward migration). Two side tables keyed by the row they
  describe are the create-only form of the same data.

### Decisions this plan makes (owner may overrule on approval)

1. **Storage**: `review.verdict_provenance` keyed by the `reviewed` timeline event id and `review.comment_provenance`
   keyed by the comment id, each `REFERENCES` its parent `ON DELETE CASCADE`, columns `model` and `agent_type`. A row
   is written only when either value is non-empty, in the transaction that writes the parent. Rows written before this
   plan have none and show nothing. No backfill.
2. **Per verdict**: each `reviewed` timeline row carries its own model; a `Reviewer` whose state is a verdict
   (approved or changes requested) shows the provenance of that reviewer's latest `reviewed` row on the merge request;
   a reviewer back at `requested` shows none.
3. **Caps**: `reviewapi::MAX_MODEL_BYTES` = 64 and `MAX_AGENT_TYPE_BYTES` = 256, the tracker values, defined in
   `reviewapi`; a value over the cap or with a control character is Invalid. No slug format check, as in tracker.
4. **CLI source**: `review start <mr>` requires `--agent <type>` and a model (`--model`, else `TRACKER_MODEL`) and saves
   both in the review session file for the whole session (one reviewer agent per session), beside the per-merge-request
   heads; they stay after a verdict. `review pass|reject` and `mr comment` send the session's saved values, so no extra
   `review.get` per comment. `--agent` / `--model` on `mr approve`, `mr request-changes` and `mr comment` override them
   and are optional there (a person may comment without them). The reviewer learns its model slug from its brief: the
   main session writes `--agent core-reviewer --model <slug>` into the `review start` command it hands over.
5. **Public pages show it too**: `publicGet` / `publicTimeline` return the same structs; a model slug and agent type
   are not personal data (commit trailers with the same values are already public).

## Invariants

1. A verdict's or comment's provenance commits in the same transaction as the verdict or comment; there is never a
   provenance row without its parent, nor a parent written with a model whose provenance row is missing.
2. An op body without `model` and `agent_type` behaves exactly as today (no row, empty fields on read).
3. No existing review table changes shape; `ADDED_COLUMNS` is untouched.
4. A purge of a merge request or a comment removes its provenance (cascade); provenance holds no user id or handle.

## Steps

### Step 1 (SWG-191): Mockups for the model on reviews [mockup-implementer, sonnet, medium]

(a) `UILayout/portal/merge-request.html`, `merge-request-files.html`, `merge-request-anon.html`.
(b) First: the mockup is the spec for steps 5 and 6.
(c) Next to the author on a comment's author line, after the handle: the agent type and the model as one muted chip
(`core-reviewer · claude-opus-5-5`); the same chip on each Reviewers panel row and on a `reviewed` timeline row (one
row per round, so round 1 and round 2 can differ). A comment without provenance (a person in the portal) shows no
chip. The main session republishes the changed mockups to the Lore Portal mockups artifact.
(d) Ugly is fine; the owner restyles later.

### Step 2a (SWG-192): reviewapi op parameters and every caller [core-implementer, sonnet, medium]

(a) `api/review/api/src/lib.rs`: `User::review` and `User::comment` gain `model: String, agent_type: String` (after the
existing parameters), plus `MAX_MODEL_BYTES` = 64 and `MAX_AGENT_TYPE_BYTES` = 256 with their docs. Every caller of the
two methods passes `String::new()` twice: `modules/review/src/service.rs` (the impl), `modules/review/src/conformance.rs`
(`:411,508,519,536`) and the review tests (`comment_tests`, `write_access_tests`, `mentions_tests`, `create_tests`,
`state_tests`, `activity_tests`, `timeline_tests`, `purge_tests`, `public_reads_tests`, `rules_tests`,
`override_tests`, `list_review_state_tests`, `tests.rs`). No behaviour change.
(b) The signature change is mechanical and touches about 14 files; doing it alone keeps step 2b inside one agent.
(c) The rpc macro gives each request `Default` and `#[serde(default)]` (`tools/rpc-macro/src/lib.rs:501-504,529`), so
the HTTP body stays additive; the portal and the CLI send JSON and do not break.
(d) `cargo test -p review -p reviewapi` green, unchanged results.

### Step 2b (SWG-193): review write path: provenance tables and writes [core-implementer, opus, medium]

(a) `modules/review/src/lib.rs` (DDL of `review.verdict_provenance` and `review.comment_provenance`, placed after
`review.timeline_events` and `review.comments` in the DDL string), `service.rs` (`review`, `comment`),
`timeline_store.rs` (`insert_timeline_tx` returns the new row's id, via `RETURNING id`; today it returns `()` and makes
the id in SQL, `:29-50`), `insert_comment_tx` (already returns the comment), a small store helper for the two inserts,
new tests.
(b) After 2a; reads (step 3) build on these rows.
(c) Validate both values before `begin_write` (Invalid over the cap or with a control character), so a refused call
changes nothing. In `review`, insert the `verdict_provenance` row for the `reviewed` timeline id and, when the body
made a comment, a `comment_provenance` row for it. In `comment`, a `comment_provenance` row. Rows only when either
value is non-empty. Both tables through `Ddl`, no `ALTER`, no `ADDED_COLUMNS` entry.
(d) Tests: a verdict with model and agent writes both rows; without them writes none; over-cap and control characters
are Invalid and leave the reviewer row unchanged; deleting the merge request removes the rows. `cargo test -p review`.

### Step 3 (SWG-194): review read path: provenance on Reviewer, ReviewComment and TimelineEvent [core-implementer, opus, medium]

(a) `api/review/api/src/lib.rs` (`Reviewer`, `ReviewComment`, `TimelineEvent` gain `model` and `agent_type`,
`#[serde(default)]`). In `modules/review`: every query that feeds the `reviewer()` row mapper (`store.rs:145`):
`reviewers` (`:795`), `reviewers_of` (`:802`, behind `list` with review state and `public_reads.rs:96`),
`reviewers_tx` (`:845`) and `set_reviewer_state_tx` (`:389`, the `Reviewer` that `review` itself returns); the comment
reads behind `get` and `publicGet`; the timeline reads behind `timeline` and `publicTimeline`.
(b) After 2b; the clients (steps 4 and 5) read these fields.
(c) LEFT JOIN the provenance tables. A `Reviewer` takes decision 2's value (latest `reviewed` row of that user on the
merge request, by `created_at` then id, only while the state is a verdict). `TimelineEvent` fills it for `reviewed`
rows only. No path may return the fields empty while a row exists: every query behind the mapper joins.
(d) Tests: two rounds by one reviewer with different models: the timeline shows both, `get`'s `Reviewer`, `list` with
review state and the `review` op's return show the second; a reviewer reset to `requested` shows none; the public reads
return the fields. `cargo test -p review`.

### Step 4 (SWG-195): tracker CLI and the reviewer's commands [core-implementer, sonnet, medium]

(a) `tools/tracker-cli/src/review_cmd.rs` (`start` requires and saves `--agent` and the model; `pass|reject` send them),
`mr.rs` (`verdict`/`give_verdict` and `comment` send `model`/`agent_type`; `mr show` prints them on each reviewer
line), the `step comments` listing, the usage text, `mr_tests.rs` and the review command tests. In the same commit,
so no review in between runs a command that now fails: `.agents/skills/lore-merge-request/SKILL.md` (`:130`, `:153` and
every other `review start`), `.claude/agents/core-reviewer.md` and `.agents/plugins/swarog/agents/core-reviewer.md`
gain `--agent core-reviewer --model <model>`, and the brief template that hands the reviewer its commands names the slug.
(b) After step 3 (`mr show` reads the new fields).
(c) Decision 4. The session file (`Reviews`, `#[serde(default)]`) gains top-level `agent` and `model`; a file saved by
the old CLI reads them empty, and then `pass|reject` refuse with "run `tracker review start <mr> --agent … --model …`".
Values with a newline are refused as the CLI already does (`mr_tests.rs:1006`).
(d) Tests: `review start` without `--agent` or without a model is a usage error, `TRACKER_MODEL` counts; `pass` sends the
saved values; `mr comment` in a started session sends them, flags override, no session sends nothing; `mr show` prints
`(core-reviewer, <model>)`. `cargo test -p tracker-cli`.

### Step 5 (SWG-196): portal gateway, page models and fakes [mockup-implementer, sonnet, medium]

(a) `portal/src/gateway/review.rs` (the mirror structs gain the two fields, `#[serde(default)]`),
`merge_request_pages.rs` (`shown_comment`, `reviewer_row`), `merge_request_timeline.rs` (the `reviewed` row),
`fake_gateway/review.rs` (fake data with and without provenance) and their tests.
(b) After step 3; step 6 renders what this step puts on the page models.
(c) The page models carry one optional "by" text (`<agent_type> · <model>`, either part left out when empty, none when
both are empty).
(d) Tests on the page models: provenance present, half present and absent. `cargo test -p portal`.

### Step 6 (SWG-197): portal templates [mockup-implementer, sonnet, medium]

(a) `portal/src/templates/merge-request.html` (comment author line, replies, Reviewers panel row, timeline row),
`merge-request-files.html` (comment author line), `portal.css` only if a muted chip class is missing.
(b) Last of the portal work; follows step 1's mockup.
(c) Render the chip from step 5's text; nothing when absent. Visitors get the same template, so the public page shows
it too (`merge-request-anon.html` is only a mockup).
(d) Template tests that render a page with and without provenance. `cargo test -p portal`.

### Step 7 (SWG-198): Contract baselines and conformance [core-implementer, sonnet, medium]

(a) `docs/reference/public-api-baseline/reviewapi.txt`, `docs/reference/contract-golden/`, any conformance entries the
new parameters need.
(b) At the end of the code steps (owner's rule: no per-step golden bless).
(c) No splitproof: no op, route or edge wiring is added; the fields ride existing op bodies. Bless per `.agents/shared/core-rules.md` (the porcelain check before `--bless-*`); run
`cargo test -p apikeysctl` (no op added, the routes must still match), `conformancecheck --deny-gaps`, archcheck and
contract-golden.
(d) The gates above green.

### Step 8 (SWG-199): Docs [docs-writer, sonnet, medium]

(a) `docs/reference/tracker-cli.md` (review start/pass/reject, mr approve/request-changes/comment, mr show),
`docs/reference/lorehub.md` (review section), `.claude/rules/domain-modules.md` review bullet
(the two provenance tables and the op parameters). The reviewer's commands changed in step 4.
(b) Last: documents landed behaviour.
(c) Closes SWG-12 in the commit.
(d) None (prose).
