# Lore: several sessions at once in one repository — summary

Date: 2026-12-16. Lore CLI as installed on the owner's machine (C:/Users/lukas/bin/lore.exe), Lore sources at
G:/References/lore. Open work: tracker issue SWG-127.

## The problem

A Lore instance (a working folder) has one current branch. `tracker step start` runs `lore branch create` and
`lore branch switch swg-<n>` in the current directory (tools/tracker-cli/src/step_start.rs:224,227), so a second Claude
session in G:/Projects/swarog switches the branch and the files under every other session. Seen 2026-12-16: a
main-session `lore push` landed on another session's branch swg-114.

Git has the same limit (one checkout per folder); our hooks forbid git worktrees.

## Terms

- **Instance**: one working folder of a repository. Its own working tree, current branch, revision and staged state.
- **Own store**: the instance keeps revisions and file content in its `.lore/`. G:/Projects/swarog is such an
  instance. It cannot be moved onto a shared store or copied with `lore repository instance clone`; only a new clone
  uses a shared store.
- **Shared store**: one local store for many instances
  (G:/References/lore/docs/how-to/run-parallel-instances-over-a-shared-store.md). Content fetched for one instance is
  there for all; a revision committed in one instance is visible in the others before any push; the store outlives its
  instances. Default limit 10 GiB; past it Lore evicts content the server also holds (never unpushed revisions).
  - Each instance records its store in `.lore/config.toml` (`[shared_store_to_use] shared_store_path`), so there can be
    one store per repository: pass `--shared-store-path` on every clone.
  - The *default* store is per server. A store created later becomes the new default, and instances that follow the
    default (cloned without a path) then open the new, empty store and fail with `anchor branch is missing`. Create
    stores with `--make-default false` and always pass the path.
  - swarog's store: G:/lore-stores (`lore shared-store create lore://swarog.arcx.dev --path G:/lore-stores
    --make-default false`, 2026-12-16). Not used by any instance yet.
- Clone URL needs the repository path: `lore://swarog.arcx.dev/swarog` (the bare server URL is refused).

## Measured (2026-12-16, scratch clones, nothing pushed)

- `lore clone lore://swarog.arcx.dev/swarog <dir> --branch main --use-shared-store --shared-store-path <store>`:
  first clone 2.5 s (2811 files, 34 MiB), second 1.6 s (content already in the store).
- Every instance still writes every file of its view to disk: 41 MB per swarog folder. A shared store saves
  downloads and history, not working files.
- Two instances on different branches (main, swg-120) did not see each other's switch; G:/Projects/swarog was
  unaffected. Switching an instance's branch rewrites only the files that differ (11 files main -> swg-120).
- tracker CLI runs `lore` and `git` in the current directory (no fixed path); `tracker step status` worked from
  another instance. `step finish` needs the instance to also be the git checkout (git copy, step_finish.rs).

## Ways to keep only modified files on disk

The goal: N branches at once, where each costs only the files it changed. A build must still see the whole tree of
its branch at the normal paths, so each concurrent branch needs its own path that shows a full tree; the question is
what backs the unchanged files.

| Mechanism | Only modified files on disk? | Windows without ReFS and without Epic's driver? |
|---|---|---|
| `--vfs fuse` (Lore has it) | Yes: unchanged files are served from the store on every read | No: Linux only |
| `--vfs swfs` (Lore has it) | Yes | No: needs the EpicVFS driver, not public, not installed |
| ProjFS (Windows built-in) | No: the first read writes the full file to disk (hydration) | Yes |
| `lore repository instance clone` (block cloning) | Nearly: copies share blocks | No: needs Dev Drive/ReFS (ruled out by the owner) |
| NTFS hardlinks | Yes: unchanged files are links to one copy | Yes |
| WinFsp (FUSE for Windows) | Yes: the FUSE model | Yes, but installs the open-source WinFsp driver |

Notes:

- **VFS (fuse/swfs)**: the instance folder is a mount. Every program, cargo included, sees the full tree; reads of
  unchanged files come from the store, writes go to a per-instance directory outside the mount. Keep build output
  (cargo `target/`, Unreal `Intermediate/`, `Binaries/`, `DerivedDataCache/`) outside the mount. `--vfs` on Windows
  failed here with "Attempting to create a virtual-filesystem instance outside the service" even with `lore service
  start`; the driver is missing anyway.
- **ProjFS**: Lore has an unused provider, lore-revision/src/projfs/serve.rs (1223 lines, `cfg(windows, feature
  "vfs")`, declared in lib.rs:70-71, called from nowhere; `--vfs` offers only none/default/swfs/fuse). Hydration means a
  Rust build reads, and so copies, every source; it only postpones the copy. It helps where most files are never read
  (Unreal assets). Branch switch must dehydrate changed placeholders; user-modified files cannot be replaced by the
  provider.
- **Hardlinks**: no driver. Risk: a program that writes a file in place (instead of write-new + rename) changes it in
  every instance. Make the linked files read-only so such a write fails.
- **WinFsp**: has a FUSE compatibility layer; whether Lore's FUSE backend could run on it is not checked.

## Ideas looked at and why not (yet)

- **Commit to a branch without switching** (`lore commit --branch B <paths>`): Lore has the in-memory revision tree
  API (`lore_revision_tree_*`, lore/src/revision_tree/commit.rs) that loads a branch's tree, replaces files and commits;
  the revision graph API proposal (docs/proposals/2026-10-23-low-level-revision-graph-api.md, accepted) adds branch
  lookup and push without an instance (`lore_revision_graph_push` not in the sources yet). It routes commits but not
  edits: sessions sharing one folder still build and test each other's half-done changes. Fits only disjoint,
  build-free edits (docs, plans).
- **Per-branch copies of edited files inside `.lore/`, main folder stays on main**: cheap to store and to commit (same
  revision tree API), but cargo in the main folder compiles main's files, so an agent cannot build or test its branch
  without switching the shared folder. Closing that gap needs an assembled full-tree view per branch (hardlinks or a
  VFS), which is the table above.

## Where this leaves us

- swarog now: one instance per step over the shared store, created and used by the tracker (SWG-127); the main
  folder stays on main and keeps the git copy. Sources are 41 MB, so full copies are cheap; the real per-instance cost
  is cargo `target/`.
- Unreal projects later: full copies are too heavy. `lore clone --view` keeps assets out of step folders that do not
  need them; for real "only modified files" on Windows, WinFsp or hardlinks are the candidates. Ask Lore upstream
  first whether ProjFS/SWFS for Windows is planned.
- Not solved by Lore at all: one local Postgres (one `cargo test` at a time) and a cargo `target/` per folder.
