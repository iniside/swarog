# Plan: close the Linux-verify gaps — A) Linux clippy lint fixes, B) delete dead stranded processctl tests

**Date:** 2026-07-14 18:30
**Status:** PLAN (awaiting approval)
**Scope:** `tools/processctl`, `tools/devctl`, `tools/verifyctl`. No backend/module changes. Both follow-ups surfaced by running `verifyctl`/clippy on Linux (WSL) for the first time, after the guardian argv[0] fix (`8300708`) finally let cargo dispatch on Linux.

## Context / why now

The repo was only ever verified on Windows. The guardian fix let `verifyctl --fast` run on Linux; two stages still fail for reasons unrelated to that fix:
- **clippy** — Linux-only lint gaps never caught because clippy never ran on Linux (**A**).
- (test + split-proof fail on an unrelated in-flight `apikeys` roles feature — `column "role" does not exist` — that is **C, explicitly out of scope**.)

Separately, the guardian-fix plan recorded a **known gap** (**B**): `tools/processctl/src/tests.rs` is `#[cfg(all(test, windows))]` yet contains `#[cfg(target_os="linux")]` items that never compile.

Research (5 subagents + a full Linux clippy sweep) reshaped B and sized A:

### A — full Linux clippy inventory (authoritative, from a plain `cargo clippy --workspace --all-targets --keep-going` on WSL)

**Enumeration note (settled against the exact gate):** the gate is `cargo clippy --workspace --all-targets -- -D warnings` (verbatim in `tools/verifyctl/src/stages/command.rs:10-22`). Running it directly reveals only `fleet.rs:166` and stops — because `devctl` and `verifyctl` **depend on** `processctl`, so once `processctl` fails under `-D warnings` its dependents are skipped, not checked. The authoritative enumeration is therefore the **plain** sweep (no `-D`): without `-D`, `processctl` merely warns and still compiles, so the dependent crates build and surface their own warnings. All six below are genuine gate failures; they just surface in dependency order (fix `processctl` first → `devctl`/`verifyctl` warnings then appear). `function_casts_as_integer` is a **warn-by-default rustc lint** ("on by default" in the compiler output; it appeared in the plain sweep) — NOT a pedantic/allow-by-default clippy lint — so `-D warnings` promotes it to an error. Verification (Step 3b) is "the gate exits 0 after all six are fixed."

Six sites, three crates:
1. `tools/processctl/src/fleet.rs:166` — `unused_mut` (`let mut env`; only mutated by `#[cfg(windows)] append_msvc_linker_path`).
2. `tools/devctl/src/tests.rs:2` — unused imports `ControlServer`, `self`.
3. `tools/devctl/src/tests.rs:5` — unused import `wait_for_terminal`.
4. `tools/devctl/src/supervisor.rs:799` — `function_casts_as_integer`.
5. `tools/devctl/src/supervisor.rs:800` — `function_casts_as_integer`.
6. `tools/verifyctl/src/runner.rs:409` — `function_casts_as_integer`.

Fix rules (from the clippy-strategy research): **prefer a semantics-preserving real fix; else scope the `allow` to the inverse cfg (`#[cfg_attr(not(<cfg>), allow(<lint>))]`), as narrow as the offending binding; never a blanket module/crate `#[allow]`.**

### B — the stranded tests are DEAD and already covered; delete them (do NOT un-gate)

- **Pivotal finding (S2):** a default libtest-harness test **cannot** spawn the Linux guardian. `OwnedChild::spawn` re-execs `current_exe` with `--__processctl-guardian-v1`; libtest's auto-`main` rejects the unknown arg and exits 101 before `dispatch_guardian_from_current_exe` runs → `ProcessError::GuardianHandshake`. So un-gating `tests.rs` for Linux would revive tests that **fail at `spawn().unwrap()`**, not pass. Linux guardian coverage can only live in a `harness = false` fixture (the existing `tests/downstream/src/main.rs`).
- **Coverage finding (S3):** every stranded `#[cfg(target_os="linux")]` item in `tests.rs` is **already covered, more strongly**, by `tests/downstream/src/main.rs`:
  - `fd-check` child mode (`tests.rs:133-149`) + `target_cannot_inherit_guardian_control_pipe_descriptors` (`tests.rs:436-447`) → downstream `fd-check` scans fds **3..64** (main.rs:103-110, asserted at :175-181) vs the stranded test's fds 3 & 4 only.
  - `process_alive` linux twin (`tests.rs:581-584`) → live equivalent at `main.rs:651-653`.
  - `protect_test_harness` linux no-op (`tests.rs:630-631`) → nothing to port.
  - `ignore_graceful_signal` linux twin (`tests.rs:633-636`) → live `ignore_term` at `main.rs:655-657`.
- **Scope finding (S4):** `processctl` is the ONLY crate with this stranded-linux-test-in-windows-gated-module pattern; devctl/verifyctl/splitproof/core all use the correct sibling/paired pattern. B is processctl-only — no siblings to sweep.

⇒ **B = pure dead-code deletion.** The items never compile on any platform today (module is Windows-gated; items are Linux-cfg'd), so deleting them is a zero-functional-change cleanup; the honest Linux coverage already lives in the downstream fixture.

---

## Step 1 — A: fix the six Linux clippy sites `[sonnet]`

**(a) What / (c) How** (per-site, apply the narrowest correct fix):

1. `tools/processctl/src/fleet.rs:166` — prepend `#[cfg_attr(not(windows), allow(unused_mut))]` to the `let mut env = …` binding. Keeps the lint live on Windows (where `env` is really mutated at `:170`); silences only the cfg arm where the mutator is compiled out. Do NOT blanket-allow the function.
2. `tools/verifyctl/src/runner.rs:409` — change `handler as libc::sighandler_t` → `handler as *const () as libc::sighandler_t`. Real fix (pointer round-trip), no `allow`. The whole `fn install_interrupt_handler` is `#[cfg(target_os="linux")]` (`:404`), so this is Linux-only by construction; Windows has its own `#[cfg(windows)]` twin (`:419`) — untouched.
3. `tools/devctl/src/supervisor.rs:799` and `:800` — **read `:790-810` first**; these are two more `function_casts_as_integer` (expected: `libc::signal` handler casts on a `#[cfg(unix)]`/`#[cfg(target_os="linux")]` path). Apply the same `… as *const () as …` round-trip per line. Confirm the enclosing fn is unix/linux-gated (so Windows is unaffected); if the pattern differs from a signal cast, apply the analogous real fix, not an `allow`.
4. `tools/devctl/src/tests.rs:2` and `:5` — these are **cfg-gate**, not remove (already investigated: every use site is under `#[cfg(windows)]` — `ControlServer` at :246/267/280-282/291, `control::` at :253/281/296/683, `wait_for_terminal` at :331/337, and `#[cfg(windows)] fn retry_control` at :675). Mechanics **differ per line — do NOT gate the whole group**:
   - Line 2 (`use super::control::{self, ControlServer};`) — gate wholesale: `#[cfg(windows)] use super::control::{self, ControlServer};` (nothing on Linux uses `control`).
   - Line 5 — `wait_for_terminal` is ONE member of a grouped `use super::supervisor::{client_command, run_transient, …, wait_for_terminal, wait_healthy, …}` whose OTHER members ARE used on Linux. **Split it out**: remove `wait_for_terminal` from the group and add a separate `#[cfg(windows)] use super::supervisor::wait_for_terminal;`. Gating the whole group would drop `client_command`/`wait_healthy`/… and break the Linux build. Do NOT `#[allow(unused_imports)]`.

**(b) Why / order:** Independent of B; do first so the clippy verification (Step 3) is clean. Cross-crate but each site is local and fully specified.

**(d) Dispatch:** `[sonnet]` — mechanical, fully-specified lint fixes + one bounded import investigation. Effort: medium.

## Step 2 — B: delete the dead stranded Linux items from `tools/processctl/src/tests.rs` `[sonnet]`

**(a) What:** Delete these five `#[cfg(target_os="linux")]` items (all dead — never compiled, all covered by the downstream fixture):
- the `"fd-check"` child-mode arm at `tests.rs:133-149`,
- `target_cannot_inherit_guardian_control_pipe_descriptors` at `:436-447`,
- the `process_alive` linux twin at `:581-584`,
- the `protect_test_harness` linux no-op at `:630-631`,
- the `ignore_graceful_signal` linux twin at `:633-636`.

**(b) Why / order:** After A so the two commits stay separate. Removes a false impression of Linux coverage; the real coverage is in `tests/downstream/src/main.rs`.

**(c) How (guardrails — verify BEFORE deleting):**
- **`fd-check` arm:** confirm the ONLY caller is `target_cannot_inherit_guardian_control_pipe_descriptors` (also being deleted) — grep the module for `"fd-check"`. If any `#[cfg(windows)]` test references it, do NOT delete the arm. (Research says the sole caller is the linux-cfg'd test.)
- **Paired twins (`process_alive`, `ignore_graceful_signal`, `protect_test_harness`):** each has a `#[cfg(windows)]` sibling that MUST remain so the Windows module still compiles. Delete only the `#[cfg(target_os="linux")]` arm; leave the `#[cfg(windows)]` one. After deletion there must be no `#[cfg(not(windows))]`/linux caller left dangling (there can't be — the module is Windows-only).
- Do NOT touch `stdin_is_safe_eof`/`stdin-check` (Windows-only, not linux-stranded), nor the `#[cfg(windows)]` argv0 test — out of scope.
- Nuance on the `fd-check` arm: the `"fd-check" =>` match arm at `:133` is **unconditional** — only its inner body carries `#[cfg(target_os="linux")]` (`:134`), so on Windows it currently compiles as an empty arm that IS part of the `match`. Deleting `:133-149` therefore removes a real arm from the **Windows** build too — this is safe ONLY because the sole dispatcher of `spec("fd-check", …)` is the linux-cfg'd test at `:436-447` (also being deleted); grep confirms `"fd-check"` appears in this module only at `:133` and `:443`. The other four items are genuinely `#[cfg(target_os="linux")]` bodies, dead on both targets. Net: zero functional change on either platform, but the justification for the arm is "no Windows caller," not "linux-cfg'd."

**(d) Dispatch:** `[sonnet]` — mechanical deletion with explicit guardrails. Effort: medium.

## Step 3 — Independent review + Linux verification `[opus]` (core-reviewer) then `[inline]`

**(a) Review:** one `core-reviewer` pass over the A+B diff. Attack: does any A fix accidentally change Windows behavior or a non-cfg'd path? Is any `cfg_attr allow` wider than the offending binding? Did B delete a `#[cfg(windows)]` twin or an arm still referenced by a Windows test? Does `tests.rs` still compile on Windows and the downstream fixture still cover fd-inheritance?

**(b) Verify on Linux (WSL) `[inline]`:**
- `cargo clippy --workspace --all-targets -- -D warnings` → **exit 0** (A closed; this is the clippy stage's exact gate).
- `cargo build -p processctl -p devctl -p verifyctl` and `cargo test -p processctl` → green (B removed nothing live; processctl downstream fixture still PASS). processctl/devctl/verifyctl don't touch the apikeys DB, so the unrelated `column "role"` (C) can't confound these.
- **Also compile-check Windows** for A+B (`cargo check --workspace --all-targets` on Windows, or at least `-p processctl -p devctl -p verifyctl`) so a cfg mistake (e.g. gating an import used on Windows) is caught. This is the at-risk direction for A's cfg edits.

**(c) Order:** review → fix any punch-list → Linux verify + Windows check → commit.

**(d) Dispatch:** `[opus]` core-reviewer + `[inline]` verification.

## Commits

Two, kept separate:
1. `fix(processctl,devctl,verifyctl): clear Linux-only clippy findings surfaced by running clippy on Linux` (A).
2. `chore(processctl): delete dead #[cfg(linux)] tests stranded in the windows-gated tests module` (B) — body: they never compiled and are fully covered (more strongly) by tests/downstream/src/main.rs; Linux guardian tests can only live in a harness=false fixture (libtest auto-main can't dispatch the guardian).

Trailers: `[sonnet]` steps → `Co-Authored-By: Claude Sonnet 4.6 <noreply@anthropic.com>`.

## Out of scope (recorded)

- **C — apikeys `column "role"`** (test + split-proof failures): an unrelated in-flight roles feature (`9b2b0c1`/`393c21f`), likely needs `DROP SCHEMA apikeys CASCADE` + re-migrate on a fresh DB (wipe-is-migration) or has a real fresh-DB bug. Belongs to that work's owner; not part of A+B.
- Not un-gating `tests.rs` (S2: libtest can't dispatch the guardian → un-gating revives failing tests). Deletion is the correct treatment.
- Not adding new coverage to the downstream fixture (S3: nothing is uncovered — the stranded items are strict duplicates).
