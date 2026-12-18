---
name: lore-commit
description: Commit a change to the swarog Lore repository with the lore CLI (stage exact paths, commit, push). Use for every main-session commit on master in G:/Projects/swarog, and whenever a Lore command in this folder fails or the user asks about Lore.
---

# Lore Commit

`G:/Projects/swarog` is both the git checkout and the Lore instance of
`lore://swarog.arcx.dev/swarog` (branch `main`, tracker project `SWG`). The
rule is `.agents/shared/core-rules.md` **Lore commits**; this skill is how.
Lore commits are ordinary commits: no `git-commit:`/`git-date:` trailer (that
was only for the first history copy by `lore-import`).

## Main session commit

Run in the repo root, from Git Bash, never PowerShell, in both modes: PowerShell 5.1 resolves `tracker` to
the sh shim and does nothing, strips the inner double quotes, and its `"$(cat <msg>)"` joins the lines with
spaces, so body and trailer land in the subject. Slot mode (`TRACKER_SLOT_ROOT` set): the folder stays on `main` while steps
run in slots. `tracker main run -- <program> <args>` holds the main-folder lock (the one
`tracker step finish` holds from its merge to its git copy) for ONE program only, so the whole
commit, git and Lore, runs as one locked program: `tracker main run -- "C:/Program Files/Git/bin/bash.exe" -c '<sequence>'`
(full path: a bare `bash` resolves to System32's WSL `bash.exe`, which fails).
Separate `main run` calls let a step finish land between them. Nothing else works in the folder.

0. `lore status` must say `On branch main`. Any other branch means an
   implementer step is out in this working copy (`lore-merge-request`):
   stop, make no git or Lore commit, and report. Never switch the branch yourself.
   (In slot mode a step never leaves the main folder off `main`.)
1. Write the message (subject, body and trailers) to a file in the scratchpad, `<msg>`. The paths
   to commit go one per line, absolute (`G:/Projects/swarog` joined with the path), to
   `<targets>` in the scratchpad; Lore v0.16 resolves relative entries from the file's directory.
   Renames are two paths, delete + add.
2. One command, steps joined with `&&`:
   `tracker main run -- "C:/Program Files/Git/bin/bash.exe" -c 'git add -- <paths> && git commit -F <msg> -- <paths> && lore sync main@LATEST && lore stage --targets <targets> && lore commit "$(cat <msg>)" && lore push'`
   - Always name the paths, in both `git add` and `git commit`: a commit without a pathspec
     takes whatever is staged, including a merge copy a step finish has staged.
   - `lore sync main@LATEST` takes the merges that finished steps pushed; your uncommitted
     edits to other files stay. Exit 44 ("Local modifications prevent synchronization") means an
     incoming revision changes a file you edited: nothing is committed in Lore yet, the git
     commit is made. Stop and report; the Lore copy waits until the owner resolves it, then re-run only
     the Lore part (sync, stage, commit, push) under one `tracker main run`, as in "When the git commit
     already exists" below. Never `--force`.
   - Never `lore stage .`, `--scan` or `--force`: they pull in untracked local files
     (`.claude/launch.json`, untracked `.pyc`, empty dirs).
   - `lore commit` takes the message as ONE argument, hence `"$(cat <msg>)"`.
3. Check: `tracker main run -- lore status` says "Local branch in sync with remote" and nothing staged.

Cwd mode (no `TRACKER_SLOT_ROOT`): the same sequence without `tracker main run -- ... bash.exe -c`, in Git
Bash; there is no lock, and no step may be out.

When the git commit already exists (made by an agent without the lock, or after exit 44), take its paths from
the first-parent diff, renames split: `git -c core.quotepath=off diff-tree -r --no-renames
--name-only --no-commit-id <sha>^1 <sha>` (never `git show --name-only`: it drops a rename's old
path; several commits: `git diff --no-renames --name-only <old> <new>`), and run the same
command without the `git add` and `git commit` parts.

Known limit: PreToolUse hooks (`git_safety_hook.py`) do not see commands inside `bash -c '...'` under
`tracker main run`, so the trailer, no-verify and stash checks do not apply there: write the subject and
the `Co-Authored-By` trailer yourself. Git's commit-msg hook (`commit_format.py`) still checks the subject
and the `Kind:` line.

## Implementer steps

Not this skill: the implementer merges in Lore and makes the git copy itself
(`lore-merge-request` skill).

## Failures

- "Nothing staged for commit": the change is invisible to Lore (mode-only,
  or a path `.loreignore` excludes). Report it; no Lore commit.
- Push refused or remote ahead: stop and report; no `--force`, no
  `--fast-forward-merge` without the owner.
- Something staged that you did not stage (`lore status` after a failed run): `lore unstage <path>`
  only what this skill staged, report the rest.
- A failed Lore commit never undoes the git commit; tell the owner.

## Ignore rules

Lore reads only the root `.loreignore` (case-insensitive, untracked paths
only). When a `.gitignore` anywhere changes, mirror the rule into
`.loreignore` with its path prefix; then `lore status --scan` must list no
build output.
