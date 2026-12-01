# Splitproof

Last updated: 2026-12-01

## In progress

_None._

## Owner checks

- [ ] **`[W2]` unrun on Linux**
  SPLITPROOF-01. Check that splitproof `[W2]` (tools/splitproof/src/main.rs:586-599) passes as a Linux
  runtime assertion since the enumerate-before-reap change to the `forced_remainder`
  derivation (`verifyctl --fast` or splitproof). The runtime drain is Linux-only; the
  change was reviewed and compiles on Linux but was not run there.
  Source: docs/status/2026-07-17-2348-macos-port-complete-status.md:71,
  docs/plans/2026-07-17-1601-macos-rollout-port-plan.md:879 (2026-07-17).

- [ ] **The real Lore client's acceptance of an IP-literal root domain is unverified**
  The `root_domains` claim is pinned: `[LU4]`/`[LU4m]`, `[LU8]`/`[LU8m]` and `[CC1]`/`[CC2]` assert it is
  exactly `[PROOF_LORE_ROOT_DOMAINS]` (`tools/splitproof/src/lore_user_checks.rs`). LU4's `covers`/`lore_host`
  half re-implements Lore v0.14.0's matcher (`lore-credential/src/jwt.rs:238-246` `domain_in_root_domains`),
  so it does not prove that the real Lore client sends the token to an IP-literal host such as `127.0.0.1`.
  Check by hand with the real Lore CLI against the IP-only test host. Source: proof audit of f2dddf16
  (lore-user-service step 7, 2026-12-01).

## Open

- [ ] **A missing edge port drops the rest of the split pass**
  The edge-check address is resolved with `?` outside `edge_assertions` in `tools/splitproof/src/main.rs`,
  so a missing port ends the remaining split assertions behind one error instead of one red `[AZ0e]`.
  Resolve it inside `edge_assertions`. Source: proof audit of 83f69df8 (2026-11-28).
- [ ] **The deletion section's consumer arrays are a hand list**
  The tombstone and sweep schema arrays and subscription ids are literals; a ninth `player.deleted`
  purge module would not be noticed. Source: proof audit of 83f69df8 (2026-11-28).

- [ ] **A respawn erases the restarted service's earlier log**
  `Ctx::spawn` reuses `run_dir/<name>.{out,err}.log`, and both platforms truncate it on open
  (`File::create`, tools/processctl/src/process.rs:26; `CREATE_ALWAYS`, tools/processctl/src/platform/windows.rs:404).
  So every splitproof respawn (`[SK4]`, `i_gate`, `rdy_dead`, `replicas_exactly_once`) loses that service's
  log for all earlier checks. Fix in the shared spawn path: rotate an existing log to `<name>.<n>.*.log`, or
  append.
  Source: proof-auditor of 7205c18f (oidc-signing-keys step 4, 2026-11-26).

- [ ] **Error-string sniffing in `status_or_err` and `player_burst`**
  SPLITPROOF-02. The `Err` arm does `e.to_string().contains(want)` (tools/splitproof/src/main.rs:7109,
  2026-07-11). Typed edge codes (audit-remediation step 16) allow re-pointing it.
  Source: docs/plans/2026-07-13-1415-audit-remediation-plan.md:204.

### Known limits (service-client-credentials step 7)

- [ ] **[CC1]/[CC2] cannot tell a role's actions from the server's**
  The test client holds lore's `creator` role, which has every lore action. A regression that gave any role
  holder every action of the server would still pass. A second client with a narrower global role (for example
  `read` only), expecting exactly `[read]`, would pin the intersection on the split.

- [ ] **[CC4] never sweeps a client grant row on the split**
  `client_rows` (`tools/splitproof/src/client_credentials_checks.rs:309-318`) counts grants and global roles,
  but the service client holds no grant. So a sweep that skipped client grants would still pass. Seeding one
  resource grant for the client before the delete would cover it.

- [ ] **[CC3] has never been seen red**
  No break run turned it red, for example `audience_access` answering `Granted` when nothing is held.

- [ ] **The [CC] action set is a hand-kept copy**
  The expected actions are `lore_checks::ACTIONS` minus `create-repo`, a copy of `modules/lore/src/catalog.rs`.
  A drift makes the check falsely red, never falsely green.

### Known limits (lore-token-exchange step 7)

- [ ] **Split [LX2]/[LX3] never seen red for the authz breaks**
  Red run A removed the accounts-svc authz stub, which turned both split checks red with a 503 before
  any resource lookup; the dropped action filter and `Denied` branch (`modules/authz/src/service.rs`)
  were seen red only as [LX2m]/[LX3m]. A split run with only the `Denied` branch removed would close it.
- [ ] **[LX4] relies on the boot gate polling `/readyz`**
  `lore_exchange_checks.rs` proves "accounts-svc needs no authz to be ready" by boot order; if
  `wait_healthy` (`tools/splitproof/src/main.rs`) ever polled `/healthz`, [LX4] would stay green with a
  `stub:authz` readiness check. A direct check would stop authz-svc and read accounts-svc's `/readyz`.
- [ ] **The code flow exists twice**
  `login_access_token` (`tools/splitproof/src/oidc_code_checks.rs`) repeats the flow [OC2] runs inline
  with per-step checks.
- [ ] **Spawned tasks keep 2 MiB stacks**
  Only the `block_on` future runs on the 64 MiB proof thread; futures started with `tokio::spawn` in
  `tools/splitproof/src/main.rs` still run on tokio worker stacks.

### Known limits (accounts-browser-login step 7)

- [ ] **Sign-in bucket checks (BR) run on the split only**
  The monolith's shared sign-in bucket is proved only by the accounts unit test
  `the_sign_in_bucket_runs_the_published_burst_and_refill_rate`.
  Source: docs/plans/2026-11-24-2128-accounts-browser-login-plan.md, Step 7 (2026-11-26).

### Known limits (admin-second-pass step 15)

- [ ] **SH2 and SH2m assert the Fire now that step 15 implemented is refused**
  `[SH2]` (`tools/splitproof/src/scheduler_admin_checks.rs:118-145`) expects the Schedules row
  menu's Fire now to be drawn as not implemented and a direct POST to be refused by admission;
  since admin-second-pass step 15 it fires (post=303, the schedule's fire time moves). Both
  are listed in `tools/splitproof/expected-red.txt`. Fix: assert the implemented Fire now
  (fire recorded, Edit/Delete/Schedule tool still absent) and drop the two entries.

### Known limits (admin-control-plane-redesign step 25)

- [ ] **Admin redesign splitproof groups not rewritten (Step 25h)**
  The owner dropped Step 25h (2026-11-24). The groups it was to rewrite against the redesigned
  portal stay as they are: 25h1 portal core (AD0–AD6g, ADX1–ADX3b, `admin_csrf`, login,
  lockout, rate limit, CSRF, reveal, audit trail, killed-provider and viewer-denied additions);
  25h2 monolith parity (M3/M3b, WL6m, NT4m, ML3–ML4b, `mail_form`, `wallet_form`); 25h3
  cross-process money and inbox (WL3–WL6, NT2/NT2b/NT2c, NT4, PH3, PH6, PH11, PY7,
  `inbox_form`); 25h4 FR8, GR5, the config CAS edit and one real invoke per writing provider.
  Scope and per-group notes: the Step 25 **Splitproof** list in
  `docs/plans/2026-10-22-1759-admin-control-plane-redesign-plan.md`.
- [ ] **Splitproof comments name the retired admin faces**
  `tools/splitproof/src/main.rs` (1470, 1486, 2083, 2198, 2525, 5035, 5195, 5417, 5758, 5800)
  still describes hops as `admin.adminData`/`admin.adminSubmit`; the portal now goes through
  the `cp.*` face.

### Known limits (admin-control-plane-redesign step 20)

- [ ] **NA3 never posts through the row action or the Inbox tool**
  `tools/splitproof/src/notifications_admin_checks.rs` sends through the Notify header
  action only; the `send` row action and the `inbox.send` panel tool are covered by unit
  tests alone. One post per action closes it.
- [ ] **No check for notification purges after an account delete**
  NA4 (the purge of a deleted player's inbox, both topologies) was not written.
- [ ] **NA2 releases the form claim by SQL**
  The idempotent re-POST check deletes the `admin.forms` claim instead of waiting out a
  real claim timeout.
- [ ] **A mid-pass error hides the later NA checks**
  An error inside the NA pass reports `[NA0]` red and the later NA ids do not appear at
  all.

### Known limits (oidc-device-grant step 6)

- [ ] **A check group dropped from `main.rs` vanishes without a red**
  The expected-red list sorts only checks that failed. Deleting a call such as
  `oidc_device_checks::assertions` removes all its checks and the run stays green. Fix: a committed list
  of required check ids that every run compares against. Source: test-author of 9489f278 (2026-11-28).
- [ ] **DG2 bounds the poll stamp only from below**
  The `stamped` read in `oidc_device_checks::checks` checks `last_polled_at >= before`, so a stamp written
  in the future (for example the next allowed poll time) still passes DG2, and DG3 overwrites it. Fix: add
  `AND last_polled_at <= now()` to the same read, and `COALESCE` it so a missing stamp reds DG2, not DG0.
  Source: review of 9ade0056 (2026-11-28).

### Known limits (admin-control-plane-redesign step 16)

- [ ] **A check id shared by two names is refused only when both run**
  `Proof::check` records the name of every id it sees and the expected-red `sort` refuses
  an id used under two names, but only for checks that ran in that run: twin checks on an
  Ok and an Err branch, or a monolith-only and split-only pair, never meet, so a reused id
  passes. A static scan of the `.check(` call sites would catch it; owner 2026-11-22:
  deferred.

### Known limits (admin-control-plane-redesign step 15)

- [ ] **The wallet, notification and push checks still post to the retired `/admin/wallet` page**
  WL3, WL4, WL5, WL6, WL6m, NT4, NT4m, PH3, PH6, PH11 and PY7/PY7m grant through `/admin/wallet`,
  which now answers 404, so they stay red although G20 gave them real (guest) players.
  `panel_grant` (`tools/splitproof/src/wallet_ledger_checks.rs`) grants through the panel action;
  WL6/WL6m also need a revoke path and a new expected refusal text. Owner 2026-11-21: re-point
  them once the admin panel port is complete, not per step.
- [ ] **`[LG1]` matches the label loosely and reads the first `data-state`**
  `player_cell_ok` (`tools/splitproof/src/wallet_ledger_checks.rs`) accepts any cell text ending
  in the handle, so `XLedger#1812` passes; the panel state is the first `data-state` in the
  panel, not the panel root's. Its unit test copies the user-cell markup by hand instead of
  rendering it through core admin, and no live run proves the uuid fallback with accounts-svc down.
  The friends tab checks `[FA1]`/`[FA2]` (`tools/splitproof/src/friends_admin_checks.rs`) share
  this gap: their recorded break removed admin-svc's `friends` peer, never its `accounts` peer
  (owner 2026-11-22: deferred, one extra full run).
- [ ] **Panel checks import their HTML helpers from the characters checks**
  `wallet_ledger_checks.rs` uses `attr`, `text`, `table` and `cut` from
  `characters_admin_checks.rs`; a neutral helper module would keep each panel check
  independent. The `[PH6]` comment (`tools/splitproof/src/main.rs`) still says the guest is a
  player "nobody ever authenticated as"; it now holds a session, never a socket.
