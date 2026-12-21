---
name: lore-merge-request
description: Take a plan step through a Lore merge request in G:/Projects/swarog with the tracker step and review commands - start, submit, finish, status, review start/pass/reject. Use when a brief names a task key SWG-<n> and the Lore flow (implementer), when a brief names a merge request to review (core-reviewer), and when the main session runs such a step.
---

# Lore merge request

`G:/Projects/swarog` is both the git checkout and the Lore working copy of
`lore://swarog.arcx.dev/swarog` (branch `main`, tracker project `SWG`). A
step runs as: the implementer `step start`s, works, `step submit`s and ends its
turn; the main session dispatches one `core-reviewer`; the implementer, resumed,
fixes and resubmits or `step finish`es. What each command does, its flags, the
state table, the scope modes and the exit codes: `docs/reference/tracker-cli.md`
("Step commands"), `tracker help step` and `tracker help review`.

**Slots.** With slots configured via `tracker slot config` (`<config root>/config.json`) or
`TRACKER_SLOT_ROOT` (`G:/lore-work` on this machine; `TRACKER_SLOT_*` env vars override `config.json` per field;
variables and commands: `docs/reference/tracker-cli.md` **Slots**) each orchestrator session's
steps run in a slot: a Lore clone `<root>/slot-<n>` over a shared store, with its
own cargo `target/`. `G:/Projects/swarog` then stays on `main` and keeps the git
copy. A slot is not a git worktree. Without slots configured the commands work in
`G:/Projects/swarog` itself (the cwd mode); plan step 10 of `parallel-session-slots`
removes that mode, and the text below marks what applies only to it.

**Binary:** `tracker` on PATH; if it is missing, `target/debug/tracker.exe` from
the repo root, run from the repo root. Every call goes through
`tracker --profile <role>`; never plain `lore` (the operator's credentials; in a slot it answers "[Error] Not authenticated" yet exits 0, so its output is not data) and
never another role's profile. The commands need a session key: `--session <id>` or
the first set of `TRACKER_SESSION_ID`, `CODEX_THREAD_ID`,
`ANTIGRAVITY_ROOT_CONVERSATION_ID`, `ANTIGRAVITY_CONVERSATION_ID`,
`CLAUDE_CODE_SESSION_ID`; with none set, pass `--session <id>` or set
`TRACKER_SESSION_ID`.

**Every non-zero code: do what `next` says, else stop and report.** A step
command exits with its state's code and prints the one command allowed next
(`--json`: `state`, `next`); `tracker --profile <role> step status SWG-<n>`
shows it any time. Do not get past a code with `mr` or `lore`
commands. A closed merge request has no `next`: a person closed it, report to the
owner; never reopen or resubmit it.

**Git backup.** Every Lore merge has its git copy on `master`, and the owner
keeps git as the backup. `step finish` makes the copy; a step whose `finish`
did not exit 0 is not done. Never amend or recommit in Lore, and make no git
commit of your own for the step.

## Implementer

Profile `implementer`. The brief names the task key `SWG-<n>`, the plan step,
your agent type, your model, the files the step may touch and the files already
dirty. Read the step first with `tracker --profile implementer step show SWG-<n>`
(plan slug and version, step id, tags, area paths, state, title and text); the
brief need not copy it. Your lane rules (tests, Leftovers, the revert-test bar) still apply; only
the commit and the hand-off change.

1. **Start.** `tracker --profile implementer step start SWG-<n> --agent <type> --model <model>`.
   It claims the task, creates and switches to `swg-<n>` and saves the files
   already modified as the baseline; it refuses staged changes (110) and a wrong
   branch (111). With `--json` it lists the `baseline`: any file in it that the
   brief does not list as already dirty means stop and report. In slot mode it
   claims first, takes a slot (cloning it on first use) and syncs it to
   `main@LATEST`, prints `slot  <path>` (`--json`: `slot`) and branches there; the
   baseline is the slot's scan, and a newly taken slot with changes of its own is
   110 `slot-dirty`. 114: another session holds the claim or the step file (use
   `--take-over` only when that session is gone, as the message says); 115: no free
   slot, the message lists each slot's session and task: report. Put the slot path
   in your report. All the work below is in the slot: edit its files, and begin
   every shell command with `cd <slot> &&` in bash or `Set-Location <slot>;` in
   Windows PowerShell 5.1 (where `&&` is not supported; the shell starts in the repo root). Lore commands there are
   `tracker --profile <p> lore -- --repository <slot> ...`: the tracker runs Lore with the slot as its working
   directory, so path arguments are relative to the slot.
2. **Work** inside the step's files (in slot mode, under the slot path). Baseline files are left out of the commit; a
   baseline file the step really edits is named with `--include <path>`. Build in
   the slot (`cd <slot> && cargo build ...`, or `Set-Location <slot>; cargo build ...`
   in PowerShell 5.1) and test only with
   `cd <slot> && cargo run -p verifyctl -- test -- <cargo test args>` (PowerShell
   5.1: `Set-Location <slot>; cargo run -p verifyctl -- test -- <cargo test args>`): it compiles
   without the machine rollout lock and waits for it to run (`safe-verification`);
   a bare `cargo test` is denied. A lane subagent whose session holds a slot cannot
   Edit/Write/NotebookEdit a path under `G:/Projects/swarog`: `slot_edit_guard.py`
   denies it and names the same path in the slot (a session keyed by
   `TRACKER_SESSION_ID` is not matched; whether the REPL `edit()`/`write()` reach
   the hook is unverified, so give them slot paths too).
3. **Submit.** `step submit SWG-<n> -m "<subject>" --desc "<description>" --reviewer "reviewer #7285"`
   (the request opens in the project named by the task key's prefix, `--project` overrides it; the handle holds a space, so quote it). The subject follows
   `.agents/shared/core-rules.md` (`type(scope): summary (<plan-slug> step <id>)`);
   it is the commit subject, the request title and the merge revision's subject.
   Leave trailers, `Closes` and closing keywords out: submit signs the commit
   (`Task`, `Agent`, `Model`, and `Kind: review-fix` in a review round) and adds
   `Closes SWG-<n>`. The description says what changed, the tests run with their
   results, deviations from the step, and the review comments it addresses.
   - **Out of scope** files are listed in the request by the command (warn) or
     refused (112, enforce). Extend only inside the step's own architectural
     area, with `--extend <path>` or `--extend-area <area>` and
     `--why "<reason>"`. An extension into another architectural area means the
     step is cut wrong: stop and hand the step back to the main session.
   - 113 (a never path) means a file that must not be committed is in the changed
     set: stop and report.
4. **End your turn** with the report: merge request id, source head
   (`mr show <id>`), the slot path, tests run with results, deviations. Do not poll for the
   review and never spawn a reviewer.
5. **Resumed with REJECT:** `step comments SWG-<n>` lists the open threads; the
   full text and comment ids are in `tracker --profile implementer --json mr show <id>`.
   Fix the blocking findings and `step submit SWG-<n> -m "<subject>"`
   again (new `--desc` when the scope changed). With changed files `-m` is
   required, and its first line replaces the request title, which becomes the
   merge and git-copy subject: repeat the step's subject line. `mr comment` cannot reply inside a thread, so a reply is a new
   top-level comment; `mr resolve <id> <comment-id>` once fixed. Then end the turn
   with a new report as in 4. A push moves the source head, so earlier verdicts
   show `older revision`.
6. **Resumed with PASS:** `step finish SWG-<n> --co-author "<Name> <email>"`, your
   own model identity as in the adapter's commit trailers. It merges (signed with
   your claim's model and the agent type), pushes, and makes the git copy. When
   only non-blocking findings remain and review still blocks the merge, add
   `--override "<reason>"` instead of another round; the repository rules must
   allow it (`mr rules`). Report the request id, the merge revision number and
   the git sha from its output, and any override.
   - **132** (push refused, the target moved): the merge is committed locally,
     do not rerun it. Follow the printed `next` (`tracker lore -- sync main@LATEST`),
     resolve conflicts and commit, `tracker lore -- push`, then `step finish`
     again, which finds the merge and copies. That recovery is untested: if
     `sync` does not keep the local merge commit, stop and report. In a slot the
     printed `next` is `tracker lore -- --repository <slot> sync main@LATEST`, the
     push is `tracker lore -- --repository <slot> push`.
   - **130** (conflicts): there is no `next`; stop and report, do not resolve by
     hand (the message says the same). The code means the target did not move after `merge start`, so it
     also appears when the merge changed nothing or is already committed
     locally; look at the working copy before reporting.
   - **140** (staged changes outside the merge): the message names the paths;
     unstage them only if you staged them, else report.
   - **Slot mode:** run `step finish` with the cwd `G:/Projects/swarog` (it must
     hold `.lore` and `.git`, else 111 `not-main-folder`). Under the main-folder lock
     it merges in the slot (`switch main`, `sync main@LATEST`, merge, push), syncs the
     main folder to the merge (`main@<merge number>`, or `main@LATEST` when the folder
     is already past it) and makes the git copy there; then it frees the slot and runs
     the configured sweep (`TRACKER_SLOT_SWEEP` else `slots.sweep` in `config.json`) on `<slot>/target` (a failure is a warning). A main folder
     off `main` is 111 `wrong-branch` with no `next`: report. **140**
     `main-folder-dirty`: the main folder has local edits to files the merge changes;
     the merge is pushed and the slot stays leased: report, and rerun `step finish`
     once those edits are committed or moved.

**Taking over an open request** (the main session gave you a request id and the
verdict instead of a fresh step): the claim and the baseline are keyed by the
session key, and subagents inherit the main session's session key (for example
`CLAUDE_CODE_SESSION_ID` or `ANTIGRAVITY_ROOT_CONVERSATION_ID`),
so a fresh agent of the same lane and model in the same main session finds them.
Start with `step start SWG-<n> --agent <type> --model <model>` (a re-run skips
the finished stages); it must exit 0 and `step status SWG-<n>` must show the
state your brief names, else stop and report. Pass `--agent <your type>` to
`step submit` and `step finish`, otherwise the baseline's agent (the first
agent's) signs; the model is the claim's, which is why the model must match.
Then continue at 5 or 6. After a main-session restart (new session id) `step start`
adopts the step file and the lease of another session of the same profile for
the same task (the newest when several; a file for another task is never
adopted) and continues as a re-run. Submit and finish still need your own live
claim (114); a lapsed claim is re-taken by `step start`. Adoption happens only with the working copy on the task branch; on `main` an old file is an abandoned attempt and `step start` takes a fresh baseline. In slot mode nothing is adopted silently: another session's claim or step file for the task is 114, and `step start SWG-<n> --take-over` moves the claim, the step file and the slot lease to this session. Another harness (a
Codex thread has its own key) uses the same profile only when the owner says so.

**Part hand-off** (only when the step truly cannot be finished in this session): there
is no commit apart from `step submit`, and it opens the request. Submit with
`-m "<subject>, part <k> (<plan-slug> step <id>)"` and a `--desc` that begins
"Part <k> of <N>, not ready for review", then end the turn with `Done:` and
`Remaining:` (commit state; what is left, with `path:line` anchors). The main session dispatches no
reviewer until the last part; the next part takes over as above (its `step start` continues at work, then
submit). The last part passes a full `--desc` and its submit `-m` carries the
step's real subject, which replaces the title.

## Reviewer

Profile `reviewer`. The brief names the merge request id, the task key, the plan
step and the slot path from the implementer's report (`tracker slot list` shows a
task's slot). Below, `lore -- <args>` means
`tracker --profile reviewer lore -- --repository <slot> <args>`: always pass
`--repository`, because the shell starts in the repo root, not in the slot.

1. `tracker --profile reviewer review start <id> --agent core-reviewer --model <your model>`
   saves the source head you review and your agent type and model, which every
   `mr comment` and `review pass|reject` of the session then record (`--model`
   is optional when `TRACKER_MODEL` is set; `mr show` prints the source head with the branches: `tracker --profile reviewer mr show <id>` prints it with the branches;
   `--json mr show` adds the comments with their ids).
2. **Read in the slot.** While the implementer waits, the slot sits at the source
   head: `lore -- status --scan` must show branch `<source>` at the head `mr show`
   printed and no modified files, else report "not tested". Read files under the
   slot, never under `G:/Projects/swarog` (that is `main`). `lore -- branch diff main
   --source <source>` lists the changed paths; `--file-diff` adds each file's patch.
   Do not edit or push.
3. **Tests.** In the slot, once the check of 2 passed: build with
   `cd <slot> && cargo build ...` (PowerShell 5.1: `Set-Location <slot>; cargo build ...`) and test only with
   `cd <slot> && cargo run -p verifyctl -- test -- <cargo test args>` (PowerShell
   5.1: `Set-Location <slot>; cargo run -p verifyctl -- test -- <cargo test args>`), which waits
   for the machine rollout lock (`safe-verification`). Builds in other slots may
   run meanwhile.
4. **Record in Lore.** One `mr comment <id> [--file <f> [--line <l> [--side old|new]]] "<body>"`
   per finding, saying whether it blocks and its origin. Then the verdict at the
   saved head: PASS is `review pass <id> [--body-file <f>]`, REJECT is
   `review reject <id> --body-file <f>` (the body is required). Exit 122 means the
   head moved: run `review start <id> --agent core-reviewer --model <your model>` again, read the new head and review again.
   Resolve your own threads with `mr resolve <id> <comment-id>` once the fix you
   asked for is in.
5. **Report** the request id, the head, the tests run (or "not tested" and
   why), and the same binary verdict and punch list as any core review.

Cwd mode (no slot root configured; plan step 10 removes it): `lore -- <args>` uses
`--repository G:/References/swarog-review`, a clone switched to `<source>` (first
time `tracker --profile reviewer lore -- clone lore://swarog.arcx.dev/swarog
G:/References/swarog-review`), beside a read-only clone of `main` at
`G:/References/swarog-review-base` (`sync main@LATEST` before each review). The
changed paths are compared between the clones with `diff -u`, and files are read
only under the clones. Tests run in `G:/Projects/swarog`, where the blocked
implementer's working copy sits at the source head:
`tracker --profile reviewer lore -- --repository G:/Projects/swarog status --scan`
must show branch `<source>` at that head with no modified files, else "not
tested"; never build in a clone.

A punch-list check after a fix round checks only that list at the new head.

## Main session

- **Brief the reviewer** from the plan and the step text, never from the
  implementer's report: request id, task key, plan step, the slot path (from `tracker slot list`), the step's tests, and the reviewer's model
  slug for `review start --agent core-reviewer --model <slug>`.
  One fresh `core-reviewer` on Opus.
- **Resume** the same implementer with the verdict (SendMessage), and then with the
  next related step of the same model. When it is gone, a fresh agent of the same lane and model
  takes over the open request in this main session (see Implementer), so the
  merge is still signed by the implementing model. After a restart of this
  session `step start` adopts the open step (Implementer, taking over), only
  while the working copy is on the task branch (in slot mode: `--take-over`). A part hand-off gets no reviewer until its last part.
- **Rounds** per `.agents/shared/planning-dispatch.md`: one review; after
  its fixes that reviewer or a fresh one checks only that punch list at the new head. Still
  red, or any structural finding: stop before the merge and take it to the
  owner.
- Slot mode: `G:/Projects/swarog` stays on `main`, so the main session commits
  there while steps are out, but its whole git and Lore commit is ONE
  `tracker main commit`, under the lock `step finish` holds from the merge to
  the git copy (`lore-commit` skill). Cwd mode (plan step 10 removes it): while a
  step is out (the working copy is off `main` or its request is open), make no git
  or Lore commits in this folder.
- The implementer's `step finish` merges, which closes the item, and makes the git
  copy; the main session does no git, Lore or tracker bookkeeping for the step.
