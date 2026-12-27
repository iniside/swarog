# Changes from the browser: seams

Traced in code on 2026-12-27 against master 791636d97 and Lore v0.16.0; nothing was run. Feeds the plan `browser-changes`.

## Server

- The merge builder (`core/loreclient/src/merge.rs`) depends only on the source and target it is given, so it can merge the target into the source. `modules/lorehub/src/merges.rs` then checks the seen head on the wrong side, and `core/loreclient/src/push.rs` checks locks of both branches.
- loreserver moves a branch only from the revision's first parent, so of two pushes built on one head one loses.
- Approvals, override and check results count at the current source head only; a push makes them lapse, review rounds stay.
- Lore's public functions cover adding, deleting and moving a node, committing a revision in memory and creating a branch. `immutable::write` splits content over 256 KiB. A replaced file must keep its file id, or it is recorded as a move.
- Lore's own revert and cherry-pick need a working copy. Their core, `revision::diff3_collect(base, source, target)`, is public. Revert: base R, source parent(R). Cherry-pick: base parent(R), source R. A merge revision is compared with its first parent. Metadata: `reverted-from`, `cherry-picked-from`.
- The first push of a new branch queues a draft merge request into the default branch, opened by a worker after about 5 seconds (`modules/review/src/auto_open.rs`).
- No lock check was found in loreserver's push handler; ours is the only one.

## Portal

- The press, the CSRF check, the person's repository token, the dialog and the refusal texts of Merge can be reused. The state of the box, the operation and the attempts cannot.
- Text pages show valid UTF-8 up to 1 MiB; a browser sends a text area with CRLF line ends.
- No multipart handling, no editor and no upload to loreserver exists. The portal already reads from loreserver with the person's token, and the vendored client has `Put`.
- A comment is anchored to one line, a side and a revision. No suggestion block exists.
- Body limits: gateway 1 MiB, internal edge frame 16 MiB.

## Hypotheses to test in the steps

- After an update from the target the fork point stays, so Files changed shows the target's changes (SWG-768, confirmed for the diff).
- `diff3_collect` can drop a conflicting change it takes for already merged, so a revert could skip a file; `diff3_with_source_cap` with `NoneAboveBase` keeps it.
- A merge request created before its new branch gets its first push could be marked as merged.
