# Step file per task and a merge gate that honours changes requested
Version: 3

Priority: now
Area: tracker

## Context

Owner, 2026-12-20, about SWG-438 and SWG-500: "to ostatnio jest problematyczne"; after the diagnosis and the proposal
(SWG-438 first, SWG-500 as a server fix plus a CLI guard): "tak zrob jeden plan na oba".

Plan review (2026-12-20) changed one approved part: the CLI guard for SWG-500 is dropped. The view the CLI reads has no
`review_required` and no "this reviewer still counts" flag, so a CLI copy of the gate disagrees with the server on a
repository with review off and on a reviewer who lost `write`/`review`, and on an old host `step finish --override`
would merge without recording the override (`mr_merge.rs:71-72` overrides only a blocked view). The server's
`merge_blockers` stays the one authority (Step 2); until the host is redeployed the step commands keep today's answer.
The owner confirms this at approval.

Outcome:

- SWG-438: one coordinator session can run two plan steps at once (two slots, two implementer subagents sharing the
  session id). `step start` of the second step no longer replaces the first step's saved baseline, so `step submit` and
  `step finish` of the first step keep working.
- SWG-500: a reviewer's current `changes_requested` blocks the merge in every reader of the gate (`mr show`,
  `step status`, `step finish`, `mr merge`, the portal), also when that reviewer has reached the round limit. Only the
  author's override at the current source head lifts it, as today.

Excluded: the `tracker-cli-harness-support` draft (`--session`, `--config-dir`, Antigravity session ids, persisted slot
config) — it touches the same files and goes after this plan; claim files (one map per session under a lock,
`claims.rs:12,65`, not affected); review files (`reviews/<profile>/<session>.json` hold one entry per merge request,
`review_cmd.rs:36,87`, not affected); cleanup of old step files; any other round-limit semantics; schema, event or
contract changes.

Order against other work: the `tracker-cli-harness-support` plan (untracked draft
`docs/plans/2026-12-20-1120-tracker-cli-harness-support-plan.md`, not synced) rewrites `session.rs`, `config.rs`,
`step_start.rs`, `step_submit.rs` and `step_finish.rs`; it starts after Step 1 of this plan has merged and re-reads its
anchors. `real-world-shop` and `outbound-webhooks` run in other sessions' slots and touch none of these files. Steps 1 and 2
touch disjoint files; the coordinator runs Step 1 alone (it is the fix that makes two steps of one session safe), then Step 2.

### Facts the plan rests on

Read 2026-12-20 on master bc287bd6:

- `tools/tracker-cli/src/config.rs:138`: `step_path(name, session)` is `steps/<profile>/<session stem>.json`; `step_files`
  (`:143`) lists the json files of `steps/<profile>`. One `Baseline` (`task`, `baseline`, `agent`,
  `step_start.rs:48`) per file.
- Writers: `save_baseline` (`step_start.rs:397`) and `move_step` (`step_start.rs:209-221`, take-over and cwd adoption).
  Readers: `in_cwd` (`step_start.rs:437`), `in_slot` (`:480`), `other_step` (`:168-205`, scans every file of the
  profile, skips the own stem, matches `task`), `saved_baseline` (`step_submit.rs:331`, called by submit `:418` and by
  finish `step_finish.rs:432`). Every reader filters on `saved.task == key`, so a file overwritten by another task reads
  as "this session holds no baseline".
- Seen in real-world-shop 2026-12-20: step 4's review-round implementer ran `step start SWG-373` in the coordinator
  session that held SWG-375; `step submit SWG-375` failed with exit 1 "this session holds no baseline".
- A step may be in flight in a slot with today's binary (slot-2 SWG-381 at 16:53Z; SWG-426 merged since, `129a645c`): its
  step file is in the old `<stem>.json` layout.
- The session stem is percent-encoded (`session_tests.rs:62`: `.` and `/` become `%2E`, `%2F`), so it holds no `.` or `/`.
- `modules/review/src/rules.rs:116-151` `merge_blockers`: when `rules.review_required` is off, the author's override is
  at the current source head, or ANY counting reviewer has `rounds >= rules.round_limit`, it returns no review blockers,
  so a current `changes_requested` of a reviewer at the round limit stops blocking. Default round limit 2
  (`DEFAULT_ROUND_LIMIT`); our Lore flow's second round is the punch-list check, so a rejected punch list opens the gate.
  Documented as intended in `docs/reference/lorehub.md:307-311`.
- Seen on real-world-shop !186 (SWG-380) 2026-12-20: "reviewer #7285 changes_requested round 2 current", "approvals 0",
  "merge allowed yes"; `step status SWG-380` answered "may merge".
- `merge_blockers` is the one gate function: `get` (`public_reads.rs:118,160`), `list` with `with_review_state` and
  `publicGet` all go through `Service::gates` (`public_reads.rs:211-245`).
- The CLI readers trust the server: `step.rs:326` (`compute` answers `MergeAllowed` from `merge_allowed`),
  `step_finish.rs:384-388`, `mr::allowed` (`mr_merge.rs:70-90`), `mr show` (`mr.rs:215`). They need no change once the
  gate is right.
- The old rule is also stated in `rules.rs:113-115` (doc of `merge_blockers`), `api/review/api/src/lib.rs:333-337` (doc of
  the view's `merge_blockers`) and `lib.rs:377-380` (doc of `round_limit`); the public-API baseline and contract goldens
  hold no doc text. `write_access_tests.rs:~366-395` asserts the old rule (round limit 1, Rex requests changes, gate open,
  "a writer at the round limit", repeated across a write revoke and regrant).
- The tracker CLI talks to the host gateway (swarog.arcx.dev); the review module there changes only on a host redeploy.

## Steps

### Step 1 (SWG-519): Step baseline file per session and task [core-implementer, opus, medium]

(a) `tools/tracker-cli/src/config.rs` (`step_path`, `step_files`), `step_start.rs` (`save_baseline`, `in_cwd`, `in_slot`,
`other_step`, `move_step`), `step_submit.rs` (`saved_baseline`), `step_finish.rs` (its `saved_baseline` call), their
tests (`step_start_tests.rs`, `step_submit_tests.rs`, `step_submit_fixtures.rs`), and `docs/reference/tracker-cli.md`
where it names the step file.

(b) First: the coordinator needs it before it can run Steps 2 and 3 in parallel slots, and the harness-support plan
rewrites the same functions afterwards.

(c) How:
- Layout: `steps/<profile>/<session stem>/<TASK>.json` (task key upper-cased, so `swg-7` and `SWG-7` are one file).
  `step_path(name, session, task)` returns it; every writer and reader passes the task. The session of a file is its
  directory name (the stem holds no `/` or `.`).
- `other_step` looks for `<other stem>/<TASK>.json` in each session directory of the profile, `from` being the
  directory name; the own session's directory is skipped, so a file of another task of the same session is never
  "another session's".
- Legacy files, read only: when no per-task file exists, the readers (`in_cwd`, `in_slot`, `saved_baseline`,
  `other_step`) fall back to the old `steps/<profile>/<stem>.json` (`step_files`, which lists only files) when its
  `task` is the asked task; a per-task file wins over a legacy one. No migration: new writes (`save_baseline`,
  `move_step`) go to the per-task path only; `move_step` from a legacy source removes that legacy file, as it removes
  the source today. So a step in flight with the old binary (SWG-381) still submits and finishes after the rebuild.
- `move_step`'s crash-safety order (lease, own file, old file) stays.
- Tests (revert the fix and each fails):
  - one session starts SWG-1 then SWG-2; submit of SWG-1 finds its own baseline (the SWG-438 scenario), and the two
    baselines differ;
  - take-over of SWG-1 from another session moves only that task's file and leaves that session's SWG-2 file;
  - a legacy `<stem>.json` naming SWG-1 is read by start re-run, submit and finish; a per-task file for SWG-1 wins
    over it; take-over from a legacy file of another session moves it to the per-task path and removes it;
  - a legacy file naming SWG-2 is not read for SWG-1.
- Verification: `verifyctl test -- -p tracker-cli`.

Closes SWG-438.

### Step 2 (SWG-520): The round limit no longer lifts a current changes_requested [core-implementer, opus, medium]

(a) `modules/review/src/rules.rs` (`merge_blockers` and its doc comment `:113-115`), `modules/review/src/rules_tests.rs`,
`modules/review/src/write_access_tests.rs` (`~366-395`, asserts the old rule), `docs/reference/lorehub.md:307-311`, and in
`api/review/api/src/lib.rs` the docs of the view's `merge_blockers` (`:333-337`) and of `round_limit` (`:377-380`).

(b) The authority of SWG-500: one function decides `merge_allowed` for every reader (`mr show`, `step status`,
`step finish`, `mr merge`, the portal).

(c) How:
- New rule: with `review_required` on and no override at the current head, every counting reviewer's current
  `changes_requested` is a blocker, at any round. A reviewer at the round limit lifts only the approvals requirement
  (the "N of M required approvals" blocker). `review_required` off and the override keep lifting both.
- Semantic change, recorded: the commit message says the round limit stops lifting changes requested, and
  `lorehub.md` states the new rule (rules.rs doc comment too). No schema, event or contract shape change; the
  `RepositoryRules` fields keep their meaning except this.
- Tests in `rules_tests.rs` (Postgres, through `Service::get`): round limit 1, a reviewer requests changes at the head →
  blocked with the "requested changes" blocker (fails on master: allowed); the same with no verdict and 0 approvals →
  allowed (the limit still lifts approvals); an override at the head → allowed. `write_access_tests.rs`'s round-limit case
  changes to the new rule (blocked while Rex counts, open once Rex lost `write` and so no longer counts). Existing
  `override_tests.rs` and `list_review_state_tests.rs` stay green.
- Verification: `verifyctl test -- -p review` (Postgres: one rollout at a time, `safe-verification` skill).
- Host: the fix reaches `tracker` users only after a redeploy of the host (`profile-lorehub`); the main session asks
  the owner for that redeploy after the merge, and does not redeploy without the owner's go.

Closes SWG-500.

### Step 2b (SWG-529): Portal fake gate and the round-limit help text follow the new rule [mockup-implementer, sonnet, medium]

(a) `portal/src/fake_gateway/review.rs` (its copy of `merge_blockers`, ~397-420) and the portal test that drives it, `portal/src/templates/repo-settings.html:117`, `UILayout/portal/repo-settings.html:217`.

(b) After Step 2 (merged, Lore 4853): the fake must follow the rule review now has; before Step 3's live check.

(c) How:
- The fake's gate follows Step 2's rule: with review required and no override at the head, a current `changes_requested` blocks at any round; the round limit lifts only the approvals blocker; review off and the override lift both. Its doc comment says it mirrors `modules/review/src/rules.rs` `merge_blockers`.
- A portal test (where the existing fake-gateway gate tests live) of changes requested by a reviewer at the round limit shows the gate closed with the requested-changes blocker; on master it shows it open.
- The help text says the round limit is how many verdicts one reviewer gives before the gate stops waiting for approvals; changes requested at the head still block. Same wording in the template and the mockup.
- After the merge the main session republishes the mockup's claude-artifacts copy (Lore Portal mockups).
- Verification: `verifyctl test -- -p portal`.

Part of SWG-500.

### Step 3 (SWG-521): Live check with the owner [main, opus, medium]

(a) No code. (b) Last: needs Steps 1-2 merged, the tracker rebuilt in the main folder and the host redeployed.

(c) How:
- One coordinator session starts two steps of a plan in two slots; both submit and finish (or, with no plan step at
  hand, two `step start` + `step submit` of throwaway tasks on draft requests, closed afterwards).
- On a merge request with a reviewer's round-2 `changes_requested` at the head: `mr show` prints "merge allowed no"
  and the blocker, `step status` is 121.
- Findings are filed as tracker issues linked discovered-from this step's task; then the plan is set `done`.

## Errata

- 2026-12-20, Step 2 (review of !197): the step text said the write-access case is "open once Rex lost `write`". With one approval required, a Rex who no longer counts leaves "0 of 1 required approvals", so the gate stays closed; the test asserts that. The rule as stated is unchanged; that sentence was wrong.
- 2026-12-20, Step 2 (review of !197, owner ruling "ok to tak zrob"): the portal's test fake `portal/src/fake_gateway/review.rs:397-420` repeats `merge_blockers` with the old round-limit rule, and the help text of the round limit (`portal/src/templates/repo-settings.html:117`, mockup `UILayout/portal/repo-settings.html:217`) states the old rule. Step 2 merged as is (Lore 4853, git 889907cb); Step 2b brings the fake and the text to the new rule.
