# Merge from the portal: where it fits

Date: 2026-12-23. For SWG-245. Follows `2026-12-22-0235-server-side-merge-spike-summary.md` (what the Lore crates can do, measured). Lore was read at v0.15.0. Code was read, nothing was run.

## Identity

- No loreserver token of a user reaches lorehub or review today. The portal exchanges the login for a repository token (`portal/src/auth/exchange.rs:36`) that holds all the user's rights on one repository for 15 minutes and cannot be narrowed (`modules/accounts/src/jwt.rs:201`).
- `ServiceTokens` mints for a client only (`api/accounts/api/src/lib.rs:494`). `ReportTokens` is the precedent for a token in an operation's body; `TokenVerifier` can check whose it is.
- A protected branch needs `push-protected`, which leads and admins hold, developers do not (`modules/lorehub/src/catalog.rs:35`).

## Push and record

- loreserver moves a branch only when its head is the pushed revision's first parent; pushing the current head again succeeds and changes nothing (`lore-server/src/grpc/handlers/branch_push.rs:1341`, `:1374`). It may renumber a revision, which changes its signature (`:1458`).
- Review marks a request merged only where it is open and the source head matches, and sends `review.merged` in the same transaction (`modules/review/src/store_merge_checks.rs:241`). A push event queues that check today.
- `modules/review/src/branch_deletes.rs` is the precedent for a row committed before a remote call and a lost answer followed up.

## Limits

- The portal waits 10 s for the gateway; the gateway allows 30 s; the edge has no default deadline.
- Lore's locks belong to a branch and a path. The merge box reads the source branch's.
- Lore's crates need its copy of `quinn-proto` for the whole workspace. A crate may not live under `modules/lorehub/` (archcheck rule 23); `core/` is allowed.
- `tracker step finish` needs a "Merge " subject and the source head as second parent (`tools/tracker-cli/src/step_finish.rs:202`).

## Not checked

A merge over `grpc://` storage, several merges at once, network latency, large binaries, how Lore frees connections of many users.
