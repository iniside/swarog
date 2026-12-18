# Lore (done)

Last updated: 2026-12-18

- [x] **Stream hints are unused in the split proof** (2026-12-18, c8489b4a)
  The fake's `Subscribe` yields events sent by `notify_push` (`tools/splitproof/src/lorehub_bridge_checks.rs:213-228`), and `[TR7]` drives it (`tracker_bridge_checks.rs:237`).
- [x] **Home page: recent activity, pinned repositories and reviewer columns** (2026-12-18, home-activity-and-pins step 7)
  Recent activity, pinned repositories and reviewer columns landed (SWG-175, SWG-176, SWG-180, SWG-181); the rest is SWG-187 and SWG-189.
- [x] **The audit topic drift test runs only in workspace tests** (2026-12-18, no ref)
  Obsolete: the verify `test` stage runs `cargo test --workspace` (`tools/verifyctl/src/stages/command.rs:41`), which covers `modules/audit/src/tests.rs`.
- [x] **A repository or branch not found is an answer** (2026-12-12, lore-portal-portal-only step 12c)
  A merge request on a repository the user cannot open no longer marks Home, Reviews or My locks stale for good; a
  source branch not found past a cut listing shows "None" on the lock row, not "Unknown". Real failures still mark.
- [x] **Close-out error pages, names and Retry** (2026-12-12, lore-portal-portal-only step 12a)
  A page that fails to render is the Failed state page with 500 and the request id; an answer missing its branch or
  revision is a failure, not a 404; a user `lore.users` does not name shows as "unknown user"; "unknown repository"
  is lower case; Retry on the stale banner and the state pages is a GET form button, as in `states.html`.
- [x] **Stale banner for every partial read** (2026-12-12, lore-portal-portal-only step 10d3)
  `portal/src/read_budget.rs` is the one helper for reads under a budget or a deadline; every read the portal leaves
  out or replaces on a failure or a miss marks the page (steps 10d1-10d3, swept from the source). A definite not
  found or a fixed cap does not mark. Repository names past the first page are read by id (`RepositoryGet`).
- [x] **Stale banner on a partial page** (2026-12-12, lore-portal-portal-only step 10c)
  A shell count or a lock `Query` that fails or misses `COUNT_BUDGET` marks the request partial; the shell draws
  "Some of this page could not be read…" with a Retry to the same GET URL (none after a POST; `release`/`lock`
  keys dropped).
- [x] **Error pages name the status code and request id** (2026-12-12, lore-portal-portal-only step 10b)
  The portal mints a request id per request (header `x-request-id`, the log span of the request); the Unavailable
  and Failed pages and the sign-in 502/503 banner name the status code and that id, with Retry to the same URL.
- [x] **Sign-in page details** (2026-12-12, lore-portal-portal-only step 10a)
  The callback answers a "Finishing sign-in" page (meta refresh and a link to the page asked for), and optional
  `PORTAL_DISPLAY_NAME` names the deployment in the sign-in h1.
- [x] **File asset: Lock and Release in the lockbox** (2026-12-12, lore-portal-portal-only step 9b2)
  A writer locks a free file and the holder (or an admin/owner) releases it through `LockService` with the user's
  token; a reader sees a read-only note, an anonymous or `?rev=` page no buttons. The lock state comes from
  `LockService.Query` by exact path under `COUNT_BUDGET`, so it is right at once after a write.
- [x] **File page lock state past 1000 locks** (2026-12-12, lore-portal-portal-only step 9b2)
  The file page asks `LockService.Query` for its own path; the capped `lore.locks` walk is only the fallback when
  Query fails or is late.
- [x] **Lock and release from the portal** (2026-12-12, lore-portal-portal-only step 9b2)
  Release on Repository locks and My locks (step 9b1) and Lock/Release on the file asset page (step 9b2). Ask to
  release stays open.
- [x] **File text: changed-line highlight** (2026-12-12, lore-portal-portal-only step 8c)
  Lines changed in the file's latest revision carry `hl` and the footer legend, from a `similar` diff against the
  parent's content; any failed or late read draws no highlight.
- [x] **File text and asset: language label, Code/Raw and Download** (2026-12-12, lore-portal-portal-only step 8b)
  `/r/{id}/raw/{*path}` and `/r/{id}/download/{*path}` serve `Lore::content` with nosniff, honouring `?rev=` and
  `?branch=`; one extension table in `portal/src/file_types.rs` gives the language label and the asset type line.
- [x] **Branches: filter, segments, foot count and pager** (2026-12-12, lore-portal-portal-only step 7c)
  `?q=`, All/Mine/Active/Stale with counts, "Showing N of M branches.", Previous/Next and the merge request column.
- [x] **Browse files on History and Revision** (2026-12-12, lore-portal-portal-only step 8a)
  File, folder and asset pages accept `?rev=`; History rows and the Revision page link the pinned root.
- [x] **Repository header: access badge and Locks tab count** (2026-12-12, lore-portal-portal-only step 1)
  The header shows the caller's highest access (owner, admin, write, read), a Read only chip without write, and the
  Locks tab count when the bridge has one; About shows Your access and the size of the shown branch.
- [x] **Repositories list misses mockup columns** (2026-12-10, lore-my-repositories step 10)
  The portal list, signed in and out, shows Last push ("6 min ago · handle", "—" with no push) and Locks ("—" with
  no count), a server-side name and description filter (`?q=`, no JS) and "Sorted by last push" (newest first, no
  push last, then name). Open merge requests stays out (the plan's exclusions); the signed-in filter chips are not
  drawn.
- [x] **Signed-out not-found state lacks the mockup's lock icon and panel head** (2026-12-10, lore-my-repositories step 10)
  `portal/src/templates/state.html` draws the lock icon and the "Repository" panel head for a signed-out not found.

- [x] **Upgrade axum 0.7 to 0.8 for Lore v0.15.0** (2026-12-08, lore-v015-axum-08-bump step 3)
  axum 0.8.9, axum-extra 0.12 and tungstenite 0.29 across the workspace; one axum and one tungstenite in Cargo.lock,
  routes use the `{x}`/`{*x}` syntax.

- [x] **Live monolith run of Swarog as loreserver's identity provider** (2026-12-01, lore-live-monolith step 4)
  Writer `iniside#6800`: login, `repository create lore://<host>/swarog-test`, stage/commit/push of revision 1,
  `repository list` shows it. Reader `reader#2038` with only a reader grant on the repository: clone succeeded,
  push failed with `[Error] Not authorized to access repository` from loreserver.

- [x] **An unregister retried after a lost answer gets Forbidden** (2026-12-01, lore-user-service step 6b)
  The retry finds no row and no holder on the dropped resource, so the id is unknown and the
  unregister answers Ok.
