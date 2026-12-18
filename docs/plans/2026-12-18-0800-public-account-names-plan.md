# Account names on repository pages
Version: 2

Priority: next
Area: portal

## Context

Owner, 2026-12-18, about the "unknown user" issues on LoreHub and a screenshot of the repository page's latest-commit
bar showing "? unknown user" for rev:4607 while signed in: "to pewnie jest powiazane, wiec mozemy oba naprawic za jednym
razem"; then, after the diagnosis below and the proposal "portal workaround (RevisionInfo) for SWG-83 plus a public name
lookup for SWG-128": "no to zrob". Signed in, the History tab names the authors and the Files tab does not; signed out,
both show "unknown user".

Outcome: on the Files tab (latest-commit bar, folder rows, file page header) a revision's author is named (D3), signed in or
not; on every repository page opened with the anonymous client's token (a visitor, or a signed-in user with no grant
on a public repository) authors are named by handle. Closes SWG-83, SWG-128 and SWG-130.

Excluded: SWG-129 (My locks names the viewer's own locks), SWG-134 (review's uuid-shaped redaction), a fix inside
loreserver (Lore is upstream; reporting it there is the owner's call), the history and merge request pages' own logic
beyond the shared name lookup, the C# client, Weles, admindiff and admincheck. No new module, service or event.

### Facts the plan rests on

SWG-83 (verified 2026-12-18, comment on SWG-83):
- loreserver's `RevisionTree` stream never fills `Revision.created_by`: `load_attributed_revision`
  (`lore-server/src/grpc/thinclient/v1/revision_tree.rs`) calls `revision_record` (`helpers.rs:328`) with an empty
  callback, and `revision_record` reads MESSAGE, TIMESTAMP and COMMITTED_BY but not CREATED_BY; only
  `revision_info.rs:138-155` sets it. Same in v0.15.0, v0.16.0 and Lore `origin/main` 29847f44.
- The stream does fill `committed_by` (`helpers.rs:357-359`), an account id like `created_by`; the two differ only for
  a revision amended by another account (in the swarog repository's last 400 revisions they never differ). The owner
  chose the RevisionInfo workaround first, then this `committed_by` fallback (D3).
- The portal takes the Files tab's authors from that stream: `portal/src/pages.rs:443` `last_change` uses
  `revision.created_by`; the bar (`pages.rs:641-646`), the folder rows (`:613`) and the file page header (`:852`) all go
  through it; `pages::authors` (`:468`) and `author_of` (`:477`) feed `Accounts::names`
  (`browse_pages.rs:764`, `:856`). An empty id is dropped (`views.rs:129`), so the page shows "unknown user" with no
  warning. Templates (`portal/src/templates/`): `repo-files.html:19-20,38`, `file-text.html:13-14`, `file-asset.html:33`.
- A folder level keeps every revision the stream sent before the listing cut (`portal/src/lore/mod.rs:378-385`,
  `LISTING_CAP` = 1000, `:51`); the swarog repository's `docs/plans` folder shows 190 files.
- History reads `BranchRevisionList` (`portal/src/lore/history.rs:219`), whose rows carry `created_by`, hence the names.
- `Repo::revision(RevisionRef::Signature)` (`portal/src/lore/browse.rs:233` over `Lore::revision`, `history.rs:118`)
  issues `RevisionInfo` with the page's own repository token (the anonymous client's on a public page); it already
  serves pinned `?rev=` pages.
- The fake lore (`portal/src/lore/fake_lore.rs`) fills `created_by` only where tests set it, and the tests set it on
  tree revisions (`browse_pages_tests.rs:945-948`, `pages_tests.rs:85`), which hides SWG-83.

SWG-128:
- `Opened::bearer` (`browse_pages.rs:530-538`) is None when the repository was opened with the anonymous token, and
  `Accounts::names` (`views.rs:128-149`) then makes no call, so every name on those pages is "unknown user". Every
  repository page resolves names through `Accounts::names`: folder, file, history `history_pages.rs:132`, revision
  `:247`, `:604`, compare `compare_pages.rs:217,303`, locks `locks_pages.rs:269`, merge request revisions
  `merge_request_revisions.rs:138,197`. Every call site has no bearer exactly when the repository was opened with the
  anonymous token: a session-less page always opens publicly (`portal/src/lore/browse.rs:183-188`), and
  `read_merge_request` returns early for no session and a failed open (`merge_request_pages.rs:647-651`).
- `lorehub.users` (`api/lorehub/api/src/lib.rs:576-589`, `modules/lorehub/src/users.rs:20-69`) needs a user token and
  `read`; it answers `UserProfile` with id, handle and profile fields.
- The public pattern is `lorehub.publicLocks` (`lib.rs:559-575`, `modules/lorehub/src/user.rs:519-535`): `auth =
  "none"`, the anonymous principal `locks::anonymous` (`locks.rs:44`), the shared check `reads_granted` (`:53`), user
  ids cleared, handles kept. Public answers carry no user ids (public-merge-requests plan, Context "What the review
  reads carry").
- demoseed covers no lorehub op (`tools/demoseed/src/main.rs:25`); the new op is one more uncovered op, nothing gates it.

Overlap: the gRPC `UserGet` (`modules/lorehub/src/grpc.rs:90-174`) scoped by a public repository's partition is not a
twin: it needs a verified bearer (UNAUTHENTICATED without one) and answers Lore's user shape on the h2c passthrough,
not an op the portal's gateway client calls. Extending `lorehub.users` to take no token would mix a user op and a
public op in one binding; every other public read is a separate `public*` twin, so this one is too.

### Decisions

- **D1 public answer shape.** `lorehub.publicUsers` takes the same `ids` as `lorehub.users` and answers
  `handles`, one string per id in the order sent, "" for an id accounts does not know; no id, display name or
  profile name is in the answer. The caller already holds the ids, so the answer adds none, keeping "public answers
  carry no user ids".
- **D2 workaround scope.** Where the tree stream's `created_by` is empty the portal names the revision's
  `committed_by` instead, so the fallback stops mattering by itself once loreserver fills the field.
- **D3 decided (owner, 2026-12-18: "d3, narazie z rekomendacja i zapisz opcje 1").** The `committed_by` fallback, no
  extra call and no cache; the name is the amender's only for a revision amended by another account. The other option,
  `RevisionInfo` per unattributed revision behind a bounded (repository, signature) cache with a per-view cap, is kept
  in SWG-211, which also tracks dropping the fallback once loreserver's tree stream
  carries `created_by`.
- **D4 key reach (owner, 2026-12-18: "tak dlugo jak jest to tylko readonly to moze byc").** `publicUsers` joins
  `publicLocks` in the default client policy (`modules/apikeys/src/lib.rs:130`): any API key holder can turn an account
  id into a handle, as any signed-in reader already can with `lorehub.users`. The op stays read-only.

## Steps

### Step 1 (SWG-204): lorehub.publicUsers [core-implementer, opus, medium]

(a) `api/lorehub/api/src/lib.rs` (`User::public_users` beside `public_locks`, a `PublicUserHandles { handles:
Vec<String> }` answer type), `modules/lorehub/src/users.rs` and `user.rs`, `modules/lorehub/src/tests/users.rs`,
`modules/apikeys/src/lib.rs` (the default client policy, beside `lorehub.users`, D4), `opscatalog/src/generated.rs`
(regenerated). No other module's implementation is imported. (b) First: the portal steps call it. (c) `POST
/lorehub/public/repositories/{id}/users`, `auth = "none"`, `path_args(repository = "id")`, `#[retry_safe]`, the same
`MAX_USER_IDS` and `MAX_USER_ID_BYTES` checks as `users` and the same reasons. The caller is
`locks::anonymous(self.public_client)`; a repository it does not read through `reads_granted` (no anonymous client
configured, private, ungranted or unknown) is NotFound, as `publicLocks`. The id checks (kept in today's order, before
any statement, `users.rs:26-31`, since conformance probes run without a database) and the one `users_by_id` lookup are
shared with `repository_users` (one body, two entry points), not copied; the shared body's access check becomes
`reads_granted` instead of the inline copy at `users.rs:32-46`. Answer per D1. Tests: a public repository answers
handles in the order sent with "" for an unknown id, and a repeated id answers each position; a private repository, an
unknown one and an unset anonymous client are NotFound; over 256 ids and an oversized id are Invalid; the answer type
has no id field; `lorehub.users` behaves as before. Goldens and baselines are not blessed here (step 4a).
Verification: `cargo test -p lorehubapi -p lorehub -p apikeys -p opscatalog`.

### Step 2 (SWG-205): portal names on pages opened publicly [core-implementer, opus, medium]

(a) `portal/src/views.rs` (`Accounts::names`), `portal/src/browse_pages.rs` (doc comment of `Opened::accounts`),
`portal/src/gateway.rs` (`public_users` beside `users`), `portal/src/fake_gateway.rs` (route and handler as
`public_locks`), `portal/src/gateway/policy_tests.rs` (`PATHS`), `scripts/lib/portal.sh` (`SWAROG_PORTAL_API_POLICY`),
`portal/src/browse_anonymous_tests.rs`, `portal/src/merge_request_anonymous_tests.rs` and the compare page's tests.
(b) After step 1, whose op it calls. (c) No new flag: `Accounts` with no bearer means the page was opened publicly
(Facts, SWG-128), so `names` then calls `lorehub.publicUsers` with no bearer and zips the answer with the ids sent into
the same `Names`; with a user bearer it calls `lorehub.users` as today; a failed public call marks the page partial
like the user call. The doc comments saying an anonymous page reads no names (`views.rs:117-118`,
`browse_pages.rs:541-542`) and the test comment at `browse_anonymous_tests.rs:352` are rewritten. Tests (SWG-130): each
anonymous page test (folder, file, history, revision, compare, locks, merge request revisions) asserts from the fake's
recorded calls that no `lorehub/repositories/{id}/users` call was made, that `lorehub/public/repositories/{id}/users`
was called with the API key and no bearer, and that the author's handle is on the page; a signed-in user with no grant
on a public repository (`browse_pages.rs:536`, `merge_request_pages.rs:649`) calls `publicUsers`; a failed public call
shows "unknown user" and the stale banner; a signed-in reader with a grant still calls `lorehub.users`. Verification:
`cargo test -p portal -p apikeysctl` (the apikeysctl policy pin is red from step 1 until this step).



File size (owner, 2026-12-18, after the !111 review): `browse_pages.rs` (1109 lines) and `browse_pages_tests.rs`
(1826) were over the 1000-line limit before this step, and core-rules File Size splits a file a task works in. This
step therefore also splits `portal/src/browse_pages.rs` by topic and moves the shared browse test fixtures (`authored`,
`hex`, `MARTA`, `MARTA_HANDLE` and their kin) out of `browse_pages_tests.rs` into a new fixtures file that both test
files use, with no `pub(crate)` reach into another test file and every file under 1000 lines. Also from that review: a
page with two authors and one unknown id proves each handle lands on its own id and the unknown one shows "unknown
user"; the compare page is covered for a visitor with no session.

Erratum (2026-12-18, !111 review): the compare page requires a session (`main.rs:300` `require_session`), so a visitor
is redirected to `/login` and makes no name call; its anonymous coverage is that redirect test, and its no-bearer path is
covered for a signed-in user with no grant.

### Step 3 (SWG-206): Files tab authors fall back to committed_by [core-implementer, sonnet, medium]

(a) `portal/src/pages.rs` (`authors`, `author_of`, `last_change`: one helper giving a revision's author id),
`portal/src/lore/fake_lore.rs` (if its tree revisions need `committed_by`), `portal/src/browse_pages_tests.rs` and
`portal/src/pages_tests.rs`. (b) After step 2, so the fallback authors are named on public pages too. (c) A revision's
author id is `created_by` when it is not empty, else `committed_by` (D2, D3); the bar, the folder rows and the file
page header all take it through the one helper, and the ids sent to `Accounts::names` come from the same helper, so a
name asked for is the name shown. No `RevisionInfo` call. The helper's doc comment names the loreserver gap
(`revision_tree.rs` `load_attributed_revision` leaves `created_by` empty) and the tracker issue of D3. Tests: tree
revisions with `created_by` empty and `committed_by` set name the committer on the bar, a row and the file header; a
revision with both set shows `created_by`'s name; both empty shows "unknown user"; on a public page the fallback author
is named through `lorehub.publicUsers`. The existing tests that set `created_by` on tree revisions keep passing.
Verification: `cargo test -p portal`.



File size (owner, 2026-12-18): `portal/src/pages.rs` (1093 lines) and `portal/src/pages_tests.rs` (1051) are over the
1000-line limit, so this step also splits each by topic, every file under 1000 lines; its new tests go into a new test
file, not `browse_pages_tests.rs`.

### Step 4a (SWG-207): goldens and conformance for the public op [test-author, opus, medium]

(a) `modules/lorehub/src/conformance.rs` and `conformance_tests.rs` (the two probes `lorehub.users` has, per-id length
and id count, `tools/conformance/src/policy.rs:320`, `:2874-2883`, for `publicUsers`, driven with no identity as
`conformance_public_locks_*`), `tools/conformance/src/policy.rs` (its input fields and caps beside `users`),
`tools/conformance/input-fields.golden.tsv`, `docs/reference/contract-golden/contracts.txt`,
`docs/reference/public-api-baseline/lorehubapi.txt` (bless, diffing that only the planned rows changed). (b) Once,
after the code steps. (c) Reviewed by `proof-auditor`. Verification: `cargo run -p conformancecheck`, `cargo run -p
archcheck`, `cargo run -p verifyctl -- --fast` (one rollout at a time, `safe-verification` skill).

### Step 4b (SWG-208): split proof of the public op [test-author, opus, medium]

(a) `tools/splitproof/src/lorehub_http_checks.rs`: an assertion beside `[LP6]`. (b) After 4a, on final code. (c)
Through gateway-svc with a key holding the `lore-portal` policy read from `scripts/lib/portal.sh` (as
`tracker_checks.rs` reads it) and no bearer, `publicUsers` on a public repository answers the handle of a known id and
"" for an unknown one, and a private repository answers 404; this runs the lorehub-svc to accounts-svc and authz-svc
reads the monolith tests cannot. Reviewed by `proof-auditor`. Verification: the splitproof run (one rollout at a time).

### Step 5 (SWG-209): docs [docs-writer, sonnet, medium]

(a) `docs/reference/lorehub.md` (public reads: `publicUsers`), `docs/reference/lore-portal.md` (the policy list and its
op count; names on public pages; the Files tab author lookup and why: loreserver's tree stream omits `created_by`),
`.claude/rules/domain-modules.md` (lorehub bullet: `publicUsers` beside `publicLocks`),
`docs/roadmap/feature-tracker.md` (the lorehub ops row). (b) Last, against landed code. (c) Prose only.

### Step 6 (SWG-210): deploy to the host [main, opus, medium]

(a) The hetzner host: Swarog (`profile-lorehub` from `/etc/swarog/swarog.env`) and the portal rebuilt from master and
installed; the `lore-portal` API key role widened with `apikeysctl set-policy` to the new `SWAROG_PORTAL_API_POLICY`.
(b) After the plan's code is merged. (c) With the owner's go at that time. Check: signed in, the swarog repository's
Files tab names rev:4607's author (implementer #6669); signed out, the Files and History tabs name authors; the portal
logs no 403.
