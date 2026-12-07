# Split the oversized `core` files by concern

Status: approved by the owner; executing (2026-12-06, revision 5). The gate is per step
and crate-scoped — compile, clippy, crate tests — plus the bless-diff on
`core/controlplane` steps. `verifyctl` is not part of this plan; the owner runs it after
the plan finishes.

Anchors: `e0d76b64`. Every line number below is a **physical** line (blank lines
counted) in that commit. The anchor is the item's **keyword line** (or its
`variants!` line); the block to move starts at the first attribute/doc line above
the anchor and ends at the item's closing brace. An item owns that attribute/doc
block — moving from the keyword line alone would strand a `#[derive]` or `#[cfg]`
in the old file.

## Context

Owner review, 2026-12-06:

> The foundation files are the review choke points. `core/app/src/lib.rs` (~91 KB) and
> `core/remote/src/lib.rs` (~95 KB, with a ~104 KB test file) are the highest-blast-radius
> files in the repo. They are well documented, but they are the hardest things to review
> and the easiest place for an agent to land a subtle ordering bug. Splitting by concern
> inside the crate would pay for itself in review quality.

Owner, 2026-12-06, on this plan: **all five production files plus the three big test
files**; helper sharing **per-crate modules only** (no new core crate).

Outcome:

| File | Lines | Becomes |
| --- | --- | --- |
| `core/app/src/lib.rs` | 1841 | `config.rs`, `tls.rs`, `http.rs`, `boot.rs`, `serve.rs` |
| `core/remote/src/lib.rs` | 1840 | `dialer.rs`, `peer.rs`, `describe.rs`, `boot.rs`, `instance.rs`, `pool.rs`, `stub.rs` |
| `core/controlplane/src/lib.rs` | 1660 | `view.rs`, `manifest.rs`, `form.rs`, `contract.rs` |
| `core/admin/src/routes.rs` | 1433 | `routes/{mod,views,replies,handlers,actions}.rs` |
| `core/admin/src/lib.rs` | 1106 | `password.rs` (extended), `identity.rs`, `session.rs`, `assets.rs`, `migrations.rs` |
| `core/admin/src/tests.rs` | 5160 (114 tests, 108 non-test items) | `tests/mod.rs` + `tests/support.rs` + 7 subject files |
| `core/remote/src/tests.rs` | 2547 (62 tests, 31 non-test items) | `tests/mod.rs` + `tests/support.rs` + 5 subject files |
| `core/app/src/tests.rs` | 2172 (60 tests, 25 non-test items) | `tests/mod.rs` + `tests/support.rs` + 6 subject files |

Each production root becomes a thin file: crate docs, `mod` declarations, one
`pub use`/`use` re-export block, and the items that must stay there. No file keeps
more than one concern.

Excluded:

- No new crate, no new public type, no renamed public item, no signature change.
- **No logic edits and no control-flow restructuring.** This plan relocates code.
  In particular `app::run` moves **verbatim**; splitting it into named phases is
  listed under **Leftovers** as a separate, separately-approved refactor.
- `coarse_now_secs` stays duplicated in `asyncevents` and `remote` (owner decision).
- `modules/`, `api/`, `tools/`, `ecanvas` and `core/edge/fuzz` are untouched.
- The three test files are re-grouped, not rewritten: no test is deleted, renamed
  or weakened, and no new test is added.

## Why the split is safe

These are facts checked at `e0d76b64`, not assumptions. Two were settled by
running a throwaway crate in the approved temp directory, so the technique is
proven before the first commit.

1. **`controlplane` is the only crate here with a public-API gate.**
   `tools/verifyctl/src/stages/public_api.rs:212` adds `core/controlplane`; the rest
   are `api/*`. `app`, `remote` and `admin` are not baselined, so their moves only
   need to compile and keep in-repo callers working.

2. **Private `mod` + `pub use` does not change the baseline, proven.**
   A scratch crate with `mod view; pub use view::{Cell, Tone};` was rendered by
   `cargo +nightly public-api` as `pub enum cp_api_probe::Tone` — the **public**
   path, not `cp_api_probe::view::Tone`. No `#[doc(inline)]` was needed. The real
   baseline is still re-checked every controlplane step.

3. **`ControlPlane` cannot move.** `#[rpc(prefix = "cp")]`
   (`core/controlplane/src/lib.rs:116`) makes `rpc-macro` emit
   `#vis mod control_plane_rpc` **as a sibling of the trait**
   (`tools/rpc-macro/src/lib.rs:232`) with `use super::*;` in its body
   (`tools/rpc-macro/src/lib.rs:243`). Moving the trait would move that module and
   change what `super` means. The trait stays in `lib.rs`; the data it mentions
   moves and stays root-reachable through `pub use`.

4. **`variants!` works from a child module, proven.** It is a crate-local
   `macro_rules!` (`core/controlplane/src/lib.rs:41`) whose expansion names
   `Variants`, `DeclaredEnum` and `DECLARED_ENUMS` unqualified. A scratch child
   module with `use crate::{DeclaredEnum, Variants, DECLARED_ENUMS};` compiled, and
   a `linkme` registry test found the entry it registered. So each moved file adds
   that one import line; the macro itself is unchanged and stays in `lib.rs` above
   the `mod` lines.

5. **The declared-enum golden scans the whole tree, so moving `variants!` is
   safe.** `core/admin/src/golden_tests/declared.rs:112-129` walks every `.rs` under
   `core/controlplane/src` recursively and only asserts that `lib.rs` is among them
   (`:181`). It requires each `pub enum` to sit inside a `variants! { drawn; |
   undrawn; .. }` block **in the same file**. Whole `variants!` blocks move intact,
   so this stays green. `#[cfg(test)] mod tests;` stays in `lib.rs` (in `view.rs`
   it would resolve to `view/tests.rs`).

6. **The split follows an existing shape.** `core/admin/src` already uses
   `engine/mod.rs`, `render/mod.rs`, `golden_tests/mod.rs` and
   `#[path] mod <x>_tests;`. The new files reuse that shape.

7. **The ordering proofs exist and do not change.** `app::run`'s phase order is
   covered by `finalization_panics_before_module_start_on_route_collision`,
   `durable_delivery_starts_only_after_invalidation_first_refresh`,
   `ordered_teardown_skips_module_stop_when_modules_never_started` and
   `ordered_teardown_stops_modules_after_a_successful_start`. `admin`'s **route
   behaviour** is covered by the route tests in `admin/tests.rs` that drive
   `crate::routes::router`; the golden suite covers the **render helpers** only
   (`golden_tests/mod.rs:7-9` says so, and `build.rs` calls only
   `routes::action_item`, `panel_tools`, `panel_form_save`, `slot`).

## Invariants every step obeys

- **Relocate, never restructure.** Body text moves verbatim. A step may add `mod`
  declarations, `use` headers, visibility markers, one `//!` module header naming the
  new file's concern, and a root re-export block, and nothing else. If a moved block
  needs a new parameter or local, the step is wrong.
- **A path that stops resolving is repaired minimally - and that is the FIFTH allowed
  change** (added after E1 shipped the first one; E2's `login_submit` hits it through
  `normalize_username` and `password_within_cap`). Two legal repairs, in order of preference:
  1. **Add the `use` header** so the body stays byte-verbatim. Do this whenever the import is
     natural - e.g. `use crate::render;` would have covered `role_name`'s
     `render::seen::record(&role)`.
  2. **Qualify the path in the body** only when an import would be a hack: when the referent is
     the very module being moved into (``password::verify_password``` becomes `verify_password`
     inside `password.rs`, so a self-`use` would exist only to keep tokens) or when the import
     would introduce a name used by exactly one moved line. Then the minimal qualifying prefix
     (`crate::`) is correct and the body line changes.
  Either way, name every such repair in the commit body - this is the one class a reviewer
  cannot infer from the diff alone.
- **Positional prose is repaired too.** A moved doc comment that says "below"/"above" about an
  item the move orphaned becomes false and no gate can see it (`cargo doc` resolves links, not
  prose). Delete the positional clause and record it in the commit body. E1's `normalize_username`
  doc lost its "(`login_submit`, below)" this way.
- **One module, one concern.** Each item lands in exactly one new file.
- **The root keeps every path a real reader uses.** Before the split, a name was
  reachable from the crate root (publicly, or as `crate::X` from a descendant). After the
  split, a name with a real reader anywhere is still reachable from the root at the same or
  crate-level visibility:
  - a `pub` item becomes `pub use <module>::X;`
  - an item only the crate/test files use becomes `pub(crate)` in its module and
    `use <module>::X;` at the root (today's private `use opsapi::{Caller, Error,
    RetryMode};` at `core/remote/src/lib.rs:56` already relies on descendants
    reaching a root-private `use` as `crate::X`)
  - an item a sibling module calls becomes `pub(super)` (or `pub(crate)`).
  A root path may be dropped only when the compiler confirms no reader needs it (`-D
  warnings` names an unused re-export), and only if the step records it in its commit body.
  Two shapes are allowed, and this list is the record of them - not a target to copy:
  - **path gone entirely**: the item is private in its new module and nothing outside it reads
    the name. B3 `probe_via_resolver`, `ProbeHandle`; C1 `HttpsTlsPair`,
    `DEFAULT_ACME_CACHE_DIR`; C2 `DEFAULT_EDGE_ADDR`, `DEFAULT_PLAYER_EDGE_ADDR`,
    `DEFAULT_EDGE_DRAIN_GRACE_MS`, `DEFAULT_HTTP_DRAIN_GRACE_MS`,
    `DEFAULT_MODULE_STOP_GRACE_MS`, `DEFAULT_HTTP_REQUEST_TIMEOUT_MS`,
    `DEFAULT_PIPE_CONNECT_TIMEOUT_MS`, `DEFAULT_PIPE_TX_WAIT_TIMEOUT_MS`,
    `DEFAULT_PIPE_LOCK_TIMEOUT_MS`, `DEFAULT_PIPE_STATEMENT_TIMEOUT_MS`, `env_rate`,
    `env_u32`; C3 `GRPC_UNAVAILABLE` (read only inside `http.rs`, so a root re-export would be
    a dead import); E1 `MAX_PASSWORD_BYTES` (read only inside `password.rs`).
  - **path now test-only**: a `#[cfg(test)]` re-export keeps the name for the test modules.
    E1 `MAX_USERNAME_BYTES`.
    B5 `Backing`; C2 `DEFAULT_DB_POOL_MAX`, `DEFAULT_DSN`, `DEFAULT_LISTEN_ADDR`,
    `MIN_DB_POOL_MAX`, `RateParseError`, `ResolvedRate`, `normalize_addr`, `parse_rate`,
    `resolve_pipe`, `resolve_pool_max`, `resolve_rate`.
  Nine steps in a row had their hand-written root list contradicted by the compiler (C2 alone
  by twelve names). Derive every step's block from `-D warnings`; never enumerate names here
  in place of applying the rule.
  The concrete `crate::X` call sites outside each root are:
  - `remote`: `coarse_now_secs` (`push_backplane_tests.rs:54`), `describe`,
    `InstanceFactory`, `Stub`, `Instance`, `InstanceCloser`, `InstanceHealth`, and
    `push_backplane.rs:29` imports `crate::{pool_refresh_loop, FanoutState,
    PeerListResolver, PeerSource, Pool}`.
  - `app`: `HttpsTls`, `resolve_https_tls`, `resolve_player_tls` (TLS tests).
  - `admin`: `AdminState`, `dashboard_subtitle`, `new_token`, `parse_role`,
    `password_within_cap`, `prune_expired_reveals`, `REVEAL_TTL`, `role_name`,
    `security_headers`, `username_within_cap`.
  - `controlplane`: none outside `lib.rs`.
- **Delete as you move.** The source range leaves the old file in the same commit.
- **Doc comments move with their item**, unchanged, including intra-doc links. A link
  that stops resolving is fixed by moving the item next to its referent, never by
  rewording — with one exception. When the referent lies in a *different* split file (a
  `manifest.rs` DTO, a `form.rs` cap), moving it there would break "one module, one
  concern", and importing it only for the doc link trips `unused_imports` under
  `-D warnings`. Such a link is qualified with `crate::` and nothing else in the prose
  changes. Precedents: `5e6fdce7` (A2, one link), `4bd5017c` (A4, four links),
  `22d2758b` (B2, thirteen).
- **A link to a trait-impl associated item needs a target, not a path.** `crate::` qualification
  provably fails when the link names an associated item of a *trait* impl
  (`Stub::register`, `EdgeDialer::dial`): rustdoc reports
  `unresolved link to crate::Stub::register`, and the module-path form
  `crate::dialer::EdgeDialer::dial` fails the same way (measured at B2), because the renderable
  path is the trait's. Keep the display text and give the link an explicit target at the
  trait method - `[Stub::register](lifecycle::Module::register)`,
  `[EdgeDialer::dial](crate::dialer::Dialer::dial)` - and the rendered output is unchanged. This
  is the only permitted form of link change besides the `crate::` qualification above.
- **An explicit target is fine for any referent no import can serve** - not only the trait case.
  A link may need one when the referent is an extern-crate type, a root item, or a sibling-module
  item the new file cannot import without tripping `unused_imports`. Precedents in order of
  appearance: `[healthy](crate::InstanceHealth::healthy)` (B4 - an inherent, non-trait method, so
  the pattern predates this wording), then C4b's `[PgPool](sqlx::PgPool)`,
  `[Context](lifecycle::Context)` and `[ordered_teardown](crate::boot::ordered_teardown)`. Prefer
  plain `crate::` qualification whenever it resolves *without changing the rendered text*; a target
  that keeps the display text is also acceptable (`[TlsFront](crate::TlsFront)` shipped that way).
  Name every one in the commit body.
- **`src/tests.rs` becomes `src/tests/mod.rs` in one commit.** Rust resolves `mod
  tests;` to either; both present is `E0761`. The rename commit also creates
  `tests/support.rs`; no intermediate commit has both `tests.rs` and `tests/mod.rs`.
- **A moved file stays in the same `src/` directory**, so `include_str!` paths
  (`admin/lib.rs:70-75`) and `CARGO_MANIFEST_DIR`-relative reads are unchanged.
- **One rollout at a time** (shared Postgres): check for a live `cargo`/`rustc` and
  an active `devctl` fleet before running anything, per `safe-verification`. A
  per-step `cargo test -p <crate>` is a rollout and takes the lock like any other.
- **One commit per step**, subject `<type>(<scope>): <imperative> (<plan-slug> step <id>)`,
  where `<scope>` is the crate or package the step touched: `core` for Part A, `remote` for
  Part B, `app` for Part C, `admin` for Parts D-E.

## Gate for every step

```
cargo check -p <crate the step touched>
cargo clippy --no-deps -p <crate> --all-targets -- -D warnings
cargo test -p <crate>
RUSTDOCFLAGS='-D rustdoc::broken_intra_doc_links' cargo doc -p <crate> --no-deps --document-private-items
```

(PowerShell: set `$env:RUSTDOCFLAGS` first, run the command, then remove it.)

Four crate-scoped commands, not the workspace. `--no-deps` is deliberate, not cosmetic:
clippy lints workspace path-dependencies too, so without it a step's gate fails on a
finding in a crate the step never touched. That is not hypothetical: before the
`core/edge` `type_complexity` was fixed in its own commit, the literal
`clippy -p remote` gate exited 101 on `core/edge` while `remote` was clean. With
`--no-deps` a red gate always means the step.

`cargo test -p <crate>` is the "quick tests": the crate's unit, integration and doc
targets. It reaches the shared Postgres, so it takes the rollout lock like any other
run. A step that names a narrower proof (the C4b ordering tests, the `-- --list`
counts in the F steps) uses that proof as its test gate instead.

Per-crate doc baselines, measured cold (`cargo clean -p <crate>` first) and recorded so each
step has a target instead of re-deriving one: `controlplane` 0 warnings, exit 0; `remote` 31
(`all private_intra_doc_links`), exit 0; `app` 5 (`all private_intra_doc_links`), exit 0
(after `b64139ba` fixed a pre-existing ambiguous `axum::serve` link that made the baseline
RED); `admin` 3 (all `private_intra_doc_links`), exit 0, measured cold at D1 - one anchored in
`lib.rs:32`, two in `identity.rs:9` after E1 moved `MAX_USERNAME_BYTES` and `username_within_cap`
there. All four are green, so a red doc gate in any later step is that step's own doing. A step's doc
result is correct when it matches its crate's baseline exactly; never widen visibility or
reword public docs to reduce these counts.

The rustdoc line is not optional for a relocation step: `cargo check` cannot see a doc
link that stopped resolving, and every step here moves items whose names appear in doc
comments elsewhere in the crate. `--document-private-items` is equally required: without
it rustdoc does not document private items, and every step moves items into *private*
modules (`view`, `manifest`, `form`, `contract`, `dialer`, ...), so the links most at risk
are exactly the ones the plain form never checks. Measured after Part A and B1:
`controlplane` and `remote` are both clean under the stricter form (two pre-existing
broken links in `remote` were qualified to get there). Deny only `broken_intra_doc_links`, never
`-D warnings` wholesale: `remote` already carries 31 `private_intra_doc_links` warnings
(public docs linking to private items) that this plan must not "fix" by rewording. And
do not read a warm `cargo doc` as clean - it prints nothing because rustdoc did not
re-run; measure a real baseline with `cargo clean -p <crate>` first.

For a test-file step also:

```
cargo test -p <crate> -- --list
```

and confirm the test count is identical to the count recorded before the step. For
any step that touches `core/controlplane`:

```
cargo run -p verifyctl -- --bless-public-api
git diff --exit-code docs/reference/public-api-baseline/controlplane.txt
```

The second command must print nothing; if it prints, the step changed the public
surface and is reverted.

The bless diff is not enough on its own. The golden that gates `variants!` enums lives in
`core/admin`, not in `controlplane`, so `cargo test -p controlplane` cannot see it: every
controlplane step that moves a `variants!` block (A1-A4 all do) must also run

```
cargo test -p admin every_controlplane_enum_is_declared_drawn_or_undrawn
```

which walks every `.rs` under `core/controlplane/src` and requires each `pub enum` to sit
inside a `variants!` block in the same file. Without it a move can break the golden while
the crate's own tests and the bless diff both stay green.

**`verifyctl` is not a gate of this plan** (owner decision, A2, revised at revision 5):
it takes too long and is already red at HEAD for reasons recorded in Leftovers 5, so it
cannot tell this plan's changes from pre-existing failures. The gate is the three
crate-scoped commands above, plus the bless-diff on `core/controlplane` steps. The
owner runs the `verifyctl --fast` net after the plan, outside these steps.

Gate for the two `admin` route splits (D2/D3): `cargo test -p admin` — the route
tests are what drive `routes::router`. D1 also runs the golden suite, which only
covers the four helpers it moves.

---

## Part A — `controlplane` (1660 lines, public surface frozen)

`lib.rs` keeps: crate docs, `Variants`, `DeclaredEnum`, `DECLARED_ENUMS`,
`declared_enums`, `variants!`, `pub mod events;`, `pub mod order;`, the
`ControlPlane` trait with its `#[rpc]` attribute, `#[cfg(test)] mod tests;`, and the
`mod`/`pub use` block.

### Step A1 — `view.rs`: the view-model DTOs

New file; move, each with its anchor: `Link` (395), `purge_backlog_body` (426),
`ago` (448), `TimeRange` (481), `ConfirmSpec` (1166), `ConfirmTone` (1178), `Tone`
(1210), `Align` (1222), `CellKind` (1231), `Cell` (1260), `Column` (1279),
`SortDir` (1291), `Row` (1301), `PageInfo` (1312), `FilterKind` (1318),
`FilterDef` (1333), `DataTable` (1340), `Noun` (1359), `PropertyList` (1380),
`Delta` (1390), `KpiTile` (1399), `Palette` (1411), `TimelineEntry` (1424),
`Timeline` (1442), `QueueState` (1453), `QueueItem` (1461), `WorkQueue` (1477),
`ServiceState` (1496), `ServiceItem` (1509), `ServiceStatus` (1521), `Axis` (1529),
`Series` (1539), `TimeSeriesChart` (1547), `Severity` (1552), `AttentionItem`
(1562), `SecretReveal` + its manual `Debug` (1573/1582), `EntityHeader` (1595),
`PanelBody` + `impl` (1608/1624), `Banner` (1631), `Primitive` (1636).

Why this grouping: every one is a type or builder the portal draws. `lib.rs` adds
`mod view;` + `pub use view::{...};` listing exactly those names, after `variants!`.

Gate: the crate gate, then bless-diff empty.

### Step A2 — `manifest.rs`: what a module writes

Move `Manifest` + `impl` (571/583), `WriteRefusal` (616), `NavSection` (623),
`NavEntry` (630), `PageDecl` (641), `Layout` + `impl` (655/668),
`EntityKindDecl` (680), `ContributionDecl` (687), `Point` (701), `ActionDecl`
(733), `Emphasis` (762), `ActionPoint` + `impl` (772/795), `Then` + `impl`
(809/824), `SearchDecl` (1199).

`Point` and `Emphasis` go here because they are fields of `ContributionDecl` and
`ActionDecl`; `SearchDecl` is `Manifest::search` (`:579`). `mod manifest;` + `pub
use manifest::{...};`.

Gate: the crate gate, then bless-diff empty.

### Step A3 — `form.rs`: the form model, decoding and validation

Move `MAX_ITEM_BYTES` (216), `MAX_SELECTED` (219), `MAX_PANEL_REFS` (223),
`FormSpec` (836), `FormMode` (861), `Field` (869), `FieldKind` (881), `FieldValue`
(904), `FieldError` + `impl` (920/924), `decode_field` (932), `DURATION_UNITS`
(983), `duration_parts` (986), `duration_secs` (1002), `encode_field` (1013),
`MoneyShapeError` (1029), `decode_money` (1034), `is_decimal` (1046),
`form_spec_errors` (1059), `form_mode_errors` (1091), `form_mode_error` (1100),
`multi_decl_error` (1120), `items_refusal` (1142), `ReasonReq` (1188).

`ReasonReq` is `FormSpec::reason`. `mod form;` + `pub use form::{...};`.

Gate: the crate gate, then bless-diff empty.

### Step A4 — `contract.rs`: provider, plane, calls and the role ladder

Move `Provider` (98), `PROVIDER_SLOT` (112), `Source` (132), `SOURCE_SLOT` (137),
`SECTIONS` (140), `MergedSection` (150), `LostSection` (157), `SectionMerge` (163),
`merge_sections` (173), `DEFAULT_PANEL_DEADLINE_MS` (200),
`DEFAULT_SEARCH_DEADLINE_MS` (202), `MAX_INPUT_VALUE_BYTES` (205),
`input_within_cap` (209), `INVOKE_DEADLINE` (227), `fake_hash` (231), `LocalFace`
(243), `LocalProvider` (248), `impl LocalFace` (253), `impl ControlPlane for
LocalFace` (279), `make_finite` (334), `Role` (373), `EntityRef` (390),
`PAGE_PARAM_SEARCH` (411), `PAGE_PARAM_QUEUE_STATE` (414),
`EVENT_LOG_PAGE_MODULE` (416), `EVENT_LOG_PAGE` (418), `PanelQuery` (458),
`SearchQuery` (492), `SearchHit` (500), `InvokeCall` (509), `MAX_OPERATOR_BYTES`
(534), `PrepareCall` (539), `InvokeOutcome` (553).

`contract.rs` imports the trait by `use crate::ControlPlane;`. `mod contract;` +
`pub use contract::{...};` plus `pub(crate) use contract::{make_finite};` if only
crate code names it.

Gate: the crate gate, then bless-diff empty. A4 is the step that proves the technique for Parts B–F.

---

## Part B — `remote` (1840 lines)

Steps are ordered by the real call edges (module declaration order is irrelevant to
rustc, but a step's commit must compile on its own):

```
dialer ─┐
peer ───┼─> instance ─> pool ─> stub
boot ───┘
```

`lib.rs` keeps `pub mod resolve;`, `mod push_backplane;`, `pub use
push_backplane::PushSender;`, `pub use resolve::{resolve_peer, AddrKind, ErrorCode,
ResolveError};`, the private `use opsapi::{Caller, Error, RetryMode};`, and the new
`mod`/re-export block.

### Step B1 — `dialer.rs`: connection and re-dial policy

Move `FailureProvenance` (287), `CallFailure` (294), `trait Conn` (300), `trait
Dialer` (313), `Reconnecting` (321), `EdgeDialer` (423), `impl Dialer for
EdgeDialer` (428), `map_edge_call_failure` (447), `impl Conn for edge::Client`
(467), and `#[doc(hidden)] pub fn test_only_reconnecting_edge_caller` (497).

Root, as the plan saw it: `#[doc(hidden)] pub use dialer::test_only_reconnecting_edge_caller;`
— an **external** test seam (`core/remote/tests/abrupt_kill_redial.rs:212`), so a private
module would otherwise hide it.

That line is not the whole root block, and B1 shipped a wider one. The "root keeps every
old path" invariant also keeps `Conn`, `Dialer`, `EdgeDialer` and `Reconnecting` reachable
as `pub(crate)`, because `src/tests.rs` and `redial_tests.rs` (`use super::*`) and
`edge_instance_factory` (until B3) build `Reconnecting::new(EdgeDialer { .. })`, and
crate-level doc links name `Conn`/`Dialer`/`EdgeDialer::dial`. In a non-test build only doc
links name `Conn`/`Dialer`, so that re-export carries `#[allow(unused_imports)]` with a
comment stating why. Expect the same shape in B2-B5: a step's `Root:` line names the
*public* re-exports, and the crate-reachable ones the invariants force are added per
item, each justified by a reference you can point at - never widened for symmetry.

Gate: the four commands in **Gate for every step**; this step names no narrower proof.

### Step B2 — `peer.rs`, `describe.rs`, `boot.rs`

Three independent files, one commit:

- `peer.rs`: `PeerResolver` (132), `PeerSource` (153) + `impl` (166), the three
  `From` impls (198/203/208), `constant_resolver` (216).
- `describe.rs`: `describe` (87).
- `boot.rs`: `BOOT_SLOT` (230), `BOOT_TIMEOUT` (245), `RemoteBoot` (258) + `impl`
  (265).

Root: `pub use describe::describe;`, `pub use peer::{PeerResolver, PeerSource};`,
`pub use boot::{RemoteBoot, BOOT_SLOT};`, plus the crate-reachable names the "root keeps
every old path" invariant forces, which this line must not omit:
`pub(crate) use peer::constant_resolver;` - `dialer.rs` imports it as
`crate::{constant_resolver, PeerResolver}`, and `redial_tests.rs` and `tests.rs` reach it
through `use super::*`; and `pub(crate) use boot::BOOT_TIMEOUT;` - `impl Module for
Stub` calls `start_with_boot_timeout(ctx, BOOT_TIMEOUT)` from code that does not move
until B5. `RemoteFactory` (114) stays for B5.

### Step B3 — `instance.rs`: instance lifecycle and the readiness probe

Move `PROBE_INTERVAL_READY` (509), `PROBE_INTERVAL_UNREADY` (512),
`PROBE_STALL_MAX` (516), `PROBE_STOP_GRACE` (520), `coarse_now_secs` (524),
`readiness_verdict` (536), `probe_loop` (556), `probe_via_resolver` (584),
`probe_peer` (599), `InstanceHealth` (678) + `impl` (683), `ProbeHandle` (714) +
`impl Drop` (729), `InstanceCloser` (739), `Instance` (744) + `impl` (752),
`InstanceFactory` (773), `edge_instance_factory` (775).

`edge_instance_factory` names `constant_resolver` (B2), `Reconnecting` and
`EdgeDialer` (B1), which is why this lands third.

Root, as the plan saw it: `pub(crate) use instance::{coarse_now_secs, Instance, InstanceCloser,
InstanceHealth, InstanceFactory};` — `push_backplane_tests.rs:54` calls
`crate::coarse_now_secs`, and `push_backplane.rs` reads the instance types.

That is a floor, not the whole block. B3 shipped thirteen names in two groups: the nine
the non-test build uses - `coarse_now_secs`, `edge_instance_factory`, `Instance`,
`InstanceFactory`, `probe_loop`, `PROBE_INTERVAL_READY`, `PROBE_INTERVAL_UNREADY`,
`PROBE_STOP_GRACE`, `readiness_verdict` - and a second `#[allow(unused_imports)]` group of
four named only by the `cfg(test)` modules and doc links: `InstanceCloser`,
`InstanceHealth`, `probe_peer`, `PROBE_STALL_MAX`. That is the shape B1 used. Inside
`instance.rs` the widening went further, each marker forced by a real reader: `Instance`'s
five fields and `Instance::stop_probe` (the pool and both test files build the struct
literal), `InstanceHealth`'s two fields and `seed`/`healthy`/`is_selectable`, and
`ProbeHandle`, which must be `pub(crate)` because a private one fails
`-D private-interfaces` - `Instance::probe` names it. `probe_via_resolver` stays private;
only `probe_loop` calls it. Two old root paths do not survive here: `crate::ProbeHandle` and
`crate::probe_via_resolver` are now reachable only as `crate::instance::...`; nothing
referenced either, so no re-export was added. Both are listed in **Invariants every step
obeys**, which is the single record of accepted losses.

### Step B4 — `pool.rs`: the dispatch face

Move `PeerListResolver` (642), `POOL_REFRESH_INTERVAL` (652),
`FANOUT_CALL_TIMEOUT` (663), `FANOUT_UNHEALTHY_TIMEOUT` (672), `Pool` (813) +
`impl` (836) + `impl Caller for Pool` (1166) + the `#[cfg(test)] impl Pool`
(1307), and `FanoutState` (1150).

`PeerListResolver` belongs to the pool because the pool is its only consumer.
Root: `pub use pool::{PeerListResolver, Pool};`,
`pub(crate) use pool::FanoutState;` — `push_backplane.rs:29,360,393` reads
`FanoutState`, and `push_backplane.rs` also imports `PeerListResolver` and `Pool`.

B4 must locate its items by name, never by assuming one contiguous span. The anchors above
are physical lines of `e0d76b64`, and in the live file these items are not adjacent to where
B3's were: B3 moved two disjoint ranges, so the pool items are the one block left behind
between where `probe_peer` sat and where `InstanceHealth` sat. Read the live `lib.rs`, find each
name, and take the block around it.

B4 also inherits a re-export partition that must be decided by readers, not by guesswork.
An earlier version of this note claimed `Instance`, `InstanceFactory` and
`edge_instance_factory` would lose their last non-test reader and had to move into the
`#[allow(unused_imports)]` group. That was wrong, and B4 shipped it that way: `pool.rs`
itself does `use crate::{coarse_now_secs, edge_instance_factory, Instance, InstanceFactory,
PROBE_INTERVAL_READY, PROBE_INTERVAL_UNREADY}`, and a sibling module's `use crate::X`
counts as a reader, so clippy never flagged them. The B4 review caught it (class 8,
fixed in `67ba51a9`): the three are back in the plain group, and the allow group now holds
only what is genuinely test/doc-only - `InstanceCloser`, `InstanceHealth`, `probe_peer`,
`PROBE_STALL_MAX`. Lesson for B5: decide each name by grepping its real readers across
the crate, and do not trust a comment that lists them.

B5 readiness. After B5 moves `Stub`, `pool_refresh_loop` and the backings, these lose their
last non-test reader in `lib.rs` - `coarse_now_secs`, `probe_loop`, `PROBE_STOP_GRACE`,
`readiness_verdict`, `POOL_REFRESH_INTERVAL` - so each goes clippy-red unless `stub.rs`
imports it as `crate::X` (B4's own pattern) or it joins an allow group.
`PROBE_INTERVAL_READY`/`UNREADY` stay safe (`pool.rs` imports them), as do `FanoutState`,
`FANOUT_*` and `Instance`/`InstanceFactory`/`edge_instance_factory`. The `Stub` doc links
(`PROBE_STALL_MAX` at `lib.rs:512` and the `PROBE_INTERVAL_*`/`probe_loop`/`EdgeDialer`/
`BOOT_TIMEOUT`/`Reconnecting` links inside the `Stub` and `impl Module for Stub` docs) travel
into `stub.rs` and break the doc gate unless qualified exactly as B4 qualified its fourteen.
Keep the doc warning count at 31 - never "fix" a private link by widening visibility.

### Step B5 — `stub.rs`: the module, its backings and the factory fan-out

Move `RemoteFactory` (114), `Stub` (1326), `Backing` (1364), `SingleBacking`
(1373), `PooledBacking` (1394), `pool_refresh_loop` (1407), `impl Stub` (1417),
`impl Module for Stub` (1605).

`Stub::spawn_probe` calls `probe_loop` (B3) and `start_with_boot_timeout` reads
`BOOT_SLOT` (B2); that is why this lands last.

Root, as shipped:
```
pub use stub::{RemoteFactory, Stub};
pub(crate) use stub::pool_refresh_loop;
#[cfg(test)]
pub(crate) use stub::Backing;
```
`push_backplane.rs:29` imports `crate::pool_refresh_loop`; `tests.rs:701` matches
`Backing::Single(s)` and reads `s.probe_task`, so `Stub.backing` and the fields the
tests read become `pub(crate)`. `Backing` has no non-test reader at all, so the plan's
combined `pub(crate) use stub::{pool_refresh_loop, Backing};` trips `-D unused_imports`;
gating `Backing` behind `#[cfg(test)]` is the minimum that keeps `crate::Backing`
reachable in the build that used it.

This step was expected to CLOSE the one temporary widening B2 introduced, and it cannot.
The demand was wrong: `Stub::start_with_boot_timeout` now lives in `crate::stub`, a sibling
of `crate::boot`, and Rust field privacy is lexical to the defining module and its
descendants, not crate-wide. Making the fields private does not compile: the compiler
reports `E0616` naming the field as private (measured at B5). `pub(super)` in `boot` is
already `pub(crate)`, and `pub(in crate::stub)` is not an ancestor path, so no visibility
marker can restore privacy. Both fields therefore stay `pub(crate)`. Closing this needs
either an accessor on `RemoteBoot` or moving the method into `boot.rs` - both
restructuring, which this plan forbids. That is an owner decision, not a step's.

The rest of the step went as expected: `lib.rs` keeps its crate docs, module declarations
and re-export blocks, and the few root imports only the `cfg(test)` modules reach
(`Arc`/`StdMutex`, `Duration`, `async_trait`, `Context`/`Module`, `Caller`) become
`#[cfg(test)] use` - the same shape controlplane's A steps used.

Gate: `cargo test -p remote` — the redial/failover/probe suites are the proof.

---

## Part C — `app` (1841 lines)

`lib.rs` keeps crate docs, the module declarations, and the re-export block:
`pub use config::{Config, DEFAULT_PIPE_CLIENTS, DEFAULT_PIPE_TX_CONNECTIONS};`,
`pub use tls::{TlsFronts, TlsFront, PemFiles};`, `pub use boot::{run,
validate_requires};`, plus the `#[cfg(test)] mod tests; mod tls_front_tests; mod
pool_release_tests;` lines (1834-1841) which must stay at the root.

### Step C1 — `tls.rs`: the two TLS fronts

Move `TlsFronts` (129), `PemFiles` (140), `impl TlsFronts` (145), `TlsFront`
(172), `DEFAULT_ACME_CACHE_DIR` (193), `impl TlsFront` (195), `HttpsTls` (1613),
`HttpsTlsPair` (1629), `resolve_https_tls` (1634), `resolve_player_tls` (1677).

Root: `pub use tls::{PemFiles, TlsFront, TlsFronts};` and `pub(crate) use
tls::{HttpsTls, resolve_https_tls, resolve_player_tls};` (TLS tests call
`crate::resolve_*`).

### Step C2 — `config.rs`: configuration, rates, pool and pipe knobs

Move the process-knob constant block from `DEFAULT_DSN` (25) to `MIN_DB_POOL_MAX`
(62) — it includes `DEFAULT_PIPE_CLIENTS` (43) and `DEFAULT_PIPE_TX_CONNECTIONS`
(46) — then `RateZeroPolicy` (68), `RateParseError` + `Display` (74/81),
`ResolvedRate` (94), `Config` (252), `impl Config` (329, closing brace at 513),
`resolve_pipe` (516), `resolve_pool_max` (543), `pool_options` (550),
`validate_pool_max` (560), `parse_rate` (596), `resolve_rate` (620), `env_rate`
(639), `env_rate_pair` (669), `normalize_addr` (692), `to_bind_addr` (705),
`env_u32` (1747), `normalize_mailto` (1433).

`impl Config` opens at 329 and closes at **513**. It holds five **public** builders
— `from_env` (336), `without_db` (380), `with_rate_limit_default` (391),
`with_request_timeout_default` (403), `with_tls` (414) — and a sixth, private
`from_values` (423) that `from_env` and the app tests call. It becomes
`pub(crate) fn from_values`; tests reach it through the re-exported `Config`.

Root, as shipped - two groups, because the compiler disagreed with this section's list:
```
pub use config::{Config, DEFAULT_PIPE_CLIENTS, DEFAULT_PIPE_TX_CONNECTIONS};
pub(crate) use config::{
    env_rate_pair, normalize_mailto, pool_options, to_bind_addr, validate_pool_max,
    RateZeroPolicy,
};
#[cfg(test)]
pub(crate) use config::{
    normalize_addr, parse_rate, resolve_pipe, resolve_pool_max, resolve_rate, RateParseError,
    ResolvedRate, DEFAULT_DB_POOL_MAX, DEFAULT_DSN, DEFAULT_LISTEN_ADDR, MIN_DB_POOL_MAX,
};
```
The paragraph above this line claimed every knob const was `pub(crate)` "because app/tests.rs
calls the helpers". The compiler disagreed for twelve: `DEFAULT_EDGE_ADDR`,
`DEFAULT_PLAYER_EDGE_ADDR`, `DEFAULT_EDGE_DRAIN_GRACE_MS`, `DEFAULT_HTTP_DRAIN_GRACE_MS`,
`DEFAULT_MODULE_STOP_GRACE_MS`, `DEFAULT_HTTP_REQUEST_TIMEOUT_MS`,
`DEFAULT_PIPE_CONNECT_TIMEOUT_MS`, `DEFAULT_PIPE_TX_WAIT_TIMEOUT_MS`,
`DEFAULT_PIPE_LOCK_TIMEOUT_MS`, `DEFAULT_PIPE_STATEMENT_TIMEOUT_MS`, `env_rate` and
`env_u32` have no reader outside `config.rs`, so they stay private there and lose their old
`crate::X` paths - recorded in the accepted-loss list under **Invariants every step obeys**.
The eleven names only `tests.rs`/`pool_release_tests.rs` reach became a `#[cfg(test)]` group,
which is safe because all three test modules are themselves `#[cfg(test)]` (`lib.rs:1104/1107/1110`).
`Config` and its five public builders stay `pub`; `Config::from_values` went private ->
`pub(crate)`. `DEFAULT_PIPE_CLIENTS`/`DEFAULT_PIPE_TX_CONNECTIONS` stay `pub`:
`tools/loadgen/src/native_tests.rs:929-930` and `tools/processctl/src/fleet_tests.rs:686-687`
use them.

### Step C3 — `http.rs`: the served router's layers and `/readyz`

Move `READY_CHECK_TIMEOUT` (107), `DELIVERY_STALL_MAX` (112),
`retention_stall_message` (114), `snapshot_readiness_checks` (120),
`GRPC_UNAVAILABLE` (780), `request_timeout` (788), `apply_http_layers` (826),
`readyz_response` (1706).

These read `Config`'s rate/timeout knobs; they do not define them.

Root, as shipped:
```
pub(crate) use http::{
    apply_http_layers, readyz_response, request_timeout, snapshot_readiness_checks,
    retention_stall_message, DELIVERY_STALL_MAX, READY_CHECK_TIMEOUT,
};
```
The paragraph above named eight names and claimed all were `pub(crate)` "because boot::run and
app/tests.rs name them". The compiler disagreed for one: `GRPC_UNAVAILABLE`'s only reader is
`request_timeout`'s own body, so re-exporting it trips `unused_imports` under `-D warnings`. It
stays private in `http.rs` and loses its `crate::` path - recorded in the accepted-loss ledger
under **Invariants every step obeys**. Two root imports also changed shape: `use
axum::http::StatusCode;` became `#[cfg(test)]` because only `tests.rs` reads it now, and `use
sqlx::PgPool;` stays under `#[allow(unused_imports)]` because only `run`'s `PgPool` doc link
names it. Two doc links were qualified, `run` -> `crate::run`, found by the wholesale-revert
experiment: exactly those two broke and nothing else.

### Step C4a — `boot.rs`: the four small startup helpers

New file; move `select_push_sink` (580), `validate_requires` (719),
`apply_edge_registrations` (741), `register_process_describe` (771).

Root: `pub use boot::validate_requires;` (`validate_requires` is `pub`).

### Step C4b — `boot.rs`: `run` and `ordered_teardown`, verbatim

Move `run` (898) and `ordered_teardown` (1402) **unchanged**. The text the move
must preserve verbatim inside `run`: `let mut modules_started = false;` (`:1092`),
`let outcome: anyhow::Result<()> = async { … }.await;` (`:1184`), the
`ordered_teardown(...)` call with its **seven** arguments (`:1367-1376`), and the
separate `outcome?;` (`:1380`). Root, as shipped:
```
pub use boot::run;
pub use boot::validate_requires;
#[cfg(test)]
pub(crate) use boot::{
    apply_edge_registrations, ordered_teardown, register_process_describe, select_push_sink,
};
```
The helper re-exports could NOT be dropped as this step originally assumed, and after the move
their only readers are the `cfg(test)` modules, so the group took the "path now test-only" shape
from **Invariants every step obeys** rather than an unconditional `pub(crate)` group. `ordered_teardown`
joined it for the same reason.

Locate `run` and `ordered_teardown` by NAME - all numbers in this step are `e0d76b64`'s and
drift at every prior step. At C4a's HEAD they sit at `lib.rs:117` and `lib.rs:621`; grep for the
`async fn run(` and `async fn ordered_teardown(` signatures rather than trusting any number.

**Correction, measured at C4a.** This step was expected to drop the three `pub(crate)` helper
re-exports (`select_push_sink`, `apply_edge_registrations`, `register_process_describe`) once
`run` lives in the same module. It cannot: `app/src/tests.rs:1` is `use super::*` and calls all
three bare (`tests.rs:535/541/555`, `1508/1513`, `1560/1591`), so the root re-exports and their
`pub(crate)` markers stay - unless C4b also repoints those calls at `crate::boot::{...}`. That
repointing is a C4b decision, not an automatic drop, and if C4b does it, the cold doc gate must
re-run because the moved links depend on what is in root scope.

C4b must also widen `boot.rs`'s `//!` header: C4a's names only the four helpers, and once `run`
and `ordered_teardown` join the file it no longer describes its concern.

This is a relocation, not a refactor. Extracting `run`'s numbered phases into
named functions changes control flow and belongs to its own plan (see
**Leftovers**).

Gate: the four ordering tests above must pass untouched.

### Step C5 — `serve.rs`: the two listeners and the shutdown signal

Move `serve_http` (1475), `serve_https` (1543), `#[cfg(unix)] shutdown_signal`
(1773) and `#[cfg(windows)] shutdown_signal` (1796). Both `cfg` attributes travel
with their function.

Root, as shipped: `mod serve;` plus `pub(crate) use serve::{serve_http, serve_https, shutdown_signal};`,
unconditional even though `shutdown_signal` has two `cfg`-gated definitions (one of them always
exists, so the re-export is legal). The moved `run` (`boot.rs` since C4b) imports all three as
`crate::{...}` and `boot.rs` was not edited. One shape change fell out of it: `serve.rs` imports
`crate::tls::HttpsTls` directly, which left the root `pub(crate) use tls::HttpsTls` with only
`tls_front_tests.rs:364` reading it, so it became `#[cfg(test)] pub(crate) use tls::HttpsTls;` -
the "path now test-only" shape.

Forward notes measured at C4b:
- **The doc count stays FIVE - this note originally said four, and was wrong.** The claim was
  that `run`'s "links to private item serve_https" warning disappears once `serve_https` is
  `pub(crate)`. It does not: `pub(crate)` is still not publicly reachable, so
  `rustdoc::private_intra_doc_links` fires exactly as before. The baseline itself proves it -
  `http_request_timeout` has warned about `crate::request_timeout` (a `pub(crate)` fn) since C3.
  Clearing it needs a doc reword in `boot.rs` or a visibility widening, both barred. Expect 5 and
  0 unresolved.
- `boot.rs`'s `//!` header already claims the file holds "the served listeners". That sentence
  becomes true only when these move in - do not reword it on the way.
- `lib.rs` keeps `#[allow(unused_imports)] use lifecycle::App;` solely for `config.rs:121`'s
  `crate::App::with_stop_grace` link. This step touches both files, so either qualify that link and
  gate the import `#[cfg(test)]` (deleting the allow), or leave both and say why in the body.

Gate: `cargo test -p app -- --list` count identical, then `cargo test -p app`.

---

## Part D — `admin/routes.rs` (1433 lines)

`crate::routes::*` is named from `lib.rs:435`, `tests.rs`, `events_provider_tests.rs`
and all of `golden_tests/`. Six items are already `pub(crate)`: `Portal` (37),
`router` (42), `slot` (166), `action_item` (185), `panel_tools` (240),
`panel_form_save` (267).

Visibilities in the new files: an item becomes `pub(super)` only when a reader OUTSIDE its
own file needs it - a sibling module or `routes/mod.rs` - and stays private otherwise. Derive
it from the compiler: the first `cargo check` names every item that must widen (`E0603`), and
nothing else may widen. `slot`, `action_item`, `panel_tools` and `panel_form_save` are a
separate case: they stay `pub(crate)` and are re-exported from `routes/mod.rs` so
`crate::routes::<name>` keeps resolving for the route tests and the golden suite.

This replaces an earlier blanket rule - "every item in `views.rs`, `replies.rs`, `handlers.rs`,
`actions.rs` is `pub(super)`" - which no gate could confirm and which D3 shipped against. The
reader rule is the authority; see the correction under Step D3.

### Step D1 — `routes/mod.rs` + `routes/views.rs` + `routes/replies.rs`

- `routes/mod.rs`: docs, `mod` declarations, `pub(crate) use views::{slot,
  action_item, panel_tools, panel_form_save};`, `Portal` (37), `router` (42),
  `Ctx` (59), `authorize` (64), `nav_key` (70), `panel_url` (74).
- `routes/views.rs`: `nav_sections` (78), `section_crumb` (104), `shell` (109),
  `health` (146), `in_tiles` (159), `slot` (166), `action_item` (185), `action_url`
  (234), `panel_tools` (240), `panel_form_action` (261), `panel_form_save` (267),
  `action_items` (279).
- `routes/replies.rs`: `html` (296), `screen` (306), `screen_with` (310),
  `toast_as` (316), `toast` (324), `not_found` (328), `is_htmx` (332), `Missing`
  (336), `missing_page` (344), `redirect` (368).

Delete `routes.rs` in this commit; `mod routes;` in `lib.rs` is unchanged.

Gate: `cargo test -p admin` **and** `cargo test -p admin golden_tests`.

### Step D2 — `routes/handlers.rs`: the read side

Move `dashboard` (382), `page` (426), `entity` (517), `panel` (645),
`panel_form_instance` (817), `menu` (882), `search_route` (900), `modal_spec` (929).

Gate: `cargo test -p admin` (the route tests drive `router`; the goldens do not
cover handlers).

**Correction measured at review.** The four `pub(crate)` re-exports are NOT all test-only:
`panel_tools` has a NON-test reader (`render_instance` calls it - in `routes/mod.rs` until D3,
then `routes/actions.rs`), so they stay
unconditional. Only `action_item`, `panel_form_save` and `slot` are reached solely from
`#[cfg(test)]` modules. Applying the "path now test-only" shape to the whole group would break
production code - do not.

### Step D3 — `routes/actions.rs`: the write side

Move `action_modal` (941), `REPEATED` (1062), `Submit` (1065), `action_submit`
(1079), `store_unavailable` (1121), `repeated` (1127), `take_form` (1136),
`take_click` (1160), `submit_form` (1192), `submit_click` (1253), `audit` (1306),
`flash_redirect` (1319), `CONFLICT_BANNER` (1334), `answer` (1338),
`reshow_locked` (1373), `reshow` (1377), `render_instance` (1389), `render_result`
(1431).

Gate: `cargo test -p admin`.

**Correction measured at review.** D3 shipped TWO `pub(super)` markers (`action_modal` and
`action_submit` - the only items `router` calls), leaving the other sixteen moved items private
because only their siblings inside `actions.rs` read them. D1 and D2 followed the old blanket
rule and so carry four markers with no sibling reader: `views::health`,
`views::panel_form_action`, `replies::screen_with` and `handlers::panel_form_instance`. Those
four are ACCEPTED as shipped - harmless - and narrowing them is not a review fix. The reader
rule above governs the remaining parts.

---

## Part E — `admin/lib.rs` (1106 lines)

`ArgonVerifier` goes into the **existing** `password.rs` (`lib.rs:63`), not a second
password module.

### Step E1 — `password.rs` (extended) + `identity.rs`

- `password.rs` gains `PasswordVerifier` (507), `ArgonVerifier` (511) + `impl`
  (513), `DUMMY_HASH` (853), `argon2_params_for_parity_test` (859),
  `MAX_USERNAME_BYTES` (94), `MAX_PASSWORD_BYTES` (95), `username_within_cap`
  (102), `password_within_cap` (106). It keeps `hash_password`/`verify_password`.
- `identity.rs`: `normalize_username` (119), `parse_role` (130), `role_name` (139).

Root, as shipped (the block proposed here was compiler-rejected - a `pub(crate)` re-export
whose only reader is `#[cfg(test)]` is an `unused import` in the lib target):
```
pub use identity::{normalize_username, parse_role, role_name};
pub use password::{argon2_params_for_parity_test, hash_password, verify_password};
pub(crate) use password::{
    password_within_cap, username_within_cap, ArgonVerifier, DUMMY_HASH, PasswordVerifier,
};
#[cfg(test)]
pub(crate) use password::MAX_USERNAME_BYTES;
```
`argon2_params_for_parity_test` stays **`pub`** because external callers use it
(`cmd/server/src/tests.rs:15`, `tools/conformance/src/policy.rs:779`). `MAX_USERNAME_BYTES` took
the "path now test-only" shape: its production reader imports it from `crate::password::` directly,
so only `tests.rs` reaches it at the root. `MAX_PASSWORD_BYTES` is gone from the root entirely and
went private - nothing outside `password.rs` reads it; that is an accepted loss.
`PasswordVerifier`/`ArgonVerifier` are needed because `impl Module for Admin`
(stays in `lib.rs`) constructs `AdminState { verifier: Arc::new(ArgonVerifier),
.. }` (`core/admin/src/lib.rs:412-425`); `DUMMY_HASH` is forced at `:455` and read
by `login_submit`. `core/admin/src/conformance.rs:11,16` calls
`crate::username_within_cap` / `crate::password_within_cap`.

### Step E2 — `session.rs`: state, login, logout, cookies

Move `AdminState` (486) + `impl AdminState` (579), `Authed` (563) + `impl` (569),
`LoginOutcome` (519), `router` (526), `security_headers` (541), `deny` (813),
`backoff_secs` (822), `new_token` (830), `prune_expired_reveals` (838),
`session_set_cookie` (865), `clear_session_cookie` (874), `see_other` (878),
`LoginView` (892), `render_login` (900), `login_page` (914), `login_submit` (926),
`too_many_logins` (982), `logout` (992), `ct_eq` (1051), and the consts
`SESSION_COOKIE` (78), `SESSION_TTL_SECS` (82), `USER_LOCK_THRESHOLD` (86),
`IP_LOCK_THRESHOLD` (87), `MAX_BACKOFF_SECS` (90), `GENERIC_LOGIN_ERROR` (150),
`REVEAL_TTL` (154).

Root, as shipped - this block was wrong in FOUR places:
```
pub(crate) use session::{
    new_token, prune_expired_reveals, router, security_headers, see_other, AdminState, Authed,
    REVEAL_TTL,
};
#[cfg(test)]
pub(crate) use session::{backoff_secs, GENERIC_LOGIN_ERROR, SESSION_COOKIE, USER_LOCK_THRESHOLD};
```
Each difference is compiler-forced: `see_other` had to be ADDED (production readers
`routes/replies.rs:11` and `routes/actions.rs:18` - omitting it is E0432); `backoff_secs` moved to
the `cfg(test)` group because its only root-path reader is `tests.rs`; `SESSION_COOKIE`,
`USER_LOCK_THRESHOLD` and `GENERIC_LOGIN_ERROR` joined it though this block never named them; and
`#[cfg(test)] use axum::http::StatusCode;` appeared at the root as a bridge - `tests.rs` reaches
`StatusCode` through `use super::*` and the move removed its only production user. Fourteen moved
items kept NO root path (no reader outside `session.rs`): `SESSION_TTL_SECS`, `IP_LOCK_THRESHOLD`,
`MAX_BACKOFF_SECS`, `LoginOutcome`, `deny`, `session_set_cookie`, `clear_session_cookie`,
`LoginView`, `render_login`, `login_page`, `login_submit`, `too_many_logins`, `logout`, `ct_eq` -
all in the accepted-loss ledger. All twelve `AdminState` fields became `pub(crate)` (the `impl
Module` literal at `lib.rs:337-350` is the forcing reader, plus `tests.rs:226,700`);
`Authed.token` stayed private because only `logout` reads it. `router` is mounted by that same `impl
Module` and is distinct from `routes::router`.

### Step E3 — `assets.rs` + `migrations.rs`

- `assets.rs`: `TOKENS_CSS`, `BUNDLE_CSS`, `PORTAL_CSS`, `ADMIN_JS`, `HTMX_JS`
  (70-75), `CSS` (1039), `JS` (1040), `asset` (1044). Same directory, so every
  `include_str!` path is unchanged.
- `migrations.rs`: `SCHEMA_DDL` (160), `USERS_DDL` (164), `LOGIN_ATTEMPTS_DDL`
  (173), `SESSIONS_DDL` (182), `REVEALS_DDL` (193), `FORMS_DDL` (202), `users_ddl`
  (222), `migrate_users` (229).

Root, as shipped - this block was wrong:
```
pub(crate) use assets::{asset, ADMIN_JS, BUNDLE_CSS, CSS, HTMX_JS, JS, PORTAL_CSS, TOKENS_CSS};
pub use migrations::migrate_users;
pub(crate) use migrations::{users_ddl, FORMS_DDL, LOGIN_ATTEMPTS_DDL, REVEALS_DDL, SESSIONS_DDL};
```
`impl Module for Admin` runs the DDLs and `session::router` serves the assets. `SCHEMA_DDL` and
`USERS_DDL` are NOT re-exported: their only reader is `users_ddl` in the same file, so a
re-export is an unused import under `-D warnings`. `migrate_users` stays `pub` - external caller
`tools/adminctl/src/lib.rs:129`.

**A forward note this step was given was also wrong, and it matters for Part F.** The root imports
`use axum::http::header;` and `use axum::response::Response;` do NOT become dead when `asset`
leaves: `tests.rs` reaches both through `use super::*` (7 and 11 uses), so deleting them breaks the
test target (E0425/E0433) while a lib-only `cargo check` stays green. Only `IntoResponse` was
genuinely dead and was deleted. The three surviving root imports - `header`, `Response`,
`StatusCode` - are `#[cfg(test)]` bridges. Part F removes them when the test modules import those
names directly.

`lib.rs` keeps `pub mod conformance;`, the module declarations, `Admin` (242),
`Deps` (259), `impl Admin` (264-326), `impl Module for Admin` (329-481), the
deployment helpers (`admin_open_explicitly_on` 1066, `deployment_from_env` 1074,
`deployment_name` 1079, `dashboard_subtitle` 1084, `cookie_secure_on` 1091), and
`#[cfg(test)] mod tests; mod golden_tests;`.

Gate: `cargo test -p admin`.

---

## Part F — the three oversized test files

Rule, applied mechanically to every file:

- **Every top-level item with a `#[test]` or `#[tokio::test]` attribute is a test**
  and goes to the subject file for the section it sits in.
- **Every other top-level item** (`fn`, `struct`, `enum`, `impl`, `const`, `static`,
  `type`) goes to `tests/support.rs` - or, where that file would pass 1000 lines, to a
  `tests/support/` directory split BY TOPIC whose `mod.rs` re-exports each part with
  `pub(super) use <part>::*;` so the `use super::support::*` contract is unchanged. `core-rules.md`
  is binding here: "A source file, test files included, holds at most 1000 lines" and "A change
  that would take a file past 1000 lines splits that file by topic in the same step". Admin's
  support needs `1475` lines, so it takes the directory shape (measured at F1); remote's and
  app's are expected to fit in one file - check, do not assume. This is the "common helpers separated and
  shared" requirement, and it removes the ownership problem: no helper can be left
  behind in a subject that another subject needs. A support struct's fields that a test reads
  are visible at the same level as the struct.
  **The marker depends on the shape.** In a single `support.rs` the items are `pub(super)`. In
  the directory shape (`support/`, taken when the file would pass 1000 lines) they must be
  `pub(in crate::tests)`: `pub(super)` there reaches only `support`, and rustc refuses a glob
  re-export whose visibility is narrower than the module that re-exports it. Both spellings mean
  the same audience - the `tests` module - so no caller changes either way. Measured at F1b.
- **Every module-scope `use` other than the leading `use super::*;` moves to
  `tests/support.rs` as a `pub(super) use`**, including the mid-file ones:
  `admin/tests.rs:194 use testdb::test_pool;` and `:931-945 use
  std::collections::BTreeMap; use controlplane::{…}; use crate::engine::…; use
  crate::golden_tests::table_grid;`; `app/tests.rs:165 use lifecycle::Context;`.
  `support.rs` itself starts with `use super::super::*;` (the crate root) plus those
  imports. Subject files receive them through `use super::support::*;`. This is what
  makes `test_pool` (used by ~60 tests in every section) resolve after the split.
- **The naming contract for Part F** (measured at F2): a test moved into a subject module
  necessarily gains that module segment in its reported path - `tests::login_x` becomes
  `tests::auth::login_x`. That is intrinsic to putting a test in a module, not a rename. So the
  gate compares **leaf names plus the total count**, never fully-qualified paths: the multiset of
  leaf names and the crate total must be identical before and after, and no test may be renamed,
  merged, split or removed. `cargo test <substring>` filters still match.
- Subject files start with `use super::super::*;` (the crate root, exactly what
  `use super::*;` means today in `src/tests.rs`) and `use super::support::*;`.
  `tests/mod.rs` adds `use self::support::*;`, and keeps `use super::*;` only while some test
  still inside `mod.rs` reads the crate root. **Measured at F7**: when the last subject file left,
  nothing in `mod.rs` read the crate root any more, `-D warnings` named the unused import, and it
  was dropped - so a Part F step must derive this line rather than copy it. The
  `use self::support::*` glob is the one that must survive: it binds `moded_spec` as
  `tests::moded_spec`, which is what the nested `mod classify`'s `super::moded_spec` resolves
  against.
- A nested `mod X { ... }` that contains tests is **not** a helper: it stays as a
  nested module (admin's `mod classify`, `tests.rs:5025`) so its `super::<helper>`
  paths keep meaning the same thing.
- Boundaries are the file's **own section banners**, named below. Line anchors are
  for orientation only; after `support.rs` is carved they shift, so the banner text
  is the boundary.

### Admin — `core/admin/src/tests.rs`

- **F1 — rename + support.** `git mv src/tests.rs src/tests/mod.rs`; create
  `src/tests/support.rs` with every non-test top-level item (≈108: `DEFAULT_DSN`,
  `ENV_LOCK`, `login_reaper_is_owned`, `with_env`, `ensure_schema`, `wired`,
  `wired_with_verifier`,
  `RecordingVerifier`, `UNIQ`, `uniq`, `create_user`, `cleanup_user`, `cleanup_ip`,
  `action_rows`, `form_req`, `send`, `body_string`, `set_cookie`, `token_of`,
  `location_of`, `post_login`, `csrf_of`, `attempts_row`, `SlowVerifier`,
  `GatedVerifier`, `Answer`/`answer`, `Recording`, `contribution`, `list_column`,
  `module`, `action_decl`, `text`, `table_row`, `players_table`, `mixed_rows`,
  `Fleet`, `sourced`, `portal_get`, `operator_cookie`, `PLAYERS_PANEL`,
  `GUILD_MARKER`, `assert_one_fan_out_with_guild_failing`, `Hung`, `hung_column`,
  `HANG_GUARD`,
  `fan_out_guarded`, `fan_out_refs`, `ChunkAnswer`, `Chunked`, `CHUNKED_DEADLINE`,
  `player_ids`, `player_label`, `label_owner`, `player_ref`, `label_pass`,
  `player_link`, `drawn_rows`, `labelled`, `single`, `resolve`, `resolve_refs`,
  `kpi_tile`, `Flaky`, `flaky`, `player_tab`, `player_owner`, `tab_button`,
  `portal_post`, `moded_spec`, `form_mode`, `form_id_of`, `request_id_spec`,
  `assert_request_id_drawn`, `reason_spec`, `region_select_engine`,
  `owner_text_engine`, `Held`, `done`, `portal_send`, `spawn_post`, `flashes`,
  `assert_repeated`, `assert_completed`, `set_ago`, `generation_of`, `modal_form`,
  `multi_confirm`, `items_url`, `action_detail`, `stall_claims`, `Stall`,
  `claim_state`, `refuse_audit`, `unescape`, `attr`, `flag`, `own_inputs`,
  `values_of`, `urlencode`, `answered`, `plain_field`, `modal_form_of`, `forms_of`,
  `refuse_mint`, `portal_get_htmx`, `confirm_spec`). One commit; `tests.rs` no
  longer exists.
- **F1b — the support split.** `support.rs` came out of F1 at 1475 lines, over the
  1000-line rule, so it became `tests/support/` in the same rollout: `mod.rs` (44) keeps the
  crate-root glob and the shared `use` headers, plus `fixtures.rs` (308), `fakes.rs` (344),
  `engine.rs` (235), `builders.rs` (266) and `http.rs` (305), each re-exported with
  `pub(super) use self::<topic>::*;`. `tests/mod.rs` was not edited. 183 test names unchanged.
- **F2 — `tests/env.rs` + `tests/auth.rs`.** Banner `env-knob parsing` (54) and
  `Live-Postgres integration: the session-auth matrix` (188, through the `the
  matrix` separator at 400). The one test above the `env-knob` banner,
  `login_reaper_stops_and_restarts_without_clock_coordination` (`:33`), goes to
  `auth.rs`; its helper `login_reaper_is_owned` (`:24`) goes to `support.rs`.
- **F3 — `tests/panels.rs`.** Banner `Control-plane panels: the list-column
  fan-out` (925) through the `labels` banner (1698).
- **F4 — `tests/labels.rs`.** `labels` (1698) through `panels::resolve` (2017).
- **F5 — `tests/resolve.rs`.** `panels::resolve` (2017) through `claim and
  click-claim concurrency` (3394).
- **F6 — `tests/claims.rs`.** `claim and click-claim concurrency` (3394) through
  `settle, re-renders, toasts and pre-invoke releases` (4160).
- **F7 — `tests/settle.rs`.** `settle, re-renders, toasts and pre-invoke releases`
  (4160) through `classify_form / classify_click tables` (5020).
- **F8 — classify stays, and the split is verified.** The `mod classify` block remains nested
  in `tests/mod.rs`; no file move. F8 verifies the whole Part F carve: `cargo test -p admin`
  reports 183 passed and `-- --list` the same 183 names - the count never changed from before F1.
  It also drops the `// ---- shared helpers` banner, which F1 orphaned when it moved every helper
  into `tests/support` and which then headed nothing. **Admin's final shape** (measured): `mod.rs`
  157 lines / 2 tests; `resolve.rs` 1141 / 33; `settle.rs` 666 / 16; `auth.rs` 532 / 18;
  `claims.rs` 503 / 11; `panels.rs` 320 / 15; `labels.rs` 275 / 11; `env.rs` 118 / 8;
  `support/` six files totalling 1502. 2+16+33+18+11+15+11+8 = 114 = the tests that were in the
  original 5160-line `tests.rs`.

Each F2–F7 commit moves one section; `tests/mod.rs` shrinks. Gate each with
`cargo test -p admin`.

### Remote — `core/remote/src/tests.rs`

- **F9 — rename + support.** `git mv` + `support.rs` with `FakeFailure`, `FakeConn`,
  `FakeDialer`, `reconnecting`, `reconnecting_failing_with`, `TwoFailureDialer`,
  `CoordinatedConn`, `CoordinatedDialer`, `ResolvingFakeDialer`, `FakeImpl`,
  `stub_ready_checks`, `Recorder`, `RecordingCaller`, `fake_factory`, `list_of`,
  `C3Behavior`, `FailoverCaller`, `failover_factory`, `behaviors`, `WireOutcome`,
  `WireLog`, `InstanceScript`, `ScriptedConn`, `ScriptedDialer`, `ScriptBook`,
  `DescribeCaller`, `sample_manifest`, `FakeHealth`, `SlowCaller`, `fanout_factory`,
  `health_map`.
- **F10 — `tests/redial.rs`.** `Fake transport for the redial-once logic` (4) and
  `A5: dial-time re-resolution` (446).
- **F11 — `tests/stub.rs` + `tests/probe.rs` + `tests/boot.rs`.** `injected-factory
  swap` (581) and `optional stub` (664) → `stub.rs`; `per-stub readiness probe`
  (766) and `zero-I/O readyz check` (954) → `probe.rs`; `Bounded RemoteBoot hooks`
  (818) → `boot.rs`.
- **F12 — `tests/pool.rs`.** `C1` (1125), `C2` (1523), `C3` (1604), `COMPOSED retry
  budget` (1800).
- **F13 — `tests/fanout.rs`.** `push fan-out` (`2312-end`) -> `fanout.rs`. **Correction
  measured at F12**: this step was expected to create a separate `tests/describe.rs` for the
  `describe() client helper`, but that is not a top-level section - it is a
  `// --- describe() client helper ---` SUB-HEADING inside the COMPOSED retry budget section, so
  it travelled with F12's contiguous range into `pool.rs` (which is why `pool.rs` holds three
  describe-named tests). F13 therefore creates ONE file, not two, and empties `tests/mod.rs` down to its module
  declarations and ONE `use` line: `use super::*;` survives (measured at F13) because
  `tests/support.rs` writes `super::map_edge_call_failure`, which resolves through mod.rs's
  crate-root glob - dropping it is E0425. `use self::support::*;` dies with its last reader.
  That is why this line must be derived per crate, never copied.
`redial_tests.rs` and `push_backplane_tests.rs` stay where they are.

### App — `core/app/src/tests.rs`

- **F14 — rename + support.** `git mv` + `support.rs` with `Fake`, `CountingSink`,
  `counting_sink`, `with_env_vars`, `RUN_ENV_LOCK`, `EnvRestore`, `read_response`,
  `StopRec`, `ReadyzCollider`, `mint_localhost_cert`, `tls_client`, `free_port`,
  `get_when_up`, `SlowRoutes`, `OrderProbe`, `UpgradeAndSlowRoutes`,
  `ws_echo_roundtrip`, `CP_FIXTURE_MODULE`, `cp_fixture_manifest`,
  `CpFixtureProvider`, `ContributesCpProvider`, `describe_op`,
  `manifests_served_by_run`, `free_udp_port`, `PipeProbe`.
- **F15 — `tests/config.rs` + `tests/rates.rs`.** Everything above the
  `select_push_sink` banner (505) → `config.rs`; `env_rate_pair` (563) →
  `rates.rs`.
- **F16 — `tests/push.rs` + `tests/readiness.rs` + `tests/teardown.rs`.**
  `select_push_sink` (505) → `push.rs`; `/readyz fold-in` (793) → `readiness.rs`;
  `startup unwind` (879) and `Boot-sequence hardening` (936) → `teardown.rs`.
- **F17 — `tests/tls.rs` + `tests/serve.rs`.** `Native TLS front` (1033) →
  `tls.rs`; `Whole-request inbound HTTP timeout` (1175), `Plain-HTTP graceful
  drain` (1323) and `Step 9a` WebSocket (1830) → `serve.rs`.
- **F18 — `tests/slots.rs`.** `EDGE_SLOT drain` (1483), `DESCRIBE_SLOT drain`
  (1518), `LAYER_SLOT drain` (1599).
- **F19 — `tests/planes.rs`.** `Startup order` (1634).
- **F20 — `tests/controlplane.rs` + `tests/pipe.rs`.** `control-plane face`
  (1991); the `PipeProbe`/`pool_options` tests at the end (2110-end) → `pipe.rs`.

`tls_front_tests.rs` and `pool_release_tests.rs` stay.

---

## Sequencing

A → B → C → D → E → F.

- **A first**: the only frozen public surface; proving the technique there settles
  it for every later step, and its gate either passes or the plan is wrong before
  any other file moved.
- **B then C**: the two files from the original review point, while A's pattern is
  fresh. B is lower-risk (no orchestration); C's `run` move lands last in its part.
- **D then E**: `routes.rs` names `AdminState` from `lib.rs`; moving the router
  first keeps `lib.rs` stable.
- **F last**: every subject file compiles against the final module layout, and the
  test files are the proof harness for A–E.

Each step is independently revertible. A step that fails its gate is reverted, not
fixed forward. `verifyctl` is not part of any step; the owner runs it after F20.

## Dispatch lanes

- A1–A4: `[opus]` — frozen public surface; one wrong `pub use` is a silent API
  change. **In this environment the top tier is unavailable, so A1–A4 execute on
  `core-implementer` with the model pinned by the main session
  (`opencode-go/deepseek-v4.1-flash`); the lane's guarantee is preserved by the
  bless-diff gate, which is byte-empty because the baselines were refreshed in
  `4089db3f`.**
- B1–B5: `[independent]`, except B1 `[opus]` (reconnect/replay semantics).
- C1–C3, C5: `[independent]`. **C4a/C4b `[opus]`** — `run` is the highest-risk
  move and gets the top tier and a second review round.
- D1–D3: `[independent]`; the route tests catch mistakes.
- E1–E3: `[independent]`.
- F1–F20: `[sonnet]` — mechanical grouping, but every test must still run.

Every step's diff is reviewed by a fresh reviewer against the commit, never inline.
C4b and A4 get the second round `planning-dispatch` allows for `core/` changes.

## Leftovers for owner

1. **`run` is moved, not split.** `app::run` is still one ~500-line function, now
   in `boot.rs`. Splitting it into named phase functions is a **control-flow
   refactor** (new signatures, moved `?` boundaries) and needs its own plan and
   approval; doing it here would violate "all existing behavior preserved".
2. `coarse_now_secs` stays duplicated in `core/asyncevents/src/lib.rs:113` and
   `core/remote/src/instance.rs` after B3 (owner decision: per-crate modules only).
3. `env_bool` is reimplemented in `modules/accounts/src/lib.rs:2418`,
   `modules/inventory/src/lib.rs:121` and `modules/scheduler/src/lib.rs:591`;
   module crates may not share a helper without a contract crate.
4. `tools/splitproof/src/main.rs` (7319 lines), `modules/gateway/src/tests.rs`
   (3277), `modules/accounts/src/lib.rs` (2310) and `modules/lore/src/admin.rs`
   (2190) are larger than anything in `core`; the same technique applies under a
   separate plan.
5. **`verifyctl --fast` is red at HEAD for reasons outside this plan.** Observed at
   A1: `clippy` (`core/edge/src/quic_metrics.rs` `type_complexity`, since fixed in its
   own commit: the `FRAMES` tuple is aliased); `test`
   (admincheck `drawn_orders` snapshot missing the `lore` nav module, admindiff
   mockup drift, `asyncevents::stop_terminates_active_backend_and_rolls_back_effect_and_checkpoint`,
   and csharp-client-gen/demoseed/codegen-freshness blocked on the `review`
   module's ops); `weles-managed-gateway`. Each belongs to its owning task. This is
   the baseline the owner's post-plan `verifyctl --fast` is read against: these
   stages may stay red, while `build`, `split-proof`, `audit`, `dep-invariants`,
   `fortress`, `routecheck`, `contract-golden` and `conformance` may not, and the
   per-step bless-diff must stay empty.
6. **Deferred by the owner (2026-12-06): 31 pre-existing rustdoc
   `private_intra_doc_links` warnings in `core/remote`.** Public docs link to private
   items (`Reconnecting`, `EdgeDialer::dial`, `Pool::refresh`, `PROBE_*`,
   `resolve_peer_within`); B1 neither added nor removed one. Deferred to a post-split
   doc pass, because clearing them now means rewording docs or widening visibility,
   both barred by the invariants. They do not block a step: the per-step gate denies
   only `broken_intra_doc_links`, never `-D warnings` wholesale.
7. **Deferred by the owner (2026-12-06): the workspace is not rustfmt-clean.** At HEAD
   `core/remote/src/lib.rs` alone carries 14 pre-existing rustfmt diffs, and moved
   regions carry pre-existing formatting preferences. `cargo fmt --check` therefore
   cannot be a gate, and a per-step `cargo fmt` would rewrite untouched code. One
   mechanical `cargo fmt` commit after the plan finishes.
8. **The four ordering tests do not actually pin the ordering** (found by the C4b review;
   pre-existing, not introduced by the split). `ordered_teardown_skips_module_stop_when_modules_never_started`
   and `ordered_teardown_stops_modules_after_a_successful_start` pass `None` for both planes and
   both listeners and assert only whether `App::stop` ran; the tests that drive a failing `run`
   fail in its first steps, before any module starts, so the error-path unwind is a no-op there.
   Moving `outcome?;` above the `ordered_teardown(..)` call, or reordering the teardown steps,
   still passes all 77 tests. Effect: the plan's most dangerous step is guaranteed by
   byte-identity, not by the gate it names. Cost: two tests - one that starts a module and then
   fails a later phase, asserting that module's `stop` ran; one that records the stop sequence
   across two sinks. Recommendation: a `test-author` step after the split, or accept and know that
   any later move of `run` rests on the diff alone.

---

## Outcome - 2026-12-07

All 41 planned steps are committed, plus two off-plan steps the repo rules required (`F1b`,
`F5b`). Every production root and every split test file is under the 1000-line rule, and all four
crates' doc gates sit on their recorded baselines.

| crate | root before | root now | crate tests |
|---|---|---|---|
| `controlplane` | 1660 | **151** | unchanged |
| `remote` | 1840 | **139** | 93 |
| `app` | 1841 | **80** | 77 |
| `admin` | 1106 | **375** | 183 |

Test files carved: admin's 5160-line `tests.rs` (114 tests), remote's 2547-line `tests.rs` (62),
app's 2172-line `tests.rs` (58). Each became a `tests/mod.rs` that is now a module router only,
plus `support` and per-topic subject files. Every test's leaf name and every crate total were
unchanged at every step.

**Two files in these trees are still over the limit and are OUT of this plan's scope:**
`core/admin/src/golden_tests/cases.rs` (1354) and `core/admin/src/golden_tests/build.rs` (1001).
Part F's charter was the three `tests.rs` files; `golden_tests/` was only ever a CONSUMER of
`crate::routes::*`, and this plan neither created nor grew either file. Recommendation: one
follow-up step splitting `cases.rs` by page - the same shape as F2-F7.

**Carry these into the next plan:**
- Every hand-written root/visibility list here was eventually contradicted by the compiler (C2 by
  twelve names, C3 by one, E1 by two, E2 by four, E3 by two, plus four plan-section errors).
  Derive them from `-D warnings` and the first `cargo check`; never copy a list.
- `cargo check -p <crate>` does not build the `#[cfg(test)]` tree. Three steps had a green
  lib-only check over a broken test target. The load-bearing gate is
  `clippy --no-deps --all-targets -- -D warnings`.
- A moved section keeps its banner only if banner blocks are treated as section separators before
  item parsing. F14's first attempt leaked 20 banner lines into `support.rs` - compiling cleanly,
  while destroying the boundaries F15-F20 depend on.
- Prove a move by `git hash-object` reconstruction of the pre-move blob, not by a line diff: it
  catches whitespace and line-ending drift that a diff review reads as noise.
