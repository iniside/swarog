# Dependencies

Last updated: 2026-12-14

## In progress

_None._

## Open

### Known limits (lore-portal-portal-only step 11)

- [ ] **lettre advisories RUSTSEC-2026-0665 to 0669**
  The audit reports five advisories against the `lettre` version in `Cargo.lock`. Upgrade lettre to a fixed release
  and re-run the audit stage.

### Known limits (lore-user-service step 3)

- [ ] **dep-invariants sees C only through cc or a -sys name**
  `tree_findings` (tools/verifyctl/src/stages/dep_invariants.rs) passes a build dependency that compiles C through
  `cmake` or `bindgen` alone, and it walks lore-wire's own feature resolution, so a `-sys` crate switched on by
  another member's features is not seen. Source: core-reviewer and proof-auditor of c0e6e1c9 (2026-12-01).
- [ ] **The windows-sys allowance is by name only**
  `RUST_ONLY_SYS` allows every windows-sys version, and nothing checks that the crate still has no build script.
  Source: core-reviewer of c0e6e1c9 (2026-12-01).
- [ ] **The runner test for dep-invariants does not prove it blocks**
  `dep_invariants_fails_on_each_broken_invariant` (tools/verifyctl/tests/runner.rs) exits 1 anyway on the two
  live-only failures, so it shows the stage fails, not that its failure blocks; the error branch of `ctx.cargo` in
  `lore_wire_tree_findings` has no test. Source: proof-auditor of c0e6e1c9 (2026-12-01).

### Known limits (service-client-credentials step 3a)

- [ ] **Unused `registry` dependencies after the generated-key switch**
  396f217e removed the `registry::key` imports, so the `registry` entry in the Cargo.toml of authz, friends,
  groups, lorehub, match, notifications, party, rating and storage (and possibly apikeys, gateway, accounts,
  cmd/gateway-svc, api/apikeys/rpc, api/authz/rpc) may now be unused. Check each with a build and drop the dead
  ones. Source: core-reviewer of 396f217e (2026-11-30).

### Known limits (verify-reds-fix step 4)

- [ ] **The advisory bump also moved seven crates to older windows-sys**
  `cargo update` in 5e953f2f re-resolved errno, nu-ansi-term, quinn-udp, rustix, rustls-platform-verifier and
  tempfile from windows-sys 0.61.2 to 0.59.0, and winapi-util to 0.48.0. Each is inside the crate's declared range
  and all those versions were already in the lock, so the build is unchanged; it is churn outside the three
  crates the step bumped. Decide whether to move them back to 0.61.2 or leave it.
  Source: core-reviewer of 5e953f2f (2026-11-27).

### Known limits (security-quick-wins step 1b)

- [ ] **Drop the RUSTSEC-2026-0459 ignore by upgrading sqlx**
  `tools/verifyctl/src/stages/audit.rs` ignores RUSTSEC-2026-0459 (libsqlite3-sys
  0.30.1, in `Cargo.lock` only through sqlx's weak `sqlx-sqlite?/…` entries; only
  `postgres` is enabled, so sqlite is never compiled). The fix needs libsqlite3-sys
  >=0.39. The workspace is on sqlx 0.8.6, whose sqlx-sqlite requires `^0.30.1`; the latest
  release, 0.9.0, still caps it at `>=0.30.1, <0.38.0` (crates.io dependency list of
  sqlx-sqlite 0.9.0, 2026-11-17). Once a released sqlx allows >=0.39, upgrade sqlx and
  remove the ignore; until then the `audit` stage's premise guard
  (`sqlite_premise_finding`) fails if libsqlite3-sys is compiled or leaves the lock.
  The upgrade costs about 77 call sites across about 29 files (sqlx 0.9
  `SqlSafeStr`, launchbadge/sqlx#3723) plus the archcheck rule-22 `raw_sql` pattern,
  and all three sqlx pins move together: the root `Cargo.toml`, `weles/Cargo.toml` and
  `tools/processctl/Cargo.toml` (each is `version = "0.8"`). The 77/29 figure is from
  the 2026-11-13 research and was not re-counted. This upgrade needs its own plan.
