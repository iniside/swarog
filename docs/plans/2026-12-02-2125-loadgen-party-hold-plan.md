# Loadgen: long-lived two-member parties (`--party-hold-secs`)

Status: approved 2026-12-02, step 1 in progress

## Context

**Requested outcome (owner, 2026-12-02):** "zrob punkt 3". Point 3 was: add a loadgen scenario with longer-lived
parties, so the party cost is measured under a realistic table state instead of the create/disband churn.

**Exclusions:** monolith only, the same as the load-test plans. No party module change. No verifyctl, devctl or CI
wiring. The default run keeps today's mix, so earlier runs stay comparable.

### Verified facts the plan rests on

- **Today's party action.** `Action::PartyCycle` (`tools/loadgen/src/mix.rs:21,35`, weight 9 of 100 at `:65`) is
  `party.create` → `party.heartbeat` → `party.leave` in one action (`tools/loadgen/src/drive.rs:489-499`). Every party
  is one member and lives for two round-trips.
- **What this did to the measurement** (run `run/loadgen/20261202-211928`):
  - 12,921 party inserts and 12,924 deletes; `party.parties` and `party.members` end empty with bloated indexes.
  - With empty-table statistics the planner picks seq scans: `party.members` 16,352 and `party.parties` 5,854.
  - `party.create` p99 159-185 ms and `party.leave` p99 133-159 ms are the slowest ops in the run.
- **The party API the scenario needs** (`api/party/api/src/lib.rs`):
  - `invite(target_handle)` is leader only and pushes `party.invite` to the invitee.
  - `invites()` lists the caller's unexpired invites; it is `#[retry_safe]`.
  - `accept(invite_id)` joins.
  - `leave` hands leadership on; the last member leaving dissolves the party.
  - `heartbeat` renews the lease and never stamps a revision.
  - `MAX_MEMBERS` = 8. `INVITE_TTL_SECS` = 120.
  - Membership is a lease: `DEFAULT_LEASE_SECS` = 60 (`modules/party/src/lib.rs:80`), and the sweep runs every 5 s
    (`modules/party/src/sweep.rs:14`). Loadgen's compose does not set `PARTY_LEASE_SECS`.
- **Existing pairing.** `partners()` (`drive.rs:248`) pairs players 2k (`Requester`) and 2k+1 (`Accepter`). The
  requester already receives the accepter's handle during setup (`befriend`, `drive.rs:451`) and must keep it after setup for `party.invite`. An odd last player
  is `Alone`. Each player of a pair runs on the front the ratio gave it, so pairs mix fronts.
- **Arguments reach the generators** through argv and `LOADGEN_*` env (`run.rs:844`, `compose.loadgen.yaml:69`,
  `drive.rs:105-155`). `RunArgs` is serialized to `config.json`.

## Decisions

1. **New flag `--party-hold-secs <h>`** on `loadgen run` and `loadgen drive`.
   - Default 0 means today's `PartyCycle`, unchanged.
   - It reaches the generators the same way `--duration-secs` does, through `LOADGEN_PARTY_HOLD_SECS`.
   - `run` records it in `config.json` and rejects it with `--smoke-only`.
   - `drive::parse` rejects h > 0 together with `--smoke`. This is needed because the smoke container is a
     `compose run` of the same service (`run.rs:906`) and can inherit the env.
   - With h > 0, `drive::parse` also rejects `--think-ms` above 20000. The lease argument in decision 4 needs it.
2. **Party work is time-driven, not roll-driven.** With h > 0, a party tick runs every loop iteration, right after
   `keep_session`. It makes at most one party call, chosen by a pure function `(pair state, own state, now) -> next
   op or none`:
   - **Requester:**
     - In no party: `party.create`, then `party.invite` with the partner's handle.
     - In a party past the pair deadline: `party.leave`.
     - In a party where the partner has not joined 10 s after the last invite: `party.invite` again. The re-issue
       refreshes the TTL.
   - **Accepter:**
     - In no party while the pair state says "invited": `party.invites`, then `party.accept` on the first invite.
     - In a party past the pair deadline: `party.leave`.
   - **Alone:** create, hold for h, leave; a one-member party. A requester that never got its partner's handle in
     setup (`befriend` returns early, `drive.rs:456-458`) also runs as Alone.
   - In h > 0 mode the mix's party entry is a plain `party.get`. Its weight is unchanged, so the rest of the mix
     stays the same.
3. **Pair coordination through shared in-process state.** Both players of a pair run in the same generator. They
   share one small `Arc` state with three fields: `invited_at`, `joined`, and the pair's `deadline`, which is
   create + h.
   - This stands in for the `party.invite` push and the `party.state` push a real client acts on. Only WS players
     receive pushes, and pairs mix fronts.
   - Both members leave on the same deadline, so parties stay at two members instead of drifting into solo holds.
4. **Heartbeat.** A player in a party calls `party.heartbeat` in the tick once 20 s have passed since its last party
   op. `party.get` and every member op also renew the lease (`modules/party/src/service.rs:407-410`).
   - The tick runs at least every 1.5 × think (`drive.rs:325-326`). With think at most 20 s, a lease is renewed
     within 20 + 30 + one call, which is under the server's default 60 s lease.
   - The 20 s is a loadgen constant documented as tied to that default, because loadgen cannot read the server's env.
5. **Resync.** On a party Conflict or NotFound, matched in both encodings the existing cycle matches (`Http(409)` /
   `Domain("Conflict")` at `drive.rs:494-495`, and `Http(404)` / `Domain("NotFound")`), the player calls
   `party.get` and takes its state from the view. A `PartyView` with a non-empty `party_id` means "in a party". No
   other retries, the same as the rest of loadgen.
6. **Report cells.** `mix::cells` / `all_ops` include `party.invite`, `party.invites` and `party.accept` only when
   h > 0. The smoke cannot run with h > 0 (decision 1), so its "every cell was called" check is unchanged.
7. **No report change.** The new ops show up in the existing Ops table. The party tables and the snapshot statement
   show up in the existing Postgres sections.

## Invariants

- With `--party-hold-secs` unset or 0, a generator makes exactly the same calls as today. The unit tests of the cycle
  stay green and unchanged.
- With h > 0, a running player calls `leave` no later than the pair deadline + 1.5 × think + one call.
- With h > 0, a running player in a party never goes past 20 s + 1.5 × think + one call without a party op. So its
  lease does not expire while it runs.
- A pair whose invite or accept failed recovers through `party.get` and the re-invite. It never stops cycling.
- At the drive deadline nobody calls `leave` on purpose; leftover memberships expire through the lease, the same as
  a client that quits.

## Steps

### Step 1 [core-implementer opus, effort medium]: flag, party tick, docs

- Files:
  - `tools/loadgen/src/{drive.rs,mix.rs,run.rs}`, their `*_tests.rs`;
  - `compose.loadgen.yaml` (the env passthrough);
  - `docs/reference/loadtest.md` (the flag row and a short "Party hold" paragraph naming the lease assumption and
    the think-time bound).
- Unit tests: the transition function is pure, with `now` passed in, and is tested without sockets or a clock. Never
  race a real clock, and no `tokio::time::pause` over the `serve()` fake.
  - **Requester:** create → invite → re-invite after 10 s without a join → leave at the deadline.
  - **Accepter:** no poll before "invited" → invites → accept → leave at the deadline.
  - **Heartbeat:** due after 20 s since the last party op, not before.
  - **Resync:** Conflict/NotFound in both encodings leads to `party.get`.
  - **Alone:** a requester without a handle runs as Alone.
  - **One loop test against the `serve()` fake:** with h > 0 the tick's call goes out and is recorded.
  - **Parse:** `--smoke` with h > 0 is refused; think above 20000 with h > 0 is refused; `run` rejects
    `--smoke-only`; `config.json` and the generator env carry h.
- Gate: `cargo test -p loadgen` and `cargo clippy -p loadgen --all-targets`, run once, with no other cargo alive. No
  cargo fmt.
- Commit subject: `feat(loadgen): add --party-hold-secs, long-lived two-member parties (loadgen-party-hold step 1)`.

### Step 2 [main session]: live run and comparison

- `cargo build --release -p loadgen`, then `target/release/loadgen run --players 2000 --generators 5 --duration-secs 180
  --party-hold-secs 60`.
- Compare with run 3 (`run/loadgen/20261202-211928`):
  - party op latencies (p50/p99);
  - the party tables' seq scans against index scans;
  - members per party, from `party.members` inserts / `party.parties` inserts;
  - the snapshot statement's calls, time and blocks per call;
  - server CPU;
  - errors.
- Note that the `party.get` row now mixes the mix read with nothing else, but its population differs from run 3
  because members now hold real parties.
- Report to the owner. On a failure: diagnose and report, with no fix loop.
- Mark this plan `Status: done` in the step's docs commit.

## Not checked

- Whether 60 s of hold reaches a steady state within a 180 s run. The ramp takes about 90 s. If the comparison is
  unclear, the step 2 report proposes a longer run instead of changing the code.
- Party push fan-out cost on WS players beyond what the Ops table and the push counter already show.
