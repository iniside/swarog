# Architecture enforcement (Rust workspace)

The architecture is enforced by Rust tools in the workspace and orchestrated by
`verifyctl`. The source of truth for the rules is
[`.agents/shared/gamebackend.md`](../../.agents/shared/gamebackend.md);
this page maps those rules to their executable gates.

## Run the gates

```sh
cargo run -p verifyctl -- --fast
```

`--fast` is the blocking manifest. Use `--all` to add advisory checks,
`--all --strict` to make advisory failures blocking, or `--slow` to run blocking
plus advisory checks and add mutation testing. Under `--slow`, advisory failures
remain non-blocking unless `--strict` is also present. Do not run individual
checkers as a substitute for the manifest: the
runner serializes the shared-Postgres rollout, freezes the environment, preserves
logs, and reports one authoritative result table.

## Blocking architecture gates

- **dep-invariants** reads `Cargo.lock` and `cargo tree -p lore-wire --target all`: it
  fails on a second `axum` version, on `aws-lc-rs` or `aws-lc-sys` anywhere in the
  lock, on `cc` or a `*-sys` crate (except `windows-sys`) among `lore-wire`'s normal
  and build dependencies, and when `cargo tree` itself cannot run.
- **fortress** discovers and builds `server` plus every on-disk `cmd/*-svc`, then
  runs `archcheck`, `requirecheck --strict`, and
  `topiccheck --durability-strict`. `archcheck` rejects foundation-to-domain
  dependencies, module-to-module implementation dependencies, foreign RPC-glue
  dependencies, topology-aware transport state inside modules, missing service
  composition roots, illegal consumers of `demos/*`, and (rule 23) a workspace
  member outside the known shapes and places, the places being `tools/*`, `weles`,
  `weles/*`, `opscatalog` and `vendor/*`, or a place with no member. A small leaf crate
  shared across seams lives at `shared/<name>/` (`shared/<a>/<b>` is refused); rule 24
  holds it, at normal and build kind, to no workspace crate but another `shared/` crate
  and to no tokio, tonic or sqlx. Rule 25 lets `core/loreclient` alone depend on a crate of Lore's
  own repository (any git source named `lore`, or one of its package names). Rule 26 lets only
  `core/outbound/src/http.rs` make a reqwest client in production source outside `tools/`. It does not
  scan `portal/`: the portal is a binary of its own that depends on none of Lore's crates and is built in
  a cargo call without them (`scripts/lore-install.sh`), so their features do not reach its clients. A
  `vendor/*` crate is third-party code kept byte for byte unless a `SWAROG-PATCH.md` in the crate names
  the one patch; `vendor/sqlx-core` is such a crate, wired through `[patch.crates-io]`
  and excluded from the members.
- **routecheck** compares the declared HTTP/client route surface with the process
  profiles that host it, catching missing, duplicate, or wrongly exposed routes.
- **codegen-freshness** regenerates the committed external C# client output in a
  temporary location and fails on drift.
- **contract-golden** compares the generated wire-contract inventory with the
  committed golden file.
- **conformance** checks the centralized convention inventory in
  `tools/conformance/src/policy.rs`, denies module/convention drift, and runs the
  repository-owned executable probes. It is a behavioral supplement to
  `archcheck`; an `Applies` stance needs a biting fixture and a `NotApplicable`
  stance needs a concrete reason.
- **docs-current** scans the root guidance and `docs/reference/` for broken local
  links, retired wrapper commands/links, and unknown workspace packages in command
  examples.
- **split-proof** boots the real split fleet, drives traffic through the gateway,
  reruns the monolith for parity, and proves owned graceful shutdown.

Build, clippy, tests, and dependency audit are also blocking. An audit invocation,
installation, or network error is a failure; it is never converted into a green
skip. An explicitly selected `--no-install` is the sole missing-tool exception and
is reported as SKIP rather than PASS.

## Advisory contract gates

`--all` adds:

- **public-api**, which diffs every contract crate against
  `docs/reference/public-api-baseline/` so breaking changes require an explicit
  review and additive changes remain visible;
- **topiccheck**, which validates durable topic versions, subscription identifiers,
  allowed sinkless topics, and exactly one subscription host per deployment
  profile;
- **csharp-client**, an external generated-client and live client-QUIC proof; and
- **fuzz**, where supported by the current platform.

Intentional baseline changes are explicit actions:

```sh
cargo run -p verifyctl -- --bless-public-api
cargo run -p verifyctl -- --bless-contract-golden
cargo run -p verifyctl -- --bless-input-golden
```

All three actions take the same rollout lease and replace baseline sets recoverably.
`--bless-input-golden` regenerates `tools/conformance/input-fields.golden.tsv` (the
source-derived inventory of string-bearing RPC request fields) through
`conformancecheck --write-input-golden`, which is that snapshot's only writer.

## What the compiler does and does not prove

Cargo already rejects Rust crate dependency cycles and type errors, but a Cargo
workspace can still compile architecture violations such as one domain importing
another domain's implementation crate. That is why the graph and source checks in
`archcheck`, the every-service fortress build, and the live topology proof are all
required. A green compilation alone is not an architecture proof.
