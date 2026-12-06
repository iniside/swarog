# Lore portal merge: feasibility on v0.15.0

Source: `EpicGames/lore` tag v0.15.0 (ff0e65de), read-only checkout, plus this repo at HEAD 78cada50. Four read-only
research passes (quinn patch, auth, merge computation, Swarog hosting and the version bump), synthesized and spot-checked
in the main session. Answers the Open list of
[Lore v0.15.0 merge building blocks](2026-12-06-0732-lore-v0-15-merge-building-blocks-summary.md). Lore paths are
relative to the Lore checkout; this repo's paths say "this repo". "Confirmed" = read; "hypothesis" = inferred, not
built. Grep results are lower bounds. Nothing was built or run.

## Answer

Feasible without modifying loreserver, at a known price:

- The worker can reuse Lore's merge base and 3-way diff (both `pub` in `lore-revision`) and commit through the public
  revision tree API. Lore's own server push-merge already merges this way with no working copy. The text merge of a file
  both sides changed is ours to write (about 30 lines over Lore's `pub merge3_text`); anything beyond text merges
  (binary clash, links) is refused back to the merge request.
- Taking the `lore` crate forces us to copy Lore's `quinn-proto` and `glob-match` patches into our root
  `Cargo.toml`, so our edge, peer and player planes run Lore's quinn-proto fork. The only change that reaches our
  planes is a 2 s RTT-sample clamp.
- The token is passed per call, not per handle. Our lore module's one service token (`urc-*`) works for every repository,
  but its role lacks `write`, which storage put and `BranchPush` require.
- The worker belongs in `modules/lore` behind a new wire-only `loreapi` capability; `review` drives it and owns the
  state.
- Bumping to v0.15.0 is mostly additive, with one catch: loreserver v0.15.0 calls a new `RepositoryRename` RPC on the
  registry we serve, and without it, renaming a repository fails.

## 1. quinn-proto and glob-match patches (confirmed)

- The vendored `quinn-proto` is crates.io 0.11.19 plus four `LORE:` changes listed in its header
  (`vendor/quinn-proto/Cargo.toml:1-32`):
  - `TransportConfig::max_rtt`, default 2 s, clamps every RTT sample on every connection
    (`vendor/quinn-proto/src/connection/paths.rs:357-363`).
  - `TransportErrorCode::is_crypto()` (`transport_error.rs:55-62`), additive.
  - Windowed BBR `min_rtt` and `BbrConfig::max_window` (`congestion/bbr/mod.rs:336-369,572-605`).
- Without the patch Lore does not compile: `lore-transport` calls `max_window` (`lore-transport/src/quic/client.rs:269`),
  `max_rtt` (:1055) and `is_crypto` (`response_reader.rs:243`), and both `lore` and `lore-revision` depend on
  `lore-transport`. Lore's own out-of-workspace builds copy both patches (`contrib/bazel/Cargo.toml:111-115`).
- With the patch our planes compile unchanged. They use quinn's default Cubic controller (this repo:
  `core/edge/src/client.rs:83`, `player.rs:563-566`, `server.rs:245-247`; no `congestion_controller_factory`), so only
  the RTT clamp reaches them. Hypothesis: neutral on loopback and LAN; a real RTT above 2 s gets a shorter PTO.
- `glob-match` (vendored from 0.2.1, `vendor/glob-match/Cargo.toml:1-24`) has gitignore semantics. Dropping the patch
  compiles but silently changes `lore-revision` filter matches (`lore-revision/src/filter.rs:153`). Nothing in this
  repo uses glob-match.
- The quinn floor moves from our locked 0.11.11 to ≥0.11.12 (`Cargo.toml:191`), and `quinn-proto = "=0.11.19"` (:192)
  pins us until Lore re-vendors.

## 2. Token (confirmed)

- `RemoteEndpoint` holds no credentials (`lore-revision/src/protocol.rs:356-371`). Each call carries
  `access_token`/`identity_token` in its globals (`lore-revision/src/interface.rs:722-734`), scoped per storage op
  (`lore/src/storage/call.rs:90-92`). `LORE_ACCESS_TOKEN` is read only by the CLI (`lore-client/src/cli/cli.rs:475`).
- Connections are cached process-wide, keyed without the repository (`lore-transport/src/connection.rs:158-169`); each
  call overwrites the cached connection's credentials (:942-965). A supplied access token is used as-is for any
  repository (`lore-transport/src/auth/exchange.rs:315-321`).
- This repo's lore module mints one service token per client and sends it on every loreserver call (this repo:
  `modules/lore/src/client.rs:317-336`, `modules/lore/src/token.rs:85-95`); it carries `urc-*`
  (`modules/accounts/src/tests/service_tokens.rs:56`), which matches every repository
  (`lore-server/src/authnz/repository_authorizer.rs:607-618`).
- Gap: storage put and `BranchPush` need `write` (`lore-server/src/grpc/storage/v1/put.rs:119`,
  `grpc/handlers/branch_push.rs:1019-1029`; `push-protected` for protected branches), and only `read` is implied
  (`lore-server/src/auth/jwt.rs:106-123`). The documented role holds `read`, `admin` and `create-repo` (this repo:
  `docs/reference/lore.md:124-125`, prose).
- Hypothesis: with one service token, the overwrite is harmless and one remote serves all repositories. Per-repository
  `urc-<id>` tokens under one identity would collide on the shared connection.

## 3. Merge computation (confirmed unless marked)

- Merge base: `branch::resolve_diff3_base` (`lore-revision/src/branch.rs:5480`), `pub`, no feature gate (`lib.rs:13-68`).
- 3-way diff: `revision::diff3_collect` (`revision.rs:2529`), `pub`. The server push-merge calls it on a server context
  (`lore-server/src/grpc/handlers/branch_push.rs:1577`), and refuses on any conflict (:1620-1627).
- Text merge: `merge::merge3_text` is `pub` (`merge.rs:40`); `text_conflict`, `TextRules` and `stage_merged_text` are
  `pub(crate)`. Trap: `try_auto_resolve_conflict` (`branch.rs:5406-5427`) keeps the target's content; applying the
  `auto_resolve=true` output silently drops A's edits.
- Apply: `revision_tree` add/modify/move/commit are public; merged content gets an address from `lore::storage::put`
  (`lore/src/storage/put.rs:116`). Commit with `parent_other` (`lore/src/revision_tree/commit.rs:61`) goes through
  `commit_in_memory_revision`, which marks changes merged and weaves history (`lore-revision/src/commit.rs:9198,9291,9453`)
  like `merge_tree_changes` (:9516), so the latter is not needed.
- Context: `lore` builds its own context (`synth_repository_context`, `pub(crate)`, `revision_tree/handle.rs:357`).
  Outside the crate there is `RepositoryContext::new_server_context` (`repository.rs:1520`, remote hard-coded Offline,
  so remote stores come from `store/remote.rs:52,527`) or `RepositoryContext::new` (:915, not read). Hypothesis: the
  worker holds two contexts on the same remote, one for diff and locks, one inside the tree API.
- Locks: `lore::lock::*` needs an opened repository (`lore/src/call.rs:199-212`);
  `lore_revision::lock::file::query::query` (`lock/file/query.rs:75`) needs only a remote. `branch_push.rs` checks no
  locks.
- Client merge behaviour to match: text vs binary by sniffing (`fs/realize.rs:5725`), mode from
  `change::merged_mode` (`change.rs:485`), links and pins via a separate settlement path (`branch/merge.rs:2407-2410`).

Smallest path (hypothesis): resolve base, `diff3_collect(include_same=true)`, for each conflict text-merge if all three
sides are text and `merged_mode` is `Some`, else refuse with the paths; query locks on the changed paths; load B's tree,
apply, commit with `parent_other` = A (or zero for squash); `revision_graph_branch_push`, retry on `BranchAdvanced`.

Gaps against `lore branch merge`: no link or pin settlement (refuse link changes), no interactive resolve, a copied
text-merge rule that can drift, text sniffing on stored content, and an untested mapping of each `NodeChange` kind
(directory moves, deletes) to tree edits. `lore-revision` is not a stable contract.

## 4. Hosting in this repo (confirmed unless marked)

- Review states are `open`, `closed`, `merged` (this repo: `api/review/api/src/lib.rs:81-87`); no merging or conflict
  state; none of the twelve `Player` ops merges (:202-362). Merge detection: `lore.branch_pushed` →
  `merge_checks` worker → `merged_heads` → `mark_merged` (this repo: `modules/review/src/merge_checks.rs:48,211,258`).
- review has no controlplane Provider; lore does (this repo: `modules/lore/src/admin.rs:2251`). `cmd/review-svc`
  reaches lore through a stub (this repo: `cmd/review-svc/src/lib.rs:26-28`).
- Hypothesis: the worker lives in `modules/lore` (it has the token and the bridge) behind a wire-only `loreapi` method
  (merge A into B → merged head or conflict list) on lore's internal edge, working in both topologies; review adds the
  op, calls it, and sets `merged` in its own transaction. Hosting it in review would add a second set of loreserver
  credentials and the `lore` crate to review.

## 5. Bump to v0.15.0 (confirmed)

- Our stubs are vendored byte for byte from v0.14.0 (this repo: `vendor/lore-wire/src/lib.rs:1-14`). Against v0.15.0,
  three files are identical and six only gain items: `RepositoryRename` on `RepositoryRegistryService`, a
  `RepositoryRenamed` notification, `Scope` messages and fields, Scope RPCs, `ForwardedLockService`.
- We serve `RepositoryRegistryService` (this repo: `modules/lore/src/grpc.rs:127`). loreserver v0.15.0 calls
  `repository_rename` before a rename and leaves the name unchanged on an error
  (`lore-server/src/authnz/repository_registry.rs:170-198`): with the v0.14.0 stubs, renames fail; with the v0.15.0
  stubs, the build needs the method.
- Breaking notes that touch us: timeouts answer `DEADLINE_EXCEEDED` instead of `CANCELLED`
  (`docs/release-notes/server-timeouts-answer-deadline-exceeded.md`, our bridge's error mapping); a moved remote is
  reported as `BranchAdvanced` (`push-reports-a-moved-remote-as-branch-advanced.md`).
- The tag's workspace version reads `0.14.1-nightly` (`Cargo.toml:28`).
- Server push-merge: `original_base = incoming_state.parent_self()` is unchanged (`branch_push.rs:1558`).
  `push-fast-forward-merge-of-several-keeps-changes.md` is a `lore-revision` (client) fix: the client sends each
  revision so the remote merges them one by one. Hypothesis: a bare server push of a multi-revision head is still unsafe;
  the worker does not rely on it.

## 6. Dependency cost (confirmed)

- Same majors as ours: tonic 0.14, prost 0.14, rustls 0.23.46 (ring), ring 0.17.14, tokio 1.53.3, jsonwebtoken 9.3.1,
  windows-sys 0.61. Lore's `Cargo.lock` has no aws-lc.
- New in our tree: axum 0.8 next to our 0.7.9 and opentelemetry 0.31, both normal deps via `lore-telemetry`
  (`lore-telemetry/Cargo.toml:12`), and Lore's `lore-proto` next to this repo's `vendor/lore-wire`.
- Feature unification turns on tonic `router`, `server`, `tls-native-roots` and `tls-webpki-roots` (`Cargo.toml:242`);
  this repo keeps `router` off on purpose (this repo: `Cargo.toml:290`).
- Lore crates are edition 2024 with `workspace = true` deps resolved from Lore's workspace; we are edition 2021 on stable.
- C code: `lz4-sys`, `zstd-sys`, `ring`.

## Owner decisions this needs

1. Copy Lore's `quinn-proto`/`glob-match` patches into our root `Cargo.toml` (git tag or our own `vendor/` copy), so
   every binary runs Lore's quinn-proto fork; or keep the worker out of our workspace (a new pattern).
2. Accept axum 0.8, opentelemetry and tonic's `router` feature in our tree.
3. Grant `write` (and `push-protected`) to the lore bridge client's role on `urc-*`, or a separate merge-worker client;
   pushes are made as that client, not the operator.
4. Where Merge is triggered (player op, portal action, or both) and whether review gets a `merging`/`conflict` state.
5. Scope of the first cut: text and non-overlapping merges only, refusing binary clashes and link changes.
6. Implement `RepositoryRename` in the bump, or accept renames refused by loreserver v0.15.0.

## Not checked

- `RepositoryContext::new` and its creation args; how each `NodeChange` kind maps to tree edits; `MergesAcross`.
- Whether the merge path reaches `filter.rs` (glob-match relevance).
- Token rotation on an open storage handle and partition sessions; the accounts exchange endpoint.
- Lock semantics across branches; revision tree and diff3 memory on large trees; push hook points.
- Whether `lore` builds without `protoc`; io-uring and lore-fuse dependency weight; reqwest/quinn feature sets.
- quinn use outside `core/edge`; upstream status of the quinn-proto changes.
- Monolith wiring in `cmd/server` for a new capability; the portal merge-request UI.
