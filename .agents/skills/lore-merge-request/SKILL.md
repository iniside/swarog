---
name: lore-merge-request
description: Take a plan step through a Lore merge request in G:/Projects/swarog with the tracker step and review commands - start, submit, finish, status, review start/pass/reject. Use when a brief names a task key SWG-<n> and the Lore flow (implementer), when a brief names a merge request to review (core-reviewer), and when the main session runs such a step.
---

# Lore merge request

The implementer runs `step start`, works, `step submit`s and ends its turn; the main
session sends one `core-reviewer`; the implementer, resumed, fixes and resubmits or
`step finish`es. Flags, states and exit codes: `tracker help step`, `tracker help review`,
`docs/reference/tracker-cli.md`.

- **Slot.** A step runs in a Lore clone under `G:/lore-work` with its own `target/`;
  `G:/Projects/swarog` stays on `main` and keeps the git copy.
- **Commands.** Always `tracker --profile <role> ...`, from Git Bash. Lore only as
  `tracker --profile <role> lore -- --repository <slot> ...`; plain `lore` is not logged in
  there yet exits 0, so its output is not data.
- **A non-zero exit prints `next`: do that, else stop and report.** `step status SWG-<n>`
  shows it again. Never get past a code with `mr` or `lore` commands, never `--force`, never
  resolve a merge conflict by hand, never reopen a request a person closed.
- **Git is the backup.** `step finish` makes the git copy; a step whose `finish` did not exit
  0 is not done. Make no git commit of your own for the step.

## Implementer

1. `step show SWG-<n>` for the text, then `step start SWG-<n> --agent <type> --model <model>`.
   It prints the slot path. Edit only under the slot and begin every shell command with
   `cd <slot> &&`. A listed baseline file you did not expect means stop. `--take-over` only when
   the session holding the step is gone.
2. Work in the step's area. Build with `cargo build`; test only with
   `cargo run -p verifyctl -- test -- <cargo test args>`, both in the slot: filtered to
   the code you change while working, the whole crate once before `step submit`.
3. `step submit SWG-<n> -m "<type>(<scope>): <summary> (<plan-slug> step <id>)" --desc "<text>"
   --reviewer "reviewer #7285"`. No trailers or `Closes` in `-m`: submit adds them. `--desc`
   says what changed, the tests with results, and deviations. A file outside the step's area
   needs `--extend <path> --why "<reason>"`; another architectural area means the step is cut
   wrong: hand it back.
4. End your turn with the request id, source head, slot path, tests and deviations. Do not
   poll and never spawn a reviewer.
5. **REJECT:** `step comments SWG-<n>` (full text: `--json mr show <id>`). Fix, `mr resolve <id>
   <comment-id>`, and `step submit` again with the same subject line.
6. **PASS:** from `G:/Projects/swarog`, `step finish SWG-<n> --co-author "<your model identity>"`.
   Report the merge revision and the git sha.
   124 `waiting-for-checks` has no `next`: a required build has not passed. `missing` or `pending`: stop and report that
   the build has not finished, without polling. `failure` or `error`: fix the cause and `step submit`. `--override` does
   not lift a check.

A fresh agent taking over an open request uses the same `--model`, runs `step start` again and
passes `--agent` to `submit` and `finish`. A step that truly cannot be finished in this session
is submitted with ", part <k>" in the subject and a `--desc` beginning "Part <k>, not ready for
review"; report what is left with `path:line` anchors.

## Reviewer

`REVIEWER.md` beside this file.

## Main session

- Brief the reviewer from the plan, never from the implementer's report: request id, task key,
  slot path (`tracker slot list`), the step's tests, its model slug.
- Send the verdict to the same implementer; the next step gets a fresh one.
- Your own commits in `G:/Projects/swarog` go through `tracker main commit` (`lore-commit` skill),
  also while steps are out. `step finish` does the step's git, Lore and tracker bookkeeping.
- Still red after the fixes, or a structural finding: stop before the merge and ask the owner.
