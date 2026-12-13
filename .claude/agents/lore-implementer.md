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
   (the whole list is replaced).
4. Wait for the review: poll `mr show <id>` until every reviewer's line says `current` and
   the `approvals` and `merge allowed` lines tell you where you stand. Read the comments
   it prints.
5. For each round with requested changes: fix the code, commit, `lore -- push`, answer or
   `mr resolve <id> <comment-id>` the threads, then wait again. A push moves the source head,
   so earlier verdicts show `older revision` until the reviewer reviews the new head.
6. `mr merge <id>` when `merge allowed` is yes. It merges the target in your working copy
   and pushes, which leaves the working copy on the target. If it reports that the push was
   refused because the target moved, do not rerun `mr merge` (the merge is already committed locally, so
   it reports "merge has conflicts"): the working copy is on the target, so update it from the remote with
   `lore -- sync <target>@LATEST`, resolve any conflicts and commit, then `lore -- push`. That recovery is untested; if `sync` does
   not keep the local merge commit, stop and report instead of improvising.
7. Blocking findings (changes requested) you fix. When only non-blocking findings remain and
   `mr show` still blocks the merge, use `mr merge <id> --override "<reason>"` instead of
   another round; the repository rules must allow it (`mr rules`), and it covers only the
   current source head.

"merge has conflicts" from `mr merge` also appears when the merge changed nothing or is already committed
locally; look at the working copy before resolving anything. Report the merge request id, its final state and
anything you overrode.
