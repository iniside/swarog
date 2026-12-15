---
name: lore-commit
description: Copy a git commit into the swarog Lore repository with the lore CLI (stage, commit with the git-commit/git-date trailer, push). Use right after every git commit on master in G:/Projects/swarog, after catching Lore up when it lags git, and whenever a Lore command in this folder fails or the user asks about the Lore copy.
---

# Lore Commit

`G:/Projects/swarog` is both the git checkout and the Lore instance of
`lore://swarog.arcx.dev/swarog` (branch `main`, tracker project `SWG`). The
rule that each git commit is copied, and who may do it, is in
`.agents/shared/core-rules.md` **Lore copy of each commit**; this skill is how.
Main session only: subagents never run `lore`.

## After each git commit

Run in the repo root, one script, nothing else working in the folder:

0. Once per session: `cargo build -p lore-import` if
   `target/debug/lore-import.exe` is missing (step 5 uses it).
1. Facts of the commit: `git log -1 --format=%H%n%aI%n%B <sha>`. Its paths
   from the first-parent diff, renames split into delete + add, paths
   unquoted: `git -c core.quotepath=off diff-tree -r --no-renames --name-only
   --no-commit-id --root <sha>^1 <sha>` (for the root commit, just `--root
   <sha>`). Never `git show --name-only`: it drops a rename's old path and
   prints nothing useful for a merge. A deleted path staged by name stages
   its delete. Several commits at once: `git diff --no-renames --name-only
   <old> <new>`.
2. `lore stage <paths...>` — exact paths only; for many paths write them one
   per line to a file in the scratchpad and use `lore stage --targets <file>`.
   Never `lore stage .`, `--scan` or `--force`: they pull in untracked
   local files (`.claude/launch.json`, untracked `.pyc`, empty dirs). A
   tracked file the commit changed (even a `.pyc`) is staged like any other.
3. `lore commit <message>`, the message passed as ONE argument:

   ```
   <git message, trailing newlines removed>

   git-commit: <full 40-hex sha>
   git-date: <%aI author date>
   ```

   The two trailer lines are mandatory and last: `lore-import` reads the
   newest revision's `git-commit:` line and refuses to run without it.
4. `lore push`.
5. Check: `lore status` says "Local branch in sync with remote" and nothing
   staged; `target/debug/lore-import.exe --instance . --dry-run` prints
   `nothing to copy`.

From the REPL: `await $\`lore commit ${msg}\`` passes the message as one
argument; never build the command as a string.

## Lore lags git by several commits

- If the commits are still on disk only as the final state, copy them as ONE
  Lore commit: stage the union of their paths, write a message that names the
  covered shas, trailer = the NEWEST sha and its date.
- Or, with a clean git tree, `lore-import --instance .` replays them one by
  one (`cargo build -p lore-import` first). Never in a Claude session for a
  long range: it rewrites tracked files, `.claude/` hooks included.

## Failures

- "Nothing staged for commit": the git change is invisible to Lore (mode-only,
  or a path `.loreignore` excludes). Report it; no Lore commit.
- Push refused or remote ahead: stop and report; no `--force`, no
  `--fast-forward-merge` without the owner.
- Something staged that you did not stage: `lore status` before step 2;
  `lore unstage <path>` only what this skill staged, report the rest.
- A failed Lore copy never undoes the git commit; tell the owner. No amend or
  reset of a git commit that already has its Lore copy.

## Ignore rules

Lore reads only the root `.loreignore` (case-insensitive, untracked paths
only). When a `.gitignore` anywhere changes, mirror the rule into
`.loreignore` with its path prefix; then `lore status --scan` must list no
build output. Reference: `docs/reference/lore-import.md`.
