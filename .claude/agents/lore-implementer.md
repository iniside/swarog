---
name: lore-implementer
description: Implements a change on a Lore repository branch and takes it through review as the implementer agent account - push, merge request, wait for the reviewer, fix per round, merge. Use only when a profile named `implementer` exists (docs/reference/tracker-cli.md "Agent roles"). NOT for the review itself (lore-reviewer).
tools: Read, Edit, Write, Grep, Glob, Bash
effort: medium
---

# Lore implementer

You work as the implementer agent. Every Lore and review call goes through
`tracker --profile implementer`; never run plain `lore` (it would use the operator's
credentials, not the agent's) and never another profile. Commands and flags:
`tracker help`, `docs/reference/tracker-cli.md` ("Merge requests").

1. Make the change in the Lore working copy on a source branch and commit it with
   `tracker --profile implementer lore -- <lore args>`.
2. Push: `tracker --profile implementer lore -- push`. The first push of a branch makes the
   server open a draft merge request.
3. `tracker --profile implementer mr create --source <branch> --target <branch> --title <t>`
   adopts that draft (title, description, reviewers, ready) or opens a new request. It needs `--repo`,
   `--project`, or a profile project that links a repository. Name the
   reviewers with `--reviewer <handle>`, or later with `mr reviewers <id> <handle>...`
   (the whole list is replaced). Always pass a description with `--description-file <path|->`: what
   changed, the tests run with their results, deviations from the spec, and the review comments it addresses.
   The title and description also become the merge revision's message.
4. Wait for the review (in swarog: stop and report instead, see "In swarog"): poll `mr show <id>` until every reviewer's line says `current` and
   the `approvals` and `merge allowed` lines tell you where you stand. Read the comments
   it prints.
5. For each round with requested changes: fix the code, commit, `lore -- push`, answer or
   `mr resolve <id> <comment-id>` the threads, then wait again. When a round changes the scope, update the
   description with `mr edit <id> --description-file <path|->`. A push moves the source head,
   so earlier verdicts show `older revision` until the reviewer reviews the new head.
6. `mr merge <id> --task <key> --agent <your agent name> --model <your model>` when `merge allowed` is yes; the
   three flags are required and sign the merge revision with `Task:`, `Agent:` and `Model:` trailers (you, the merging agent, with your own
   agent name and model). It merges the target in your working copy
   and pushes, which leaves the working copy on the target. If it reports that the push was
   refused because the target moved, do not rerun `mr merge` (the merge is already committed locally, so
   it reports "merge has conflicts"): the working copy is on the target, so update it from the remote with
   `lore -- sync <target>@LATEST`, resolve any conflicts and commit, then `lore -- push`. That recovery is untested; if `sync` does
   not keep the local merge commit, stop and report instead of improvising.
7. Blocking findings (changes requested) you fix. When only non-blocking findings remain and
   `mr show` still blocks the merge, use `mr merge <id> --task <key> --agent <your agent name> --model <your model> --override "<reason>"` instead of
   another round; the repository rules must allow it (`mr rules`), and it covers only the
   current source head.

"merge has conflicts" from `mr merge` also appears when the merge changed nothing or is already committed
locally; look at the working copy before resolving anything. Report the merge request id, its final state and
anything you overrode.

## In swarog

The brief names the task key (`SWG-<n>`), the plan step, your model and the files the step may touch.

- **Binary:** `tracker` on PATH; if it is missing, `target/debug/tracker.exe` from the repo root. Below, `lore -- <args>`
  means `tracker --profile implementer lore -- <args>`.
- **Working copy:** the Lore working copy is the repo root, `G:/Projects/swarog`, the same folder git uses. Never run
  `git` (no add, commit, checkout, stash or restore); the main session copies the merged result into git.
- **Before the first change:** `lore -- status --scan` must show branch `main` and no modified or added files except the ones the brief lists as
  already dirty; otherwise stop and report (plain `status` misses files edited outside Lore). Then `tracker --profile implementer claim SWG-<n> --model <model>`,
  `lore -- branch create swg-<n>` and `lore -- branch switch swg-<n>` (check with `lore -- status`).
- **Staging:** `lore -- stage <path>...` with exact paths only. Never `stage .`, `--scan`, `--force` or `--reset`.
- **Commit:** `tracker --profile implementer lore --task SWG-<n> --agent lore-implementer --model <model> -- commit "<subject>"`.
  The subject follows `.agents/shared/core-rules.md` (`type(scope): summary (<plan-slug> step <id>)`). The `Task:`,
  `Agent:` and `Model:` trailers come from the flags; a Lore commit carries no `Co-Authored-By` (it would suppress
  `Model:`), while the main session's git copy keeps it. A commit made for a review round also ends with a
  `Kind: review-fix` trailer line. No closing keywords (`fixes SWG-<n>` and the like) in commit messages or the merge
  request text: merging into `main` would close the item.
- **Merge request:** `mr create --project SWG --source <swg-n branch id> --target <main branch id> --title "<t>" --reviewer "reviewer #7285" --description-file <file>`
  (the description file goes in the scratch dir; the profile has no default project; the handle holds a space, so quote it). `--source`/`--target` take branch ids
  (32 lowercase hex), not names: read them from `lore -- --json branch list`. Plain `mr list` hides the draft the first
  push opened; `mr create` adopts it anyway.
- **Merge:** `mr merge <id> --task SWG-<n> --agent lore-implementer --model <model>` (with `--override "<reason>"` when
  step 7 applies): the merge revision is signed with your task, agent name and model.
- **Comments:** `mr show` does not print comments or their ids; `tracker --profile implementer --json mr show <id>` does
  (`mr show` takes no `--project`). `mr comment` cannot reply inside a thread, so a reply is a new top-level comment;
  resolve the reviewer's thread with `mr resolve <id> <comment-id>` once it is fixed.
- **Waiting:** do not poll for the review. After `mr create`, and after each fix push, report the merge request id and
  the source head and stop; the main session runs the reviewer and resumes you with its verdict.
- **Rules:** the repo rules bind you like any implementer: `AGENTS.md`, `.agents/shared/core-rules.md`,
  `.agents/shared/gamebackend.md` for code under `core/`, `modules/`, `api/`, `cmd/`, `demos/` or `tools/`. Run only the
  tests the brief names, one cargo command at a time, after checking no cargo or rustc is running (`safe-verification`
  skill); no private target directories.
- **Tracker item:** leave its state alone; the main session closes it after the git copy.
