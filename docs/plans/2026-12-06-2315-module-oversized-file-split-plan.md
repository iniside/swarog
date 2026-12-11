# Split the oversized `modules/` files by concern

Status: proposed 2026-12-06, awaiting owner approval. Parts A and B (gateway) are
runnable now. Parts C–F (accounts, lore) are **ordered behind** the approved
tokio-postgres sweep's Steps 21 and 18 and carry provisional anchors.

Erratum (2026-12-11, Parts C–F): the player → user rename landed before these parts run, so every anchor below predates it — write them with the new names (`user_id` columns, `user` ops and topics, `auth = "user"`, the `user-purge` sweep; `ClientPlane*`/`CLIENT_*` and `tools/clientcli` for the QUIC plane); see [the rename plan](2026-12-11-0930-player-to-user-rename-plan.md).

Anchors: `5af61fca`, branch `master`. Every line number is a **physical** line
(blank lines counted) in that commit. The anchor is the item's keyword line; the
block to move starts at the first attribute/doc line above it and ends at the
item's closing brace or `;`. An item owns that attribute/doc block.

Parts A and B (gateway) are anchored on keyword lines verified against
`5af61fca`, and are executable as written. Parts C–F (accounts, lore) carry the
same kind of number from the same commit but are **provisional**: the
tokio-postgres sweep rewrites those files first, and the re-anchor invariant
below requires re-deriving every number in the Part before its first step.

Every step locates its items **by name** at the `HEAD` it starts from. The line
numbers below are orientation, never a slice: no step assumes its block is still
at that line, because earlier steps in the same Part delete lines above later
steps' anchors. Each step reads the live file, finds each name, and takes the
block around it (the core plan learned this at its B4). A name the anchor no
longer points at is reported to the owner, never guessed at.

## Context

Owner, 2026-12-06, after the `core` split plan was located:

> there is one plan ongoing to split big files. Find other files which around
> 950 lines or longer.

That scan (≥ 900 lines, excluding the eight files of
`2026-12-06-1652-core-oversized-file-split-plan.md`) found 68 Rust files. The
owner then chose this scope and this ordering:

> Mixed — all 6 in one plan, accounts/lore ordered after the sweep

Scope: the six production files of the three modules the owner named.

| File | Lines | Becomes |
| --- | --- | --- |
| `modules/gateway/src/lib.rs` | 2170 | `admit.rs`, `reply.rs`, `route.rs`, `route_table.rs`, `front.rs`, `describe.rs`, `handle.rs` |
| `modules/gateway/src/push_ws.rs` | 1924 | `push_ws/{limits,frame,queue,hub,backplane,conn}.rs` |
| `modules/accounts/src/lib.rs` | 2440 | `caps.rs`, `schema.rs`, `values.rs`, `session.rs`, `credentials.rs`, `account.rs`, `capabilities.rs`, `auth_ops.rs` |
| `modules/accounts/src/admin.rs` | 1720 | `admin/{vocabulary,widgets,clients,signing,reads,manifest,panels,unlock}.rs` |
| `modules/accounts/src/store.rs` | 1689 | `store/{policy,errors,primitives,refresh,reads,sql,tokens}.rs` |
| `modules/lore/src/admin.rs` + `admin_reads.rs` | 2336 + 775 | `admin/{vocabulary,manifest,panel,repos,locks,access,events,unlock,server}.rs` + `admin_reads/{repos,branches,locks,events,search}.rs` |

The scope is **seven** files, not six: `lore/src/admin_reads.rs` (775) is included
as an explicit exception to the ≥ 950 line criterion, because it is the read half
of `lore/src/admin.rs` — `admin.rs:42-45` imports it wholesale and all 23 of its
call sites sit inside `impl LoreAdmin` — and splitting `admin.rs` while leaving
its read model in one 775-line sibling would leave standing exactly the seam this
plan exists to cut.

Excluded:

- **No new crate, no new module, no new public type, no renamed public item, no
  signature change** beyond the visibility markers named in the invariants.
- **No logic edits and no control-flow restructuring.** This plan relocates code.
  A moved `match` arm, a moved `if`, a moved `?` is a defect in the step.
- The six files' **test files are a separate, later plan**: `accounts/tests.rs`
  (2406), `accounts/admin_tests.rs` (2285), `accounts/tests/tokens.rs` (1056),
  `accounts/tests/signing_keys.rs` (954), `lore/tests.rs` (1935),
  `lore/tests/admin.rs` (2227), `gateway/tests.rs` (3623),
  `gateway/push_ws_tests.rs` (3584) — 18.1k lines, the same technique, and they
  re-anchor against the finished production layout. Their per-file candidate
  clusters are in **Leftovers**.
- `modules/` carries no public-API baseline (fact 1), so no bless-diff step
  exists here.
- `core/`, `api/`, `tools/`, `weles/` and every other module are untouched.
- The 47 other files ≥ 900 lines below `modules/` are listed in **Leftovers**;
  `tools/splitproof/src/main.rs` (7632) and `modules/gateway`'s two test files
  are the largest.

## Why the split is safe

These are facts checked at `5af61fca`.

1. **No module crate is in the public-API baseline.** `discover`
   (`tools/verifyctl/src/stages/public_api.rs:200-230`) collects only
   `api/*/api`, `api/*/events` and `core/controlplane`. `accounts`, `lore` and
   `gateway` are not baselined, so a move only has to compile and keep in-repo
   callers working.

2. **The external surface of each crate is tiny, and every step keeps it.**
   `accounts`: `Accounts` (`cmd/server/src/lib.rs:63`,
   `cmd/accounts-svc/src/lib.rs:16`), `argon2_params_for_parity_test`
   (`cmd/server/src/tests.rs:14`, `tools/conformance/src/policy.rs:727`),
   `{reseal_signing_keys, KEK_ENV, NEW_KEK_ENV}` (`tools/accountsctl/src/main.rs:7`),
   `conformance::*` (`tools/conformance/*`). `lore`: `Lore`
   (`cmd/server/src/lib.rs:91`, `cmd/lore-svc/src/lib.rs:16`) and
   `conformance::*`. `gateway`: `Gateway` + its eight builders, `PushLimits`,
   and eight `conformance::*` leaves.

3. **A parent file may keep a child directory, which is the whole reason this
   plan is mechanical.** `src/push_ws.rs` can declare `mod frame;` resolving to
   `src/push_ws/frame.rs`; `src/admin.rs` can declare `mod panels;` resolving to
   `src/admin/panels.rs`. `src/admin/` does not collide with the existing
   `src/admin_tests.rs`. Two consequences:
   - every existing `#[path]` keeps resolving: `#[path = "admin_tests.rs"]`
     (`accounts/src/admin.rs:1719`) is relative to the *file's* directory
     (`src/`), not to the child directory, so it stays `src/admin_tests.rs`;
     likewise `push_ws.rs:1923` and `proxy.rs:470`. The core plan's
     `tests.rs` → `tests/mod.rs` rename trap (E0761) **does not apply here**;
   - children see the parent's private items, so a moved constructor can still
     build a struct with private fields.

4. **`src/lib.rs` children are plain `src/*.rs`, which is the existing shape.**
   `accounts/src/lib.rs:43-60` already declares 18 such modules and
   `src/tests.rs:5-32` declares 28 more; `gateway/src/lib.rs:81-86` declares 6.
   New files join that pattern (`src/route.rs`, not `src/lib/route.rs`).

5. **A private item reaches a root child only downward.** An item moved from
   `src/lib.rs` into a root child (`src/route.rs`) is no longer visible as
   `crate::X` unless the root re-exports it. This plan re-exports it, and adds
   `pub(crate)` to item, field and method visibility wherever something outside the new
   file still reaches them. **Field widening is parity, not convenience**: before the
   move a private field of a crate-root item was reachable from the whole crate, and the
   move narrows it to the new file and its descendants, so each marker re-opens exactly
   what the move closed and every one has a named caller. A type that stays in the
   parent (`FrontDoor` before A5) needs no field marker, because a child still sees the
   parent's private fields. Those visibility markers — on items, fields and methods —
   are the only non-relocation edits any step may make.

6. **archcheck's rules survive a move because they are content- and
   prefix-keyed, not file-name-keyed.** `module_name_from_path`
   (`tools/archcheck/src/main.rs:1331-1337`) takes the first segment below
   `modules/`, so depth does not matter for the cross-schema-FK rule;
   `slot_constructor_violations` (`:1602`) keys on the `modules/` prefix;
   `push_install_violations` (`:1669`) and `grep_inline_test_modules`
   (`:1424`) are the only rules keyed on a *file name*, and this plan adds no
   `Push::install(` call (there is none in the three modules today) and no
   inline `mod tests { … }`. `is_test_source` (`:1740`) exempts any file under a
   `tests/` directory, which this plan does not create.

7. **Architecture is untouched.** No module→module import is added: every new
   file is inside the crate that already owned the code. `archcheck`,
   `dep-invariants` and `fortress` see the same package graph.

8. **The gateway is a relocation, not a rewiring.** `push::SINK_SLOT`
   (`gateway/src/lib.rs:537-540`), `edge::EDGE_SLOT` (`:546-549`),
   `httpmw::READINESS_SLOT` (`:502`) and `opsapi::PEER_SLOT` (`:580`) are plain
   calls in `impl Module for Gateway`, which stays in `lib.rs`. No registry key,
   slot or route pattern changes, so split-proof parity is preserved by
   construction.

## Invariants every step obeys

- **Relocate, never restructure.** Body text moves verbatim. A step may add
  `mod` declarations, `use` headers, visibility markers (`pub(crate)`,
  `pub(super)`), one `//!` header naming the new file's concern, and a root
  re-export block, and nothing else.
- **One module, one concern.** Each item lands in exactly one file. An item that
  belongs to two concerns stays where it is and the step says so.
- **The parent keeps every old path.** A name reachable as `crate::X` before the
  split is reachable as `crate::X` after it, through `pub(crate) use <file>::X;`
  at the parent. For `src/admin.rs` → `src/admin/`, the paths `crate::admin::Y`
  are what the tests use and must keep resolving.
- **Move a block with its attributes and docs.** A `#[derive]`, `#[async_trait]`
  or `///` line left behind is a defect; the plan's anchors are keyword lines
  and the block start is above them.
- **Splitting one `impl` is allowed; editing it is not.** Several `impl` blocks
  of the same type may live in different files (Rust allows it) provided the
  type is in scope. A method that a method in another file calls gets
  `pub(crate)` (or `pub(super)` where the call is parent→child).
- **`macro_rules!` order is load-bearing.** `accounts/src/store.rs`'s
  `access_exp_leeway_secs` (`:384`), `access_verifies` (`:397`) and
  `granting_families` (`:423`) are textually scoped: they must stay in
  `store.rs` **above** the `mod` lines, so children declared after them can use
  them. The `const _: () = assert!(…)` at `:389` travels with its macro.
- **A type moves with its constructor and its impl, and its fields follow the same parity
  rule as items.** Moving a struct without its `impl` would strand the constructor, so A4
  and A5 moved struct + impl together — the cohesive choice. A private field then loses the
  crate-wide reach it had as a crate-root item, because `crate::tests` is a *sibling* of
  `front`/`route_table`, not a descendant, so every field an outside reader touches gains
  `pub(crate)`: A4 widened five, A5 widened `table` and `proxy`. A field nothing outside
  reads stays private (`RouteTable::invokers`). A type whose constructor and every reader
  stay behind (`Gateway`, `PushHub`) keeps its definition in the parent and needs no marker,
  because a child still sees the parent's private fields.
- **Doc comments move with their item**, including intra-doc links. A link that
  stops resolving is fixed by `crate::`-qualifying it, never by rewording.
- **An orphaned section banner is deleted, and the step records it.** When a
  `// ---- Section ----` banner's entire section moves, the banner does not travel with
  it: the new file's `//!` header already names that concern, so a carried banner would
  be a second header in a small file, and leaving it behind would leave a header naming
  no items. A3 did this with `Path pattern matching` (`a95f6495`) — the banner's claims
  moved into `route.rs`'s `//!` and `Route`'s doc, the parent kept no orphan, and the
  commit message recorded it. This is the only deletion a relocation step may make.
- **One rollout at a time** (shared Postgres): check for a live `cargo`/`rustc`
  and an active `devctl` fleet before running anything, per `safe-verification`.
- **One commit per step**, subject
  `<type>(<crate>): <imperative> (module-oversized-file-split step <id>)`.
- **Re-anchor before a blocked Part.** Parts C–F carry anchors from
  `5af61fca`. The tokio-postgres sweep rewrites those files first; its own plan
  is the authority for what the swept file looks like. Before the first step of
  Part C, D, E or F, re-derive that Part's anchors against `HEAD` (the item
  *names* and clusters here are unchanged; only line numbers move) and record
  the re-derived table in an errata section of this plan, in the same commit as
  the step. A cluster the sweep dissolved is reported to the owner, not
  re-invented.

## Gate for every step

```
cargo check -p <crate the step touched>
cargo clippy --no-deps -p <crate> --all-targets -- -D warnings
cargo test -p <crate>
RUSTDOCFLAGS='-D rustdoc::broken_intra_doc_links' cargo doc -p <crate> --no-deps --document-private-items
cargo run -p archcheck
cargo check --workspace
```

(PowerShell: set `$env:RUSTDOCFLAGS` first, run the command, then remove it.)

Four crate-scoped commands, the static checker, and the workspace consumer
compile. `--no-deps` is deliberate: clippy lints workspace path-dependencies too,
so without it a step fails on a finding in a crate it never touched — before
`core/edge`'s `type_complexity` was fixed, the literal `clippy -p remote` stage
exited 101 on `core/edge` while `remote` was clean.

`cargo check --workspace` is not optional, and it is the one line the core plan
did not need. `modules/` carries no public-API baseline (fact 1), so nothing else
would notice a dropped `pub` or a re-export the parent forgot: `cargo check -p
gateway` does not compile `gateway-svc`, `server`, `conformance` or
`accountsctl`, and those are exactly the crates every re-export step in Parts A–D
feeds. `--no-deps` stays on clippy for the reason above; the workspace check is
what carries the surface.

The rustdoc line is not optional for a relocation step: `cargo check` cannot see
a doc link that stopped resolving, and every step here moves items whose names
appear in doc comments (`[`RouteTable::stop_pools`]` at `gateway/src/lib.rs:219`,
`[`normalize_email`]` at `accounts/src/lib.rs:6`). `--document-private-items` is
equally required: every step moves items into *private* modules, so the links
most at risk are exactly the ones the plain form never checks.

No baseline is recorded here, so the first step of each Part measures it before
its first move — `cargo doc` warning count for the crate at that `HEAD`, recorded
in the step's commit message — and every later step in the Part is compared to
it. Without that measurement a red rustdoc gate cannot be attributed. Do not read
a warm `cargo doc` as clean: it prints nothing because rustdoc did not re-run.

`cargo test -p <crate>` reaches the shared Postgres and takes the rollout lock
like any other run.

For every step that moves an item a test names, also:

```
cargo test -p <crate> -- --list
```

and confirm the count is identical to the count recorded before the step. The
first step of each Part records its own pre-step count in that step's commit
message; no count is carried in this plan, because Parts C-F's counts move with the sweep.

**`verifyctl` is not a gate of this plan**, matching the core plan's decision: it
is not green at `HEAD` for reasons that belong to their owning tasks, so it
cannot tell this plan's changes from pre-existing failures. The owner runs
`verifyctl --fast` after Part B (gateway is the edge, so that run is the one that
matters) and again after Part F.

---

## Execution notes

Opened 2026-12-07, at `ab7c0100`. The Part A anchor files were byte-identical to
`5af61fca` (`git diff --stat 5af61fca..HEAD -- modules/gateway` was empty) when
execution started, so the Part A anchors were current then. **They are not current
now**: each step deletes lines from `lib.rs`, so after A1 the plan's numbers are
already stale (`RouteTable` is at 1039, not 1143; `impl RouteTable` 1083, not
1187; `TableCell` 1479, not 1583, measured at `a95f6495`). Every step locates its
items **by name**; a step that trusts a number in this document is wrong by
construction.

The gate had **three pre-existing reds**, none caused by this plan. Two were
measurable at `ab7c0100`; the third surfaced when A1 first ran archcheck. All three
were repaired so that a step's gate is attributable to the step:

1. `cargo doc -p gateway --no-deps --document-private-items` with
   `-D rustdoc::broken_intra_doc_links` exited 101 on
   `error: unresolved link to remote_caller`. A bare `[`remote_caller`]` at
   `modules/gateway/src/lib.rs:1332` cannot resolve to an inherent method; it is now
   qualified as `[`RouteTable::remote_caller`]`, matching the neighbouring
   `[`RouteTable::stop_pools`]` on the next line. Comment-only, one token, `[inline]`.
2. `cargo clippy --no-deps -p gateway --all-targets -- -D warnings` exited 101 on
   `clippy::type_complexity` at `modules/gateway/src/tests.rs:410`
   (`let revocations: [(&str, fn(&mut accountsapi::TokenStateSnapshot)); 3]`). It is
   fixed at its authority — one `type` alias and the binding's annotation — in its own
   commit, not with `#[allow]`.
3. `cargo run -p archcheck` exited 1 on A1's tree, with three violations that are
   **not** A1's: `core/remote/src/boot.rs:17` and
   `core/controlplane/src/contract.rs:33,42` construct canonical contribution slots.
   `SLOT_OWNER_FILES` (`tools/archcheck/src/main.rs:61`) still named the two `lib.rs`
   files those constants moved out of during the **core** split
   (`4bd5017c`, `22d2758b`) — a regression that plan could not catch, because its gate
   omits archcheck. Fixed in `333e6cba` by swapping the two now-dead entries for the
   two live owners, which keeps the list at 7 so
   `every_canonical_slot_owner_may_construct_slots`
   (`tools/archcheck/src/tests.rs:1145`) still holds.

### Progress

- A1 (`admit.rs`) — `49788515`. `lib.rs` 2170 → 2071; `admit.rs` 117 lines.
- A2 (`reply.rs`) — `0de54a41`. `lib.rs` 2071 → 2009; `reply.rs` 76 lines.
- A3 (`route.rs`) — `a95f6495`. `lib.rs` 2009 → 1942; `route.rs` 72.
- A4 (`route_table.rs`) — `a67250e8`. `lib.rs` 1942 → 1499; `route_table.rs` 462, 459 after
  `86a51f0f` dropped the banner A4 carried.
- A5 (`front.rs`) — `6bdf1800`. `lib.rs` 1499 → 1138; `front.rs` 385, 379 after `ddf0fd7d`.
- A6 (`describe.rs`) — `52c33442`. `lib.rs` 1138 → 678; `describe.rs` 475.
- A7 (`handle.rs`) — `dc2968a8`. `lib.rs` 678 → **577**; `handle.rs` 120. The two later
  follow-ups (`cda7ccfd`, `fcf016ce`) leave the final counts at `lib.rs` **581** and
  `handle.rs` **121**.

**Part A is complete.** `lib.rs` went 2170 → 581, and every file Part A produced is under
the 1000-line cap: `admit` 117, `reply` 76, `route` 72, `route_table` 459, `front` 379,
`describe` 475, `handle` 121, `lib` 581. The three files still over the cap in the crate are
exactly the ones this plan defers: `push_ws.rs` 1924 (Part B) and `tests.rs` 3625 /
`push_ws_tests.rs` 3584 (the test-file plan, Leftovers 1). The suite held at **219 tests**
on every step.

Every step got an independent review and all seven returned **PASS** with no blocking
finding. Four follow-up commits came out of them:

- `86a51f0f` — a section banner A4 carried where the clause says it does not travel;
- `706f29b2` — `backend.rs` still pointed at `` `select_kind` in `lib.rs` `` after A3 moved
  it (a false comment no gate can catch, because a backticked pointer is not a link);
- `ddf0fd7d` — `front.rs`'s three `#[cfg(doc)]` imports replaced by nine explicit link
  targets, the form the plan prescribes;
- `cda7ccfd` — A6's glob re-export replaced by explicit groups (three plain, three
  `#[cfg(test)]`, and `DESCRIBE_REFRESH_INTERVAL` reached by link targets instead).

Three gate defects, all pre-existing and all found by running a gate the earlier plans did
not: `428a01e3` (clippy `type_complexity`), `fd52a556` (a broken intra-doc link) and
`333e6cba` (the archcheck slot allowlist the core split broke).

**A1 review** (`review-a1`): **PASS**, no blocking or should-fix findings. It confirmed
each of the seven moved blocks is byte-identical apart from four visibility markers and
three `crate::`-qualified links, that every consumer path (`conformance.rs`, `push_ws.rs`,
the root, both test modules) still resolves through the re-export, that no visibility
widened past `pub(crate)`, and that the `#[cfg(test)]` import was the only option
satisfying "no test-file edit, no lint suppression". Two notes, neither an A1 defect:

- **A2 had to keep `crate::error_response` resolving**, because `admit.rs:9` imports it.
  The A2(c) text names only `front_envelope` and `MAX_BODY_BYTES`; the step correctly
  re-exported every item still referenced outside `reply.rs`, `error_response` included.
  A wider re-export than this text says is exactly what the "parent keeps every old path"
  invariant requires, so the step is right and the step text is the narrow one.
- The A1 commit message carries no gate numbers; the baselines above are the record, so
  attribution survives without an addendum commit.

**A2 review** (`review-a2`): **PASS**, no blocking or should-fix findings. It verified by
whole-file reconstruction rather than hunk reading: `lib.rs@0de54a41` rebuilt from its
parent plus exactly the diff's nine inserted lines matched all 2009 lines, and the rebuilt
`reply.rs` differed only by the six `pub(crate)` prefixes. Import narrowing was neither too
wide nor too narrow (no `HeaderValue`, `IntoResponse` or `header::` remains in `lib.rs`),
`crate::error_response` and `crate::front_envelope` both still resolve, and the six-item
re-export is required rather than scope creep.

Two defects in my own step briefs, recorded so A5-A7 do not repeat them:

- **Never require a constant U+2014 count.** Moving a doc comment legitimately drops the
  count in the parent and raises it in the child (A3: `lib.rs` 192 → 188, three arriving in
  `route.rs`, one going with a deleted section banner). The invariant is "no mojibake", not
  "the same count"; demanding a constant either fails spuriously or invites faking it.
- **Never assert an item "stays in `lib.rs`" without checking what it is.** `Seg` and
  `PathArgs` are `opsapi` types imported at the root, not crate items, so A3 was right to
  drop `Seg` from the root import and take it from `opsapi` in `route.rs`. The step text's
  claim was the wrong one.

Four deviation patterns emerged by A5 and are expected in every remaining step. All are
sanctioned by the invariants — pattern 4 only in its narrow case — and none is a body edit:

1. **Visibility markers.** Every moved item still called from `lib.rs` — or from a
   sibling child that reaches it through the root — gains `pub(crate)`, and the parent
   gains one `pub(crate) use <module>::{…};` block. An item the move left private on
   purpose (`FrontEnvelope`, consumed only by `front_envelope`) is not re-exported.
2. **A `#[cfg(test)]` root import for a name only the test module still uses.**
   `tests.rs` and `push_ws_tests.rs` reach root names unqualified through
   `use super::*`, and those files may not be edited (File Size And Cohesion). A1 did
   this for `keys::KeyDenial`, A2 for `axum::http::header`. Never
   `#[allow(unused_imports)]`.
3. **`crate::` qualification of an intra-doc link**, never rewording. A1 needed three;
   A2 needed none, because the link left behind resolved through the root re-export.
4. **A `cfg`-gated import is allowed only when the file owning the linking doc comment is
   outside the step's write scope.** A4 needed `#[cfg(any(test, doc))] use
   opsapi::pattern_overlaps;` at the root because `route.rs` links it and `route.rs` was not
   A4's to edit. A5 then used the same mechanism for `front.rs`'s *own* links, which was a
   choice rather than a necessity — there the plan's remedy is an explicit target (pattern
   3) — and `review-a5` required normalising it. Prefer the target; fall back to a gated
   import only when the linking file is off-limits.

Recorded Part A baselines at `ab7c0100` after those two repairs:

- `cargo test -p gateway -- --list`: **219 tests**.
- `cargo doc` gate: exit 0, **0 broken links**, 19 `links to private item` warnings
  (allowed: the gate denies only `broken_intra_doc_links`).
- `cargo check --workspace`: exit 0.

`core-rules.md` → **File Size And Cohesion** binds every step from here (it is why
this plan exists): at most 1000 lines per source file, test files included, and "a
file already over the limit is split by topic when a task works in it, scoped to
that file". Two consequences for Part A:

- No Part A step may *work in* `gateway/src/tests.rs` (3625) or `push_ws_tests.rs`
  (3584). The design keeps them untouched: every moved item stays reachable as
  `crate::X` through the root's re-export, so no test file needs an import edit. A
  step that finds itself editing a test file stops and reports, because it has
  triggered that rule and the test split belongs to the deferred Part from
  Leftovers 1, not to this Part.
- Every file a Part A step *produces* must stay under 1000 lines; `admit.rs`,
  `reply.rs`, `route.rs`, `route_table.rs`, `front.rs`, `describe.rs`, `handle.rs`
  and the thinned `lib.rs` are all well under it by construction.

## Part A — `gateway/src/lib.rs` (2170 lines) — runnable now

Root keeps: crate docs, the six `mod` lines, `pub use` block (106-109),
`Gateway` (280), `impl Gateway` (352-463), `impl Default` (465),
`impl Module for Gateway` (471-672), `POOL_STOP_BUDGET` (270), and the
`#[cfg(test)] mod tests;` pair (2169-2170).

### Step A1 — `admit.rs`: bearer and api-key admission

- (a) `verify_bearer` 1045, `AdmissionDenial` 1070, `impl AdmissionDenial` 1085,
  `DEFAULT_ADMISSION_BUDGET` 129, `bearer` 2080, `api_key_header` 2087,
  `admission_denial_response` 2094.
- (b) First: `conformance.rs:61,114` reach
  `crate::verify_bearer`, `push_ws.rs:45` reaches `crate::{AdmissionDenial, FrontDoor}` and `push_ws.rs:1383-1384` calls `crate::bearer`/`crate::api_key_header`, so this step fixes the re-export
  shape every later step copies.
- (c) Root gets `pub(crate) use admit::{…};` for all seven. `verify_bearer` and
  `AdmissionDenial` are already `pub(crate)`; the other five are private and
  become `pub(crate)` because `push_ws` and `conformance` call them.
- (d) `[independent]` — security boundary; the denial taxonomy is the hardest
  thing here to keep intact.

### Step A2 — `reply.rs`: envelope and response helpers

- (a) `MAX_BODY_BYTES` 118, `FrontEnvelope` 1119, `front_envelope` 1127,
  `stamp_route_pattern` 2073, `error_response` 2101, `op_error_response` 2107,
  `success_response` 2115.
- (b) Leaf helpers with three consumers (`handle`, `dispatch_matched_op`,
  `push_ws`), so they move before any consumer.
- (c) `front_envelope` and `MAX_BODY_BYTES` become `pub(crate)`; root re-exports
  them (`push_ws.rs:1823,1826,1840,1861` reach `crate::front_envelope`).
- (d) `[mechanical]`.

### Step A3 — `route.rs`: matching primitives and backend choice

- (a) `Route` 1136, `BackendKind` 1940, `select_kind` 1948, `provider_of` 1958,
  `path_segments` 2140, `match_pattern` 2146.
- (b) `RouteTable` and `build_describe_table` both call `provider_of`; the
  matcher is called only by `RouteTable::find`, so it must land before the table.
- (c) All six become `pub(crate)` (`tests.rs:53,57,75,81` reaches five of them);
  root re-exports.
- (d) `[mechanical]`.

### Step A4 — `route_table.rs`: the table, its pools and `TableCell`

- (a) `RouteTable` 1143, `impl RouteTable` 1187-1568, `TableCell` 1583.
- (b) Needs A3's matcher and A1's admission; `FrontDoor`, `DescribeRouter` and
  `Module::start/stop` all drive it, so it precedes all three.
- (c) `RouteTable` and `TableCell` become `pub(crate)`, together with five of
  `RouteTable`'s six fields (`routes`, `peers`, `remotes`, `pools`, `flights`;
  `invokers` stays private, since only the moved impl reads it) and all twelve impl
  methods — every one is called from `tests.rs` or from `lib.rs`. `into_dynamic_routing`,
  `install_table` and `build_table` are `impl FrontDoor` methods and belong to A5, not
  here. Root re-exports with `pub(crate) use route_table::{RouteTable, TableCell};`. The
  struct → impl → `TableCell` region moves as one contiguous block: it is one concern
  (this table's life) and is **not** split into separate files.
- (d) `[independent]` — dispatch and pool teardown ordering.

### Step A5 — `front.rs`: the two-plane façade

- (a) `FrontDoor` 684, `impl FrontDoor` 708-1035 (builders 714-761, table
  lifecycle 763-831, `router` 833-861, player plane 872-968, admission 970-1034).
- (b) After A4, because `TableCell`/`RouteTable` are its fields' types.
- (c) `FrontDoor` keeps its `pub` and the root re-exports it as `pub use front::FrontDoor;`; `push_hub`/`table` become `pub(crate)`. The block stays one
  file: its five sections share one field set, so splitting them would buy nothing but
  a wider surface. The step records that as a deliberate non-split, not an oversight.
- (d) `[independent]` — the façade is where the two planes meet.

### Step A6 — `describe.rs`: describe build and refresh

- (a) `DESCRIBE_REFRESH_INTERVAL` 145, `DESCRIBE_PEER_TIMEOUT` 198,
  `DESCRIBE_STOP_GRACE` 245, `DescribeFuture` 1595, `DescribeFetcher` 1598,
  `production_describe_fetcher` 1610, `build_describe_table` 1677,
  `DescribeRouter` 1723, `impl DescribeRouter` 1739-1935.
- (b) After A4 (`build_describe_table` calls
  `RouteTable::build_from_parts`) and A3.
- (c) `DescribeRouter`, `build_describe_table`, `production_describe_fetcher` and
  the three consts become `pub(crate)` (`tests.rs:2375,2496,2802,2884` and
  `impl Module` at `:582` reach them); root re-exports.
- (d) `[independent]` — the describe refresh loop is the block the split fleet
  depends on.

### Step A7 — `handle.rs`: the request pipeline

- (a) `handle` 1969, `dispatch_matched_op` 2010.
- (b) Last of Part A: it calls admit, reply, route and front, so every dependency
  already lives in its final file.
- (c) `handle` becomes `pub(crate)`. Root keeps the `Router`/`route` call site in
  `impl Module`/`FrontDoor::router` unchanged.
- (d) `[mechanical]`.

## Part B — `gateway/src/push_ws.rs` (1924 lines) — runnable now

Parent keeps: its `//!` docs, the `mod` lines, the re-exports, and
`#[cfg(test)] #[path = "push_ws_tests.rs"] mod tests;` (1922-1924), whose
`#[path]` stays valid because the attribute is relative to `src/`.

**Measured constraint for every B step.** `push_ws_tests.rs` (3584 lines) starts with
`use super::*` and may not be edited (File Size And Cohesion), so whatever a child file
takes must stay visible in `push_ws.rs` — a plain `use`, a `pub(crate) use` or a `pub use`,
but a binding, not nothing. Counted at `5af61fca`, the test file references:
`Slot` 125, `PushLimits` 68, `Bound` 59, `Inbound` 58, `serve` 39, `CloseCode` 38,
`deliver_batch` 27, `Presence` 25, `Reply` 24, `Outbound` 20, `PushHub` 15, `handshake` 13,
`upgrade` 10, `ConnQueue` 7, `close_for` 6, `STALE` 6, `Credentials` 6, `Drops` 5,
`DROPS` 5, `ORIGIN_IDLE_EVICT` 5, `AcceptError` 5, `run` 5, `result_frame` 3, `client_ip` 3,
`enqueue_ack` 3, `write` 3, `LocalSink` 1, `DELIVER_METHOD` 2, `deliver_registration` 1,
`ClientFrame` 1, `InvokeFrame` 1, `Origin` 1, `HubState` 1, `OVERSIZE` 1. The compiler and
the 219-test suite are what prove it; a step that cannot make a name reachable without
editing the test file stops and reports.

That list is a **lower bound, not a checklist**: it was counted before any B step ran, and it
omits the 24 names B1 relocated, which the test file also names —
`MAX_VERBS_PER_INTERVAL` 7, `MAX_HUBS_PER_CONN` 4, `PRESENCE_TOPIC` 4, `PUSH_STOP_GRACE` 2,
`MAX_GROUPS_PER_CONN` 2, `MAX_PAYLOAD_BYTES` 2, and the 18 env-name consts at two to ten
references each (`LIVENESS_MS` 10, `REVERIFY_MS` 6, `PRESENCE` 6, …). Trust each step's gate,
not this list.

### Progress — Part B

- B1 (`push_ws/limits.rs`) — `3f457b29`. `push_ws.rs` 1924 → 1642; `limits.rs` 311.
  `review-b1`: **PASS**, no blocking or should-fix finding. Two facts it established that no
  later step may assume away:
  - the 18 env-name consts were `pub const` and are now `pub(crate)` in the child with a
    `#[cfg(test)]` binding in the parent, so `crate::push_ws::MAX_CONNECTIONS` and its siblings
    no longer resolve in a non-test build. Nothing consumes them (crate or workspace), and
    `review-b1` adjudicated it as deviation pattern 2;
  - the six names the parent imports for its own use (`PUSH_STOP_GRACE`,
    `MAX_GROUPS_PER_CONN`, `MAX_HUBS_PER_CONN`, `MAX_VERBS_PER_INTERVAL`, `PRESENCE_TOPIC`,
    `MAX_PAYLOAD_BYTES`) were **private `const`s, never `pub`** — so they never had a
    `crate::push_ws::…` path to preserve, and re-exporting them `pub(crate)` would manufacture
    paths instead of keeping them. My step brief said otherwise; the review was right.
- B2 (`push_ws/frame.rs`) — `63f21a4e`. `push_ws.rs` 1642 → 1404; `frame.rs` 265.
  `review-b2`: **PASS**. It corrected a second premise of mine: `push_ws_tests.rs` names
  `InvokeFrame` only in a doc comment, so binding it in the parent is a hard
  `unused_imports` failure in both builds; the type stays reachable as `frame::InvokeFrame`
  from the module subtree, which is the same scope it had as a private parent item.
- B3 (`push_ws/queue.rs`) — `9812c86b`. `push_ws.rs` 1404 → 1160; `queue.rs` 268.
  `review-b3`: **PASS**. The three drop statics (`DROPS`, `OVERSIZE`, `STALE`) each have
  exactly one definition, moved as one unit with `Drops` and its impl, keep `Drops::new()` as
  the initializer and carry no attribute, so process-global accumulation is unchanged and the
  test that asserts an increase rather than an exact delta still holds.
  Note for anyone reading history: the author amended its own B3 commit before reporting, so
  `ec90853d` (parent `63f21a4e`, same subject) is **dangling and must not be cited**; the live
  commit is `9812c86b`, and the only delta is a `use` list joined to 100 columns plus an
  alphabetical reorder.
- Aggregate review finding so far, worth carrying into B5/B6: the `push_ws_tests.rs`
  reference counts in the Part B preamble are a case-insensitive word count, so they
  overstate code references (`DROPS`, `OVERSIZE`, `Drops`, `QueueState`, `InboundBucket` are
  all **0** in the test file as identifiers). Bind a name in the parent only when something
  actually names it; the compiler is the authority.
- B4 (`push_ws/hub.rs`) — `d277da5a`. `push_ws.rs` 1160 → 691; `hub.rs` 514.
  `review-b4`: **PASS**. It reconstructed the 488-line moved body from the parent blob and
  found exactly 33 differing positions — 29 prefix-only visibility markers and 4 doc-link
  targets — with **zero** diffs anywhere inside `impl Drop for Slot`, so the slot-release and
  offline-announce path is provably byte-identical. `Origin` + `ORIGIN_IDLE_EVICT` travelled
  together, and `PushHub` is `pub(crate) use`, which is what keeps the four doc links in
  `limits.rs`/`queue.rs` resolving.
- B5 (`push_ws/backplane.rs`) — `6b4b98a3`. `push_ws.rs` 691 → 634; `backplane.rs` 90.
  `review-b5`: **PASS**. It confirmed the `LocalSink`/`deliver_registration` bodies and the
  `edge::EdgeReg` registration are byte-identical and the at-most-one-sink contract is
  untouched, and it caught the `deliver_batch` premise error now corrected in B5(c) above.
- B6 (`push_ws/conn.rs`) — `206e4b82`. `push_ws.rs` 634 → **189**; `conn.rs` 513.
  It moved the last of the parent's code, so the pump's ordering
  (`upgrade → handshake → front.admit → hub.bind → announce → serve`, plus the
  re-verification tick) is now the whole of `conn.rs`. Two of my counts were wrong again:
  `run`, `serve` and `write` are **unbound** in the parent because the test file's 39 `serve`
  hits are its own helper function, not the module's; and one combined
  `pub(crate) use conn::{upgrade, handshake, Inbound}` measurably failed because `handshake`
  and `Inbound` have no non-test reader, so they split into `#[cfg(doc)]` (the `hub.rs:89`
  link) and `#[cfg(any(test, doc))]`.
  `review-b6`: **PASS** on substance — it rebuilt 456 canonical lines and compared them
  position-by-position with **0 mismatches**, so no `?`, `await`, `spawn`, early return or
  statement order changed anywhere in the pump. One SHOULD-FIX: `serve` carried a
  `pub(crate)` that no caller outside `conn.rs` needed — its only caller is `conn::run` in
  the same file, and the parent's own comment already asserted it was private — fixed in
  `5f0404d1`. Four inaccuracies in that commit's message are recorded here instead of
  rewritten: `conn.rs` is **513** lines not 509; `Inbound` has **three** code references in
  the test file, not six; the 39 `serve` hits are the test's own helper, so the decision to
  leave it unbound was right while my stated reason was wrong; and one `//!` paragraph
  re-wrapped when a doc link grew.
  One review suggestion was **not** applied: narrowing `handshake` to `pub(super)`. The
  parent's `#[cfg(doc)] pub(crate) use conn::handshake;` cannot legally re-export an item
  narrower than itself (E0364), so that marker is structural, not slack.
  The crate now carries exactly one bare `#[cfg(doc)]` import (`push_ws.rs:180`). It is
  pattern 4 in its narrow case — the linking file `hub.rs` was outside B6's write scope — but
  `check` and `clippy` never compile that line, so only the doc gate validates it. A future
  step that may edit `hub.rs` should retarget that link and delete the gate.

**Part B is complete.** `push_ws.rs` went 1924 → 189 lines and is now a façade: `//!` docs,
the import block, six `mod` lines, the re-export block and the test-module declaration.
Output files, all under the cap: `limits` 311, `frame` 265, `queue` 268, `hub` 514,
`backplane` 90, `conn` 513. The whole `modules/gateway/src` tree now has exactly **two** files
over 1000 lines — `tests.rs` (3625) and `push_ws_tests.rs` (3584) — both deferred to the
test-file plan in Leftovers 1. The suite held at **219 tests** on every step.

### Step B1 — `push_ws/limits.rs`: `PushLimits`, env names and caps

- (a) `PUSH_STOP_GRACE` 62, `PushLimits` 73, `impl Default` 128,
  `impl PushLimits` 153, the env-name consts 283-301, the caps 307-349.
- (b) First: `PushLimits` is re-exported from `lib.rs:107` and constructed by
  both `cmd/*` mains, so the parent's `pub use limits::PushLimits;` must exist
  before anything else moves.
- (c) Parent gains `pub use limits::{PushLimits, MAX_GROUP_NAME_BYTES,
  MAX_INVOKE_METHOD_BYTES, …};` — the last two are re-published by
  `conformance.rs:16` and read at `tools/conformance/src/policy.rs:1640,1651`.
- (d) `[mechanical]`.

### Step B2 — `push_ws/frame.rs`: the wire protocol

- (a) `ClientFrame` 357, `Kind` 381, `InvokeFrame` 390, `Presence` 399,
  `ServerFrame` 407, `CloseCode` 433, `impl CloseCode` 467, `close_for` 539,
  `parse_hello` 1562, `parse_invoke` 1848, `result_frame` 1856,
  `is_frame_too_large` 1701.
- (b) Leaf: frames are built and read by the queue, the hub and the connection
  pump; nothing in this file calls back into them.
- (c) All become `pub(crate)`; parent re-exports. `CloseCode`/`close_for` stay
  together — a denial's close code is one mechanism.
- (d) `[mechanical]`.

### Step B3 — `push_ws/queue.rs`: lanes, depth and drop accounting

- (a) `Outbound` 567, `Reply` 577, `ConnQueue` 592, `impl ConnQueue` 608,
  `QueueState` 598, `impl QueueState` 728, `DROPS`/`OVERSIZE`/`STALE` 749-751,
  `Drops` 755, `impl Drops` 760, `InboundBucket` 1709, `impl InboundBucket` 1716.
- (b) After B2: a lane carries `Outbound`/`Reply`.
- (c) The three statics move as one unit with `Drops` and are **never
  duplicated**: `push_ws_tests.rs:1575` asserts `STALE` as process-global.
- (d) `[mechanical]`.

### Step B4 — `push_ws/hub.rs`: the fan-out registry

- (a) `hub_of` 553, `PushHub` 792, `Origin` 806, `ORIGIN_IDLE_EVICT` 814,
  `HubState` 816, `impl HubState` 835, `Conn` 871, `Bound` 883, `AcceptError` 892,
  `impl PushHub` 898-1173, `Slot` 1179, `impl Drop for Slot` 1186,
  `impl PushHub` 1319-1352.
- (b) After B3 (a hub owns lanes). It precedes B5/B6, which register sinks and
  bind connections.
- (c) `PushHub`, `AcceptError`, `Slot` and the impl-private methods the tests
  call become `pub(crate)`. **Both `impl PushHub` blocks stay in this file** —
  they are one registry, and the second is the backplane accessor, not a second
  concern. **The parent must re-export `PushHub` with `pub(crate) use hub::PushHub;`,
  not a plain private `use`**: `limits.rs` carries two doc links to
  `crate::push_ws::PushHub::…` (`shutdown`, `announce`) in a file this step may not
  edit, and a private binding would turn them into broken/private links under
  `-D rustdoc::broken_intra_doc_links`.
- (d) `[independent]` — fan-out bookkeeping and origin ordering are the
  cross-process risk surface.

### Step B5 — `push_ws/backplane.rs`: sink and cross-process delivery

- (a) `LocalSink` 1245, `impl LocalSink` 1249, `impl push::Sink for LocalSink`
  1255, `DELIVER_METHOD` 1278, `deliver_registration` 1285, `deliver_batch` 1301.
- (b) After B4: both entry points take the hub.
- (c) `LocalSink` and `deliver_registration` are already `pub(crate)`; `deliver_batch` is
  **private** — this text previously claimed otherwise and B5 disproved it from the blob.
  The parent re-exports the first two with `pub(crate) use`, because `lib.rs:442` and
  `lib.rs:451` name them from outside the module. `deliver_batch` has no production caller
  once the move is done (its only caller moved with it); its readers are `push_ws_tests.rs`
  and `hub.rs:52`'s doc link, and `hub.rs` is outside this step's write scope, so it takes
  `#[cfg(any(test, doc))]` (pattern 4). The strict parity form would be
  `pub(super) fn deliver_batch` plus a *private* gated binding; B5 shipped the `pub(crate)`
  form, which re-opens a crate path the item never had. Nothing consumes either form, so it
  is recorded rather than re-cut.
- (d) `[mechanical]`.

### Step B6 — `push_ws/conn.rs`: one connection's life

- (a) `upgrade` 1363, `client_ip` 1411, `run` 1425, `enqueue_ack` 1493,
  `Credentials` 1500, `handshake` 1509, `serve` 1580, `Inbound` 1741,
  `impl Inbound` 1754, `on_client_frame` 1877, `write_close` 1900, `write` 1915.
- (b) Last of Part B: the pump calls every file above it.
- (c) `upgrade`, `client_ip`, `deliver_batch`'s callers in the pump and the
  `Inbound` impl become `pub(crate)`. `impl Module`/`FrontDoor::router`'s
  `push_ws::upgrade` call (`lib.rs:851`) is unchanged.
- (d) `[independent]` — handshake → admit → bind → serve ordering.

## Part C — `accounts/src/lib.rs` (2440 lines) — **blocked on tokio-postgres Step 21**

Anchors below are `5af61fca`; Step 21 rewrites `lib.rs`'s OIDC/device/oauth ops,
`PruneHandler` (1880-1912) and the remaining ops, so **re-derive before C1**.

Root keeps: crate docs (1-42), the 18 `mod` lines (43-60), `pub use` (62),
`Service` (574), `Accounts` (1929), `impl Default` (1938), `impl Accounts`
(1944-2260), `impl Module` (2263-2401), `PRUNE_SUB`/`PRUNE_SCHEDULE_NAME`/
`FiredName`/`PruneHandler` (1848-1919), `login_ip_limiter` (2405),
`argon2_params_for_parity_test` (2412), `env_bool`/`truthy` (2418-2427) and the
three `#[cfg(test)] mod` pairs (2435-2440).

### Step C1 — `caps.rs`: input policy

- (a) `MAX_EMAIL_BYTES` 83-89 … `delete_ticket_within_cap` 170,
  `DECOY_CANDIDATE` 174-176 (cluster L1, 83-176).
- (b) First: six child modules and `admin.rs` import these by `crate::`.
- (c) Root keeps `pub(crate) use caps::{…};` for every name in the scout's Q2b
  list (`opaque_token_within_cap`, `client_id_within_cap`, `normalize_email`,
  `email_within_cap`, `display_name_within_cap`, `PasswordRefusal`,
  `PasswordReset`, `MAX_EMAIL_BYTES`, `MAX_PROVIDER_NAME_BYTES`,
  `MAX_DELETE_TICKET_BYTES`).
- (d) `[mechanical]`.

### Step C2 — `schema.rs`: schema, DDL and migrate preflight

- (a) `SIGNING_KEYS_SCHEMA` 180, `SCHEMA_DDL` 185-367, `OAUTH_STATES_DDL` 380-402,
  `refuse_stale_oauth_states` 407, `refuse_unfamilied_tokens` 430,
  `CLIENT_COLUMNS` 454, `refuse_stale_clients` 459, `refuse_stale_codes` 483.
- (b) After C1 (`SCHEMA_DDL` embeds the cap-derived shapes) and before C4, whose
  `migrate_with` consumes it.
- (c) The four `refuse_*` and `CLIENT_COLUMNS` become `pub(crate)`
  (`tests/oauth_flow.rs:81`, `tests/authorize.rs:554`,
  `tests/client_grants.rs:292-351` reach them). Each `LazyLock` keeps exactly
  one definition — a duplicate would run two divergent DDL sets.
- (d) `[independent]` — the migrate ordering (`refuse_stale_codes` before
  `Ddl::new(...)`) is a correctness invariant.

### Step C3 — `values.rs`: error mapping and the small value types

- (a) `invalid_client` 505, `internal` 510, `stamp_refused` 517, `MintedVia` 527,
  `RefreshPresenter` 536, `VerifiedPassword` 545, `delete_store_error` 554,
  `TICKET_NOT_FOUND` 564.
- (b) Leaf; precedes C4-C6, which construct them.
- (c) `internal`, `RefreshPresenter`, `MintedVia` become `pub(crate)`
  (`web/token.rs:32`, `conformance.rs:19`, `admin_tests.rs:1136`).
- (d) `[mechanical]`.

### Step C4 — `session.rs`: issue, mint, sign, rotate

- (a) From `impl Service` (601-1532): `resolve_provider` 605,
  `issue_session_tx` 635, `mint_session_tx` 669, `sign_access` 705,
  `issue_password_session` 720, `issue_password_browser_session` 749,
  `hash_on_permit` 856, `complete_rotation_tx` 1223, `refresh_allowed_tx` 1245,
  `refresh_as` 1276, `issue_access_in_family_tx` 1368.
- (b) First half of the `impl Service` split: the mint funnel is what every
  credential path calls, so it lands before its callers move.
- (c) A second `impl Service` block in `session.rs`; the type stays in `lib.rs`,
  so private fields are still reachable. Each moved method that C5/C6 call
  (`issue_session_tx`, `mint_session_tx`, `sign_access`, `hash_on_permit`,
  `refresh_allowed_tx`, `refresh_as`) becomes `pub(crate)`.
- (d) `[independent]` — the credential funnel; an ordering slip here is the exact
  failure the core plan warned about.

### Step C5 — `credentials.rs`: password, register, external login, linking

- (a) `verify_password` 795, `insert_password_player_tx` 872,
  `create_password_account` 900, `reset_password` 928, `register_hashed` 946,
  `external_login` 987, `external_browser_login` 1025, `external_player_tx` 1046,
  `verify_credential` 1090, `link_identity` 1138, `emit_promoted_tx` 1191,
  `emit_registered_tx` 1494.
- (b) After C4.
- (c) A third `impl Service` block; visibility widened only where C6 or the
  capability impls call in.
- (d) `[independent]`.

### Step C6 — `account.rs`: the account and client lifecycle

- (a) `me_view` 1213, `delete_player_atomic` 1398, `delete_player_steps` 1449,
  `delete_client` 1516.
- (b) Last of the `impl Service` split.
- (c) A fourth `impl Service` block.
- (d) `[mechanical]`.

### Step C7 — `capabilities.rs`: the thin provider adapters

- (a) `impl accountsapi::Directory` 1535, `ClientDirectory` 1561,
  `ServiceTokens` 1576, `TokenVerifier` 1588, `TokenState` 1629.
- (b) After C4-C6: each body forwards to a method that must already exist at its
  final path.
- (c) One file, five impls; each keeps its own `#[async_trait]`.
- (d) `[mechanical]`.

### Step C8 — `auth_ops.rs`: the op surface

- (a) `impl accountsapi::Auth for Service` 1637-1846 (register, login,
  login_federated, create_guest, refresh, me, link, begin_delete, delete_account).
- (b) Last: it is the widest body and calls into every file above.
- (c) Its own file, separate from C7, because 210 lines of op bodies is a
  different concern from five five-line adapters.
- (d) `[independent]`.

## Part D — `accounts/src/admin.rs` (1720 lines) — **blocked on tokio-postgres Step 21**

Step 21(e)(f) rewrites `admin.rs` 1-860 and 861-1720 in full, so **re-derive
before D1**. Parent keeps `//!`, `mod` lines, re-exports and
`#[cfg(test)] #[path = "admin_tests.rs"] mod tests;` (1718-1720).

### Step D1 — `admin/vocabulary.rs`: panel, action, field and filter ids

- (a) The 51 consts at 42-120 (`MODULE`...`MAX_CURSOR_MICROS`; `UUID_BYTES` is 115).
- (b) First: `manifest()`, `conformance.rs:15` and `admin_tests.rs:15-22` all
  name them.
- (c) `pub(crate) use vocabulary::{…};` in `admin.rs` for every const the tests
  glob-import. `UUID_BYTES` (115) stays `pub(crate)`: `conformance.rs:430`
  republishes it as `UUID_SHAPE_BYTES`, read by
  `tools/conformance/src/policy.rs:662,671`.
- (d) `[mechanical]`.

### Step D2 — `admin/widgets.rs`: shared form/cell primitives

- (a) `internal` 132, `is_uuid` 136, `bound_player` 147, `done` 155,
  `field_error` 159, `picked` 165, `password_reveal` 177, `form_field` 185,
  `create_form` 200, `optional_field` 315, `lifetime` 325,
  `parse_device_code_ttl` 330, `device_code_ttl_help` 342,
  `device_code_ttl_form` 351.
- (b) After D1; precedes every panel body that builds on them.
- (c) `pub(super)` for each: `admin_tests.rs` is a descendant of `admin`, so
  `pub(super)` suffices for the glob-imported ones.
- (d) `[mechanical]`.

### Step D3 — `admin/clients.rs` + `admin/signing.rs`: the two OIDC panels

- (a) `bound_client` 293, `no_client` 303, `grants_kind` 307, `scopes_kind` 311,
  `create_client_form` 376, `delete_client_spec` 454, `list_cell` 468,
  `oidc_client_row` 474, `clients_body` 497 → `clients.rs`; `signing_keys_body`
  527, `NO_SIGNING_KEYS` 569 → `signing.rs`.
- (b) After D2.
- (c) `clients_body`, `signing_keys_body` and `NO_SIGNING_KEYS` stay
  `pub(crate)`: the panel impl calls them and `admin_tests.rs:1793,1810` does
  too.
- (d) `[mechanical]` — two small files, one concern each.

### Step D4 — `admin/reads.rs`: paging, formatting and table primitives

- (a) `cursor_of` 219, `parse_cursor` 224, `expires_in` 238, `mask` 248,
  `thousands` 258, `fake_ip` 272, `text` 278, `player_ref` 571, `players_page`
  578, `providers_cell` 587, `last_seen` 598, `column` 602, `enum_filter` 614,
  `detail_table` 623, `contribution` 641, `tab` 662.
- (b) After D2; precedes the manifest and the panel impl.
- (c) `mask`, `thousands`, `fake_ip`, `PAGE_SIZE`,
  `SESSIONS_SHOWN`, `MAX_NEEDLE_BYTES` are called *directly* by
  `admin_tests.rs:15-22` today as private items; as `pub(super)` they keep
  resolving. This is the one step whose visibility list is worth checking line
  by line.
- (d) `[independent]` — the scout flagged this zone as the most mixed in the
  file (paging + formatting + table DSL interleaved); a careless grouping here
  would merge two concerns.

### Step D5 — `admin/manifest.rs`: the panel manifest and confirm specs

- (a) `not_implemented` 674, `revoke_all_spec` 703, `rotate_signing_key_spec`
  717, `span` 737, `reset_password_spec` 746, `implemented` 762, `manifest`
  778-996.
- (b) After D3/D4: `manifest()` calls nearly every builder above.
- (c) `manifest` and `span` become `pub(crate)`; `admin_tests.rs:374,1772` call
  `super::manifest()` and `:427-431` `super::span()`.
- (d) `[mechanical]`.

### Step D6 — `admin/panels.rs` + `admin/unlock.rs`: read/invoke side and rows

- (a) `player_id` 999, `impl AccountsAdmin` 1006-1539 → `panels.rs`;
  `player_row` 1541, `last_used` 1562, `identity_row` 1566, `session_row` 1581,
  `session_rows` 1596-1608, `browser_row` 1610, `impl Provider for
  AccountsAdmin` 1628-1716 → `unlock.rs`.
- (b) Last: it consumes every file above.
- (c) The two `impl AccountsAdmin` blocks (126-130 constructor, 1006-1539 body)
  may both live in `panels.rs`; the constructor stays wherever the type is. Each
  method the tests call by name becomes `pub(super)`.
- (d) `[independent]` — 530 lines of read/invoke side; the largest single move in
  this Part.

## Part E — `accounts/src/store.rs` (1689 lines) — **blocked on tokio-postgres Step 21**

Step 21(a)(b) rewrites `store.rs` 1-845 and 846-1689 in full, so **re-derive
before E1**. The three `macro_rules!` (384, 397, 423) and the
`const _: () = assert!` (389) **stay in `store.rs` above the `mod` lines**.

Parent `store.rs` also keeps `PRUNED_FAMILY_CHILDREN` (377), `EXPIRED_CHILD` (380),
`STALE_FAMILY` (410), `REVOCATION_LIFETIME_SECS` (443), `Revocation` (449) and the
`Store` type (455). `STALE_FAMILY` is a `concat!` over `access_verifies!`, so it is
macro-order-bound exactly like the three macros; the other four are the prune and
revocation vocabulary its consumers interpolate. All six stay reachable from the
child files with no widening, because a child module sees the parent's private
items.

### Step E1 — `store/policy.rs`: TTLs and the TTL helper

- (a) `ACCESS_TTL_MINUTES` 13, `REFRESH_TTL_DAYS` 17, `REFRESH_GRACE_SECONDS` 24,
  `DELETE_TICKET_TTL_MINUTES` 29, `access_expires_in_secs` 34.
- (b) First: every later file and `crate::store::REFRESH_TTL_DAYS` in tests
  reads these.
- (c) `store.rs` (the parent) gains `pub(crate) use policy::{…};` so
  `crate::store::REFRESH_TTL_DAYS` still resolves.
- (d) `[mechanical]`.

### Step E2 — `store/errors.rs`: row models and error taxonomy

- (a) `Player` 41, `StoreError` 49, `is_unique_violation` 62,
  `is_foreign_key_violation` 68, `is_invalid_uuid` 75.
- (b) Leaf; `lib.rs:555` calls `is_invalid_uuid`.
- (c) `pub(crate)` for each; parent re-exports.
- (d) `[mechanical]`.

### Step E3 — `store/primitives.rs`: handles, tokens and lock keys

- (a) `HANDLE_MINT_ATTEMPTS` 87, `new_discriminator` 90, `is_canonical_uuid` 99,
  `split_handle` 110, `SUMMARY_SELECT` 122, `MintRow` 128, `MintedAccess` 133,
  `render_handle` 143, `rfc3339` 148, `summary_of` 152, `identity_lock_key` 164,
  `player_lock_key` 184, `LinkOutcome` 198, `new_token` 207.
- (b) After E2; `impl Store` interpolates `SUMMARY_SELECT`, so the constant must
  be in place before the impl splits.
- (c) `SUMMARY_SELECT` and `rfc3339` become `pub(super)` (the `impl Store` files
  are siblings under `store/`), the rest `pub(crate)`.
- (d) `[independent]` — the SQL projection constants are interpolated by string,
  so a mis-move is a runtime bug, not a compile error.

### Step E4 — `store/refresh.rs`: rotation verdicts

- (a) `RefreshRow` 217, `RefreshVerdict` 230, `classify_presentation` 255.
- (b) After E3 (it classifies a presentation against a minted row).
- (c) `pub(crate)`; `lib.rs`'s `refresh_as`/`complete_rotation_tx` call it.
- (d) `[mechanical]`.

### Step E5 — `store/reads.rs`: the admin read models

- (a) `PlayerListRow` 285, `PlayerListColumns` 302, `MeColumns` 306,
  `PLAYER_LIST_SELECT` 312, `player_list_row` 321, `PlayerListing` 340,
  `IdentityRow` 352, `FamilyRow` 363.
- (b) After E3: `PLAYER_LIST_SELECT` shares the projection style.
- (c) `PlayerListRow`, `FamilyRow`, `IdentityRow` are imported by `admin.rs:35`
  and `admin_tests.rs:24`; keep them `pub(crate)` and re-export from the parent.
- (d) `[mechanical]`.

### Step E6 — `store/sql.rs`: the first half of `impl Store`

- (a) From `impl Store` 459-1689: registration and handles (464-550), delete ticket
  and receipt (551-716), identity and linking (717-925).
- (b) First half of the biggest move in the plan. Split at a function boundary;
  `store.rs` stays the parent module and `store/sql.rs` holds an `impl Store` block, with
  the type, the macros and the prune vocabulary staying in the parent.
- (c) The methods the other half calls become `pub(super)`. the parent's macros are
  consumed here, which is why they stayed in the parent above the `mod` lines.
- (d) `[independent]` — 51 `fn` lines of SQL at `HEAD` (a recount is part of re-deriving); the hand-off point is a function
  boundary, not a call-count target.

### Step E7 — `store/tokens.rs`: the second half of `impl Store`

- (a) Token families and rotation (926-1150), revocation and prune (1151-1452),
  read queries (1453-1689).
- (b) After E6, by construction.
- (c) Same visibility rule; the two `impl Store` blocks must not both define a
  helper.
- (d) `[independent]`.

## Part F — `lore/src/admin.rs` (2336) + `admin_reads.rs` (775) — **blocked on tokio-postgres Step 18**

Step 18(a)(b) rewrites `admin.rs` 1-1170 and 1171-2336; its (c) is
"`event_log.rs`, `prune.rs`, the rest and the tests", which covers
`admin_reads.rs`'s SQL. **Re-derive before F1.**

### Step F1 — `admin_reads/repos.rs` + `admin_reads/branches.rs`

- (a) From `admin_reads.rs`: `Tiles` 20, `tiles` 34, `granted_count` 69,
  `LockFilter` 74, `After` 82, `RepoRow` 91, `RepoQuery` 107, `repositories` 119,
  `RepoDetail` 179, `repository` 193, `search` 390, `RepoHit` 381, `names` 418,
  `contains_pattern` 762, `repository_id` 758 → `repos.rs`; `branch_count` 228,
  `BranchAfter` 236, `BranchRow` 243, `BranchQuery` 258, `pushed_topic` 270,
  `created_topic` 275, `PUSHED_TOPIC` 282, `CREATED_TOPIC` 283,
  `BRANCH_DATED_INDEX_DDL` 287, `BRANCHES_SQL` 296, `branches` 319,
  `branch_names` 347, `selected_branch` 355, `branch_ids` 372 → `branches.rs`.
- (b) First: `lib.rs:221` reads `admin_reads::BRANCH_DATED_INDEX_DDL` in
  `migrate`, and `admin.rs` imports all of these.
- (c) Parent `admin_reads.rs` gains `pub(crate) use ...`; the two `#[cfg(test)]` consts need a `#[cfg(test)]` re-export, because an ungated `use` of a test-gated item does not resolve. The two `macro_rules!`
  (268, 275) and the two `#[cfg(test)]` consts (281, 283) **stay together in
  `branches.rs` in that order**, because a `macro_rules!` is visible only after
  its definition and the consts expand them.
- (d) `[mechanical]`.

### Step F2 — `admin_reads/locks.rs`, `admin_reads/events.rs`, `admin_reads/search.rs`

- (a) `LockScope` 430, `LockAfter` 441, `LockRow` 451, `LOCK_COLUMNS` 469,
  `LOCK_FROM` 473, `scope_sql` 477, `lock_row` 485, `locks` 500, `lock_count` 539,
  `lock` 554, `locks_by_key` 574, `granted_names` 596 → `locks.rs`; `EventKind`
  604, `impl EventKind` 614, `EventBefore` 627, `EventRow` 635, `events` 659,
  `EventCounts` 723, `event_counts` 733 →
  `events.rs`; `contains_pattern`/`repository_id` already moved in F1. `STALE` (12) and `GRANTED_EVENT` (16) feed `tiles` (repos), the locks queries and the event queries, so both stay in the parent `admin_reads.rs` per the two-concern rule.
- (b) After F1 (shared helpers).
- (c) `pub(crate)` throughout; parent re-exports.
- (d) `[mechanical]`.

### Step F3 — `admin/vocabulary.rs`: ids, copy and limits

- (a) The 91 consts at 56-204 (`MODULE`…`NONE`), the `const _` assert at 160,
  `UNLOCK_BUDGET` 157-159, `UNLOCK_CONCURRENCY` 161.
- (b) First of Part F's `admin` work: `admin_tests.rs` glob-imports most of them.
- (c) `pub(super)` for every const the tests name; `const _: () = assert!(…)`
  travels with `UNLOCK_BUDGET`.
- (d) `[mechanical]`.

### Step F4 — `admin/manifest.rs`: pages, contributions and specs

- (a) `manifest` 1128, `page` 1231, `contribution` 1256,
  `repository_contributions` 1270, `lock_action` 1337, `edit_overrides` 1360,
  `event_actions` 1381, `events_link` 1421, `overrides_link` 1430,
  `create_form` 1439, `unlock_spec` 2189, `bulk_unlock_spec` 2207,
  `unlock_confirm` 2237.
- (b) After F3.
- (c) `manifest` and `create_form` become `pub(super)`.
- (d) `[mechanical]`.

### Step F5 — `admin/repos.rs`: repos and branches panels

- (a) `repo_ref` 913, `last_push_fact` 935, `clone_fact` 944,
  `registered_by_fact` 952, `search_hit` 1119, `cell` 1472, `column` 1485,
  `tile` 1497, `tiles_body` 1510, `cursor_of` 1536, `parse_cursor` 1543,
  `repo_row` 1563, `repos_body` 1600, `branch_cursor_of` 956,
  `parse_branch_cursor` 961, `branch_row` 973, `branches_body` 1000,
  `protection_body` 1040, `protection_input` 1096, `holder_cell` 917,
  `principal` 925.
- (b) After F4: the manifest names these bodies.
- (c) `pub(super)` for the ones `admin_tests.rs` names (`repo_ref`, `cursor_of`,
  `parse_cursor`, `repos_body`, `tiles_body`, `branches_body`,
  `branch_cursor_of`, `parse_branch_cursor`, `clone_fact`).
- (d) `[mechanical]`.

### Step F6 — `admin/locks.rs` + `admin/access.rs`

- (a) `lock_item` 1643, `parse_lock_item` 1648, `lock_cursor_of` 1657,
  `parse_lock_cursor` 2003, `file_cell` 2018, `held_cell` 2026,
  `branch_cell` 2035, `lock_table_row` 2042, `locks_body` 2060 → `locks.rs`;
  `AccessRow` 2105, `access_key` 2112, `access_entry` 2121,
  `access_cursor_of` 2125, `parse_access_cursor` 2131, `access_row` 2138,
  `access_body` 2168 → `access.rs`.
- (b) After F5 (shared cell/column helpers).
- (c) `pub(super)` for the nine the tests name.
- (d) `[mechanical]`.

### Step F7 — `admin/events.rs` + `admin/server.rs`

- (a) `event_kind` 1663, `event_cursor_of` 1673, `MAX_EVENT_CURSOR_MICROS` 1678,
  `parse_event_cursor` 1682, `events_body` 1697, `event_branch_cell` 1725,
  `short_hex` 1734, `event_entry` 1738, `counts_body` 1796, `hex_bytes` 1634 →
  `events.rs`; `Probe` 1811, `impl Probe` 1818, `authority` 1853, `or_none` 1857,
  `status_body` 1861, `health_body` 1912, `StreamRow` 1946, `stream_item` 1956,
  `streams_body` 1984 → `server.rs`.
- (b) After F5 (shared helpers). `server.rs` reads loreserver/streams, not lore
  tables — it is a separate concern from `events.rs` and from
  `admin_reads.rs`.
- (c) `pub(super)` for the consts and bodies the tests name.
- (d) `[mechanical]`.

### Step F8 — `admin/unlock.rs` + `admin/actions.rs`: force unlock and create

- (a) `LockKey` 767, `Selection` 770, `selection` 776, `lock_keys` 787,
  `unlock_within` 804, `UnlockResult` 843, `bulk_unlock_outcome` 857 →
  `unlock.rs`; `new_repository` 731, `field_error` 931, `db_error` 753,
  `repository_of` 757, `no_repository` 908 → `actions.rs`.
- (b) After F4-F7.
- (c) `unlock_within`, `UnlockResult`, `bulk_unlock_outcome` stay `pub(crate)`
  (`admin_tests.rs:19-21` and the panel impl call them).
- (d) `[independent]` — the fan-out unlock is the only path here with a budget
  and concurrency limit (`UNLOCK_BUDGET`, `UNLOCK_CONCURRENCY`), and the
  compile-time assert at 160 pins the two.

### Step F9 — `admin/dispatch.rs`: the invoke side and the provider impl

- (a) `LoreAdmin` 206, `impl LoreAdmin` 223-729 (every panel's invoke and its 23
  `admin_reads::` calls), `impl Provider for LoreAdmin` 2251-2336.
- (b) Last: it is the dispatch root and calls every file above.
- (c) `LoreAdmin` stays in `admin.rs` (the parent), so its seven private fields
  stay reachable from the child that holds the `impl`; the 23
  `admin_reads::` calls are retargeted to the parent's re-exports. This block is
  **one file**: splitting a 507-line `match` by arm would be a control-flow
  edit, which the invariants bar.
- (d) `[independent]`.

## Sequencing

**A1 → A7 → B1 → B6** now. Then the tokio-postgres sweep runs to completion. Then
**F1 → F9**, **C1 → C8**, **D1 → D6**, **E1 → E7**, each Part re-anchored against
the swept files before its first step. `accounts` and `lore` are independent of
each other once unblocked, so their Parts may run in either order or in parallel.

Parts C–F wait for the tokio-postgres sweep to **finish**, not merely for its
Steps 18 and 21. Its Phase C (Steps 23-24) cuts the delivery type and the handlers
in one commit, and Step 25 removes `Context::db`/`with_db*` workspace-wide, so
`accounts` and `lore` are re-touched after their own Steps 18/21. Interleaving the
split between Step 21 and Step 23 would put a whole-crate rewrite on either side
of it and buy nothing.

Within each Part the order is leaves → dependents → the dispatch root, as each
step's (b) line states. Parts touch disjoint files, so a Part C step and a Part F
step may not run concurrently with anything else that touches the same crate, but
`accounts` and `lore` Parts are independent of each other once unblocked.

Every step is independently revertible. A step that fails its gate is reverted,
not fixed forward.

## Dispatch lanes

- `[mechanical]`: A2, A3, A7, B1, B2, B3, B5, C1, C3, C6, C7, D1, D2, D3, D5,
  E1, E2, E4, E5, F1, F2, F3, F4, F5, F6, F7.
- `[independent]`: A1, A4, A5, A6, B4, B6, C2, C4, C5, C8, D4, D6, E3, E6, E7,
  F8, F9.

Every step's diff is reviewed by a fresh `core-reviewer` against the commit,
never inline. Gateway steps (A, B) get the second round `planning-dispatch`
allows for split/edge wiring; the rest get one.

## Leftovers for owner

1. **The eight module test files (18.1k lines) are a separate plan.** Candidates
   in descending size: `gateway/tests.rs` 3623, `gateway/push_ws_tests.rs` 3584,
   `accounts/tests.rs` 2406, `accounts/admin_tests.rs` 2285, `lore/tests/admin.rs`
   2227, `lore/tests.rs` 1935, `accounts/tests/tokens.rs` 1056,
   `accounts/tests/signing_keys.rs` 954. They must land after the production
   layout, because they name private items by `super::` and `crate::` path and
   every production step changes which module a name lives in. The
   `#[path]` law (fact 3) makes the split mechanical once the layout is final.
2. **54 further files are ≥ 900 lines outside these three modules.**
   `tools/splitproof/src/main.rs` (7632) is the largest in the repo and is named
   in the core plan's Leftovers; then `tools/conformance/src/policy.rs` (3013),
   `tools/archcheck/src/tests.rs` (2489), `tools/archcheck/src/main.rs` (2482),
   `modules/gateway`'s test files, `tools/admindiff/src/crawl_tests.rs` (2145),
   `weles/src/supervisor.rs` (1595), `modules/wallet/src/tests.rs` (2861), and
   the `modules/*/src/tests.rs` family. The technique is the same.
3. **`core`'s three remaining oversized files** are not in this plan and are not
   in the core split plan's table either: `core/admin/src/golden_tests/cases.rs`
   (1354), `core/asyncevents/src/worker_tests.rs` (1108),
   `core/admin/src/golden_tests/build.rs` (1001). The core plan is still
   executing; whether these join it or wait for a follow-up is an owner call.
4. **`impl FrontDoor` (A5), `impl LoreAdmin` (F9) and both `impl PushHub` blocks
   (B4) are deliberately not split.** Each is one concern with a shared private
   field set; splitting them would need field widening, which the invariants
   bar, and in F9's case would be a control-flow edit. If the owner wants those
   files smaller, that is a separate refactor with its own approval.
5. **Test-count baselines** are recorded by the first step of each Part and
   checked after every step in that Part. A count that moves is a test that
   stopped being compiled, not a test that was deleted.
