# Lore v0.15.0: building blocks for a portal merge

Source: `EpicGames/lore` tag v0.15.0 (ff0e65de, released 2026-12-03), read-only checkout. Question: does
v0.15.0 change what the deferred portal Merge button (`docs/todo/lore.md`) needs, and does it give shelve or change
requests? Anchors are Lore repo paths unless they name this repo. "Confirmed" = read; "hypothesis" = inferred. Grep
results are lower bounds. Builds on
[server-side merge research](2026-11-23-2325-lore-server-side-merge-summary.md) (v0.14.0).

## Answer

v0.15.0 adds a public way to build and publish a merge revision with no working copy, so the merge worker no longer
needs Lore internals for the tree, commit and push. It does not compute the merge: finding the merge base and the
3-way diff stay with the caller. There is no shelve and no server-side change request.

## Shelve and change requests (confirmed)

- No shelve, and none planned: Lore's vocabulary canon lists `shelve`, `unshelve` and `stash` as "No analog. Use a
  `branch` for in-flight work" (`docs/developing/doc-standards/canon/language.md:135`); the docs linter flags the
  word (`docs/developing/doc-standards/tools/README.md:68`). No roadmap item, LEP or commit message names it.
  `scripts/test/test_p4shelve.py` tests P4 import metadata, not a shelve feature.
- Change request is a glossary term only (`docs/glossary.md:158-160`); Epic uses them internally (LEP amendments cite
  "change-request/1400"). The roadmap puts the web client and code review tools in 2027 (`docs/roadmap.md:81-85`).

## Server push-merge (confirmed)

- `try_fast_forward_merge` still takes `original_base = incoming_state.parent_self()`
  (`lore-server/src/grpc/handlers/branch_push.rs:1558`): a bare push of A's head with `fast_forward_merge` is still
  correct only for an A with one revision past the fork.
- Fixed in v0.15.0: a fast-forward merge stores the same tree, delta and file history as `lore branch merge`
  (`docs/release-notes/fast-forward-merge-commits-as-a-merge.md`). The v0.14.0 note that server merges do not weave
  file history no longer holds.

## New public building blocks (confirmed)

Both LEPs are Accepted and shipped in v0.15.0, in the `lore` crate (`lore/src/revision_tree/`,
`lore/src/revision_graph/`) and the C API (`lore-capi/lore.h`).

- Low-level revision tree API (`docs/proposals/2026-05-14-low-level-revision-api.md`): load a revision's tree into
  memory, add, delete, modify, move, commit, with no working tree. Amendment 2026-11-20 (:135, release note
  `revision-tree-commit-second-parent.md`): `options.parent_other` commits a merge revision; the loaded revision is the
  first parent; zero commits one parent (a squash).
- Low-level revision graph API (`docs/proposals/2026-10-23-low-level-revision-graph-api.md`, release note
  `revision-graph-api.md`): resolve, list, create, archive branches, branch metadata, sync, and `branch_push`, which
  publishes the second-parent line of a merge revision and fails with `BranchAdvanced` when the remote latest moved.
- Not covered: merge itself. The tree LEP leaves "diff, merge and other operations" to follow-on LEPs (:68); the
  graph LEP names "a merging sync" a candidate for a later verb (:90).
- Storage handle: `lore/src/storage/open.rs:78-108` takes `remote_url` and `has_remote_config`; the remote is
  `RemoteEndpoint::new(url, identity)` (:411-425).

## Worker recipe on v0.15.0 (hypothesis, not built)

1. Open a storage handle with loreserver as remote.
2. Resolve A's and B's heads; find the merge base and run diff3 (ours, or `lore-revision`'s `diff3_collect`, not a
   public contract); stop on conflicts; check locks.
3. `revision_tree_load` at B's head, apply the merge as edits, `revision_tree_commit` with `parent_other` = A's head
   (merge) or zero (squash).
4. `revision_graph_branch_push`, never `force`; on `BranchAdvanced`, redo from step 2.

The server sees a plain fast-forward, so the single-revision flaw above does not apply. A portal merge is known to
review directly, so squash merges done in the portal are marked merged; merges from the client still need the
parent-link detection (this repo: `docs/reference/lore.md`, Merge detection).

## Costs (confirmed)

- `lore` and `lore-revision` are `publish = false` (`lore/Cargo.toml:5`, `lore-revision/Cargo.toml:5`): a git
  dependency on the tag.
- C code: `lz4-sys`, `zstd-sys` (`lore-storage/Cargo.toml:25-26`), `ring` (`lore-revision/Cargo.toml:34`). Allowed
  outside weles.
- Lore patches `quinn-proto` and `glob-match` from `vendor/` (`Cargo.toml:311-315`); its vendored `quinn-proto` is
  0.11.19 (`vendor/quinn-proto/Cargo.toml:48`), the same version this repo resolves from crates.io (this repo:
  `Cargo.lock`). A `[patch]` applies only in the root workspace, so either we copy it and our QUIC planes run Lore's
  fork, or Lore's code runs on stock `quinn-proto`.
- v0.15.0 has a breaking C API change (commit options layout); this repo does not link the C API.

## Open

- What Lore's `quinn-proto` patch changes, and whether our QUIC planes or Lore's transport break on the other side's
  version.
- How a per-repository Tier 2 token reaches `RemoteEndpoint` from an embedding process.
- Where the merge base and diff3 come from: `lore-revision` internals, or our own over the revision tree API.
- Which process hosts the worker (lore or review) and how it reports conflicts back to the merge request.
- Bumping our tracked Lore version from v0.14.0 to v0.15.0 (`docs/reference/lore.md`).

## Not checked

The `lore` crate's public Rust surface beyond file names; `lore-credential`; the revision tree API's memory use on
large trees; whether `revision_graph_branch_push` checks locks; hook points on push.
