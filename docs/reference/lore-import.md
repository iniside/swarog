# lore-import

Copies the first-parent history of `master` from this git checkout into a Lore repository, one Lore commit per git
commit, through the plain `lore` CLI. It is a one-way, development-time tool (`tools/lore-import`, `Kind::Other` in
archcheck): it depends on no Swarog crate and runs `git` and `lore` as child processes. Nothing flows from Lore back to
git; git stays the fallback if Lore has to be wiped. It was used for the first copy of the history; later Lore commits are
ordinary commits without its trailer (`.agents/shared/core-rules.md` **Lore commits**), so it no longer resumes on this
repository. Plan:
[tracker-f1-16-swarog-in-lore](../plans/2026-12-13-1245-tracker-f1-16-swarog-in-lore-plan.md).

## Build and login

```
cargo build --release -p lore-import
lore login lore://swarog.arcx.dev
```

`lore` must be on `PATH`; the tool starts it with the instance as the working directory and never passes `--force`.

## Running in this folder

The git checkout `G:/Projects/swarog` is also the Lore instance (`/.lore/` is in `.gitignore`). The tool refuses a
directory that is not a git work tree. To make the folder an instance of an existing repository, run `lore clone
lore://swarog.arcx.dev/swarog .` inside it:

- the trailing `.` matters; without it `lore clone` makes a `./swarog` subfolder;
- clone refuses only when `.lore/` already exists; a file that exists and differs fails with "File already exist in
  file system". Never use `--force`.

The first copy was run on 2026-12-15 from a plain terminal, not from a Claude session: during the copy the tracked
`.claude/` hooks and settings and `AGENTS.md` take their historical versions. Nobody works in the folder while a copy
runs; the tool rewrites tracked files commit by commit and ends with the tree equal to `HEAD`.

`.loreignore` keeps git's own files and the git-ignored files out of Lore. Lore reads only the root `.loreignore`
(nested `.gitignore` files and the global git excludes are not read), so it is `/.git/`, a copy of the root
`.gitignore`, the nested `.gitignore` rules with their path prefixes, and `**/.claude/settings.local.json` from the
global exclude. Matching is case-insensitive and applies only to untracked paths. Keep `.loreignore` in step with every
`.gitignore` change. Lore shows empty directories; git does not.

## Flags

`lore-import [--instance <dir>] [--upto <rev>] [--chunk <n>] [--dry-run]`

- `--instance`: the checkout that is the Lore instance; default `.`.
- `--upto`: last git commit to copy; default `master`. A real run requires it to equal the instance's `HEAD`.
- `--chunk`: commits per `lore push`; default 50, at least 1.
- `--dry-run`: prints `would copy N commits: <first> .. <last>` (or `nothing to copy`) and writes nothing.

A run prints `pushed N commits` lines, `skipped <sha> (no change Lore can see)` for skipped commits, and ends with
`copied N commits` or `nothing to copy`. There is no state file; a run that copies nothing is harmless and also pushes.

## What is copied

- **First-parent rule.** The commits of `git rev-list --first-parent` up to `--upto`, oldest first. A merge is one Lore
  commit carrying its first-parent diff and its own message; side-branch commits stay only in git.
- **Content** comes from git objects (`git cat-file`), never from a checkout, so files are LF as stored. Deletes are
  applied before writes (case-only renames), and a directory left empty by a delete is removed. A symlink or submodule
  entry is an error naming the commit and path. A path that leaves the instance or starts with `.git` or `.lore` is
  refused.
- **The I2 trailer.** The Lore message is the git message with trailing newlines removed, a blank line, then
  `git-commit: <full sha>` and `git-date: <author date, %aI>`. Lore's own author and time are the logged-in user and the
  copy time; the git date lives only in the trailer.

## Resume and refusals

The newest Lore revision's `git-commit:` trailer is the resume point; the tool copies the first-parent commits after it.
It refuses, before writing anything:

- the newest Lore revision has no trailer: `the Lore branch has a commit made outside lore-import (revision <n>)`. Every
  Lore commit made since the first copy is such a commit (core-rules **Lore commits**), so on this repository the tool
  now stops here;
- the trailer's commit is not an ancestor of `--upto`;
- the git tree has uncommitted tracked changes (untracked files are fine);
- `--upto` is not the instance `HEAD`;
- Lore has staged changes (`lore unstage` them).

After a crash between writing files and committing, the owner restores the tracked files to `HEAD` (the git safety hook
blocks an agent from doing it), runs `lore unstage`, and runs the tool again; it rewrites the same paths.

## Skipped commits

A git commit Lore sees as no change gets no Lore commit; its sha appears only in the run output. The first copy skipped
two of 4259: `b7c166fc` (a merge with an unchanged tree) and `1fc26974` (an exec-bit-only change), so Lore got 4257
revisions. A re-run printed `nothing to copy`.

## Known limits

- **Exec bit lost.** A copy on Windows stores every file non-executable (NTFS has no exec bit); a clone on Linux needs
  `chmod +x` on the executable files (seven at HEAD when planned). Open work: [lore-import](../todo/lore-import.md).
- **Lore author and time** are not the git ones (see the trailer above).
- **Skipped commits** (above) leave no Lore commit.

## Recovery by re-clone

Git is the source. If the Lore repository is wiped or the instance is broken: create an empty repository, remove the
broken `.lore/`, run `lore clone <url> .` in this folder again, and run `lore-import --instance .` with a clean git
tree. This path has not been exercised; the first copy ran against a repository that already existed and was empty.
