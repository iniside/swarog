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

Run in the repo root, from Git Bash, never PowerShell: PowerShell 5.1 resolves `tracker` to the sh shim and does
nothing. The folder stays on `main` while steps run in slots (slot mode, `TRACKER_SLOT_ROOT` set); one command,
`tracker main commit`, does the whole git and Lore commit under the main-folder lock (the one `tracker step finish`
holds from its merge to its git copy), so a step finish cannot land between the two commits. Nothing else works in the
folder.

1. Write the message (subject, body and trailers, including `Co-Authored-By`) to a file in the scratchpad, `<msg>`,
   and the paths to commit to `<paths>`, one per line, relative to the repo root or absolute under it. Renames are two
   paths, delete + add. Write both files in an earlier call than the command: `git_safety_hook.py` reads `<msg>` for the
   trailer when the command starts and denies a missing file.
2. `tracker main commit --message-file <msg> --paths-file <paths>`. It refuses with 111 when the folder is not on Lore
   `main` (an implementer step is out in this working copy, `lore-merge-request`: stop, make no git or Lore commit, report;
   never switch the branch yourself), then `git add` and `git commit --cleanup=verbatim` of exactly those paths (the
   commit-msg hook checks the subject and the `Kind:` line), then `lore sync main@LATEST`, `lore stage --targets` (the
   command writes that file), `lore commit` with the git message unchanged and `lore push`. Your uncommitted edits to other
   files stay.
3. Check: `tracker lore -- status` says "Local branch in sync with remote" and nothing staged.

The same command in cwd mode (no `TRACKER_SLOT_ROOT`), where no step may be out.

A non-zero exit prints its `next`:

- 141 `not-changed`: a listed path is not changed in git. 140 `staged-outside`: something outside the list is staged;
  unstage it. Nothing was committed in either case.
- 142 `lore-unfinished`: the git commit is made, a Lore command failed. Rerun the same command: it finds the git commit by
  its message and goes on from the Lore step that stopped (a revision committed but not pushed runs only the push; one
  already pushed answers "already committed", exit 0). Lore exit 44 ("Local modifications prevent synchronization")
  means an incoming revision changes a file you edited: stop and report, rerun after the owner resolves it. Never `--force`.
- 132 `push-refused`: the git commit is made and the Lore revision is local; do not rerun, run no recovery commands,
  stop and report to the owner.

A git commit made earlier (by an agent without the lock) is the rerun too: the command finds it by its message, so give
it that commit's message and its paths. Take them from the first-parent diff, renames split: `git -c core.quotepath=off
diff-tree -r --no-renames --name-only --no-commit-id <sha>^1 <sha>` (never `git show --name-only`: it drops a rename's old
path). The command looks only at HEAD's last 50 first-parent commits.

## Implementer steps

Not this skill: the implementer merges in Lore and makes the git copy itself
(`lore-merge-request` skill).

## Failures

- "Nothing staged for commit": the change is invisible to Lore (mode-only,
  or a path `.loreignore` excludes). Report it; no Lore commit.
- Push refused or remote ahead (132): stop and report; no `--force`, no
  `--fast-forward-merge` without the owner.
- Something staged that you did not stage (`lore status` after a failed run): `lore unstage <path>`
  only what this skill staged, report the rest.
- A failed Lore commit never undoes the git commit; tell the owner.
- A `lore stage` run by hand always takes `--offline`: online, Lore 0.16 can end while it renews an expired login and
  lose the refresh token, and the owner has to log in again ("the login token has expired and there is no refresh token").

## Ignore rules

Lore reads only the root `.loreignore` (case-insensitive, untracked paths
only). When a `.gitignore` anywhere changes, mirror the rule into
`.loreignore` with its path prefix; then `lore status --scan` must list no
build output.
