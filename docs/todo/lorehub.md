# LoreHub

Last updated: 2026-12-18

## In progress

_None._

## Owner checks

- [ ] **Lore events on the hetzner host**
  After the planned redeploy with the bridge variables set (`docs/reference/lorehub.md`, event bridge), run a `lore push`
  and take a lock on a registered repository; both must appear as `lorehub.*` rows (`lorehub.branch_pushed`,
  `lorehub.lock_changed`) in the audit table, and `/readyz` must show `lorehub-bridge` green.
- [ ] **Portal visual fidelity on the deployed portal**
  After the next Hetzner redeploy, check that Copy (clone URL, path, revision id) copies on the deployed portal, both
  themes still switch, and the account menu still opens.
- [ ] **Portal locks, bell and Home on the deployed portal**
  After the next Hetzner redeploy (lore-portal-portal-only step 11), sign in to the portal as a writer, lock a file
  from its page and release it, and check that `lore` on the CLI shows the same lock state each time (this also
  proves the portal's exchanged repository token carries write). Then open the bell (`boot.js` is not covered by any
  test) and check that Home loads with its counts.
- [ ] **Live Lore run against the split topology**
  Run the 2026-12-01 sequence (device-code login, repository create, push as a writer, reader clone allowed and
  push refused) with Swarog as `cmd/*-svc` processes behind gateway-svc. Only the monolith run has been done.

## Open

### Known limits (lore-portal-review step 5)

- [ ] **User lock reads live in admin-named files**
  `modules/lorehub/src/locks.rs` (user `locks`/`myLocks`) imports the shared lock query from `admin_reads.rs` and
  the cursor codec from `admin.rs`. Move `LockScope`, `locks`, `lock_count` and the cursor codec into a neutral
  lock-reads file both import; while there, build the SQL `STALE` interval from `lorehubapi::STALE_LOCK_DAYS` instead of
  pinning the two by a test.

### Known limits (lore-portal-review step 4)

- [ ] **`repository.changed` kinds are free text with catch-all consumers**
  `lorehubevents::RepositoryChanged.change` is a `String` compared with `CHANGE_REGISTERED`/`CHANGE_UNREGISTERED`/
  `CHANGE_RENAMED`, and consumers such as `modules/review/src/purge.rs` end their `match` in `_`, so a new kind is
  ignored silently with every gate green (today `renamed` is ignored on purpose, but nothing says so). Fix: an enum
  serialised under the same strings (JSON unchanged), exhaustive matches, as `reviewevents::Updated.change` got in
  this step. Owner, 2026-12-10: later.

### Known limits (lore-my-repositories step 4)

- [ ] **Two managers demoting each other at once both succeed**
  Since 4b3b (`1d207b95`) lorehub checks the caller's right to change or remove a member (`covers` in
  `modules/lorehub/src/members.rs` `target()`) before authz's checked write, outside authz's transaction; authz compares
  only the target's role. Two admins changing each other admin→viewer at the same time both commit, which no serial
  order allows (the last owner is still kept by authz). Owner (2026-12-10): leave it for now, investigate later; one
  option is authz checking the acting principal's answered actions in its own transaction.

### Known limits (lore-deploy)

- [ ] **A separate upgrade path in the installer**
  Today a re-run of `scripts/lore-install.sh` is the only way to update a host (`docs/reference/lore-deploy.md`,
  Re-run): it rebuilds, replaces binaries and units, and since lore-my-repositories step 10b1 overwrites the
  `lore-portal` API key role policy with `SWAROG_PORTAL_API_POLICY`. Owner 2026-12-10: the installer needs a
  separate upgrade path (`install` once; `upgrade` asks nothing, rebuilds, restarts and applies what the new
  version needs, such as new ops in the portal's role policy or a schema reset).
- [ ] **Installer refuses a re-run on the Hetzner host**
  The host's `/etc/swarog/swarog.env` holds a hand-set `LOREHUB_CLONE_HOST=159.69.137.186` and
  `LORE_ROOT_DOMAINS=swarog.arcx.dev,159.69.137.186`, while `scripts/lore-install.sh` derives both from the gRPC URL's
  host (`127.0.0.1`) and refuses any difference, so a re-run there stops before building. Seen 2026-12-09 at the
  lore-anonymous-browsing deploy, whose steps were run by hand. Wanted: a clone-host answer separate from the gRPC
  URL (loreserver on the same host, reached by clients on the public address).

### Known limits (lore-portal-portal-only step 11)

- [ ] **No test that log lines carry the request id**
  `portal/src/request_id.rs` opens the `request` span with `id=req:<id>` around every request, but no test reads a
  log line and finds the id, so a change that drops the span from a handler passes every gate.
- [ ] **Stale marks without a test**
  Each of these marks the page through `read_budget` but no test reverts it: the merge box mergeability read, the new
  merge request form's branch read, the late paths of `READS_TIME` and `compare_from`, and the outer counts deadline.
  The fake Lore in the portal tests has no delay on a content read, so a late content read cannot be tested yet.
- [ ] **Three count reads on every signed-in page**
  `portal/src/shell.rs:58-60` reads the review requested count, the mine count and my locks on each signed-in GET,
  under `COUNT_BUDGET`. A cache or one combined read would cut the calls.
- [ ] **Holder names are built in two places**
  The compare badge (`portal/src/lock_rows.rs:49-61`, the lock's `owner_handle`) and the lock list's Holder chip
  (`portal/src/locks_pages.rs:290`, `name_of`) name a lock holder by separate rules; one shared helper would keep
  them the same.

### Known limits (lore-portal-login-browse step 4c)

- [ ] **Client-address rule lives in two copies**
  `core/httpmw/src/client_ip.rs` and `portal/src/limiter.rs` hold the same X-Forwarded-For rule (the portal may not
  depend on httpmw, archcheck rule 24); only reviews keep them in step. Candidate: a tiny crate with just this rule that
  rule 24 allows, or one shared table of cases both test suites run. Source: review of fc29968d (2026-12-08).

### Known limits (lore-portal-login-browse step 3a)

- [ ] **Expired portal sessions and pre-login entries are swept only at the cap**
  Owner 2026-12-08 (plan D11 Q3): `portal/src/session.rs` removes expired entries only when a map reaches its
  10,000 cap; expiry is checked on every read, so this holds memory, not access. Wanted: a periodic sweep.
- [ ] **Portal session idle time is a constant**
  Owner 2026-12-08 (plan D11 Q5): `SESSION_IDLE` is a fixed 12 h in the portal; it should be configurable.

### Known limits (lore-event-bridge step 4d)

- [ ] **A setup error in the stream loops warns once per repository**
  `listen` and `apply` (`modules/lorehub/src/streams.rs`) do not tell a setup error (the token refused) from any other
  failure, so each repository's stream logs its own warning with the 1 s to 30 s backoff; only the sweep waits a
  full sweep period on one.
- [ ] **Held pushes stay while the stream reconcile keeps failing**
  A push a sweep commits first stays in the repository's held pushes until a stream reconcile commits it, because the
  sweep reads a copy. While the stream's reconcile fails, the entry is not dropped.

### Known limits (lore-event-bridge step 5)

- [ ] **TLS to loreserver is not proven in the split**
  The fake serves h2c on loopback; the `https` path and `LORE_GRPC_CA_FILE` are unit-tested only.
- [ ] **LB checks count "exactly one" event at first arrival only**
  `poll_events` returns once `want` rows exist, then `created.len() == 1` (:369), `pushed.len() == 1` (:412) and
  `locked.len() == 1` (:425) are read once; a duplicate emitted later passes. Repeats are covered by the reconcile unit
  test.
- [ ] **LB1 reads the token claims without verifying them**
  `service_token` decodes the JWT payload without checking the signature and does not check the `resources` claim.
- [ ] **A seed_client failure in the monolith aborts the parity phase**
  `tools/splitproof/src/main.rs:288` returns with `?` from `monolith_parity` instead of recording one `[LB0m]` failure.
- [ ] **PARTITION_KEY is copied into the proof**
  `lorehub_bridge_checks.rs` repeats `"lore-partition-bin"` from `modules/lorehub/src/client.rs`; drift gives a loud `[LB1]` red.
- [ ] **An early return while the fleet starts skips the bridge client cleanup**
  A `?` before `proof_phase` (`main.rs` ~:797-820) returns before `clear_client`, as for the wallet knobs.

### Known limits (lore-event-bridge step 2)

- [ ] **topiccheck's run-wide wiring is untested**
  `main`'s `any_seam |= run_wide_seams(...)` and the `contract-golden` early return (`tools/topiccheck/src/main.rs`)
  have no test; `run_wide_seams` and `fails_run` are tested directly.

### Known limits (lore-event-bridge step 4a)

- [ ] **A branch rename emits no event**
  The reconcile (`modules/lorehub/src/reconcile.rs`) updates a renamed branch's stored name with no event, since no
  topic covers a rename; consumers see the new name only on that branch's next event. Owner decision 2026-12-01:
  known limit, no `lorehub.branch_renamed` topic for now.

### Known limits (lore-user-service step 6b)

- [ ] **A stopped unregister whose only holder was deleted never burns the id**
  `Service::unregister` (`modules/lorehub/src/service.rs`) answers Ok for an id with no row and no authz holders.
  If an owner's unregister stopped after deleting the row and that owner has since been deleted, `holders` is
  empty, so any caller gets Ok, `drop_resource` never runs and the id can be registered again. Only a global
  owner finishes the drop.
- [ ] **A global owner's unregister of an unknown id burns it**
  A caller holding global `owner` who unregisters an id that was never registered calls `drop_resource`, so
  that id can never be registered.

### Known limits (lore-user-service step 6a)

- [ ] **Required boot env is copied into every launcher by hand**
  `LORE_LOGIN_AUDIENCE` is set separately in processctl, both Weles manifests, both compose files,
  `cmd/server/tests/tls_front.rs`, the verifyctl csharp `stage_env` and the install scripts; the next required
  variable can miss a launcher, which then dies at `migrate`. A launcher missed this one in 95dbb8f8.
- [ ] **Compose turns a blank LORE_LOGIN_AUDIENCE into the default**
  `compose.yaml` uses `${LORE_LOGIN_AUDIENCE:-lore-cli}`, so a blank value skips lorehub's blank refusal, and the
  install scripts' "unset refuses boot" does not hold under compose.
- [ ] **lorehub-svc's default accounts address is a second copy**
  `cmd/lorehub-svc` defaults `ACCOUNTS_EDGE_ADDR` to `127.0.0.1:9003`; no test ties it to accounts-svc's port in
  processctl.

### Known limits (lore-skeleton step 1)

- [ ] **A permanent authz Invalid answer to declare_kind is retried forever**
  `declare_until_done` (`modules/lorehub/src/catalog.rs`) retries every error with the same backoff, so a
  declaration authz will never accept stays red on `/readyz` and logs a warning every 30 s.
- [ ] **No per-call timeout on declare_kind**
  A call that never answers stalls the declaration loop; the check stays red with no retry.
- [ ] **The Conflict log is not asserted in tests**
  Tests assert the readiness stays red on a Conflict, not the `error`-level log that tells the operator why.
- [ ] **The abort in Lore::stop is not observed by a test**
  No test shows that `stop` ends a declaration loop that is still retrying.

### Known limits (lore-skeleton step 2)

- [ ] **A register that keeps losing answers REGISTER_RACED**
  When the row its insert lost to is gone before it is read, `register` tries the insert three times
  (`INSERT_ATTEMPTS`), then answers Unavailable `REGISTER_RACED`. A caller that keeps hitting the race has no
  other bound.

### Known limits (lore-skeleton step 2b)

- [ ] **An absent-row unregister drop can race a fresh register**
  An unregister that finds no row calls `drop_resource`; a register that inserts the same id between the
  lookup and the drop can have its grant dropped while its row stays.
- [ ] **A creator grant can outlive its row**
  A grant made after the row was deleted (an unregister or an undo racing the winner) is not revoked by lorehub.
- [ ] **Unregister reveals pending ids**
  A pending row answers Unavailable `REGISTRATION_PENDING` to an unregister by any caller, which tells the
  caller the id is registered.
- [ ] **The delete-then-drop re-registration window**
  Between an unregister's row delete and its `drop_resource`, the id can be registered again; its creator
  grant is then refused (`RESOURCE_DROPPED`) or dropped.
- [ ] **No test for UNREGISTER_RACED**
  The branch where the pending row a global owner went to remove was granted or gone is not exercised.

### Known limits (lore-skeleton step 3)

- [ ] **The splitproof cleanup DELETE ignores its error**
  `tools/splitproof/src/lorehub_checks.rs:105-123`: the `DELETE FROM authz.grants` result is dropped, so a
  failed cleanup leaves grant rows with no report.
- [ ] **The monolith lorehub call is not Box::pin'd**
  `tools/splitproof/src/main.rs:547` awaits `lorehub_checks::assertions` directly, unlike the neighbouring
  checks that box their futures against `run`'s stack size.

### Known limits (lore-token-exchange step 5)

- [ ] **The web-audience refusal is not told apart from the URL check**
  `a_pair_validate_refuses_fails_init` (modules/lorehub/src/tests.rs:340) asserts only `server.audience:`, which the URL
  check's errors share; assert the "does not start with http:// or https://" text for the `https:host` rows. Source:
  proof-auditor of a8acab72 (2026-11-29).

### Deferred

- [ ] **Push history in the lorehub event bridge**
  Owner decision 2026-12-01 (lore-event-bridge Q5): the bridge emits state differences, so A→B→C between two reads
  is one `lorehub.branch_pushed` A→C, and A→B→A or a lock plus unlock in one window emit nothing. Option (b), to weigh
  later: apply each stream hint's revision in `revision_number` order and fill gaps with `RevisionList`
  (`revision.proto:20-35` in Lore v0.14.0). Changing the event meaning is a DROP-and-boot-fresh contract change.

## Notes

- Owner, 2026-12-12: the portal may do any Lore CLI operation a thin client can do, with the user's exchanged
  repository token, once we decide that operation is needed. loreserver checks only the token's signature, iss,
  aud, typ and `resources` claim, never client_id or scope, so the user's role decides what the portal can call.
  Lock/Unlock and BranchCreate/Delete work as they are; BranchPush, Storage Put, commit and merge need revision
  building first (see **Merge**). A revoked role keeps working until the repository token expires (up to 15 min).

- Lore's roadmap promises a review web client for 2027 (`docs/roadmap.md:81-85`
  in the Lore repo); check each Lore release for server-side merge before
  starting either deferred item.
