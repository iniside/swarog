# Cache verified access tokens in the gateway (PERF-01)

## Context

Owner, 2026-12-04: "ok mozemy zrobic ten cache" (PERF-01 in `docs/todo/performance.md`), after the
quic-dedicated-runtime plan. Target: [throughput on one server core](../todo/performance.md): 4000 ops/s =
success. Today: 2677 ops/s client-side peak with the server CPU at 94.8% (`run/loadgen/20261204-080836`).

Measured: every op runs a full ES256 check on its bearer. That covers HTTP, QUIC, WS invoke and the push
re-verify. The only call path is `FrontDoor::admit` → `verify_bearer` (`modules/gateway/src/lib.rs:1045`,
the one `verifier.verify(token)` at `:1055`) → `JwtVerifier::verify` (`modules/gateway/src/verifier.rs:312`)
→ `Loaded::verify` (`:181`) → `jsonwebtoken::decode`. ECDSA P-256 was 9.6% of server samples
(`run/loadgen/20261202-205811`), and `jsonwebtoken` was 12.5% inclusive at saturation (`run/loadgen/20261203-184733`).

The shape is the one PERF-01 already records, and the owner accepted it:
- a bounded map, inside `JwtVerifier`, from token to the claims the checks need;
- only verified tokens go in;
- a hit skips only the signature check.

Rejected there and not reopened: HS256, EdDSA, and verify-once-per-connection.

Overlap:
- No module, contract, event, topic, admin or wire change.
- The verifier lives in the gateway crate. The gateway runs in both `cmd/server` and `cmd/gateway-svc`, so both
  topologies get the cache through the same code.
- The apikeys 5 s TTL cache (`domain-modules.md` apikeys) is a different credential on a different verifier, so it
  is not a precedent to extend.
- No cache crate is in the workspace (`Cargo.toml` has no lru/moka/quick_cache/dashmap). A std map under a
  `Mutex` is enough on one core, and adds no dependency.

## Invariants every step keeps

1. **A hit skips only the ES256 signature, `iss`, `aud` and header checks.** Every request, hit or miss, still
   runs these checks against the current fresh snapshot and the injected wall clock:
   - `exp` with `ACCESS_EXP_LEEWAY`;
   - non-empty `sub`;
   - the family (`sid`) revocation;
   - the player cut-off (`iat <= revoked_at`);
   - the client cut-off.

   So revocation latency stays one pull (5 s), as today. One function decides these checks and both paths call
   it. There must be no second copy of the revocation logic.
2. **No fresh snapshot means `Err(VerifyUnavailable)` before the cache is consulted.** The order in
   `SessionVerifier::verify` stays the same: the size cap, then `fresh()`, then verification. A cache hit never
   answers while the snapshot is stale.
3. **A hit is valid only while the current snapshot still decides the skipped checks the same way.** That means
   the same issuer, the same `kid` and the same key material. The issuer is per-snapshot
   (`verifier.rs:149`, filled from accounts' configured issuer), and the audience and header checks do not depend
   on the snapshot. Any of these turns the entry into a miss, and the miss runs the full check:
   - a key dropped from the snapshot;
   - a `kid` reused for a new key;
   - the same keys published under a different issuer.

   The mechanism: `Loaded` keeps each key as an `Arc` of a verification-identity value holding the issuer and the
   decoding key. `refresh_once` reuses the previous snapshot's `Arc` only when the issuer, `kid`, `x` and `y`
   are all equal. An entry **stores that `Arc`** (a clone, never a raw pointer), and a hit compares it with
   `Arc::ptr_eq` against the current snapshot's `Arc` for the entry's `kid`.
4. **Only a token that passed the full check is inserted.** That includes the revocation checks of that moment.
   Nothing is inserted on `None` or `VerifyUnavailable`.
5. **The key is the whole token string, compared by equality.** No hash of it is used as the key, so a collision
   cannot hand one token another's claims. Tokens over `MAX_ACCESS_TOKEN_BYTES` (4096) are refused before the
   cache, as today.
6. **The map is bounded and entries are evicted by `exp`.**
   - An entry whose `exp` is past the leeway at lookup is removed and treated as a miss. The full check then
     refuses that token anyway.
   - Each `refresh_once` (every 5 s) also sweeps out every entry past `exp` + leeway, whether or not the pull
     succeeded. So a dead entry is gone at most one pull interval after it expires, and a map at the cap never
     sweeps on the request path.
   - The cap is a named const of 32768 entries, about 128 MiB at the 4096-byte worst case and about 25 MB at
     today's token size.
   - An insert at the cap is skipped: no sweep and no eviction of live entries, so no thrash and no O(n) work per
     request. The next sweep frees the expired entries, so the cache recovers.
   - The cap and the skip behaviour are stated in the const's doc comment.
   - `JwtVerifier::new` passes that const. `with_clocks` takes the cap as a parameter so tests can use a small
     one; existing callers pass the const.
   - The cache mutex covers only the lookup, the insert and the sweep, never the signature check or the check
     function.
7. **The cache persists across snapshot swaps.** It lives in `JwtVerifier`, not in `Loaded`, so a 5 s pull does not
   flush it. Invariant 3 is what keeps that safe.
8. **No lock is held across an `.await`.** The verify path has no `.await` inside it today, and it stays that way.
9. **Clocks:**
   - All time is read only through the injected `Clocks`, so no test races a real clock.
   - No `cargo fmt`.
   - One test rollout at a time.

## Step 1 — Verified-token cache in `JwtVerifier` [opus, core-implementer, effort medium]

(a) What is touched:
- `modules/gateway/src/verifier.rs`: `Loaded`, `Loaded::new`, `Loaded::verify`, `JwtVerifier`, `refresh_once`
  and `SessionVerifier for JwtVerifier`;
- the module doc header, which gets one sentence on the cache;
- tests in `modules/gateway/src/tests.rs`, beside the existing `JwtVerifier` tests that use `FakeClocks`,
  `test_key`, `mint` and `loaded_verifier`;
- in the step commit, `docs/todo/performance.md` → `performance-done.md`. The lead moves PERF-01 to In progress
  before dispatching. The step commit moves it to done only if Step 2 is waived; otherwise Step 2 closes it.
- `loaded_verifier` (`tests.rs:331-337`) also returns its `FakeTokenState`, so tests can swap snapshots. Extend
  that helper; do not write a second one.

(b) First. This is the whole mechanism; Step 2 measures it.

(c) How:
- Split `Loaded::verify` into two parts:
  - the signature part: header, `kid` lookup and `jsonwebtoken::decode`, giving the claims and the key used;
  - one check function over the claims, the current `Loaded` and `unix_now` (invariant 1).
- `JwtVerifier::verify`:
  1. Run the size cap, then `fresh()`.
  2. Look the token up in the cache. On a hit, check invariant 3 against the current `Loaded` and invariant 6
     (`exp`), then run the check function.
  3. On a miss, run the full path. If it succeeds, insert the entry under invariant 6, then return.
- The cache sits behind `std::sync::Mutex`. An entry holds `sub`, `sid`, `client_id`, `iat`, `exp` and the key
  identity from invariant 3.

(d) Tests, all on `FakeClocks` and fake token state, with no real clock and no DB. Each must fail if the cache
broke the property it pins:
1. **A hit skips the signature check.** Verify the same token twice. A test-visible count of full signature checks
   (a `#[cfg(test)]` counter, or an equivalent the implementer picks) shows 1, not 2, and both answers are
   `Some(sub)`.
2. **Revocation applies to a hit within one pull.** Verify a token so it is cached. Then put each of these into
   the fake snapshot and `refresh_once`:
   - its family,
   - its player with `revoked_at >= iat`,
   - its client with `revoked_at >= iat`.

   The next verify is `None` each time, and the signature count does not move. This test must fail if the hit
   returns cached `sub` without running the checks.
3. **Expiry applies to a hit.** Move the fake wall clock past `exp + leeway`. The cached token becomes `None`.
4. **Key rotation.**
   - The next snapshot drops the token's `kid`: the hit becomes `None`.
   - The next snapshot keeps the `kid` but with **different key material**: the hit must miss, and the full check
     refuses the token. This test pins invariant 3 and must fail with a `kid`-only check.
   - A same-key refresh keeps the hit: the signature count is unchanged after `refresh_once` with an identical
     snapshot. This pins invariant 7.
   - The same keys under a **different issuer**: the cached token becomes `None`. This must fail if the key
     identity leaves out the issuer.
5. **A stale snapshot beats the cache.** Cache a token, then advance the mono clock past `SNAPSHOT_MAX_AGE`. The
   result is `Err(VerifyUnavailable)`.
6. **Bound.**
   - Fill to the cap: a test can lower it through a constructor parameter or a `#[cfg(test)]` const, at the
     implementer's choice; no 32768 tokens are minted.
   - With all entries live, a new token still verifies, but it is not cached: its second verify adds a signature
     check.
   - After the clock passes the cached entries' `exp` and one `refresh_once` runs, the next insert succeeds.
   - A sweep check: entries past `exp` + leeway are gone after `refresh_once`, while live ones are kept. Use a
     test-visible cache length.
7. **Nothing is inserted on failure.** Run a bad-signature token, then a revoked one. Re-verifying each adds a
   signature check every time.

Run `cargo test -p gateway` (safe-verification skill, gate check first). Report the "revert and fail" check for
tests 2 and 4.

## Step 2 — Proof run [main session]

Use the same command as quic-dedicated-runtime Step 5 (8000 players, 5 generators, 300 s, server on 1 CPU, pool 100,
generators on the bridge), unprofiled. Compare with `run/loadgen/20261204-080836`:
- client-side ops/s peak and steady state per front;
- server CPU;
- server HTTP req/s;
- the 503/`Unavailable` rate.

Then run one `--profile-cpu 60` to confirm that ECDSA/`jsonwebtoken` left the server profile.

The results go to `docs/todo/performance.md` Notes, and PERF-01 moves to `performance-done.md` with
`(jwt-verify-cache step 2)`.

## Not in this plan

- The ~3% 503/`Unavailable` at saturation. Its cause is unverified; Step 2's numbers decide whether it needs its own
  research.
- A hit/miss metric (unrequested).
- The other open performance items.
