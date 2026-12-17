---
name: lore-commit
description: Commit a change to the swarog Lore repository with the lore CLI (stage exact paths, commit, push). Use right after every git commit on master in G:/Projects/swarog, and whenever a Lore command in this folder fails or the user asks about Lore.
---

# Lore Commit

`G:/Projects/swarog` is both the git checkout and the Lore instance of
`lore://swarog.arcx.dev/swarog` (branch `main`, tracker project `SWG`). The
rule is `.agents/shared/core-rules.md` **Lore commits**; this skill is how.
Lore commits are ordinary commits: no `git-commit:`/`git-date:` trailer (that
was only for the first history copy by `lore-import`).

## After a git commit (main session work)

Run in the repo root, one script, nothing else working in the folder:

0. `lore status` must say `On branch main`. Any other branch means an
   implementer step is out in this working copy (`lore-merge-request`):
   stop, make no Lore commit, and report; the git commit stays, and its Lore
   copy waits until the working copy is back on `main`. Never switch the
   branch yourself.
1. The commit's paths from the first-parent diff, renames split into delete +
   add, paths unquoted: `git -c core.quotepath=off diff-tree -r --no-renames
   --name-only --no-commit-id <sha>^1 <sha>`. Never `git show --name-only`: it
   drops a rename's old path. A deleted path staged by name stages its delete.
   Several commits at once: `git diff --no-renames --name-only <old> <new>`.
2. `lore stage <paths...>`: exact paths only; for many paths write them one
   per line to a file in the scratchpad and use `lore stage --targets <file>`.
   Lore v0.16 resolves relative entries from the file's directory, so each line
   is an absolute path: `G:/Projects/swarog` joined with the path.
   Never `lore stage .`, `--scan` or `--force`: they pull in untracked
   local files (`.claude/launch.json`, untracked `.pyc`, empty dirs).
3. `lore commit <message>`: the git message (subject, body and trailers),
   passed as ONE argument. From the REPL: `await $\`lore commit ${msg}\``;
   never build the command as a string.
4. `lore push`.
5. Check: `lore status` says "Local branch in sync with remote" and nothing
   staged.

## Implementer steps

Not this skill: the implementer merges in Lore and makes the git copy itself
(`lore-merge-request` skill).

## Failures

- "Nothing staged for commit": the change is invisible to Lore (mode-only,
  or a path `.loreignore` excludes). Report it; no Lore commit.
- Push refused or remote ahead: stop and report; no `--force`, no
  `--fast-forward-merge` without the owner.
- Something staged that you did not stage: `lore status` before step 2;
  `lore unstage <path>` only what this skill staged, report the rest.
- A failed Lore commit never undoes the git commit; tell the owner.

## Ignore rules

Lore reads only the root `.loreignore` (case-insensitive, untracked paths
only). When a `.gitignore` anywhere changes, mirror the rule into
`.loreignore` with its path prefix; then `lore status --scan` must list no
build output.
