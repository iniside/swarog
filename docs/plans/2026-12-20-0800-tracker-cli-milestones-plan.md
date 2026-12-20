# Tracker CLI: milestones and the roadmap
Version: 1

Priority: next
Area: tracker

## Context

Owner, 2026-12-20: "mamy juz obsluge roadmap, teraz trzeba zaktulizowwac tracker-cli zeby dzialalo z tym", then, on the
proposed command set: "narazie wystarczy roadmapa, milestony"; agents get milestone access ("ok"), and "glowna sesja
powinna byc tez w stanie edytowac/tworzyc roadmape i milestony"; the item's milestone is a `set-fields` flag ("ok").

Outcome: the `tracker` CLI reads the roadmap (milestones with progress, one milestone in detail), creates, edits,
closes, reopens and deletes milestones, puts an item on a milestone or takes it off, and shows an item's milestone in
`show` and `list`. The agent implementer role may read milestones and set an item's milestone; the agent reviewer role
may read them; the main session (the `tracker` role key, `SWAROG_TRACKER_API_POLICY`, which already names every
milestone op) does all of it.

This lifts decision D6 ("No CLI command") of `docs/plans/2026-12-18-2215-tracker-f2-milestones-plan.md` for milestones
only. Excluded: CLI commands for duplicate pairs and merge (`duplicatePairs`, `resolvePair`, `mergeItems`; owner: the
roadmap and milestones are enough for now), any server, contract or schema change, the portal, the C# client, Weles,
admindiff and admincheck. No new module, op, event or table.

### Facts the plan rests on

- Server ops, all landed in F2 (`api/tracker/api/src/lib.rs:485-631`, `User` trait): `tracker.listMilestones`
  (`/tracker/projects/{id}/milestones/list`, body `{}`, answers `Milestones { milestones: [MilestoneRow { milestone,
  done, total, not_done, top }], unassigned_open }`), `tracker.getMilestone` (`.../milestones/get`, `milestone` a
  canonical lowercase uuid, answers `MilestoneDetail { row, plans, activity }`), `tracker.createMilestone`
  (`/tracker/projects/{id}/milestones`, 201: `title`, `description`, `due_date` YYYY-MM-DD or empty, `on_behalf_of`,
  `model`), `tracker.editMilestone` (`.../milestones/edit`: `milestone`, `expected_version`, `title`, `description`,
  `due_date`, `clear` from `MILESTONE_CLEARABLE` = description, due_date; a write changing nothing is Invalid),
  `tracker.setMilestoneState` (`.../milestones/state`: `state` open|closed), `tracker.deleteMilestone`
  (`.../milestones/delete`, 204). `Items` trait (`api/tracker/api/src/items.rs:743-763`): `tracker.setItemMilestone`
  (`/tracker/items/{key}/milestone`: `expected_version`, `milestone` uuid or empty for none, `on_behalf_of`, `model`;
  answers the `Item`; a closed milestone, or the milestone the item is already on, is Invalid). Writes need project
  `write`; milestone titles are unique per project ignoring case (D9 of the F2 plan).
- `Item` and `ItemSummary` carry an optional `milestone` (`{id, title}`, `ItemMilestone`,
  `api/tracker/api/src/milestones.rs:73`); `listItems` already filters `milestone:"<title>"`, `no:milestone`,
  `has:milestone` and returns the summary field when `--fields milestone` asks for it, so `tracker list` needs no request
  change, only output.
- The CLI: `tools/tracker-cli/src/routes.rs` (`ROUTES`, one literal per op, `routes_tests.rs` pins them), dispatch and
  `USAGE` in `main.rs:264-347` and `:90-222`, project routes through `projects::call` (key → uuid cache),
  `items.rs` (`set_fields`, `render` for `show`, `list`, `area_id` resolving a name to an id the way a milestone title
  will be resolved, `expected_version`/`version` for `--expected-version | --current`), `claims::summary` (the one-line
  item form `list`, `ready` and `mine` print). Tests use the scripted HTTP fakes of `test_support.rs`.
- Policies (`scripts/lib/tracker.sh`): `SWAROG_TRACKER_API_POLICY` holds all eight milestone user ops already (F2 step
  8); `SWAROG_AGENT_IMPLEMENTER_API_POLICY` and `SWAROG_AGENT_REVIEWER_API_POLICY` hold none. They are pinned by
  `tools/apikeysctl/src/tests.rs` `the_agent_role_policies_name_only_the_ops_each_role_may_call` (exact want lists plus
  deny lists) and read by `scripts/lore-install.sh:437-438` (`ensure_api_role`, which resets an existing role's policy
  on a rerun) and `scripts/lorehub-export/docker-bootstrap.py:309-310`.
- `claims::summary` is also the first line of `show` (`items.rs:209`). With `milestone` selected, an item on none answers
  `{id: "", title: ""}`, not an absent field (`api/tracker/api/src/item_types.rs:113`, `modules/tracker/src/item_list.rs:52`);
  `ready` and `mine` never select it (`CLAIM_SUMMARY_FIELDS`, `items.rs:219-232`).
- The apikeysctl deny lists already name every milestone op for both roles (`tools/apikeysctl/src/tests.rs:463-484`,
  `:518-533`), so D5 removes entries there rather than adding them.
- E2E: `cmd/server/tests/tracker_cli.rs` (`the_cli_runs_an_agent_through_a_project_on_behalf_of_its_parent`) runs the
  real binary against a monolith on Postgres, so it runs only as `verifyctl test -- -p server --test tracker_cli`. Every
  call there uses `dev-key-server` (policy `full`, `:24`, `:290-296`); the agent profile inherits it
  (`tools/tracker-cli/src/agent.rs:190,200`) and the agent is a project `contributor` (`:383`, holds `write`). So the e2e
  cannot see a role policy; D5 is pinned by the apikeysctl exact want lists.
- `items.rs` helpers `is_uuid` (`:103`), `expected_version` (`:362`) and `version` (`:371`) are private.

### Overlap: why not extend X

- **`tracker link` / `unlink`**: refuse the milestone link kind by design (F2 D1); the item's milestone goes through
  `setItemMilestone` only.
- **`--area` resolution (`area_id`)**: the same shape (uuid passed through, else a name looked up in one list call), but
  areas are an item field sent inside `setFields` while the milestone is its own op with its own version bump, so
  `set-fields --milestone` makes a second call (D3) instead of a field in the first.
- **`project show`**: project metadata only; the roadmap is its own command group, as `doc` is for documents.

### Decisions (proposed; approval of the plan approves them)

- **D1 Commands.** One group `milestone`:
  `milestone list [--project <key>]` (the roadmap: one line per milestone with state, due date, done/total and the
  not-done breakdown, open first as the server orders them, then the open items on no milestone), `milestone show <m>`
  (the row, description, top items, plans with done/total steps, the last activity rows), `milestone create <title>
  [--due <YYYY-MM-DD>] [--body <text> | --body-file <path|->]`, `milestone edit <m> (--expected-version <n> | --current)
  [--title <t>] [--due <d>] [--body … | --body-file …] [--clear description|due]...`, `milestone close|reopen <m>
  (--expected-version <n> | --current)`, `milestone delete <m> (--expected-version <n> | --current)`; every one takes
  `--project`, the writes `--on-behalf-of` and `--model` as the item writes do. `--body` is the milestone description
  and `--due` its due date (`--clear due` sends `due_date`).
- **D2 Naming a milestone.** `<m>` is a milestone uuid (passed through) or its title, matched ignoring case against one
  `listMilestones` call of the project, closed milestones included; an unknown title is a usage error listing the
  project's titles (as `--area`). `--current` reads the version from that same list answer; no second read. The uuid test and the
  `--expected-version | --current` parsing are `items.rs`'s, made `pub(crate)`, not copied.
- **D3 Item milestone.** `set-fields <item> --milestone <m>` puts the item on `<m>` (resolved in the item key's project as
  in D2), `--clear milestone` takes it off; `milestone` is handled by the CLI and never sent in `setFields`'s `clear`.
  `--milestone` with `--clear milestone` is a usage error before any I/O. The milestone is resolved before any write, and
  a closed one is refused from the list answer the resolver holds, before any write. With only the milestone given, one
  `setItemMilestone` call at the item's version. With other fields as well, `setFields` first, then `setItemMilestone` at
  the version `setFields` answered, skipped when that answer already carries the same milestone id (or none under
  `--clear milestone`), as it is also skipped, with nothing written, when only the milestone is given and the item read
  under `--current` already has it. A second call that still fails (a race: Conflict, or the milestone closed meanwhile)
  reports that the fields were set and at which version.
- **D4 Output.** `claims::summary` appends `[<title>]` when the item's `milestone.title` is non-empty, so
  `list --fields milestone` shows the column and `show` (whose first line is `summary`) shows it there; `render` adds no
  second milestone line. `ready` and `mine` are unchanged (they never select the field). `--json` prints the server's
  answer as every command does.
- **D5 Agent roles.** `SWAROG_AGENT_IMPLEMENTER_API_POLICY` gains `tracker.listMilestones`, `tracker.getMilestone` and
  `tracker.setItemMilestone`; `SWAROG_AGENT_REVIEWER_API_POLICY` gains `tracker.listMilestones` and
  `tracker.getMilestone`. Milestone create, edit, state and delete stay out of both (their deny lists say so); the main
  session does those with the `tracker` role key.
- **D6 Verification.** Each code step runs `cargo test -p tracker-cli` (and `-p apikeysctl` where named); the e2e runs
  once (step 3) under `verifyctl test` per the `safe-verification` skill. The role policies (D5) are pinned by the
  apikeysctl test, not the e2e (Facts). No splitproof: no server change, and the ops are
  proven through gateway-svc by F2 step 17.

## Steps

### Step 1a (SWG-391): Roadmap reads and the milestone resolver [core-implementer, sonnet, medium]

(a) `tools/tracker-cli/src/routes.rs` (`Route` literals for listMilestones and getMilestone, paths as in Facts) and
`routes_tests.rs`; a new `tools/tracker-cli/src/milestones.rs` (`milestone list`, `milestone show`, and the D2 resolver,
`pub(crate)`, returning the milestone row with its id, title, state and version) with `milestones_tests.rs`; `items.rs`
(`is_uuid`, `expected_version` and `version` become `pub(crate)`); `main.rs` (dispatch rows, `USAGE` lines, `mod`) and
`main_tests.rs` (a `help milestone` prefix case beside the `mr` ones).
(b) First: every later step uses the resolver. (c) D1 (reads) and D2. Tests (scripted fakes): `list` rendering (an empty
roadmap, a closed milestone, the unassigned count) and `show` rendering (description, top items, plans, activity);
resolution ignoring case, closed milestones included, uuid passthrough without a list call, an unknown title listing the
titles; `help milestone`. Verification: `cargo test -p tracker-cli`.

### Step 1b (SWG-392): Milestone writes [core-implementer, sonnet, medium]

(a) `routes.rs` (createMilestone, editMilestone, setMilestoneState, deleteMilestone) and `routes_tests.rs`;
`milestones.rs` (`milestone create|edit|close|reopen|delete`) and `milestones_tests.rs`; `main.rs` (dispatch, `USAGE`).
(b) After step 1a (the resolver). (c) D1 (writes). `on_behalf_of`, `model` and `--body`/`--body-file` through
`items::on_behalf_of`, `items::model`, `items::body`. `create` sends empty `due_date` and `description` when not given.
`edit` with no change flag is a usage error before any I/O; `--clear` takes `description` or `due` only. `delete`'s 204
prints `deleted <title>`. Tests: `--current` taking the version from the resolver's list answer (no other read) and
`--expected-version` sending the given one; `edit` sending only the given fields and mapping `--clear due` to `due_date`;
`close`/`reopen` sending `closed`/`open`; each write's request path and body; `edit` with nothing to change refused
without a call. Verification: `cargo test -p tracker-cli`.

### Step 2a (SWG-393): An item's milestone through set-fields [core-implementer, sonnet, medium]

(a) `routes.rs` (`tracker.setItemMilestone`) and `routes_tests.rs`; `items.rs` (`set_fields`: `--milestone`,
`--clear milestone`) and `items_tests.rs`; `main.rs` (`USAGE` for `set-fields`, and the `--clear` field list in the prose
at `main.rs:192-193` gains `milestone`).
(b) After step 1a (the resolver). (c) D3. Tests: `--milestone` alone makes exactly one call (`setItemMilestone`, no
`setFields`); with `--title` it makes `setFields` then `setItemMilestone` at the answered version; the second call
skipped when `setFields`' answer already carries that milestone; a closed milestone refused with no write at all; a failing
second call (scripted Conflict) reports the version the fields were set at; `--clear milestone` sends an empty milestone
and never reaches `setFields`' `clear`; `--milestone` with `--clear milestone` refused before any I/O.
Verification: `cargo test -p tracker-cli`.

### Step 2b (SWG-394): Milestone in the item output and the agent policies [core-implementer, sonnet, low]

(a) `claims.rs` (`summary`, D4) and `claims_tests.rs`; `items_tests.rs` (`show` with and without a milestone);
`scripts/lib/tracker.sh` (D5); `tools/apikeysctl/src/tests.rs` (the two want lists gain the D5 ops; remove
listMilestones, getMilestone and setItemMilestone from `deny_implementer` and listMilestones and getMilestone from
`deny_reviewer`; the write ops stay denied for both).
(b) After step 2a (the `items_tests.rs` edits follow its). (c) D4, D5. Tests: `summary` with a titled milestone, with
`{id: "", title: ""}` (no tag) and with no field (no tag); `show` printing the tag once. Verification:
`cargo test -p tracker-cli -p apikeysctl`.

### Step 3 (SWG-395): End-to-end milestone run [test-author, sonnet, medium]

(a) `cmd/server/tests/tracker_cli.rs` (extend the existing run with the same harness). (b) After steps 1a to 2b (code
final). (c) Through the real binary on a monolith, under the harness's `dev-key-server` (Facts: the e2e sees no role
policy): the human profile creates a milestone with `milestone create --due`, edits it, and reads it with `milestone
list` and `milestone show <title>`; the agent profile puts an item on it with `set-fields --milestone <title in another
case>`, and `list --fields milestone` and `show` print `[<title>]`; the human closes the milestone with `--current` and
the agent's `set-fields --milestone` on it is refused before any write (the item's version unchanged); the human deletes
it and `show` prints no tag. Each assertion must fail on the wrong branch it guards (for example a resolver that skips
closed milestones, or one matching case-sensitively). Verification: `verifyctl test -- -p server --test tracker_cli`, one
rollout per the `safe-verification` skill.

### Step 4 (SWG-396): Docs [docs-writer, sonnet, low]

(a) `docs/reference/tracker-cli.md` (Commands: the `milestone` group, `set-fields --milestone` and `--clear milestone`,
the `list` tag; Agent roles, `:486-489`: the milestone ops each role holds), `docs/roadmap/feature-tracker.md` (the Tracker
CLI row: milestones, lifting F2 D6 for milestones, duplicates still portal-only). (b) After the code. Verification: none
(prose).

### Step 5 (SWG-397): Hetzner role policies [main, opus, medium]

(a) The Hetzner host (`memory/hetzner-test-host.md`). (b) Last. (c) Redeploy with the host profile so
`ensure_api_role` resets `agent-implementer` and `agent-reviewer` to the new policies; then, from this machine with the
rebuilt `tracker` binary, `tracker milestone list --project SWG` with the main profile, and with an agent profile that
holds an `agent-implementer` key, if one exists. Verification: each answers.
