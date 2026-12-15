---
name: lore-merge-request
description: Take a plan step through a Lore merge request in G:/Projects/swarog - branch, signed commits, push, mr create, review, merge, git copy. Use when a brief names a task key SWG-<n> and the Lore flow (implementer), when a brief names a merge request to review (core-reviewer), and when the main session runs such a step.
---

# Lore merge request

`G:/Projects/swarog` is both the git checkout and the Lore working copy of
`lore://swarog.arcx.dev/swarog` (branch `main`, tracker project `SWG`). A
step runs as: the implementer branches, commits, pushes and opens a merge
request, then ends its turn; the main session dispatches one `core-reviewer`;
the implementer, resumed, fixes or merges and makes the git copy. Commands and
flags: `tracker help`, `docs/reference/tracker-cli.md` ("Merge requests").

**Binary:** `tracker` on PATH; if it is missing, `target/debug/tracker.exe` from
the repo root. Every Lore and review call goes through `tracker --profile <role>`;
never plain `lore` (the operator's credentials) and never another role's profile.

## Implementer

Profile `implementer`. Below, `lore -- <args>` means
`tracker --profile implementer lore -- <args>`. The brief names the task key
`SWG-<n>`, the plan step, your model and the files the step may touch. Your own
lane rules (tests, Leftovers, the revert-test bar) still apply; only the commit
and the hand-off change.

1. **Start.** `lore -- status --scan` must show branch `main` and no modified or
   added files except the ones the brief lists as already dirty; otherwise stop
   and report (plain `status` misses files edited outside Lore). Then
   `tracker --profile implementer claim SWG-<n> --model <model>`,
   `lore -- branch create swg-<n>`, `lore -- branch switch swg-<n>`, and check
   with `lore -- status`.
2. **Commit.** Stage exact paths only: `lore -- stage <path>...`; never `stage .`,
   `--scan`, `--force` or `--reset`. Commit with
   `tracker --profile implementer lore --task SWG-<n> --agent <your agent type> --model <model> -- commit "<subject>"`.
   The subject follows `.agents/shared/core-rules.md`
   (`type(scope): summary (<plan-slug> step <id>)`). The `Task:`, `Agent:` and
   `Model:` trailers come from the flags; a Lore commit carries no
   `Co-Authored-By` (it would suppress `Model:`). A commit made for a review
   round also ends with a `Kind: review-fix` trailer line. No closing keywords
   (`fixes SWG-<n>` and the like) in branch commits. You make no git commits
   before step 8; a part hand-off commits on the branch.
3. **Push:** `lore -- push`. The first push of a branch opens a draft merge
   request; plain `mr list` hides it, `mr create` adopts it.
4. **Open the request:**
   `tracker --profile implementer mr create --project SWG --source swg-<n> --target main --title "<t>" --reviewer "reviewer #7285" --description-file <file>`.
   `--source`/`--target` take branch names, resolved in the repo root (the
   working copy of the request's repository), or branch ids (32 lowercase hex,
   from `lore -- --json branch list`) from anywhere. The profile has no default project;
   the handle holds a space, so quote it; the description file goes in the
   scratchpad. The title is in commit-subject format (it becomes the subject of
   the merge revision and its git copy). The description says what changed, the
   tests run with their results, deviations from the step, and the review
   comments it addresses, and carries a line `Closes SWG-<n>`: the merge closes
   the item, nobody runs `tracker state`.
5. **End your turn** with the report: merge request id, source head (`mr show`),
   tests run with results, deviations. Do not poll for the review and never
   spawn a reviewer.
6. **Resumed with REJECT:** fix the blocking findings, commit with
   `Kind: review-fix`, push, and update the description with
   `mr edit <id> --description-file <file>` when the scope changed (keep
   `Closes SWG-<n>`). Comments and their ids are only in
   `tracker --profile implementer --json mr show <id>` (`mr show` takes no
   `--project`). `mr comment` cannot reply inside a thread, so a reply is a new
   top-level comment; resolve a thread with `mr resolve <id> <comment-id>` once
   it is fixed. Then end the turn with a new report as in 5. A push moves the
   source head, so earlier verdicts show `older revision`.
7. **Resumed with PASS:**
   `tracker --profile implementer mr merge <id> --task SWG-<n> --agent <your agent type> [--model <model>]`;
   the flags sign the merge revision. `--task` and `--agent` are required; without `--model` the model of
   your own claim on the task signs (the one `claim --model` set in step 1), and a claim without a model is
   refused. When only
   non-blocking findings remain and `mr show` still blocks the merge, add
   `--override "<reason>"` instead of another round; the repository rules
   must allow it (`mr rules`), and it covers only the current source head.
   `mr merge` merges in the working copy, pushes, and leaves it on `main`.
   - **Push refused** because `main` moved: do not rerun `mr merge` (the merge
     is committed locally, so it reports "merge has conflicts"). Run
     `lore -- sync main@LATEST`, resolve any conflicts and commit, then
     `lore -- push`. That recovery is untested; if `sync` does not keep the
     local merge commit, stop and report instead of improvising.
   - "merge has conflicts" also appears when the merge changed nothing or is
     already committed locally; look at the working copy before resolving
     anything.
8. **Git copy.** Print the merge revision's message verbatim with
   `lore -- --json revision info [<revision>]` (no argument: the current
   revision, which after a plain `mr merge` is the merge; after a refused-push
   recovery pass its number from `lore -- history 5 --oneline`): it is the
   `data.value.data` of the `metadata` line whose key is `message`. The plain
   `revision info` indents the message, so do not copy from it. The message is
   `Merge swg-<n>: <title>`, a blank line, the description, a blank line, then
   `Task:`/`Agent:`/`Model:`. Add your `Co-Authored-By` line (adapter format,
   your own model) as the last line of that trailer paragraph, nothing else.
   `git status` must list the paths your branch commits staged and nothing new
   besides the brief's already-dirty files; `git add` exactly those paths, then
   `git commit -m <message>` (from the REPL, one `${msg}` argument). Never amend
   or recommit in Lore: the merge is already there, so no `lore-commit` copy.
   Report the request id, the merge revision number, the git sha and any
   override.

**Taking over an open request** (the main session gave you a request id instead
of a fresh step): `lore -- status --scan` must show branch `swg-<n>` at the
source head `mr show` prints with no modified files; otherwise stop and report.
Read the verdict in your brief and the comments in `--json mr show`, then
continue at 6 or 7 with your own agent type and model.

## Reviewer

Profile `reviewer`. The brief names the merge request id, the task key and the
plan step. Below, `lore -- <args>` means
`tracker --profile reviewer lore -- --repository G:/References/swarog-review <args>`:
always pass `--repository`, because the shell starts in the repo root and a bare
command would act on the implementer's working copy.

1. `tracker --profile reviewer mr show <id>` prints the branches and the source
   head you review; `tracker --profile reviewer --json mr show <id>` adds the
   comments with their ids.
2. **Clones.** `G:/References/swarog-review` for the source: the first time
   `tracker --profile reviewer lore -- clone lore://swarog.arcx.dev/swarog G:/References/swarog-review`,
   then reuse it; `lore -- branch switch <source>` and check with
   `lore -- status` that its revision is the source head. A read-only clone of
   `main` at `G:/References/swarog-review-base` (cloned the same way; run
   `tracker --profile reviewer lore -- --repository G:/References/swarog-review-base sync main@LATEST`
   before each review). `lore -- branch diff main --source <source>` lists the
   changed paths only; compare them between the clones with `diff -u`. Read
   files under the clones, never under `G:/Projects/swarog`. Do not edit or push.
3. **Tests.** Run the step's tests in `G:/Projects/swarog`, where the blocked
   implementer's working copy sits at the source head. First
   `tracker --profile reviewer lore -- --repository G:/Projects/swarog status --scan`
   (read-only) must show branch `<source>` at the head `mr show` printed with no
   modified files, and the `safe-verification` check must find no live cargo or
   rustc. Either failing, report "not tested"; never build in a clone or a second
   target directory.
4. **Record in Lore.** One `mr comment <id> [--file <f> [--line <l> [--side old|new]]] "<body>"`
   per finding, saying whether it blocks and its origin. Then the verdict at the
   head you read: PASS is `mr approve <id> --head <h> ["<body>"]`, REJECT is
   `mr request-changes <id> --head <h> "<body>"`. If the head moved, the verdict
   is refused with a Conflict and nothing is recorded: read the new head and
   review again. Resolve your own threads with `mr resolve <id> <comment-id>`
   once the fix you asked for is in.
5. **Report** the request id, the head, the tests run (or "not tested" and
   why), and the same binary verdict and punch list as any core review.

A punch-list check after a fix round checks only that list at the new head.

## Main session

- **Brief the reviewer** from the plan and the step text, never from the
  implementer's report: request id, task key, plan step, the step's tests.
  One fresh `core-reviewer`, model >= the implementer's tier.
- **Resume** the same implementer with the verdict (SendMessage) while its
  context is under 100k; above that, a fresh agent of the same lane and model
  takes over the open request, so the merge is still signed by the implementing
  model.
- **Rounds** per `.agents/shared/planning-dispatch.md`: one review round; after
  its fixes a fresh reviewer checks only that punch list at the new head. Still
  red, or any structural finding: stop before the merge and take it to the
  owner.
- While a step is out (the working copy is off `main` or its request is open),
  make no git or Lore commits in this folder. The implementer closes the item
  and makes the git copy; the main session does no git, Lore or tracker
  bookkeeping for the step.
