# Slot hardening: the open slot-mode bugs
Version: 5

Priority: next
Area: tracker

## Context

Owner, 2026-12-20, about the slot findings from the session-transcript review: slots are "konieczne, zeby na jednym PC
moglo pracowac kilka sesji nad tym samym kodem. jak to ogarnac", and on the proposal to check the open slot items and
bundle them into one small "slot hardening" plan: "tak zrob".

Outcome: slot mode keeps its shape (`parallel-session-slots`: one slot per orchestrator session under G:/lore-work over
the shared store, G:/Projects/swarog on `main` with the git copy). This plan closes the defects the trial and the
first two days of real use found in it, and closes the trial itself:

- SWG-228 and the `invalid path` failures: `tracker lore -- --repository <slot> <cmd> <paths>` runs Lore in the
  tracker's cwd, so path arguments resolve against G:/Projects/swarog and Lore answers "[Error] invalid path"
  (transcripts 2026-12-16..20: `lore diff` path filters of reviewers in a slot and in G:/References/swarog-review).
- SWG-229: `step start` in a slot prints Lore's "[Error] Not found" from the branch probe and then succeeds.
- SWG-227: `tracker plan add-step|tags` skips the tag check in a slot.
- SWG-224: main-session commits run inside `tracker main run -- bash -c '...'`, where the PreToolUse hooks cannot see
  the trailer and `--no-verify` checks; a `git commit -F` is never trailer-checked.
- SWG-136: `step finish` git copy when Lore main moved before the merge (filed 2026-12-16, before the slot finish of
  `parallel-session-slots` step 4b; that finish copies the merge revision's diff against its first parent and resumes
  a missing copy, so this plan proves it and closes the item, or fixes what the proof shows).
- SWG-222: the open trial step of `parallel-session-slots`.

Excluded: a per-branch workspace inside Lore (the owner's 2026-12-16 idea; a Lore change, not ours); SWG-307 (claim
file shared by subagents of one session, `later`), SWG-306 (Antigravity), SWG-308 (30-day refresh); the step-baseline
bugs SWG-92/109/110 (not slot-specific); merge-request id parsing (`mr show 118` → "merge request not found", a
separate item); `main run` program resolution (bare `bash` → WSL): after Step 5 no skill passes a shell to it. No
module, service, event, contract or schema change; tools/tracker-cli, .claude/hooks and prose only.

Order against other work: `tracker-cli-milestones` (SWG-391..397) landed on master 2026-12-20 09:11-09:48 (last merge
b4512d0a); it touched `main.rs` (help and dispatch), `args.rs`, `claims.rs` (`summary`), `items.rs`, `routes.rs`,
`milestones.rs` and `docs/reference/tracker-cli.md`, none of the functions this plan changes; the anchors below are
re-read after it. `real-world-shop` runs in another session's slot (SWG-370 in progress) and touches no file of this
plan. No ordering constraint remains.

### Facts the plan rests on

Read 2026-12-20 (researcher, then checked; re-read after b4512d0a, unchanged):
- `lore` passthrough (`tools/tracker-cli/src/lore.rs` ~118-150) runs `LORE_BIN` with `dir` `None`;
  `--repository` is parsed only as a global value flag (`GLOBAL_VALUE_FLAGS`) to locate the message argument.
  `Runner::run/capture` already take `dir: Option<&Path>` and set `current_dir` (`lore.rs` ~33-69). Step commands get
  the slot cwd through `LoreSteps.dir` (`step_start.rs:519,576`, `step_finish.rs` ~385).
- `parallel-session-slots` Facts (measured 2026-12-18): `lore --repository <dir> stage <path>` resolves `<path>`
  against the process cwd, not `<dir>`; run in the instance's directory it stages.
- `LoreSteps::find` (`lore_steps.rs` ~72) probes `branch info <name>` through `Runner::capture`, which inherits
  stderr (`lore.rs` ~92); exit 79 (`LORE_NOT_FOUND`) becomes `Ok(None)`. `step_start.rs` ~308 calls it before
  `branch create`.
- `plan::load_allowed` (`plan.rs` ~143) finds the root as the nearest ancestor with `.git` and returns `Ok(None)`
  (no check) without one. A slot has `.lore` and `.agents/shared/plan-tags.toml` but no `.git`; the main folder
  has both. `plan_cmd_tests.rs:167` depends on the process cwd.
- `main_run` (`slots.rs:442-459`) is `Command::new(program)` under `main_lock`; the `lore-commit` skill passes
  `C:/Program Files/Git/bin/bash.exe -c '<git add && git commit && lore sync && lore stage && lore commit && lore
  push>'`. The commit-msg hook (`.claude/hooks/commit_format.py`) checks subject and `Kind:` on every git commit; the
  trailer and `--no-verify` checks live only in `.claude/hooks/git_safety_hook.py` (PreToolUse). No Rust commit
  message checker exists.
- `step finish` (`step_finish.rs` ~497) copies `revision_paths(first_parent, merge revision)` from `lore --json
  revision diff`; an already merged request with no git copy found by `copy_sha` reruns only the copy.
- 2026-12-20 08:13 `tracker slot list`: slot-1 and slot-2 leased by two different sessions (SWG-392 of
  `tracker-cli-milestones`, SWG-369 of `real-world-shop`), i.e. two orchestrators ran in slots at once; both merged
  (4a9b4483, 2e320e5e).

### Decisions

- D1. `tracker lore` runs Lore with the process cwd set to the directory of a `--repository <dir>` (or
  `--repository=<dir>`) found anywhere in the arguments up to a bare `--` (Lore accepts global flags after the
  subcommand), and with the tracker's cwd otherwise. A relative value is made absolute against the tracker's cwd and
  passed to Lore in that absolute form, so Lore does not resolve it a second time from the new cwd. One place decides
  it: the passthrough in `lore.rs`. No new tracker flag.
- D2. The not-found probe is quiet: `Runner` gains a capture that also returns stderr (a default implementation, so the
  fakes in `lore_tests.rs:54`, `mr_fixtures.rs:97`, `step_tests.rs:157`, `test_support.rs:194` compile and can return
  stderr). `LoreSteps::find` uses it: on exit 79 it prints nothing; on any other non-zero code Lore's stderr goes into
  the `Fail` it returns, which the caller already reports. Every other `capture` caller keeps the inherited stderr.
- D3. The plan root is the nearest ancestor holding `.git` or `.lore`; a root without `plan-tags.toml` stays "no
  check" (other repositories). `check_tags` takes the start directory as a parameter (cwd only at the command entry).
  This also changes `doc check` / `doc sync` in a slot through `doc.rs:20`; wanted.
- D4. `tracker [--profile <p>] main commit --message-file <f> --paths-file <f>` replaces the hand-written `bash -c`
  sequence in every mode (slot and cwd). Under the main-folder lock, held for the whole command:
  1. Look up the git commit first: a first-parent commit among HEAD's last 50 whose full message equals the file's text
     (byte-equal after the `--cleanup=verbatim` git applies). Found: skip the git refusals and the git part.
  2. Else refuse before any write when the paths file is empty, a path in it is not changed in git, or a staged path is
     outside it (like finish's `EXIT_COPY_BLOCKED`); then `git add -- <paths>` and `git commit --cleanup=verbatim -F <f>
     -- <paths>`, so the commit-msg hook checks the subject.
  3. The Lore part in the main folder as cwd, with the operator's own lore credentials (no profile token; corrected 2026-12-20 by SWG-436, see the errata): `lore sync
     main@LATEST`, `lore stage --targets <file>` written from the paths (absolute; a deleted or renamed-away path is
     listed like any other, as the `lore-commit` skill does today), `lore commit` with the git message unchanged (no
     `sign()`: main-session commits carry no `Task`/`Agent`/`Model` trailers and need no claim), `lore push`.
  4. Resume: the Lore part starts from where it stopped. A local revision not yet on the remote whose message equals the
     file's text means only `push` runs; a `main@LATEST` head with that message means the command reports "already
     committed" and exits 0. Any failure exits non-zero with `next` naming the rerun.
- D5. The trailer check stays in the PreToolUse hook and learns message files. It cannot move to commit-msg: that hook
  must keep accepting commits without the trailer (the owner's own commits, and step-finish git copies whose
  `merge_part` drops `Co-Authored-By`, `git.rs:95`), and it would then be a second rule holder beside
  `commit_format.py`'s subject rule. `git_safety_hook.py` reads the file of `git commit -F <f>`, `-F<f>`, `--file <f>`,
  `--file=<f>` and of `tracker [--profile <p>] main commit --message-file <f>`, and applies the existing `Co-Authored-By`
  rule. The hook runs before the command, so the file must exist when the call starts: a missing or unreadable file, and
  `-F -`, are denied with a message saying to write the file in an earlier call. Accepted cost.
- D6 (owner, 2026-12-20, after the Step 3a review: "ok to tak zrob"). `tracker main commit` checks, under the lock and
  before the D4.1 lookup, that the main folder's Lore branch is `main`, and otherwise refuses with 111 `wrong-branch`
  and nothing run; the check is one helper shared with `step finish`'s `sync_main` (`step_finish.rs:268-281`). The
  "a path is not changed in git" refusal of D4.2 becomes a coded state like `staged-outside` (not the usage exit 2).
  Both land in Step 3b. The `lore-commit` skill's step 0 stays until Step 5 points the skill at the command.
- Erratum, Step 2 (landed 45bd3c19): `plan_cmd_tests.rs:167` stays an end-to-end CLI test that reads the process cwd
  (the CLI has no start-directory input); the cwd-independent proof is the two temp-root tests in `plan_tests.rs` and
  `plan_cmd_tests.rs` (reviewer of !159, accepted).
- Erratum, D5 (landed 6a8719f1): `git commit -F -` stays allowed when a visible heredoc or echo carries the trailer; it is
  denied only without one. Quoted message-file paths (backslashes, spaces) are read; `--json` and `--profile` in any
  order before `main commit` are matched (review of !163).
- Erratum, D4 step 4 (landed 4abd65b6): a Lore failure of `tracker main commit` is 142 `lore-unfinished` (next: the
  rerun); a push refused because main moved is 132 `push-refused`, and the `lore-commit` skill says stop and report to
  the owner for it (no recovery commands; the code's own `next`, sync then push, runs outside the lock and is untested).
  "Not changed in git" is 141 `not-changed`.
- Erratum, closing keywords: step submits close only the step task, so SWG-224/227/228/229 were set done by hand on
  2026-12-20 with a comment naming the fixing commits; SWG-136 closed through !166.
- Erratum, live runs of Step 7 (2026-12-20): the first `tracker main commit` exited 2 because `args.rs` did not register
  `--message-file`/`--paths-file` (SWG-435, fixed 3e35ad97, now tested through the real parser); the second exited 1
  because D4 used the profile's Lore token and the main session's profile `owner` holds none (SWG-436, fixed: the Lore part
  runs with the operator's own lore credentials, authorship unchanged).

## Steps

### Step 1 (SWG-398): Lore runs in the repository it names, and the branch probe is quiet [core-implementer, sonnet, medium]

(a) `tools/tracker-cli/src/lore.rs` (passthrough, `skip_globals`/`message_index` scan, `Runner`, `Process`),
`tools/tracker-cli/src/lore_steps.rs` (`find`), `tools/tracker-cli/src/lore_tests.rs`, and the `Runner` fakes in
`lore_tests.rs`, `mr_fixtures.rs`, `step_tests.rs`, `test_support.rs` only where a test needs stderr. Closes SWG-228
(code part), SWG-229.
(b) First: Step 5's skill text relies on D1, and every later step's agents run `tracker lore` in slots.
(c) D1 and D2. Tests (a fake runner records `dir` and the arguments): `--repository <abs>` before and after the
subcommand and `--repository=<abs>` give cwd `<abs>`; a relative `--repository ../x` gives cwd and argument both the
absolute path; a `--repository` after a bare `--` is not read; no `--repository` leaves the cwd unchanged; `find` on
exit 79 returns `None` with no stderr text in any result, on exit 1 returns a `Fail` carrying the fake's stderr.
Revert either fix and its tests fail. `comments: default NONE`. `cargo fmt -p tracker-cli`; verify with `verifyctl
test -- -p tracker-cli`.

### Step 2 (SWG-399): The plan tag check finds the root in a slot [core-implementer, sonnet, low]

(a) `tools/tracker-cli/src/plan.rs` (`load_allowed`), `tools/tracker-cli/src/plan_cmd.rs` (`check_tags` start
directory), `tools/tracker-cli/src/plan_tests.rs`, `tools/tracker-cli/src/plan_cmd_tests.rs`. Closes SWG-227.
(b) Independent of Step 1; after it only to keep one tracker-cli step out at a time.
(c) D3. Tests in `plan_tests.rs` beside `load_allowed_reads_the_git_roots_file_only_when_present` (`:246`), on temp
roots, no `set_current_dir`: a `.git` root and a `.lore`-only root with `plan-tags.toml` load the list; a root with
neither accepts any tag. `plan_cmd_tests.rs:167` passes its start directory instead of relying on the process cwd. The
`.lore`-only case fails on today's code. `comments: default NONE`. `verifyctl test -- -p tracker-cli`, also run once
from a slot.

### Step 3a (SWG-400): tracker main commit, the first run [core-implementer, opus, medium]

(a) New `tools/tracker-cli/src/main_commit.rs` + `main_commit_tests.rs`, `slots.rs` (`main_lock` through
`MainFolder`), `git.rs` (the lookup of a first-parent commit by full message, D4.1), `main.rs` (dispatch and help
line). Reuses `GitRunner`, `lore::token`/`lore::program` and the Step 1 cwd handling. Part of SWG-224.
(b) After Step 1; before Step 3b, which adds the resume on top.
(c) D4 steps 1-3 (the lookup's "found" branch only skips to the Lore part; resume of a partial Lore part is 3b). Tests
with the stub `MainFolder`, a fake `GitRunner` and a fake Lore runner: the command order and cwd; `--targets` file
content including a deleted path; each refusal with nothing run; a found git commit skips the git refusals and the git
part; the Lore commit message equals the git message (no trailers added). `comments: default NONE`. `verifyctl test --
-p tracker-cli`. No live Lore commit in this step.

### Step 3b (SWG-401): tracker main commit, the resume [core-implementer, opus, medium]

(a) `tools/tracker-cli/src/main_commit.rs`, `main_commit_tests.rs`, `step_finish.rs` (`sync_main`'s branch check moves into the shared helper) and the file the helper lands in. Closes SWG-224 (with Steps 4 and 5).
(b) After 3a.
(c) D4 step 4 and D6. Tests: `lore push` failed once → rerun runs only `push`; `lore commit` failed → rerun runs sync, stage,
commit, push; head already carries the message → "already committed", exit 0, nothing run; each failure exits non-zero
with `next`. D6: a main folder on another Lore branch → 111 `wrong-branch` with no git or Lore write and the lock released;
`step finish`'s wrong-branch behaviour unchanged (its existing tests); a listed path git does not see changed → the new coded
refusal, nothing run. Revert the resume and the push-only test fails; revert the branch check and the 111 test fails. No live
commit here; the first live run is Step 7's.

### Step 4 (SWG-402): The hook checks message files [core-implementer, sonnet, low]

(a) `.claude/hooks/git_safety_hook.py` (trailer check, `:254-266`), its tests under `.claude/hooks/tests/`. Closes the
`-F` part of SWG-224.
(b) Independent of Step 3's code; before Step 5 makes `tracker main commit` the documented path.
(c) D5, in Bash commands and REPL `$` templates as the hook already parses `-m`. Tests: for every listed form a file
without the trailer is denied and with it allowed; a missing file and `-F -` are denied; `tracker --profile x main
commit` is matched; the `-m` cases unchanged. Revert and the new denial tests fail.

### Step 5 (SWG-403): Skills and reference [docs-writer, sonnet, low]

(a) `.agents/skills/lore-commit/SKILL.md`: the main-session sequence becomes `tracker main commit` everywhere: the slot
sequence (`:19-34`), the cwd-mode "same sequence" (`:48`), the "git commit already exists" case (`:51-55`, now the
rerun), and the known-limit text (`:57-60`, removed). `.agents/shared/core-rules.md` **Lore commits** (`:96-98`,
`:109`). `.agents/skills/lore-merge-request/SKILL.md` and the brief template in
`.agents/skills/implementation-dispatch/SKILL.md`: in a slot only `tracker --profile <p> lore -- --repository <slot>
...`; a bare `lore` there answers "Not authenticated" with exit 0; path arguments are relative to the slot after Step 1.
`docs/reference/tracker-cli.md`: `## Commands` (passthrough cwd), `## Plan files` (root rule), `## Slots` (`main
commit`). Closes SWG-228 (docs part).
(b) After Steps 1-4 landed (prose describes landed behaviour).
(c) No new rule beyond D1-D5. Prose-only, no review.

### Step 6 (SWG-404): Prove the moved-main copy [core-implementer, sonnet, low]

(a) `tools/tracker-cli/src/step_finish_slot_tests.rs` (and `step_finish.rs` only if a test shows a defect). Closes
SWG-136.
(b) Independent; last code step so a defect found here does not block 1-5.
(c) The existing `the_rerun_after_140_copies_without_merging` (`:193`) and
`a_rerun_after_another_merge_moved_the_main_folder_on_syncs_latest_never_the_older_merge` (`:229`) cover a resumed
copy and a moved main folder. The SWG-136 case they leave out: an unrelated revision lands on Lore main after the
step's branch was synced and before the merge, and the git copy must hold only the merge revision's paths against its
first parent (not the unrelated revision's). Add that test. If it passes on today's code it is a proof, not a revert
test, and the commit says SWG-136 was fixed by `parallel-session-slots` step 4b; if it fails, the fix goes in
`revision_paths` or the resume path, the minimal closure. `verifyctl test -- -p tracker-cli`.

### Step 7 (SWG-405): Close the trial [main, opus, medium]

(a) Tracker items SWG-222 and the `parallel-session-slots` plan status.
(b) Last: it checks the slot flow with Steps 1-6 in place.
(c) With the owner, from two sessions in slots at once (as on 2026-12-20, slot-1 and slot-2): `tracker slot list`
shows both; both git copies land on master in merge order; G:/Projects/swarog ends on `main@LATEST`; a second
`verifyctl test` waits while one runs; a reviewer's `tracker lore -- --repository <slot> diff ... <path>` filter works;
the first live main-session `tracker main commit` (this plan's file) while a step is out in a slot. Findings become tracker issues linked
`discovered-from` SWG-222; then SWG-222 done and `parallel-session-slots` step 10 (remove the cwd mode) is next on
that plan.
