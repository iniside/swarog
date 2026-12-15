# Tracker F1.16: swarog in Lore

Status: done

## Context

Roadmap revision 6 (decision L): F1.15 deploy → **F1.16 swarog in Lore**, see
[the roadmap](2026-12-10-1436-agent-tracker-roadmap-plan.md) section F1.16. Owner 2026-12-13: "swarog is copied into
Lore so agents work on it where F1.8 and F1.9 apply. A small tool copies the git history into a Lore repository so
both start at the same point. Git stays the fallback if Lore has to be wiped." Owner 2026-12-13: "to narzedzie mialo
skopiowac istniejace historie. i tyle. Nowe commity do lore bedziesz robic sam."

**Revision 2 (owner 2026-12-15):** "z racji tego ze to tylko kopiowanie commitow, to ten tool moze robic commity po
kolei. A sha z gita i date wpisywac bezposrednio w opis commita." So the tool replays git commits one by one through
the plain `lore` CLI (`stage`, `commit`, `push`) and writes the git sha and date into the Lore commit message. It
does not depend on the `lore` crate. This replaces revision 1 (a Rust tool on Lore's revision-tree API that set
metadata keys, its own Cargo workspace for lore's `quinn-proto` patch; draft kept outside the repo).

Requested outcome: (1) a copy tool, one-way git → Lore, one Lore commit per git commit in git order, resumable after
an interruption; (2) the swarog repository in Lore on the test host with the tracker project `SWG` linked to it;
(3) the rule for new commits in the agent rules.

Invariants:
- I1: a re-run after a finished copy copies nothing.
- I2: a Lore message is the git message with trailing newlines removed, byte for byte, then a blank line and the
  trailer `git-commit: <full sha>` and `git-date: <git author date, strict ISO 8601 with zone, %aI>`.
- I3: the Lore tree after the copy of commit X equals `git ls-tree -r X` (paths and content), except the exec bit
  (Known limits).

Exclusions: Lore → git (nothing flows back); any Swarog module, contract, op or schema change (the tool is an
external client of the `lore` CLI and of `git`); Weles, the C# client, admindiff, admincheck; goldens, verifyctl and
splitproof (decision F); the host deploy (done in F1.15).

### What exists (research 2026-12-13 and 2026-12-15, lore checkout `G:/References/lore`, tag v0.15.0)

- **Lore CLI** (`lore-client/src/cli/cli.rs:254-330`): `lore commit <message>` takes one positional message
  (`commands/revision.rs:166-181`) and stamps the logged-in user and the current time; `lore stage` takes paths or
  `--targets <file>` with one path per line (`commands/file.rs:47-55`); a named file is checked against the disk and
  staged when it differs, a missing one stages its delete (`cli.rs` Stage doc); `lore push [branch]` pushes every
  local revision (`commands/branch.rs:96-104`, `--fast-forward-merge` off by default); `lore history [length]`
  (`commands/revision.rs:126-150`) and the global `--json` flag (`cli.rs:60-62, 216-245`) print raw events: a
  `RevisionHistoryEntry` per revision followed by its `Metadata` events, one keyed `message`
  (`lore-revision/src/metadata.rs:101`); the exact JSON shape is captured from a real run in Step 2 (rehearsal).
- **Staging details:** a missing path stages its delete (`stage.rs:475-482`, `4677-4679`); `--targets` lines are
  used as written and resolve against the cwd, a missing targets file panics, an invalid path is dropped with a
  `PathIgnore` event (`commands/file.rs`); a case-only rename is refused unless `--case` allows it
  (`file.rs:274-281`, default Error).
- **Empty commit refused:** `lore commit` with nothing staged fails with `NothingStaged`
  (`lore-revision/src/commit.rs:769-787`); the global `--force` allows it but also disables the branch-advanced
  check (`commit.rs:799`), so the tool never uses `--force`. Real cases in git: `1fc26974b` (mode-only change, Lore
  sees nothing on Windows) and the merge `b7c166fc2` (tree unchanged, empty first-parent diff).
- **Empty clone works:** `lore clone` of a repository with no revisions warns "Cloned an empty repository without
  revisions" and makes an instance (`lore-revision/src/repository/clone.rs:1644-1652`).
- **Exec bit:** Lore stages the mode from the file's metadata (`lore-revision/src/fs/os/mod.rs:646-665`); NTFS has no
  exec bit, so a copy run on Windows stores every file non-executable. Git history has 38 executable entries, 7 at
  HEAD (research 2026-12-13).
- **Git history** (2026-12-15): 4332 commits reachable from `master`, 4250 on the first-parent line, 11 merges, longest message 7940 bytes (fits one Windows command-line argument). Messages are UTF-8, LF only.
  `.gitattributes` is `* text=auto eol=lf` while the global `core.autocrlf=true`, so file content is read from git
  objects (`git cat-file`), never from a checkout.
- **Host after F1.15:** native Postgres, `profile-lorehub`, the widened `lore-portal` policy, owner and agent
  accounts; the owner holds `project-creator` (F1.15 Step 3) and `repo-creator` (`LOREHUB_DEFAULT_GLOBAL_ROLE`).
  A tracker project is created in the portal at `/tracker/new` and linked to a repository at `/t/{key}/settings`
  (`docs/todo/tracker.md`, F1.15 gaps), or with `tracker project repository` (F1.5 Step 9).

### Overlap

- **`lore` CLI** is what the tool drives; it has no import command, so the loop (read git, write files, stage,
  commit, push, resume) is the tool.
- **`modules/lorehub` and `api/lorehub/*`** read Lore over gRPC and never write revisions; the copy is an operator
  run with the owner's `lore login`, not server work.
- **`tools/*`** members are `Kind::Other` in archcheck (`OTHER_PLACES` at `tools/archcheck/src/main.rs:316-317`); `lore-import` is
  one, depends on no Swarog crate, and shells out to `git` and `lore`. Rule 24's isolation list
  (`isolation.rs:136-147`) does not apply to it.
- **lorehub bridge** sees each chunk push as one push; the repository is seeded, so no draft merge request appears
  (research 2026-12-13).

Approved by the owner 2026-12-15 ("ok zaczynaj, krok 4 poczekaj"): Steps 1-3 go ahead; Step 4 waits for the
owner's go. Decision 4 is answered (plain Lore commits, owner 2026-12-15).

## Owner decisions needed

1. **First-parent history only.** Recommendation: one Lore commit per first-parent commit of `master`; a merge
   becomes one commit with its first-parent diff and the merge's own message. Side-branch commits stay only in git.
2. **Which date.** Recommendation: the git author date (what `git log` shows), `%aI`. Alternative: committer date.
3. **Where the copy runs: in `G:/Projects/swarog`** (owner 2026-12-15: "nie robimy zadnego swarog-lore, lore bedzie
   w tym folderze"). This folder is both the git checkout and the Lore instance. Consequences:
   - The tool runs here with `--instance .`. It refuses to start unless the git tree is clean (`git status
     --porcelain --untracked-files=no` empty), because it rewrites tracked files commit by commit through the whole
     history. At the end the tree equals `master` (I3), so `git status` is clean again. Nobody works in this
     folder during the first copy (no agents, no editor saves).
   - `.gitignore` gets `/.lore/`; a `.loreignore` keeps `.git/`, `target/` and the other git-ignored files out
     of Lore, so `lore status --scan` sees only tracked files.
   - The non-empty folder became an instance by `lore clone lore://swarog.arcx.dev/swarog .` run inside it (errata
     2026-12-15: without `.` clone makes a `./swarog` subfolder; it refuses only if `.lore/` exists; a differing
     existing file fails with "File already exist in file system"; never `--force`).
   - Crash recovery: see Step 2 **Recovery**.
   - During the first copy the tracked `.claude/` hooks and settings and `AGENTS.md` take historical versions, so
     the copy runs from a plain terminal, not from a Claude session (review 2026-12-15).
4. **New commits after the copy. ANSWERED by the owner 2026-12-15: plain Lore commits, no git-commit trailer. Original deferral:** "zdecydujemy pozniej po kilku eksperymentach.
   najpierw sprobojemy manualnych comitow do lore. czyli bedziesz uzywac normalnie lore cli, zeby robic commity
   bezposrednio." Rule = option (b) without the I2 trailer, written to `.agents/shared/core-rules.md` **Lore copy of each commit**
   (stage the commit's changed paths, `lore commit` with the I2 trailer, `lore push`); the choice between (a) and (b)
   is closed. Original text: Owner 2026-12-13: "to narzedzie mialo skopiowac istniejace historie. i tyle.
   Nowe commity do lore bedziesz robic sam" and "repo lore bedzie tutaj... Bedziemy commitowac do lore bezposrednio
   z tego katalogu". **The recommendation reverses that decision**, so it needs an explicit yes:
   - **(a) Recommended: the tool.** After each git commit on `master` the main session runs `lore-import --instance .`
     again in this folder; it copies the new commits with the I2 trailer. Why: every Lore commit then carries its git
     sha, so resume and drift checks stay one mechanism. Rule text (Step 3): "After each git commit on `master`, the
     main session runs `lore-import --instance .` in this folder. A failed copy is reported to the owner and
     does not undo the git commit. No amend or reset of a commit after its Lore copy. Nobody commits to the copy's
     branch by hand. Subagents do not touch Lore."
   - **(b) The 2026-12-13 routine.** The tool copies history once (in this folder, decision 3). Rule text (Step 3): "After
     each git commit on `master`, the main session runs `lore stage` on the commit's changed paths, then
     `lore commit -- <git message + I2 trailer>` and `lore push` from this directory. The trailer is required, so
     the tool can still check and resume. Same rules on failures, amend and subagents as (a)."

## Steps

### Step 1: lore-import crate and git reader [core-implementer, sonnet]

Done 2026-12-15 (b976242c).

(a) New workspace member `tools/lore-import` (root `Cargo.toml` `members`; deps `anyhow`, dev-dep `tempfile`
added to the root `[workspace.dependencies]`; no `lore` crate, no Swarog crate): `Cargo.toml`, `src/main.rs` (usage stub), `src/git.rs`, `src/git_tests.rs`.
(b) First: the import loop (Step 2) reads git only through this module.
(c) `git.rs` runs `git` as a child process with `-c core.autocrlf=false -c core.quotepath=off`, paths with `-z`:
- `resolve(rev) -> Sha` (`git rev-parse --verify <rev>^{commit}`); `is_ancestor(a, b)`
  (`git merge-base --is-ancestor`);
- `first_parent(since: Option<Sha>, upto: Sha) -> Vec<Sha>`: `git rev-list --first-parent --reverse [since..]upto`;
- `commit(sha) -> Commit { sha, parent: Option<Sha>, message, author_date }`: the message is the commit object's
  bytes after the header (`git cat-file commit`), a non-UTF-8 message or an `encoding` header is an error naming
  the sha; `author_date` from `git show -s --format=%aI`;
- `changes(parent: Option<Sha>, sha) -> Vec<Change>` from `git diff-tree -r -z --raw --no-renames --no-commit-id`
  (`--root` without a parent): `Delete { path }` for D, `Write { path, blob }` for A/M/T, all deletes first;
  mode 120000 or 160000 is an error naming the sha and path;
- `Blobs`: one long-lived `git cat-file --batch` returning object bytes.
Tests on a temp git repo built with `git` (repo config `core.autocrlf=true`): a non-ASCII message round-trips byte
for byte; the first-parent list skips a side-branch commit and includes the merge; rename = delete + write; a
case-only rename lists the delete first; a symlink is refused; blob bytes stay LF.

### Step 2: import loop over the lore CLI [core-implementer, sonnet]

Done 2026-12-15 (02d796da, review fixes 62738657 and 12372193). The rehearsal below was not run as written (no
throwaway repository, no fixtures); recorded in `docs/todo/lore-import.md`.

(a) `tools/lore-import/src/lore.rs`, `src/import.rs`, `src/main.rs`, `src/import_tests.rs`.
(b) Needs Step 1.
(c) `lore-import --instance <dir> [--upto <rev>] [--chunk 50] [--dry-run]`, run in the git clone; `--upto`
defaults to `master`; no state file, no hook, no lock.
- A `Target` trait the loop uses, one implementation driving `lore` with cwd `<dir>`: `last_copied() ->
  Option<Sha>` from `lore --json history 1` (the newest message's `git-commit:` trailer line; an empty branch is
  `None`, meaning no `RevisionHistoryEntry` event; a newest commit without the trailer is the error `the Lore
  branch has a commit made outside lore-import (revision <n>)`); `stage(paths)` = `lore --json stage --targets
  <file>` with the targets file in the system temp dir (outside the instance), one path per line relative to the
  instance root (cwd is the instance), any `PathIgnore` event is an error naming the path; `commit(message)` =
  `lore commit -- <message>`, where a `NothingStaged` failure is returned as `Nothing`, not an error; `push()`.
  Any other non-zero exit is an error carrying the command and its output. The tool never passes `--force`.
- `last_copied` not an ancestor of `upto` → error naming both shas, nothing written.
- For each sha of `first_parent(last_copied, upto)`: apply `changes(parent, sha)` to `<dir>` (delete the file,
  then every parent directory left empty, since git keeps none; write the blob bytes, creating parent directories),
  stage exactly the changed paths (none for an empty diff), commit the I2 message; when the commit returns
  `Nothing` (an empty first-parent diff, or a mode-only change Lore cannot see), print `skipped <sha> (no change
  Lore can see)` and go on. Push every `--chunk` commits and once at the end of every run (a push with nothing new is
  harmless). A skipped commit is re-tried and re-skipped on a later run only if it is the newest commit, which is
  harmless.
- A case-only rename (delete + write differing only in case) is staged with the `--case` option that accepts it;
  the exact value is fixed in the rehearsal.
- Output: one line per pushed chunk, then `copied N commits` or `nothing to copy`. `--dry-run` prints the count and
  the first and last sha.
- Preconditions, all checked before any write: the git tree has no uncommitted tracked changes (`git tree has
  uncommitted changes`, decision 3); `--upto` resolves to the instance's git `HEAD` when the instance is a git work
  tree, so the run always ends with the tree equal to `HEAD`; nothing is staged in Lore (`lore --json status`
  without `--scan`, no `repositoryStatusFile` with `flagStaged`; error `Lore has staged changes`). The tool does
  not require the disk to equal the Lore tip: with the instance being the checkout, the disk is ahead of Lore by
  design, and the tool stages exact paths, so `commit` takes only what it staged (review 2026-12-15).
- Every git path is checked before it is joined to the instance: no `..`, no absolute or drive prefix, no leading
  `.git` or `.lore` component.
- **Recovery** after a crash between writing files and committing: the owner restores tracked files to `HEAD`
  (the git safety hook blocks an agent from doing it), `lore unstage` of what the tool staged, then run again; the
  run resumes from the newest Lore commit's trailer and rewrites the same paths.
- **Rehearsal (part of this step, run by the implementer with the owner's login):** a throwaway Lore repository
  `lore-import-rehearsal` (the owner creates it in the portal `/new` and deletes it afterwards) and a small
  synthetic git repo with: a normal commit, a rename, a case-only rename, a mode-only commit, an empty-diff merge,
  a non-ASCII message, a deleted directory. Run the tool twice. Capture the real `--json history`, `stage` and
  `status` output into `tools/lore-import/tests/fixtures/` and add parser tests over them. Also record: the branch
  name after an empty clone and whether the first push needs it named; whether Lore keeps empty directories.
Tests through `Target` with an in-memory fake that keeps its state across runs (and returns `Nothing` for an
empty stage, as the rehearsal shows real Lore does), and a temp dir as the instance: the second run copies nothing
(I1); a mode-only commit and an empty-diff merge are skipped with their sha printed; a new git commit copies exactly one; `--upto` stops there; a non-ancestor
`last_copied` is refused; a newest message without the trailer is refused; a push failure after chunk 1 resumes
at chunk 2; the committed message equals I2 for a message with and without a trailing newline; the files in the
instance after a run equal `git ls-tree -r` of `upto` (I3), deleted directories gone. The real `lore` adapter is
proven by the rehearsal and its fixture tests. Test-only dependency: `tempfile` (added to the workspace
`[workspace.dependencies]`, it is not there today); no other crate of the workspace.

### Step 3: docs [docs-writer, sonnet]

Done 2026-12-15. Decision 4 is deferred, so the core-rules subsection states the interim manual rule (option (b)),
not a chosen option; the roadmap's open question is deferred, not closed.

(a) New `docs/reference/lore-import.md`: purpose, build (`cargo build --release -p lore-import`), `lore login`,
running in this folder (decision 3), flags, the I2 trailer, first-parent rule, resume, the outside-commit refusal,
Known limits, skipped commits, the re-clone recovery. `.agents/shared/core-rules.md` commit section, new
subsection **Lore copy of each commit** with the rule text of the chosen decision 4 option, verbatim. `docs/roadmap/feature-tracker.md` row;
the roadmap's F1.16 text: revision 2 shape, open question closed by decision 4. `docs/todo/lore-import.md` +
`-done.md` with the exec-bit Known limit.
(b) After Steps 1-2, against landed behaviour.
(c) Prose only.

### Step 4: repository, SWG, first copy [main]

Done 2026-12-15 by the owner's live run from a plain terminal, plus 1303d24a, 28bb0710 and 58dd7484 (`.gitignore`,
`.loreignore`). Errata to items 1-2: the repository `swarog` (id `c77ca13733cad002678a2aa1b4654ef2`, branch `main`)
already existed on `lore://swarog.arcx.dev`, created by the owner, not through portal `/new`; the folder was linked
by `lore clone lore://swarog.arcx.dev/swarog .` inside the non-empty checkout. The dry run said 4259 commits, Lore got
4257 revisions (`b7c166fc` and `1fc26974` skipped), the re-run printed `nothing to copy`, and `lore status --scan`
showed no modified or deleted file and no tracked file as added. `SWG` is linked to the repository (owner). Manual Lore
commits 4258 and 4259 (git 28bb0710 and 58dd7484, then d5c674c8) were pushed with trailers.

(a) The test host through the portal and the owner's `lore login`; this folder (decision 3), `.gitignore`, a new
`.loreignore`.
(b) Last: needs Steps 1-3.
(c) Runbook; each command that writes to the host is shown to the owner before it runs:
1. `lore login lore://swarog.arcx.dev`; create the repository (portal `/new`, description "swarog"); note its
   clone URL and 32-hex id.
2. Add `/.lore/` to `.gitignore` and write `.loreignore` (git commit); make this folder an instance of the empty
   repository the way the rehearsal found (decision 3).
3. Portal `/tracker/new`: project `SWG` "swarog"; link the repository at `/t/SWG/settings` (or `tracker project
   repository --project SWG <id>`); `tracker project show --project SWG` shows the repository id.
4. `cargo build --release -p lore-import`; with a clean git tree and nothing else working here, `lore-import --instance . --dry-run`, then without
   `--dry-run`; a second run prints `nothing to copy`.
5. The checks under Verification; then the first git commit after the copy (this plan's closing commit) goes
   through the decision 4 rule and shows up in the portal.

## Verification

- Steps 1-2: `cargo test -p lore-import` (one rollout at a time; no goldens, verifyctl or splitproof, decision F).
- Step 2: the rehearsal runs twice on the throwaway repository; the second run prints `nothing to copy`.
- Step 4: a second run prints `nothing to copy`; `lore history` count equals the first-parent count (4250 on
  2026-12-15, plus later commits) minus the skipped commits the run printed; for the root,
  a merge and the newest copied commit the Lore message equals I2 against `git cat-file commit`; the instance tree
  at the tip equals `git ls-tree -r master` (content compared by hash of the git blob vs the file); the portal shows
  the commits and the `SWG` Issues tab.

## Known limits

- **Exec bit lost** on a Windows run (7 executable files at HEAD: six shell scripts under `scripts/` and
  `.claude/hooks/git-commit-msg.sh`); a clone on Linux needs `chmod +x`. Written to `docs/todo/lore-import.md` in Step 3.
- **Lore author and time** are the owner's account and the copy time; the git date lives only in the trailer (I2).
- **Skipped commits:** a git commit Lore sees as no change (mode-only on Windows, an empty-diff merge) has no Lore
  commit; its sha appears only in the run output.

## Risks

- **Run time.** One `lore stage` + `lore commit` per commit, ~4250 commits; push every 50 (the F1.9 bridge handles
  at most 50 revisions per push, roadmap plan) keeps a failure cheap to resume. If a commit takes more than a few seconds, the owner hears the estimate after the first chunk.
- **Case-only renames on NTFS.** Deletes run before writes (Step 1), and Lore paths are case-insensitive; the Step 1
  test pins the order, the rehearsal proves the real `--case` handling.
- **Line endings.** Files are written from git objects (LF); Lore stores bytes as written.
- **Drift.** A forgotten copy leaves Lore behind git; the next run copies everything missing, in order, since it
  resumes from the newest trailer.
