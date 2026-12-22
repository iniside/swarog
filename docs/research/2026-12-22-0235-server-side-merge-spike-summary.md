# Server-side merge spike

Task SWG-687, 2026-12-22. For the plan of SWG-245 (portal merge), SWG-417, 418, 412, 413. Follows `2026-12-06-0739-lore-portal-merge-feasibility-summary.md`. The program is on the Lore branch `swg-687`
(`tools/lore-merge-spike`) and is not merged. It ran against throwaway local loreservers, stock v0.16.0.

## Answer

A server process can build and push a merge, squash, revert, cherry-pick or one-file edit without a working copy, with the public functions of `lore-revision`. The results match the `lore` CLI. It is fast enough to run in a request or a
short job. No plan yet: it needs the decisions at the end.

## What was measured

| Case | Compared with the CLI |
| --- | --- |
| Merge with a text merge; with moved files and folders; of 50,000 files | no difference, same parents |
| Cherry-pick, revert | no difference |
| Squash | same tree as the CLI merge, one parent (no CLI squash found) |
| One-file edit | same content; the file's mode must be kept, the spike set its own |

| 50,000 files, release build, local server | Time | Peak memory |
| --- | --- | --- |
| Merge, 50 changes | 335 ms | 67 MiB |
| Merge, 5,050 changes | 982 ms | 130 MiB |
| One-file edit | 179 ms | 49 MiB |

- **Conflicts.** Text, binary and delete/modify clashes are refused by name.
- **Moved head.** Refused (`BranchAdvanced`). Through `push_branch` nothing stays behind; a revision uploaded before the push, as the web edit does, stays on the server without a branch. So does one refused by a protected branch.
- **Locks.** Nothing checks them: a merge and an edit over somebody else's locked file went through. We have to.
- **Protected branch.** `write` is refused, `write` with `push-protected` passes.
- **Author.** Not verified by the server: one user's token pushed a commit naming another as author.
- **Connections.** Shared per URL and identity label. Two tokens under one label in parallel fail with NotAuthorized; one label per user and repository works. The label can be any text, but not empty.
- **Address.** One port, TCP for gRPC and UDP for QUIC, always written out. `lores://` needs a trusted certificate on both; a private CA through `SSL_CERT_FILE`.

## Cost of the crates

111 more packages, all at the versions of Lore's own lock; seven of ours move by a patch version. `archcheck` and the dependency invariants pass. A release build took 17.5 minutes on a busy machine.

`quinn-proto` stays 0.11.19 but comes from Lore's git copy, for `core/edge`, the gateway and every service too. The change that reaches us is a 2 s cap on round-trip samples. The lasting cost is that fixes of `quinn-proto` would come
through Lore or a fork of ours. A separate process with its own workspace avoids that and adds a second lock file, a deployable, an authenticated contract and an exception from the build rules.

## Recommendation

Inside `lorehub`, in one small crate behind a wire-only capability that `review` calls.

## Decisions for the owner

1. Lore's `quinn-proto` under all our QUIC traffic, or a separate process.
2. Which identity writes: lorehub's own client with `write` (and `push-protected`?) on every repository, or the user's.
3. Who is recorded as author and committer.
4. A path locked by somebody else: refuse or warn, and who may override.
5. First version: refuse binary clashes and link changes, or handle them.
6. Whether revisions left on the server by refused pushes are acceptable.

## Not checked

Link changes, a web edit with a second parent, larger trees, large binaries, many text merges, network latency, whether the server ever removes unreferenced revisions, a build of the separate process, the full `verifyctl` and splitproof.
