# Processctl

Last updated: 2026-12-14

## In progress

_None._

## Open

- [ ] **Fleet services are hand-listed in code**
  `split_fleet` in tools/processctl/src/fleet.rs lists every svc, its ports, peers and dependencies by hand
  (gateway-svc's peer list at :994-1010, its dependencies at :1023-1028, admin-svc's at :1036-1066), and
  fleet_tests.rs:200-224 repeats them. A new module needs edits in both, and nothing fails when gateway-svc's
  `ADDR_SPECS` name a provider the fleet does not run (step 10d1c of review-module shipped exactly that). Investigate
  deriving the fleet from the module and svc metadata instead. The `peer(...)` env lines are unpinned too: the
  snapshot rows hold no env, and each port is kept in three places (fleet edge port, `peer(...)` call, the cmd
  default), so deleting `("REVIEW", 9020)` (fleet.rs:1007) keeps every test green. Source: owner, core-reviewer of
  508fbd39, proof-auditor of 66c8580e (2026-12-02).

- [ ] **`BUILD_ENV_ALLOWLIST` lacks SYSTEMDRIVE and ProgramData**
  PROCESSCTL-01. tools/processctl/src/fleet.rs:9-15 lacks both (re-checked: Grep of tools/processctl/src
  finds neither); weles/src/prep.rs:16-19 still calls it a latent gap.
  Source: docs/status/2026-07-15-1120-weles-m0-pre-m1-backlog-status.md:92 (2026-07-15).
- [ ] **Linux `/proc` pgrp parse untested**
  PROCESSCTL-03. `list_process_group` (tools/processctl/src/guardian.rs:495) has no test (Grep finds
  only the two definitions and two call sites); needs a comm with spaces/parens and a
  Linux box.
  Source: docs/status/2026-07-17-2348-macos-port-complete-status.md:74 (2026-07-17).
- [ ] **Linux-only processctl tests never compile**
  PROCESSCTL-04. `mod tests` is gated `cfg(all(test, windows))` (tools/processctl/src/lib.rs:67-68), so
  its Linux-only tests never compile; guardian.rs:955-959 includes only the macOS test
  module.
  Source: docs/plans/2026-07-14-1721-guardian-argv0-shim-fix-plan.md:198 (2026-07-14).
- [ ] **MSVC discovery has no hermetic test**
  PROCESSCTL-05. `append_msvc_linker_path` (tools/processctl/src/fleet.rs:768) reads
  `ProgramFiles`/`ProgramFiles(x86)` from the snapshot map but scans the real filesystem, so
  `sanitized_build_path_contains_the_discovered_msvc_linker` (tools/processctl/src/fleet_tests.rs:798) proves the
  64-bit Program Files root only on a host with VS there; on a Build-Tools-under-(x86) host it passes with or
  without that scan, and newest-version-wins across roots is never pinned. Needs a tempdir test that passes fake
  roots through `EnvironmentSnapshot::from_values`.
  Source: proof-auditor review of 08be12df (2026-11-01).
- [ ] **MSVC linker test only checks INCLUDE exists**
  PROCESSCTL-06. tools/processctl/src/fleet_tests.rs:836 asserts `contains_key("INCLUDE")`; an INCLUDE with no
  existing dirs passes (fleet.rs inserts `join_paths` of an empty list). Should assert an entry holding
  `vcruntime.h` and one holding `windows.h`/`stdio.h`.
  Source: proof-auditor review of 08be12df (2026-11-01).
- [ ] **MSVC and SDK versions compared as text**
  PROCESSCTL-07. MSVC version dirs and `newest_directory` (tools/processctl/src/fleet.rs:844) sort `OsString`
  names lexicographically, so a hypothetical `14.100.x` loses to `14.99.x`. Does not bite with current
  fixed-width versions.
  Source: core-reviewer + proof-auditor reviews of da737d80 / 08be12df (2026-11-01).
- [ ] **`devctl down` hangs on Windows after the fleet has stopped**
  PROCESSCTL-08. After `devctl up monolith`, `devctl down` exited 1 with "timed out
  waiting 130s for shutdown cleanup" (tools/devctl/src/supervisor.rs:165). The server
  process had already exited and Postgres had no sessions left, but the supervising
  `devctl.exe` (the `up` process) never published a terminal cleanup state; it was
  stopped by hand with Stop-Process. An earlier `down` in the same rollout printed
  "os error 32" (file in use) and still stopped cleanly. Cause not investigated
  (report, don't fix); diagnose the supervisor's Windows shutdown path before fixing.
  Source: mockup-implementer smoke for 01b28403, admin-control-plane-redesign step 8a (2026-11-10).
- [ ] **Launcher env lists drift from what the backend reads**
  PROCESSCTL-09. The env allow-lists are hand-kept in several places: tools/processctl/src/fleet.rs
  (`SERVICE_ENV_ALLOWLIST` :17, `ACCOUNTS_OVERRIDEABLE_ENV` :25-30, `MAIL_OVERRIDEABLE_ENV` :35-39,
  `MONOLITH_BASE_ENV` :46-74, per-service lists :902-909), compose.yaml:22-40, .env.example and
  weles/fleet.*.toml. Only the `EPIC_*`/`GOOGLE_*` keys are checked against the crate's reads
  (`provider_allowlists_match_the_accounts_provider_keys` in tools/processctl/src/fleet_tests.rs pins
  both allowlists to `accountsapi::EPIC_ENV_KEYS`/`GOOGLE_ENV_KEYS`); nothing checks the rest, and they
  have already drifted:
  - `SCHEDULER_ENABLED` is missing from the monolith list, though the split passes it (a both-topologies gap).
  - `AUDIT_RETENTION_DAYS`, `GROUPS_RETENTION_DAYS` and `PARTY_LEASE_SECS` are on no processctl list.
  - compose.yaml and .env.example lack `EPIC_*`, `GOOGLE_*`, `ADMIN_COOKIE_SECURE`, the retention vars and others.

  Before planning, the owner needs a full inventory of the env vars (name, read site, process, default,
  meaning), and then two decisions:
  - which vars are operator-facing, dev-only or launcher-internal;
  - whether federated login (`EPIC_*`, `GOOGLE_*`) is configurable in Docker.

  Proposed design, after those decisions:
  - each crate exports `pub const OPERATOR_ENV`, and its read site uses that const;
  - one processctl dev-dependency test diffs the per-service and monolith lists, compose.yaml and
    .env.example against those consts, with an explicit exclusion table;
  - a crate→service map checks itself against the cmd/* Cargo.toml files;
  - weles stays out.

  Source: researcher for the admin-second-pass follow-ups (2026-11-24).

- [ ] **Launcher KEK and issuer pins may be over-built**
  Each launcher copy of the dev `ACCOUNTS_SIGNING_KEK` and of each `ACCOUNTS_OIDC_ISSUER` has its own
  anti-drift test: tools/verifyctl/tests/dev_signing_kek.rs (weles tomls, compose files, fleet builders),
  tools/verifyctl/src/stages/csharp_tests.rs, tools/processctl/src/fleet_tests.rs
  `accounts_signing_env_in_both_topologies`, weles/master/src/manifest_tests.rs. oidc-signing-keys Step 1
  took three review-fix rounds over them. Check whether generating the copies from one source (or fewer
  copies) replaces the pins. Related: PROCESSCTL-09.
  The monolith port 8080 is still spelled on its own in three places, each tied only by a test, if at all:
  - `PROOF_ACCOUNTS_ISSUER_MONOLITH` (tools/processctl/src/fleet.rs:144), pinned against `PORT` by
    `accounts_signing_env_in_both_topologies`;
  - `accountsapi::default_front_origin!()`;
  - core/app's private `DEFAULT_LISTEN_ADDR` (core/app/src/lib.rs:27), which nothing ties to the issuer
    default.
  The last one was found by the proof-auditor of oidc-signing-keys Step 2 (2026-11-26).
  The split gateway has the same split: its `PORT` env comes from `split_gateway_port!()`
  (tools/processctl/src/fleet.rs:987), but its spec repeats `http_port: 8082` and `client_port: Some(9100)`
  as literals (fleet.rs:1020, :1022), tied only by fleet_tests.rs:222 and :272. Found by the core-reviewer of
  6055e52f (oidc-signing-keys Step 4, 2026-11-26).
  Source: owner, after oidc-signing-keys Step 1 ("cos tu jest przekombinowane, zbadamy to pozniej", 2026-11-26).

### Known limits (admin-control-plane-redesign step 15)

- [ ] **The dev database wipe waits on an idle-in-transaction connection**
  `wipe_database` (`tools/processctl/src/wipe.rs`, run by `devctl up` and the split proof)
  drops every module schema. A leftover connection idle in a transaction holding a lock on one
  of those schemas makes the DROP wait until the wipe times out (60s), and the rollout then
  fails with a wipe error that does not name the blocking connection.

### Known limits (lore-my-repositories step 11)

- [ ] **A missing peer address in the fleet goes unnoticed**
  Every Edge address default in `cmd/gateway-svc/src/addrs.rs` (e.g. lorehub's `127.0.0.1:9019`, :247-252, and the
  stub default in `cmd/gateway-svc/src/lib.rs:187-190`) equals the port the proof fleet gives that service
  (`tools/processctl/src/fleet.rs:994-1010`), so a `*_EDGE_ADDR` the fleet forgets to set still dials the right process and
  no check goes red. Found by the proof-auditor of 8c6c8536 (2026-12-10). Owner 2026-12-10: record it, fix later
  (move the proof fleet's ports off the defaults, or check every gateway Edge env key is set).

### Known limits (lore-token-exchange step 6)

- [ ] **The fleet test builds its own Lore resource server**
  `lore_resource_server_env_in_both_topologies` (tools/processctl/src/fleet_tests.rs:420) validates a hand-built
  `ResourceServer` (`actions: ["read"]`, its own resource id template) instead of lorehub's `catalog::resource_server`
  (modules/lorehub/src/catalog.rs:77-98, `pub(crate)`), so a lorehub rule that ties the audience or template to the other fields
  is caught only when lorehub fails at boot. The `PROOF_LORE_*` constants also serve the Development flavor; the prefix
  says otherwise. Source: core-reviewer and proof-auditor of eb04edd2 (2026-11-29).
