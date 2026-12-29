//! `archcheck` — the fortress dependency-law gate (Step 5). It reads `cargo metadata`
//! and fails (exit 1) on any edge that breaks the dependency law from the plan:
//!
//!   1. **no `modules/X → modules/Y`** — a domain module never imports another
//!      module's impl crate (cross-module comms go through the bus or a contract),
//!   2. **no `modules/X → <foreign>rpc`** — a module may import its OWN `<name>rpc`
//!      glue (sanctioned, rule 5) but NEVER another domain's generated glue,
//!   3. **single front door** — only `cmd/gateway-svc` and `cmd/server` (the monolith)
//!      may depend on the `gateway` crate (the FrontDoor). A domain `*-svc` never hosts
//!      the front door; it serves its ops ONLY over the internal mTLS edge, and
//!      gateway-svc dispatches to it Remote.
//!   4. **`<name>api` transport-free** — a contract crate never depends on a raw
//!      transport crate nor on `edge`/`remote`; transport belongs only in `<name>rpc`.
//!      No crate under `api/<name>/` depends (non-dev) on another domain's `api/` crate.
//!   5. **every main lists `metrics`** — every `cmd/*-svc` and the monolith `cmd/server`
//!      depends on `metrics`. (There is no durable-events plane MODULE — the plane is
//!      app-owned infrastructure, not a `cmd`-listed module — so nothing analogous is
//!      required here.)
//!   6. **core purity** — a `core/*` foundation NEVER depends on a module or an `api/`
//!      crate (`<name>api`/`<name>events`/`<name>rpc`) or a demo; dependency only ever
//!      points module → core (CLAUDE.md hard constraint 1). The dual of rules 1+2.
//!   7. **svc constructs its module** — beyond the Cargo dep, a `cmd/<name>-svc`'s
//!      `src/lib.rs` must reference the `<module>::` token (heuristic source tripwire),
//!      proving `modules()` actually constructs the fortress it boots.
//!   8. **gateway stub coverage** — every domain exposing user-facing HTTP ops (a
//!      `#[http(` attribute in `api/<name>/api/src/lib.rs`) must have a
//!      `remote::Stub::new("<name>", …)` in `cmd/gateway-svc/src/lib.rs`, so the gateway
//!      can dispatch those ops Remote in the split. Extra stubs are fine; a missing one
//!      is a gap.
//!
//!   9. **the client-400 marker has one emitter** — only `core/edge` (which defines and
//!      matches it) and `tools/rpc-macro` (which emits its ONE construction site) may
//!      name `edge::InvalidRequestBody`. It is the type that turns a peer's handler
//!      failure into a 400 at the front door, so a hand-written construction anywhere
//!      else forges a client-fault verdict for a server-side fault.
//!
//! (The above is a curated summary; the numbered rule comments in `workspace_violations`
//! are the full set, run in that order by `main`.)
//!
//! "Own" is defined by path prefix: `modules/<name>/` owns `api/<name>/rpc/`. It also
//! greps `modules/` for a resurrected `Option<… edge::Server>` — the topology-leak
//! regression Step 3 removed — as a cheap tripwire.
//!
//! It is a `go-arch-lint`-equivalent: architecture, not correctness. Run by the
//! `fortress` verify stage; `cargo run -p archcheck` exits 0 on a clean tree.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::process::Command;

mod http_clients;
mod isolation;
mod lore_crates;
mod migrations;

use isolation::{isolation_violations, parse_lock, Lock, PORTAL, TRACKER_CLI};

#[cfg(test)]
mod http_clients_tests;
#[cfg(test)]
mod lore_crates_tests;
#[cfg(test)]
mod tests;

/// The crate that IS the public front door (FrontDoor module). Only the two front
/// processes below may depend on it.
const GATEWAY_CRATE: &str = "gateway";
/// Tool-owned conformance policy must never enter a shipping process graph.
const CONFORMANCE_POLICY_PACKAGE: &str = "conformancecheck";
const SLOT_CONSTRUCTOR: &str = "contrib::Slot::new(";
const BARE_SLOT_CONSTRUCTOR: &str = "Slot::new(";
const SLOT_OWNER_FILES: [&str; 7] = [
    "core/opsapi/src/lib.rs",
    "core/edge/src/reg.rs",
    "core/httpmw/src/readiness.rs",
    "core/httpmw/src/layer.rs",
    "core/remote/src/boot.rs",
    "core/push/src/lib.rs",
    "core/controlplane/src/contract.rs",
];
/// The `cmd/<dir>` crates permitted to host the front door: the dedicated front process
/// and the monolith. Every other `cmd/*-svc` serves ops only over the internal edge.
const FRONT_DOOR_HOSTS: [&str; 2] = ["gateway-svc", "server"];

/// The typed marker whose whole correctness argument is "constructed at EXACTLY one
/// site". `edge::InvalidRequestBody` turns a handler failure into a client-facing 400
/// instead of a 503, and it is recognised by TYPE IDENTITY — so a second construction
/// site is not a style nit, it is a hand-forged 400 for what may be a server-side
/// fault (and, on a `#[retry_safe]` op, an instruction to the game client to DROP the
/// request instead of retrying it). `edge` is a dependency of every module and the
/// type is `pub` with a `pub` field, so the invariant needs a gate, not a convention.
const INVALID_REQUEST_BODY_MARKER: &str = "InvalidRequestBody";

/// The only two crates permitted to name [`INVALID_REQUEST_BODY_MARKER`]: `core/edge`
/// defines it and matches on it; `tools/rpc-macro` emits the ONE construction site
/// (the generated server adapter's request-payload decode). Prose may still discuss it
/// anywhere — comment lines are exempt from the scan.
const INVALID_REQUEST_BODY_OWNERS: [&str; 2] = ["core/edge/", "tools/rpc-macro/"];

/// The only place permitted to install a process's push sink. `Context::push()` hands
/// every module the process handle and `Push::install` is `pub`, so without this rule a
/// module could install its own sink from `init` and bypass `app::run`'s at-most-one
/// check on `push::SINK_SLOT` — the composition layer would never see the second wiring.
const PUSH_INSTALL_OWNERS: [&str; 1] = ["core/app/"];

/// The DERIVED exception to the gateway-crate rule (Step 10): `tools/checkmodules`
/// builds BOTH deployment profiles by importing the `cmd/gateway-svc`/`cmd/server`
/// LIBS (each constructs `gateway::Gateway` internally to hand back the real module
/// list), `topiccheck`/`requirecheck` build their module set through `checkmodules`,
/// and `conformancecheck` (tools/conformance) imports `gateway` for factual probes.
/// None of the four ships a process or dispatches an op — they are the checker path,
/// not a second front
/// door — so they're allowlisted here rather than by relaxing rule 3 itself.
const GATEWAY_CHECKER_HOSTS: [&str; 4] = ["checkmodules", "topiccheck", "requirecheck", "conformancecheck"];

/// Modules sanctioned to ship WITHOUT a `cmd/<name>-svc` process. The fortress rule
/// (CLAUDE.md constraint 2) says every domain module compiles + boots as its own svc —
/// currently with NO exceptions: non-shipping demo crates live under `demos/`, not
/// `modules/` (webui moved there 2026-07-09), so nothing in `modules/` is exempt.
const SVC_EXEMPT_MODULES: &[&str] = &[];

/// The only `cmd/<dir>` crate permitted to depend on a `demos/*` crate: the monolith.
/// A demo is non-shipping by definition — the moment gateway-svc (or any other
/// process) imports one, it silently becomes production surface.
const DEMO_HOST: &str = "server";

/// Crate names a `<name>api` contract crate must never depend on (non-dev). The
/// workspace routes transport through the `edge`/`remote` core crates — those are the
/// realistic regression vector for a contract crate; the raw transport crates, and the
/// `push` delivery seam they would reach a socket through, are forbidden too as
/// future-proofing (fact 6).
const FORBIDDEN_API_DEPS: &[&str] = &[
    "tokio", "quinn", "axum", "hyper", "sqlx", "tonic", "reqwest", "tower", "edge", "remote", "push",
];

/// The Rust workspace source dirs the two pull-plane bans (below) scan. Docs
/// (`docs/`), agent `memory/`, and archived `experiments/` are deliberately out of
/// scope — only shipping workspace source is constrained.
const WORKSPACE_SRC_DIRS: [&str; 6] = ["core", "modules", "api", "cmd", "tools", "demos"];

/// Fully-retired vocabulary of the producer-push event plane (deleted in the pull-plane
/// cutover, plan Steps 3-4): the two env knobs of the old O(producers×consumers) config
/// graph and the unauthenticated HTTP sink route. None may survive anywhere in shipping
/// source — even a comment naming one signals code that still thinks in push delivery.
/// The route is banned in its EXACT quoted form (`"/events"`) so an unrelated `/events`
/// substring (a URL, prose) never false-positives.
const RETIRED_EVENT_TOKENS: &[&str] = &["EVENTS_SUBSCRIBERS", "EVENTS_ORIGIN", "\"/events\""];

/// The plane-owned SQL functions a module may reference by name in SQL. These are the
/// ONLY schema-qualified `asyncevents.` references permitted outside `core/asyncevents`
/// (the plane, including the operator operations in `asyncevents::admin`),
/// `tools/splitproof` (the split-proof harness, which asserts plane/event state like the
/// retired shell scripts' `pg` did), `tools/eventctl/src/seed.rs` (the dev fixture that
/// writes the admin mockup's subscription rows), and test files: the plane owns its
/// tables and exposes this narrow function surface (config's write trigger + its history
/// seed), so a module never SELECTs/INSERTs a plane table directly.
const ASYNCEVENTS_SQL_ALLOW: &[&str] = &[
    "append_event(",
    "ensure_history_contract(",
    "has_subscriber(",
    "subscription_caught_up(",
];

/// The crate whose OWN source necessarily names the tokens/markers it bans (const
/// patterns, rule docs, unit-test fixtures) — excluded from both bans so the checker
/// does not flag itself. Path-prefix under the workspace root.
const BAN_SELF_EXCLUDE: &str = "tools/archcheck";

/// Rule 22 scope: the workspace dirs whose non-test source may hold boot-time DDL.
const LOCKING_DDL_SCOPE: [&str; 5] = ["core/", "modules/", "cmd/", "tools/", "demos/"];

/// One rule-22 banned form: `phrase` (uppercase, single-spaced, matched as whole words)
/// and the violation text naming its lock and its remedy. `qualified_target` forms match
/// only when a schema-qualified name follows (after optional `TABLE`/`ONLY`), so the
/// Rust `.truncate(` and English prose do not trip them.
struct LockingForm {
    phrase: &'static str,
    qualified_target: bool,
    why: &'static str,
}

const fn form(phrase: &'static str, why: &'static str) -> LockingForm {
    LockingForm {
        phrase,
        qualified_target: false,
        why,
    }
}

/// Rule 22: DDL that locks an existing table, or alters or drops live data, in boot code.
/// Boot keeps the host's data (no DROP there) and runs one forward-migration form only:
/// `migrationform`'s `ALTER TABLE <own schema>.<table> ADD COLUMN IF NOT EXISTS …` in a
/// `*_MIGRATIONS` const passed to
/// `lifecycle::Ddl::migration`, each one with the owner's go.
const LOCKING_DDL_FORMS: [LockingForm; 15] = [
    form(
        "INDEX IF NOT EXISTS",
        "takes SHARE on the table even when the index exists — use lifecycle::Ddl::index",
    ),
    form(
        "INDEX CONCURRENTLY IF NOT EXISTS",
        "takes SHARE UPDATE EXCLUSIVE on the table even when the index exists and cannot run \
         inside the Ddl transaction — use lifecycle::Ddl::index",
    ),
    form(
        "OR REPLACE TRIGGER",
        "takes SHARE ROW EXCLUSIVE on the table even when the trigger exists — use \
         lifecycle::Ddl::trigger",
    ),
    form(
        "ADD COLUMN",
        "takes ACCESS EXCLUSIVE on the table — a new column on a live table is `ALTER TABLE \
         <own schema>.<table> ADD COLUMN IF NOT EXISTS <col> <type> [NULL | DEFAULT \
         <constant>]` in a `*_MIGRATIONS` const passed to lifecycle::Ddl::migration, with the \
         owner's go",
    ),
    // `ADD [COLUMN] IF NOT EXISTS` — Postgres makes the COLUMN keyword optional.
    form(
        "ADD IF NOT EXISTS",
        "takes ACCESS EXCLUSIVE on the table — a new column on a live table is `ALTER TABLE \
         <own schema>.<table> ADD COLUMN IF NOT EXISTS <col> <type> [NULL | DEFAULT \
         <constant>]` in a `*_MIGRATIONS` const passed to lifecycle::Ddl::migration, with the \
         owner's go",
    ),
    form(
        "ALTER TABLE",
        "locks the table (ACCESS EXCLUSIVE for most subcommands) — boot's one forward \
         migration is `ALTER TABLE <own schema>.<table> ADD COLUMN IF NOT EXISTS <col> <type> \
         [NULL | DEFAULT <constant>]` in a `*_MIGRATIONS` const passed to \
         lifecycle::Ddl::migration; any other change to a live table is a separate \
         owner-approved step",
    ),
    form(
        "ALTER INDEX",
        "locks the index (up to ACCESS EXCLUSIVE by subcommand) — create the index in its \
         final shape; changing a live one is a separate owner-approved step",
    ),
    form(
        "DROP TRIGGER",
        "takes ACCESS EXCLUSIVE on the table — boot drops nothing on the live host; changing \
         a trigger is a separate owner-approved step",
    ),
    form(
        "DROP INDEX",
        "takes ACCESS EXCLUSIVE on the table — boot drops nothing on the live host; changing \
         an index is a separate owner-approved step",
    ),
    form(
        "DROP POLICY",
        "takes ACCESS EXCLUSIVE on the table — boot drops nothing on the live host; changing \
         a policy is a separate owner-approved step",
    ),
    form(
        "DROP RULE",
        "takes ACCESS EXCLUSIVE on the table — boot drops nothing on the live host; changing \
         a rule is a separate owner-approved step",
    ),
    form(
        "OR REPLACE RULE",
        "takes ACCESS EXCLUSIVE on the table even when the rule is unchanged — create it \
         in a catalog-probing DO block; changing it is a separate owner-approved step",
    ),
    form(
        "OR REPLACE VIEW",
        "takes ACCESS EXCLUSIVE on the view even when its definition is unchanged — create \
         it in a catalog-probing DO block; changing it is a separate owner-approved step",
    ),
    LockingForm {
        phrase: "TRUNCATE",
        qualified_target: true,
        why: "takes ACCESS EXCLUSIVE on the table and discards its rows — boot never \
              deletes data",
    },
    LockingForm {
        phrase: "LOCK",
        qualified_target: true,
        why: "takes an explicit table lock — lifecycle::Ddl's advisory lock already \
              serializes migrators",
    },
];

/// Rule 22: the module-DDL owners. Their non-test source may not name `raw_sql` at all,
/// keeps `CREATE` DDL text only in `*_DDL` consts/statics or `Ddl::index`/`trigger`
/// arguments, passes a `*_DDL` only to `Ddl::sql`/`index`/`trigger` and a
/// `*_MIGRATIONS` only to `Ddl::migration`; their tests may not pass a `*_DDL` text to
/// `raw_sql`.
const RAW_DDL_SCOPE: [&str; 3] = ["modules/", "core/admin/", "tools/adminctl/"];

/// The crate holding the sanctioned forward-migration grammar, whose source necessarily
/// names the `ALTER TABLE` / `ADD COLUMN` phrases it parses.
const MIGRATION_FORM_OWNER: &str = "core/migrationform";

/// Rule 22 exclusions (root-relative file or dir prefix). Each must exist, so an entry
/// cannot outlive the file it excuses.
const LOCKING_DDL_EXCLUDE: [&str; 2] = [BAN_SELF_EXCLUDE, MIGRATION_FORM_OWNER];

/// The textual marker that means "this domain exposes user-facing HTTP ops" — owned by
/// [`rpc_contract_model::HTTP_OP_MARKER`] so rules 17 and 21 and every other served-surface
/// gate read one definition. Re-bound here only to keep the rule messages short.
const HTTP_OP_MARKER: &str = rpc_contract_model::HTTP_OP_MARKER;

/// A workspace package's classification, derived from its manifest path.
#[derive(Debug, Clone)]
enum Kind {
    /// `modules/<name>/` — a domain module impl.
    Module(String),
    /// `api/<name>/rpc/` — a domain's generated transport glue.
    Rpc(String),
    /// `api/<name>/api/` — a domain's pure `#[rpc]` trait contract crate (transport-free).
    Api(String),
    /// `api/<name>/events/` — a domain's `bus::define` payload/descriptor crate
    /// (transport-free, importable by any module).
    Events(String),
    /// `cmd/<name>/` — a composition-root binary (its dir name, e.g. `characters-svc`).
    Cmd(String),
    /// `demos/<name>/` — a non-shipping demo crate (monolith-only by definition).
    Demo(String),
    /// `core/<name>/` — a foundation crate (app, bus, registry, edge, …). Foundations
    /// never import a module or an `api/` crate (CLAUDE.md hard constraint 1).
    Core(String),
    /// Any other member, carrying its path from the workspace root on: one under
    /// [`MEMBER_FOLDERS`] that is none of the shapes above (`modules/a/sub/Cargo.toml`),
    /// or one outside them at no [`OTHER_PLACES`] place. Refused by rule 23, so no other
    /// rule misjudges or skips it.
    Unknown(String),
    /// `shared/<name>/` — a small leaf crate shared across seams. Rule 24 holds it to no
    /// workspace crate but another shared crate, and to no tokio, tonic or sqlx.
    Shared(String),
    /// A member at an [`OTHER_PLACES`] place (tools, weles, opscatalog, vendor).
    Other,
    /// `portal/` — the Lore portal, a standalone web binary outside Swarog's fleets.
    /// Rule 24 isolates it per [`PORTAL`].
    Portal,
    /// `tools/tracker-cli/` — the `tracker` CLI agents and users run against a gateway.
    /// Rule 24 isolates it per [`TRACKER_CLI`].
    TrackerCli,
}

/// The workspace folders whose members must have a known shape (see [`Kind`]).
const MEMBER_FOLDERS: [&str; 6] = ["api", "modules", "cmd", "demos", "core", "shared"];

/// The places a member of no known shape may live: its manifest directory relative to the
/// workspace root, where a trailing `/*` stands for one or more segments. Rule 23 refuses a
/// member at no place and a place with no member.
const OTHER_PLACES: [&str; 5] = ["tools/*", "weles", "weles/*", "opscatalog", "vendor/*"];

/// The [`OTHER_PLACES`] entry the root-relative manifest directory `dir` matches.
fn other_place(dir: &str) -> Option<&'static str> {
    OTHER_PLACES
        .iter()
        .copied()
        .find(|place| match place.strip_suffix('*') {
            Some(prefix) => dir.len() > prefix.len() && dir.starts_with(prefix),
            None => dir == *place,
        })
}

/// `manifest_path` relative to the workspace root `ws`, `/`-separated on every OS;
/// `None` for a manifest outside the root.
fn member_rel(ws: &str, manifest_path: &str) -> Option<String> {
    let ws = ws.replace('\\', "/");
    let p = manifest_path.replace('\\', "/");
    let rel = p.strip_prefix(ws.trim_end_matches('/'))?.strip_prefix('/')?;
    Some(rel.to_string())
}

/// A manifest's [`Kind`], judged by its path relative to the workspace root `ws` (both as
/// `cargo metadata` reports them): the first segment picks the folder, so the root path
/// itself may hold any segment.
fn classify(ws: &str, manifest_path: &str) -> Kind {
    let Some(rel) = member_rel(ws, manifest_path) else {
        return Kind::Unknown(manifest_path.replace('\\', "/"));
    };
    let parts: Vec<&str> = rel.split('/').collect();
    match parts.as_slice() {
        ["modules", name, "Cargo.toml"] if !name.is_empty() => Kind::Module(name.to_string()),
        ["cmd", name, "Cargo.toml"] if !name.is_empty() => Kind::Cmd(name.to_string()),
        ["demos", name, "Cargo.toml"] if !name.is_empty() => Kind::Demo(name.to_string()),
        ["core", name, "Cargo.toml"] if !name.is_empty() => Kind::Core(name.to_string()),
        ["shared", name, "Cargo.toml"] if !name.is_empty() => Kind::Shared(name.to_string()),
        ["api", name, "api", "Cargo.toml"] if !name.is_empty() => Kind::Api(name.to_string()),
        ["api", name, "events", "Cargo.toml"] if !name.is_empty() => Kind::Events(name.to_string()),
        ["api", name, "rpc", "Cargo.toml"] if !name.is_empty() => Kind::Rpc(name.to_string()),
        _ if rel == PORTAL.manifest => Kind::Portal,
        _ if rel == TRACKER_CLI.manifest => Kind::TrackerCli,
        [folder, ..] if MEMBER_FOLDERS.contains(folder) => Kind::Unknown(rel.clone()),
        [dir @ .., "Cargo.toml"] if other_place(&dir.join("/")).is_some() => Kind::Other,
        _ => Kind::Unknown(rel.clone()),
    }
}

/// Rule 23: every workspace member has a known shape (`api/<name>/{api,events,rpc}/`, or
/// `<folder>/<name>/` for the other [`MEMBER_FOLDERS`]) or sits at an [`OTHER_PLACES`]
/// place, and every place holds a member. A member of another shape would fall outside
/// every rule keyed on its kind; a place with no member is a stale allowance.
fn unknown_shape_violations(ws: &str, packages: &[serde_json::Value]) -> Vec<String> {
    let mut used: HashSet<&str> = HashSet::new();
    let mut violations = Vec::new();
    for pkg in packages {
        let name = pkg["name"].as_str().unwrap_or_default();
        let manifest = pkg["manifest_path"].as_str().unwrap_or_default();
        match classify(ws, manifest) {
            Kind::Unknown(rel) => violations.push(format!(
                "{name} at {rel} is not a known crate shape — a member under api/ is \
                 api/<name>/{{api,events,rpc}}/Cargo.toml, under modules/, cmd/, demos/, \
                 core/ or shared/ it is <folder>/<name>/Cargo.toml, or its directory is an OTHER_PLACES \
                 entry ({}); archcheck cannot check any other",
                OTHER_PLACES.join(", ")
            )),
            Kind::Other => {
                let rel = member_rel(ws, manifest).unwrap_or_default();
                if let Some(dir) = rel.strip_suffix("/Cargo.toml") {
                    used.extend(other_place(dir));
                }
            }
            _ => {}
        }
    }
    for place in OTHER_PLACES {
        if !used.contains(place) {
            violations.push(format!(
                "OTHER_PLACES lists `{place}` but no workspace member is there — drop the \
                 stale entry"
            ));
        }
    }
    violations
}

/// Rules 1+2 — the fortress rule, **no exceptions**: a `modules/<a>` impl crate may
/// never depend on another module's impl crate (`modules/<b>`), nor on a FOREIGN
/// domain's generated `<name>rpc` glue (`api/<b>/rpc`). It may import only its OWN
/// `<name>rpc`.
///
/// The edge is illegal over EVERY dependency kind — normal, build, AND dev. A test-only
/// (`kind == "dev"`) reach into a sibling module or a foreign `<name>rpc` still couples
/// two fortresses, so it is a violation exactly like a runtime import. (Legal dev-deps
/// are unaffected: a `module → core` dep — e.g. asyncevents/invalidation/app — and a
/// `module → <name>events` dep — e.g. audit's dev-deps on foreign `*events` crates —
/// classify as `Kind::Core`/`Kind::Events` and fall through the catch-all `_ => {}`
/// arm below, so they stay legal at any dep kind.)
fn module_import_violations(ws: &str, packages: &[serde_json::Value]) -> Vec<String> {
    // name -> Kind, so a dependency (named by crate name) resolves to its manifest.
    let mut by_name: HashMap<String, Kind> = HashMap::new();
    for pkg in packages {
        let name = pkg["name"].as_str().unwrap_or_default().to_string();
        let manifest = pkg["manifest_path"].as_str().unwrap_or_default();
        by_name.insert(name, classify(ws, manifest));
    }

    let mut violations = Vec::new();
    for pkg in packages {
        let manifest = pkg["manifest_path"].as_str().unwrap_or_default();
        let Kind::Module(dm) = classify(ws, manifest) else {
            continue; // only modules are constrained as consumers
        };
        for dep in pkg["dependencies"].as_array().into_iter().flatten() {
            // No dep-kind exception: a dev-dependency (tests) that reaches a sibling
            // module or a foreign `<name>rpc` couples two fortresses just as a runtime
            // import does, so BOTH arms fire regardless of `dep["kind"]`.
            let dep_name = dep["name"].as_str().unwrap_or_default();
            match by_name.get(dep_name) {
                Some(Kind::Module(other)) if other != &dm => violations.push(format!(
                    "modules/{dm} depends on modules/{other} — a module must never import another module's impl crate (use the bus or a contract)"
                )),
                Some(Kind::Rpc(domain)) if domain != &dm => violations.push(format!(
                    "modules/{dm} depends on {dep_name} (api/{domain}/rpc) — a module may import only its OWN <name>rpc glue, never a foreign domain's"
                )),
                _ => {}
            }
        }
    }
    violations
}

fn main() {
    // `cargo metadata --no-deps`: the workspace packages and root every rule reads.
    let out = Command::new(env_cargo())
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .output()
        .expect("run cargo metadata");
    if !out.status.success() {
        eprintln!(
            "archcheck: cargo metadata failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        std::process::exit(2);
    }
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout).expect("parse cargo metadata json");
    let packages = meta["packages"].as_array().expect("packages array");
    let root = workspace_root(&meta);
    // The committed lock rule 24 walks; missing, the rule reports it.
    let lock = std::fs::read_to_string(root.join("Cargo.lock"))
        .ok()
        .map(|text| parse_lock(&text));
    let report = workspace_violations(&root, packages, lock.as_ref());

    // The verdict SET, not a constant banner: rule 17 proves "every SERVED `#[http(` domain
    // is stubbed", so which domains it checked is the load-bearing half. Printed so a diff
    // of two runs shows a domain leaving the checked set instead of an unchanged "OK".
    println!(
        "archcheck rule 17: checked {} {HTTP_OP_MARKER} domains: {}",
        report.http_domains.len(),
        if report.http_domains.is_empty() {
            "<none>".to_string()
        } else {
            report.http_domains.join(", ")
        }
    );

    if report.violations.is_empty() {
        println!("archcheck: OK — every workspace member has a known crate shape or a listed place, no module→module / module→foreign-rpc edges, shipping process graphs exclude `conformancecheck`, canonical typed slots are constructed only by owner files, single front door (only gateway-svc + server host `gateway`), no Option<edge::Server> in modules/, <name>api/<name>events crates stay transport-free, no api/<name>/ crate deps another domain's api/ crate, every cmd/*-svc + server lists `metrics`, no cross-schema FKs in modules/ DDL, no inline test modules in modules/, core/bus stays sqlx-free, no module runtime-deps `asyncevents`, no EVENTS_ env knobs read inside modules/, no retired push-plane tokens (EVENTS_*/\"/events\") in workspace source, no schema-qualified asyncevents.<table> access outside the plane, no module queries a foreign module's schema in SQL, every modules/<name> boots as cmd/<name>-svc (and its svc lib.rs constructs it), demos/* imported only by cmd/server, no core/* foundation deps a module or api/ crate, every SERVED #[http( domain is stubbed in cmd/gateway-svc, every unserved #[http( domain is a reviewed rpc_contract_model::CONTRACT_ONLY entry, `edge::InvalidRequestBody` is named only by core/edge + tools/rpc-macro, push sinks are installed only by core/app, in non-test core/ + modules/ + cmd/ + tools/ + demos/ source no table-locking DDL (INDEX [CONCURRENTLY] IF NOT EXISTS / OR REPLACE TRIGGER|RULE|VIEW / ADD COLUMN / ADD IF NOT EXISTS / ALTER TABLE|INDEX / DROP TRIGGER|INDEX|POLICY|RULE / TRUNCATE|LOCK <schema>.<table>) except the one forward migration, ALTER TABLE <own schema>.<table> ADD COLUMN IF NOT EXISTS <col> <type> [NULL | DEFAULT <constant>] in a modules/<name>/ const NAME_MIGRATIONS: &str = <one literal>; whose bare name is the whole .migration( argument (no other .migration( call anywhere), in non-test modules/ + core/admin/ + tools/adminctl/ source no raw_sql, no *_DDL outside a .sql(/.index(/.trigger( argument, no *_MIGRATIONS outside a .migration( argument, and no CREATE TABLE|TEMP TABLE|TEMPORARY TABLE|UNLOGGED TABLE|INDEX|UNIQUE INDEX|TRIGGER|SCHEMA|FUNCTION|OR REPLACE FUNCTION|VIEW|MATERIALIZED VIEW|TYPE|SEQUENCE|EXTENSION text outside comments, a *_DDL item or an .index(/.trigger( argument, no raw_sql(*_DDL) in their tests, portal/ depends on no workspace crate but lore-wire and shared/ crates, tools/tracker-cli/ on shared/ crates only, no crate depends on either, and a shared/ crate depends on no workspace crate but another shared/ crate and reaches no tokio, tonic or sqlx crate through Cargo.lock, only core/loreclient depends on Lore's crates, and production source makes reqwest clients in core/outbound/src/http.rs alone");
        return;
    }
    eprintln!("archcheck: FAIL — {} violation(s):", report.violations.len());
    for v in &report.violations {
        eprintln!("  - {v}");
    }
    std::process::exit(1);
}

/// What one archcheck run found.
struct Report {
    /// Every rule's violations, in rule-call order.
    violations: Vec<String>,
    /// The `#[http(` domains rule 17 checked.
    http_domains: Vec<String>,
}

/// Every archcheck rule over one workspace, in order: `root` is the `workspace_root` and
/// `packages` the package list of its `cargo metadata --no-deps`, `lock` its parsed Cargo.lock
/// (rule 24's shared-crate walk). `main` runs exactly
/// this, so the sequence test over a fixture workspace covers every rule `main` runs.
fn workspace_violations(root: &Path, packages: &[serde_json::Value], lock: Option<&Lock>) -> Report {
    let ws = root.to_string_lossy();
    let mut violations: Vec<String> = Vec::new();
    // name -> Kind, so a dependency (named by crate name) resolves to its manifest.
    let mut by_name: HashMap<String, Kind> = HashMap::new();
    for pkg in packages {
        let name = pkg["name"].as_str().unwrap_or_default().to_string();
        let manifest = pkg["manifest_path"].as_str().unwrap_or_default();
        by_name.insert(name, classify(&ws, manifest));
    }

    // --- 23: every member under api/, modules/, cmd/, demos/ or core/ has a known
    // shape, so each rule below keyed on a crate's kind sees every crate of that kind.
    violations.extend(unknown_shape_violations(&ws, packages));

    // --- 18: conformance policy stays out of every shipping process graph ----
    // Roots are derived from cmd/* metadata: every *-svc plus the monolith server.
    // Walk normal/build edges between workspace packages once; no service list and no
    // per-root cargo-tree invocation can drift as composition roots are added.
    violations.extend(shipping_conformance_violations(&ws, packages));

    // --- 1+2: the fortress rule (no exceptions) — a module may never import
    // another module's impl crate, nor a FOREIGN domain's `<name>rpc` glue, over ANY
    // dependency kind (normal, build, OR dev). See `module_import_violations`.
    violations.extend(module_import_violations(&ws, packages));

    // --- 3: single front door — only the front processes may host the gateway ---
    // Every `cmd/*-svc` other than gateway-svc + the monolith must serve its ops ONLY
    // over the internal mTLS edge, so it must NOT depend on the `gateway` crate. Hosting
    // the FrontDoor in a domain svc duplicates the public front door and drags an accounts
    // stub in solely to feed the bearer verifier (post-port hardening, 2026-07-08).
    //
    // Scoped to every package (not just `Kind::Cmd`, Step 10): before Step 10's
    // per-process libs, `tools/checkmodules` already depended DIRECTLY on `gateway`
    // (to build its own module vec) and this check never saw it, because it only
    // scanned `Kind::Cmd` consumers — an unintentional blind spot. Now that
    // `checkmodules` reaches `gateway` only transitively (through the `cmd/gateway-svc`
    // / `cmd/server` libs' OWN direct dep, already permitted above), scanning every
    // package closes that historical gap instead of re-opening a narrower one.
    for pkg in packages {
        let manifest = pkg["manifest_path"].as_str().unwrap_or_default();
        let pkg_name = pkg["name"].as_str().unwrap_or_default();
        if let Kind::Cmd(cmd) = classify(&ws, manifest) {
            if FRONT_DOOR_HOSTS.contains(&cmd.as_str()) {
                continue; // gateway-svc + server (monolith) are the sanctioned front doors
            }
        }
        if GATEWAY_CHECKER_HOSTS.contains(&pkg_name) {
            continue; // the checker path (derived exception, Step 10) — see the const doc
        }
        for dep in pkg["dependencies"].as_array().into_iter().flatten() {
            if dep["kind"].as_str() == Some("dev") {
                continue; // a dev-dependency (tests) is not the runtime front door
            }
            if dep["name"].as_str() == Some(GATEWAY_CRATE) {
                violations.push(format!(
                    "{pkg_name} depends on `{GATEWAY_CRATE}` — the FrontDoor is hosted ONLY by \
                     the front processes (cmd/gateway-svc, cmd/server) plus the checker path \
                     (tools/checkmodules, tools/topiccheck, tools/requirecheck, \
                     tools/conformance); a domain svc never hosts it (serve ops over the \
                     internal mTLS edge, gateway-svc dispatches Remote)"
                ));
            }
        }
    }

    // --- 4: regression tripwire — Option<… edge::Server> under modules/ ------
    let modules_dir = root.join("modules");
    for line in grep_option_edge_server(&modules_dir) {
        violations.push(line);
    }

    // --- 7: regression tripwire — cross-schema FK under modules/ --------------
    for line in grep_cross_schema_fk(&modules_dir) {
        violations.push(line);
    }

    // --- 8: regression tripwire — inline test modules under modules/ ----------
    for line in grep_inline_test_modules(&modules_dir) {
        violations.push(line);
    }

    // --- 5: <name>api / <name>events contract crates stay transport-free ------
    // The contract surface (`<name>api`, `<name>events`) must be importable by any
    // module without dragging in a transport dependency; only `<name>rpc` (its own
    // module's generated glue) is allowed to touch `edge`/`remote`/raw transport crates.
    violations.extend(api_transport_violations(&ws, packages));

    // --- 5b: a crate under api/<name>/ never depends on another domain's -------
    // Each domain's contract surface is self-contained: shared vocabulary lives in a
    // core crate (`opsapi`), never in a foreign domain's api. See `api_cross_domain_violations`.
    violations.extend(api_cross_domain_violations(&ws, packages));

    // --- 9: core/bus stays engine-free (AnyTx seam) ----------------------------
    // bus must never depend on `sqlx` under ANY dep kind (normal/dev/build) — the
    // AnyTx/Delivery seam is what makes the durable contract engine-neutral, and a
    // stray dev-dep on sqlx (e.g. a "quick test") would re-couple the bus to one
    // engine even though nothing in the runtime graph depends on it.
    violations.extend(core_bus_sqlx_violations(&ws, packages));

    // --- 10: modules never runtime-dep the durable-events plane ----------------
    // The plane (`asyncevents`) is app-owned infrastructure injected at `Context`
    // construction (DB ⇒ plane), never a module dependency; a module reaching for it
    // directly would hard-wire a topology assumption. A dev-dependency stays allowed —
    // the sanctioned test-wiring pattern used across the fortress test suites.
    for pkg in packages {
        let manifest = pkg["manifest_path"].as_str().unwrap_or_default();
        let Kind::Module(dm) = classify(&ws, manifest) else {
            continue;
        };
        let deps = pkg["dependencies"].as_array().cloned().unwrap_or_default();
        if has_non_dev_dep(&deps, "asyncevents") {
            violations.push(format!(
                "modules/{dm} depends on `asyncevents` outside dev-dependencies — the durable \
                 plane is app-owned infrastructure (DB ⇒ plane at Context construction), never \
                 a module dependency; modules are topology-blind (CLAUDE.md constraint 5)"
            ));
        }
    }

    // --- 11: regression tripwire — EVENTS_ env knobs read inside modules/ ------
    for line in grep_events_env(&modules_dir) {
        violations.push(line);
    }

    // --- 14: pull-plane cutover tripwires — retired push vocabulary + plane-table
    // access. The producer-push plane (EVENTS_* env graph, POST /events sink) is gone;
    // the plane owns its tables and exposes only a narrow SQL function surface.
    for line in grep_retired_event_tokens(root) {
        violations.push(line);
    }
    for line in grep_asyncevents_sql(root) {
        violations.push(line);
    }

    // --- 15: regression tripwire — a module querying a FOREIGN module's schema in
    // SQL literals. Schema set = the fortress module dir scan; each module reaches
    // another module's data only via a capability or durable events, never direct
    // cross-schema SQL. (`asyncevents.` stays with rule 14b; cross-schema FKs with rule 7.)
    for line in grep_foreign_schema_sql(root) {
        violations.push(line);
    }

    // --- 19: canonical typed slots are constructed only by their owners ------
    // The exact fully-qualified token keeps this a narrow drift tripwire: no Rust
    // parser, alias analysis, or broad `Slot::new` false positives.
    violations.extend(grep_non_owner_slot_constructors(root));

    // --- 20: the client-400 marker is named only by its owner + its one emitter ---
    // Same shape as rule 19 and for the same reason: an invariant whose whole value is
    // "exactly one construction site" must be gated, not merely documented.
    violations.extend(grep_foreign_invalid_request_body(root));
    violations.extend(grep_foreign_push_install(root));

    // --- 6: every cmd/*-svc + the monolith main lists `metrics` ---------------
    // CLAUDE.md: "every main lists metrics::Metrics::new() for GET /metrics." The
    // durable-events plane is app-owned infrastructure, not a listed module, so there is
    // no analogous per-main dependency to enforce here.
    for pkg in packages {
        let manifest = pkg["manifest_path"].as_str().unwrap_or_default();
        let Kind::Cmd(cmd) = classify(&ws, manifest) else {
            continue; // only cmd/* binaries are constrained here
        };
        if !cmd_is_a_main(&cmd) {
            continue; // not a process main (e.g. a helper cmd/ crate, if any)
        }
        let deps = pkg["dependencies"].as_array().cloned().unwrap_or_default();
        if !has_non_dev_dep(&deps, "metrics") {
            violations.push(format!(
                "cmd/{cmd} does not depend on `metrics` — every main lists \
                 metrics::Metrics::new() for GET /metrics"
            ));
        }
    }

    // --- 12: fortress parity — every modules/<name> boots as cmd/<name>-svc ----
    // Scanned from the FILESYSTEM (dirs holding a Cargo.toml under modules/ and cmd/),
    // not from workspace metadata — the workspace `members` list is hand-maintained, so
    // a freshly created modules/<name> not yet registered there would be invisible to
    // `cargo metadata` but must still fail here. No per-module list to maintain:
    // `SVC_EXEMPT_MODULES` is the only allow-list, and it holds sanctioned EXCEPTIONS.
    // The module-dir scan is `rpc_contract_model::served_domains` — the same authority the
    // served-surface gates use — because it reports an unreadable or EMPTY modules/ as an
    // error. A local scan degrading to an empty Vec would make this parity check pass over
    // zero modules.
    let fs_cmds = crate_dirs(&root.join("cmd"));
    match rpc_contract_model::served_domains(root) {
        Ok(served) => {
            let fs_modules: Vec<String> = served.into_iter().collect();
            for line in missing_svc_violations(&fs_modules, &fs_cmds) {
                violations.push(line);
            }
        }
        Err(e) => violations.push(format!(
            "cannot list module crate dirs under {}/modules: {e} — the fortress-parity scan \
             (rule 12) cannot run",
            root.display()
        )),
    }
    // The workspace-registered module set, for the "svc actually lists its module" leg.
    let module_names: Vec<String> = packages
        .iter()
        .filter_map(
            |pkg| match classify(&ws, pkg["manifest_path"].as_str().unwrap_or_default()) {
                Kind::Module(m) => Some(m),
                _ => None,
            },
        )
        .collect();
    // …and the svc must actually LIST its module (an empty stub svc would otherwise
    // satisfy the existence check without booting the fortress).
    for pkg in packages {
        let manifest = pkg["manifest_path"].as_str().unwrap_or_default();
        let Kind::Cmd(cmd) = classify(&ws, manifest) else {
            continue;
        };
        let Some(module) = cmd.strip_suffix("-svc") else {
            continue; // the monolith `server` lists all modules by construction
        };
        if !module_names.iter().any(|m| m == module) {
            continue; // a svc with no same-named module (nothing to pair against)
        }
        let deps = pkg["dependencies"].as_array().cloned().unwrap_or_default();
        // The actual CRATE name of the module dependency — usually == the dir name, but a
        // module whose dir name is a Rust keyword renames its crate (modules/match →
        // `match_module`), so the source token must follow the crate name, not the dir.
        let module_crate = deps.iter().find_map(|dep| {
            if dep["kind"].as_str() == Some("dev") {
                return None;
            }
            let name = dep["name"].as_str().unwrap_or_default();
            match by_name.get(name) {
                Some(Kind::Module(m)) if m == module => Some(name.to_string()),
                _ => None,
            }
        });
        let Some(module_crate) = module_crate else {
            violations.push(format!(
                "cmd/{cmd} does not depend on modules/{module} — a domain svc must boot \
                 its own module (fortress rule, CLAUDE.md constraint 2)"
            ));
            continue; // no crate to reference-check against
        };
        // …and the svc's lib.rs must actually CONSTRUCT its module — a Cargo dep alone
        // (checked above) can be present while `modules()` never boxes the module. Heuristic
        // source tripwire (same caveat class as `is_inline_test_mod`): a boundary-checked
        // `<crate>::` token anywhere in cmd/<name>-svc/src/lib.rs is the evidence.
        let lib_path = root.join("cmd").join(&cmd).join("src").join("lib.rs");
        if !svc_lib_references_module(&lib_path, &module_crate) {
            violations.push(format!(
                "cmd/{cmd} depends on module '{module}' but src/lib.rs never references \
                 '{module_crate}::' — modules() likely doesn't construct it"
            ));
        }
    }

    // --- 13: demos stay non-shipping — only cmd/server may import a demos/* crate ---
    // A demo crate (demos/webui, demos/shop) is compiled + runnable but deliberately monolith-only;
    // any other consumer (a domain module, gateway-svc, another svc) would promote it
    // to shipping surface without anyone deciding that.
    for pkg in packages {
        let manifest = pkg["manifest_path"].as_str().unwrap_or_default();
        let consumer = classify(&ws, manifest);
        if matches!(&consumer, Kind::Cmd(c) if c == DEMO_HOST) {
            continue; // the monolith is the sanctioned demo host
        }
        for dep in pkg["dependencies"].as_array().into_iter().flatten() {
            if dep["kind"].as_str() == Some("dev") {
                continue;
            }
            let dep_name = dep["name"].as_str().unwrap_or_default();
            if let Some(Kind::Demo(demo)) = by_name.get(dep_name) {
                violations.push(format!(
                    "{} depends on demos/{demo} — a demo crate is non-shipping and may be \
                     hosted ONLY by cmd/{DEMO_HOST} (the monolith)",
                    pkg["name"].as_str().unwrap_or_default()
                ));
            }
        }
    }

    // --- 16: core purity — a foundation never imports a module or an api/ crate ---
    // CLAUDE.md hard constraint 1: "Foundations (core/*) never depend on a module or an
    // `api/` crate. Dependency only ever points module → core." Enforced here as the dual
    // of rules 1+2 (which constrain modules as consumers): for every `Kind::Core(_)`
    // package, any NON-dev dependency resolving to a module or a contract crate
    // (`<name>api`/`<name>events`/`<name>rpc`) or a demo inverts the dependency arrow.
    for pkg in packages {
        let manifest = pkg["manifest_path"].as_str().unwrap_or_default();
        let Kind::Core(core) = classify(&ws, manifest) else {
            continue; // only core/* foundations are constrained as consumers here
        };
        for dep in pkg["dependencies"].as_array().into_iter().flatten() {
            if dep["kind"].as_str() == Some("dev") {
                continue; // a dev-dependency (tests) is not the runtime import graph
            }
            let dep_name = dep["name"].as_str().unwrap_or_default();
            let kind = match by_name.get(dep_name) {
                Some(Kind::Module(_)) => "modules",
                Some(Kind::Api(_)) => "api/<name>/api",
                Some(Kind::Events(_)) => "api/<name>/events",
                Some(Kind::Rpc(_)) => "api/<name>/rpc",
                Some(Kind::Demo(_)) => "demos",
                _ => continue,
            };
            violations.push(format!(
                "core/{core} depends on `{dep_name}` ({kind}) — a foundation never imports a \
                 module or an api/ crate; dependency only ever points module → core \
                 (CLAUDE.md hard constraint 1)"
            ));
        }
    }

    // --- 17: gateway describe-fetch coverage — every #[http( domain is stubbed in gateway-svc ---
    // A domain that exposes user-facing HTTP ops must be reachable from the front door.
    // Since D2 (routing-as-data) the gateway builds its op route table NOT from a
    // compile-time `<name>rpc` route import but from each peer's runtime `__describe`
    // manifest. The `remote::Stub::new("<name>", …)` in cmd/gateway-svc no longer
    // contributes the domain's ROUTES — it contributes that provider's PEER_SLOT address
    // set, which is exactly what the describe fetch iterates: one PEER_SLOT entry per
    // provider = one `__describe` call = that domain's routes lit up. A `#[http(` domain in
    // `api/<name>/api/src/lib.rs` with no `Stub::new("<name>", …)` therefore contributes NO
    // PEER_SLOT entry, the describe fetch never dials it, and it would 404 through the
    // gateway in the split while working in the monolith — the classic split-only
    // regression, unchanged in cost by the mechanism swap. Extra stubs (apikeys is stubbed
    // for the API-key capability, not an HTTP domain) are fine; only a MISSING one is a gap.
    //
    // Coverage story (why this + one other guard is sufficient, no third needed): "no
    // #[http] domain silently unreachable in the data-driven gateway" decomposes into two
    // necessary conditions, each owned by exactly one static guard —
    //   (1) the gateway FETCHES the domain's describe  ← THIS rule (a PEER_SLOT entry per
    //       #[http( domain, so the describe pass reaches it), and its semantic complement
    //       `checkmodules::tests::gateway_stubs_every_http_domain` (real module list);
    //   (2) the fetched manifest is COMPLETE  ← routecheck invariant 5 (DESCRIBE-COMPLETE,
    //       `describe_completeness_findings`): every #[http] op a svc serves on its edge is
    //       in that svc's `__describe`, fail-closed if a module forgot DESCRIBE_SLOT.
    // Fetch-coverage (1) × manifest-completeness (2) = every #[http] op of every #[http]
    // domain reaches the route table. routecheck's SERVE-PARITY (invariant 3) + the
    // DESCRIBE-EXTRA reverse diff are the further backstops that the served edge actually
    // exists. Textual complement to `checkmodules::tests::gateway_stubs_every_http_domain`,
    // which builds the real module list and checks `Module::name()`.
    let gateway_lib =
        std::fs::read_to_string(root.join("cmd").join("gateway-svc").join("src").join("lib.rs")).unwrap_or_default();
    let (http_domains, http_scan_errors) = http_op_domains(root);
    violations.extend(http_scan_errors);
    for line in gateway_stub_coverage_violations(&http_domains, &gateway_lib) {
        violations.push(line);
    }

    // --- 21: the served-surface exemption set is explicit and self-checking.
    // Rule 17 (and checkmodules, opscatalog-gen, csharp-client-gen, conformance) SKIP a
    // domain with no `modules/<domain>`. That skip is only sound while the module's dir
    // name equals the api/ dir name: `api/social` implemented as `modules/socialgraph`
    // would be skipped by all five gates — no gateway stub demanded, no ops-catalog row,
    // no provider, no input policy — and 404 through the gateway in the split while
    // working in the monolith. `rpc_contract_model::CONTRACT_ONLY` is the written-down
    // list of sanctioned skips and this rule fails both an UNLISTED skip and a STALE
    // entry (module landed, or the contract's HTTP surface is gone).
    violations.extend(rpc_contract_model::contract_only_violations(root));

    // --- 22: boot-time DDL never locks an existing table ------------------------
    // Non-test source under core/, modules/, cmd/, tools/ and demos/ (not api/) may not
    // hold a `LOCKING_DDL_FORMS` phrase: the create-if-missing forms lock the table even
    // when the object exists (`lifecycle::Ddl` probes first instead), the ALTER/DROP/
    // TRUNCATE forms lock it and alter or drop live data, and LOCK takes a table lock the
    // Ddl advisory lock makes unnecessary. The one exception is the forward migration
    // `ALTER TABLE <own schema>.<table> ADD COLUMN IF NOT EXISTS …` in a `*_MIGRATIONS`
    // const passed to `Ddl::migration` (which probes the column first). Module-DDL owners
    // keep CREATE text in `*_DDL` items or `Ddl::index`/`trigger` arguments, pass
    // `*_DDL` only to `Ddl::sql`/`index`/`trigger` and `*_MIGRATIONS` only to
    // `Ddl::migration`, and never use `raw_sql` outside tests. A textual
    // tripwire, not a SQL parser: it matches literal phrases and calls by method name
    // (receiver unchecked), so text assembled by format!/concat! is not seen.
    violations.extend(missing_scope_violations(root));
    violations.extend(grep_locking_ddl(root));

    // --- 24: isolated members stay outside Swarog -----------------------------
    // portal/ depends on no workspace crate but lore-wire and shared/ crates, tools/tracker-cli/ on
    // shared/ crates only, and nothing depends on either; lore-wire depends on no workspace crate, a shared/ crate
    // on none but another shared/ crate and reaches no tokio, tonic or sqlx crate through
    // Cargo.lock. See `isolation_violations`.
    violations.extend(isolation_violations(&ws, packages, lock));

    // --- 25: Lore's own crates have one owner ---------------------------------
    violations.extend(lore_crates::lore_crate_violations(&ws, packages));

    // --- 26: production HTTP clients have one builder --------------------------
    violations.extend(http_clients::http_client_violations(root));

    Report {
        violations,
        http_domains,
    }
}

/// The workspace root directory from `cargo metadata`.
fn workspace_root(meta: &serde_json::Value) -> std::path::PathBuf {
    let root = meta["workspace_root"].as_str().expect("workspace_root").to_string();
    std::path::PathBuf::from(root)
}

/// Honour `CARGO` (set when invoked via `cargo run`) so the right toolchain's cargo is
/// used; fall back to `cargo` on `PATH`.
fn env_cargo() -> String {
    std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string())
}

/// The names of every immediate subdirectory of `dir` that holds a `Cargo.toml` — the
/// filesystem's own answer to "which crates live under cmd/", independent of whether
/// they're registered as workspace members yet. The `modules/` answer is
/// [`rpc_contract_model::served_domains`], which fails loudly on an empty scan instead of
/// degrading to an empty list.
fn crate_dirs(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.path().is_dir() && e.path().join("Cargo.toml").is_file())
        .filter_map(|e| e.file_name().to_str().map(String::from))
        .collect()
}

/// Rule 9: `core/bus` (package name `bus`, classified `Kind::Core("bus")`) must never
/// depend on `sqlx` under ANY dep kind (normal/dev/build) — see the call site's comment
/// for the AnyTx/Delivery-seam rationale. If NO package matches the target (rename/move),
/// that absence is itself a violation — the rule must fail loudly, never silently scan
/// nothing (the original `Kind::Other` regression).
fn core_bus_sqlx_violations(ws: &str, packages: &[serde_json::Value]) -> Vec<String> {
    let mut violations = Vec::new();
    let mut target_found = false;
    for pkg in packages {
        // Name + path must stay in sync with the real crate; the exactly-one-target
        // check below is the tripwire that turns a rename/move into a loud FAIL.
        if pkg["name"].as_str() != Some("bus") {
            continue;
        }
        let manifest = pkg["manifest_path"].as_str().unwrap_or_default();
        if !matches!(classify(ws, manifest), Kind::Core(ref n) if n == "bus") {
            continue; // sanity: only the core/bus package is in scope
        }
        target_found = true;
        for dep in pkg["dependencies"].as_array().into_iter().flatten() {
            if dep["name"].as_str() == Some("sqlx") {
                violations.push("core/bus must stay engine-free (AnyTx seam): found dep `sqlx`".to_string());
            }
        }
    }
    if !target_found {
        violations.push(
            "archcheck rule 9 found no core/bus package to scan (package `bus` at \
             core/bus/Cargo.toml) — the crate was renamed or moved; update the rule's \
             target or restore core/bus"
                .to_string(),
        );
    }
    violations
}

/// Fortress-parity check (rule 12): every `modules/<name>` (minus the sanctioned
/// [`SVC_EXEMPT_MODULES`]) must have a `cmd/<name>-svc` composition root. Inputs are
/// the module dir names ([`rpc_contract_model::served_domains`]) and cmd dir names
/// ([`crate_dirs`]), so the check follows the folders themselves — no per-module list to
/// maintain.
fn missing_svc_violations(modules: &[String], cmds: &[String]) -> Vec<String> {
    modules
        .iter()
        .filter(|m| !SVC_EXEMPT_MODULES.contains(&m.as_str()))
        .filter_map(|m| {
            let svc = format!("{m}-svc");
            if cmds.iter().any(|c| c == &svc) {
                None
            } else {
                Some(format!(
                    "modules/{m} has no cmd/{svc} — every domain module must compile + boot \
                     as its own svc process (fortress rule, CLAUDE.md constraint 2); add \
                     cmd/{svc}, add its typed service to tools/processctl/src/fleet.rs, and add \
                     a named tools/splitproof assertion (the fortress build derives its package \
                     set from cmd/*-svc) \
                     or discuss a sanctioned exemption"
                ))
            }
        })
        .collect()
}

/// Heuristic tripwire (rule 12, G2 leg): true if `lib_path` (a `cmd/<name>-svc/src/lib.rs`)
/// references the boundary-checked token `<module>::` on any non-comment line — evidence
/// the svc's `modules()` actually constructs its module (e.g.
/// `Box::new(characters::Characters::new())`). A source token scan, NOT a full parse (same
/// caveat class as [`is_inline_test_mod`]): a module reached only through a re-export alias
/// could false-negative, but no such shape exists in the tree. An unreadable/absent lib.rs
/// yields `false` (a domain svc always has one — its absence is itself worth flagging).
///
/// Semantic complement: `tools/checkmodules::tests::each_svc_constructs_its_own_module`
/// actually builds each svc's real module list and asserts a `Module::name()` match —
/// same rule, different failure class (this one is a source-layer text scan that runs
/// without executing module code; that one executes `modules()` and inspects real
/// `Module` values).
fn svc_lib_references_module(lib_path: &Path, module: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(lib_path) else {
        return false;
    };
    let token = format!("{module}::");
    text.lines().any(|line| {
        let t = line.trim_start();
        !t.starts_with("//") && contains_boundary_checked(line, &token)
    })
}

/// Every SERVED domain whose contracts declare at least one
/// [`rpc_contract_model::HTTP_OP_MARKER`] (`#[http(`) — i.e. the domain exposes
/// user-facing HTTP ops AND something can answer the call. The domain name is the
/// `api/<name>` DIR name, which IS the provider/stub name (see [`HTTP_OP_MARKER`]).
///
/// The `#[http(` scan itself is [`rpc_contract_model::http_op_domains`] — the same
/// authority rule 21 uses for the contract-only allow-list, so the two rules can never
/// disagree about which domains have an HTTP surface.
///
/// "Served" is [`rpc_contract_model::served_domains`]: a domain with contracts but no
/// `modules/<name>` has nothing to answer a call, so requiring a gateway stub for it would
/// force the module into the contracts' commit. The stub is required from the commit that
/// adds the module; rule 21 is what keeps that skip from being a silent hole.
///
/// Returns `(domains, errors)`. An unreadable source is an ERROR line, never a silently
/// absent domain — a permission blip must not turn this rule vacuous.
fn http_op_domains(root: &Path) -> (Vec<String>, Vec<String>) {
    let (all, mut errors) = rpc_contract_model::http_op_domains(root);
    let served = match rpc_contract_model::served_domains(root) {
        Ok(served) => served,
        Err(e) => {
            errors.push(format!(
                "cannot list served domains under {}/modules: {e} — the `{HTTP_OP_MARKER}` domain \
                 scan (rule 17) cannot run",
                root.display()
            ));
            return (Vec::new(), errors);
        }
    };
    let domains = all.into_iter().filter(|d| served.contains(d)).collect();
    (domains, errors)
}

/// True if `gateway_lib` (the text of `cmd/gateway-svc/src/lib.rs`) constructs a
/// `remote::Stub` whose FIRST argument is the string literal `"<name>"`. Both stub
/// constructors count: `Stub::new(` (a capability/route stub) and `Stub::describe_peer(` (the
/// D2 peer-only stub — provides nothing, contributes only the `PEER_SLOT` entry the describe
/// fetch iterates). Either is sufficient PEER_SLOT coverage for a `#[http(` domain. rustfmt
/// puts the stub name on the line AFTER the `(`, so a flat `contains` would miss it — each
/// site is inspected with leading whitespace (the newline included) trimmed off before
/// matching the literal.
fn gateway_stubs_domain(gateway_lib: &str, name: &str) -> bool {
    let needle = format!("\"{name}\"");
    ["Stub::new(", "Stub::describe_peer("].iter().any(|marker| {
        find_all(gateway_lib, marker)
            .into_iter()
            .any(|i| gateway_lib[i + marker.len()..].trim_start().starts_with(&needle))
    })
}

/// Rule 17: a violation per `#[http(`-bearing `http_domains` entry that has no
/// `remote::Stub::new("<name>", …)` in `gateway_lib` (gateway-svc's lib.rs text). The stub
/// contributes that provider's PEER_SLOT address set — the entry the D2 describe fetch
/// iterates — NOT the domain's routes (those come from `__describe`). Extra stubs are fine
/// — only a MISSING one (no PEER_SLOT entry ⇒ no describe fetch ⇒ unreachable) is reported.
/// Factored out so it is unit-testable without a filesystem walk.
fn gateway_stub_coverage_violations(http_domains: &[String], gateway_lib: &str) -> Vec<String> {
    http_domains
        .iter()
        .filter(|d| !gateway_stubs_domain(gateway_lib, d))
        .map(|d| {
            format!(
                "domain `{d}` exposes HTTP ops (`{HTTP_OP_MARKER}` in api/{d}/api/src/lib.rs) \
                 but cmd/gateway-svc/src/lib.rs has no `Stub::new(\"{d}\"` or \
                 `Stub::describe_peer(\"{d}\"` — add `remote::Stub::describe_peer(\"{d}\", ...)` \
                 (the D2 peer-only stub — routes come from `__describe`) or \
                 `remote::Stub::new(\"{d}\", ...)` (if it also provides a sync capability) to \
                 cmd/gateway-svc/src/lib.rs so its PEER_SLOT entry is present and the gateway's \
                 `__describe` fetch reaches it, lighting up its user-facing routes Remote in \
                 the split"
            )
        })
        .collect()
}

/// True if a `cmd/<dir>` crate is a process main subject to the "every main lists
/// `metrics`" rule: every `*-svc` plus the monolith `server` (not a helper `cmd/` crate,
/// if one is ever added).
fn cmd_is_a_main(dir: &str) -> bool {
    dir.ends_with("-svc") || dir == "server"
}

/// One violation per shipping `cmd/*` root whose transitive normal/build workspace
/// dependency graph reaches the tool-owned conformance policy crate.
fn shipping_conformance_violations(ws: &str, packages: &[serde_json::Value]) -> Vec<String> {
    let package_by_name: HashMap<&str, &serde_json::Value> = packages
        .iter()
        .filter_map(|package| Some((package["name"].as_str()?, package)))
        .collect();
    let mut violations = Vec::new();

    for root in packages {
        let manifest = root["manifest_path"].as_str().unwrap_or_default();
        let Kind::Cmd(cmd) = classify(ws, manifest) else {
            continue;
        };
        if !cmd_is_a_main(&cmd) {
            continue;
        }
        let root_name = root["name"].as_str().unwrap_or_default();
        let mut queue = VecDeque::from([(root_name, vec![root_name.to_string()])]);
        let mut seen = HashSet::from([root_name]);
        let mut found = None;

        while let Some((name, path)) = queue.pop_front() {
            let Some(package) = package_by_name.get(name) else {
                continue;
            };
            for dependency in package["dependencies"].as_array().into_iter().flatten() {
                if dependency["kind"].as_str() == Some("dev") {
                    continue;
                }
                let Some(dependency_name) = dependency["name"].as_str() else {
                    continue;
                };
                let mut dependency_path = path.clone();
                dependency_path.push(dependency_name.to_string());
                if dependency_name == CONFORMANCE_POLICY_PACKAGE {
                    found = Some(dependency_path);
                    break;
                }
                if package_by_name.contains_key(dependency_name) && seen.insert(dependency_name) {
                    queue.push_back((dependency_name, dependency_path));
                }
            }
            if found.is_some() {
                break;
            }
        }

        if let Some(path) = found {
            violations.push(format!(
                "cmd/{cmd} shipping dependency graph reaches `{CONFORMANCE_POLICY_PACKAGE}` via {} \
                 — conformance policy belongs only in tools/conformance; shipping modules may \
                 expose factual probes but never depend on its policy types",
                path.join(" -> ")
            ));
        }
    }
    violations
}

/// Returns whether `deps` (a `cargo metadata` package's `"dependencies"` array) contains
/// a NON-dev dependency named `name`. A dev-dependency (tests) is not part of the
/// runtime import graph.
fn has_non_dev_dep(deps: &[serde_json::Value], name: &str) -> bool {
    deps.iter()
        .any(|dep| dep["kind"].as_str() != Some("dev") && dep["name"].as_str() == Some(name))
}

/// Returns the names of every NON-dev dependency in `deps` that appears in
/// `FORBIDDEN_API_DEPS` — the transport crates a `<name>api` contract crate must never
/// import.
fn forbidden_api_deps(deps: &[serde_json::Value]) -> Vec<String> {
    deps.iter()
        .filter(|dep| dep["kind"].as_str() != Some("dev"))
        .filter_map(|dep| dep["name"].as_str())
        .filter(|name| FORBIDDEN_API_DEPS.contains(name))
        .map(String::from)
        .collect()
}

/// Rule 5: a `<name>api` or `<name>events` crate has no non-dev dependency in
/// `FORBIDDEN_API_DEPS`. Finding no such crate is itself a violation, so a `classify`
/// change cannot turn the rule into a check of nothing.
fn api_transport_violations(ws: &str, packages: &[serde_json::Value]) -> Vec<String> {
    let mut violations = Vec::new();
    let mut checked = 0;
    for pkg in packages {
        let manifest = pkg["manifest_path"].as_str().unwrap_or_default();
        let (label, domain) = match classify(ws, manifest) {
            Kind::Api(domain) => ("api", domain),
            Kind::Events(domain) => ("events", domain),
            _ => continue, // only <name>api / <name>events contract crates are constrained here
        };
        checked += 1;
        let deps = pkg["dependencies"].as_array().cloned().unwrap_or_default();
        for dep_name in forbidden_api_deps(&deps) {
            violations.push(format!(
                "api/{domain}/{label} depends on `{dep_name}` — a <name>{label} contract crate \
                 must stay transport-free (pure traits/payloads, importable by any module); \
                 transport belongs in <name>rpc, never <name>{label}"
            ));
        }
    }
    if checked == 0 {
        violations.push(
            "no api/<name>/api or api/<name>/events crate found in cargo metadata — the \
             transport-free contract rule (5) would check nothing"
                .to_string(),
        );
    }
    violations
}

/// Rule 5b: a crate under `api/<a>/` (`<a>api`, `<a>events`, `<a>rpc`) may not have a
/// non-dev dependency on a crate under `api/<b>/` for another domain `b`. The set of
/// domain crates is every workspace package `classify` places under `api/<name>/`, so a
/// new domain is covered without a list; finding none is itself a violation. Core crates
/// (`opsapi` included) classify as `Kind::Core` and stay allowed; a dev-dependency (tests)
/// is not the contract surface.
fn api_cross_domain_violations(ws: &str, packages: &[serde_json::Value]) -> Vec<String> {
    fn api_domain(kind: &Kind) -> Option<(&'static str, &str)> {
        match kind {
            Kind::Api(d) => Some(("api", d)),
            Kind::Events(d) => Some(("events", d)),
            Kind::Rpc(d) => Some(("rpc", d)),
            _ => None,
        }
    }
    let by_name: HashMap<&str, Kind> = packages
        .iter()
        .map(|pkg| {
            let name = pkg["name"].as_str().unwrap_or_default();
            (name, classify(ws, pkg["manifest_path"].as_str().unwrap_or_default()))
        })
        .collect();

    let mut violations = Vec::new();
    let mut checked = 0;
    for pkg in packages {
        let pkg_kind = classify(ws, pkg["manifest_path"].as_str().unwrap_or_default());
        let Some((label, domain)) = api_domain(&pkg_kind) else {
            continue;
        };
        checked += 1;
        for dep in pkg["dependencies"].as_array().into_iter().flatten() {
            if dep["kind"].as_str() == Some("dev") {
                continue;
            }
            let dep_name = dep["name"].as_str().unwrap_or_default();
            let Some((dep_label, other)) = by_name.get(dep_name).and_then(api_domain) else {
                continue;
            };
            if other != domain {
                violations.push(format!(
                    "api/{domain}/{label} depends on {dep_name} (api/{other}/{dep_label}) — a \
                     domain's api crates never reference another domain's; shared vocabulary \
                     belongs in a core crate such as opsapi"
                ));
            }
        }
    }
    if checked == 0 {
        violations.push(
            "no api/<name>/{api,events,rpc} crate found in cargo metadata — the cross-domain \
             api rule (5b) would check nothing"
                .to_string(),
        );
    }
    violations
}

/// Returns the start byte-index of every non-overlapping occurrence of `pat` in `text`.
fn find_all(text: &str, pat: &str) -> Vec<usize> {
    let mut hits = Vec::new();
    let mut start = 0;
    while let Some(pos) = text[start..].find(pat) {
        hits.push(start + pos);
        start += pos + pat.len();
    }
    hits
}

/// Every schema name declared via `CREATE SCHEMA IF NOT EXISTS <s>;` in `text`.
fn create_schemas(text: &str) -> Vec<String> {
    let marker = "CREATE SCHEMA IF NOT EXISTS ";
    find_all(text, marker)
        .into_iter()
        .filter_map(|i| {
            let rest = &text[i + marker.len()..];
            let end = rest.find(';')?;
            Some(rest[..end].trim().to_string())
        })
        .collect()
}

/// Every schema name referenced via `REFERENCES <schema>.<table>` in `text`.
fn references_schemas(text: &str) -> Vec<String> {
    let marker = "REFERENCES ";
    find_all(text, marker)
        .into_iter()
        .filter_map(|i| {
            let rest = &text[i + marker.len()..];
            let end = rest.find('.')?;
            Some(rest[..end].trim().to_string())
        })
        .collect()
}

/// Every runtime-named schema a file creates as `CREATE SCHEMA {name}` (a format placeholder,
/// as a scratch-schema test fixture builds). A `REFERENCES {name}.…` to that same placeholder
/// stays inside the schema the file created; a placeholder the file never creates is still a
/// finding.
fn placeholder_schemas(text: &str) -> Vec<String> {
    let marker = "CREATE SCHEMA ";
    find_all(text, marker)
        .into_iter()
        .filter_map(|i| {
            let rest = &text[i + marker.len()..];
            let rest = rest.strip_prefix("IF NOT EXISTS ").unwrap_or(rest);
            let name = rest.split(|c: char| c.is_whitespace() || c == ';' || c == '"').next()?;
            let ident = name.strip_prefix('{')?.strip_suffix('}')?;
            let is_ident = !ident.is_empty() && ident.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            is_ident.then(|| name.to_string())
        })
        .collect()
}

/// Cross-schema FK check for one file's `text` (fact 8). `own_schema_fallback` is the
/// `modules/<name>` path segment, used both as the sanity-check target for a declared
/// schema and as the fallback "own schema" for a file with no DDL at all (a REFERENCES
/// there shouldn't happen, but if it does we still need an "own schema" to compare
/// against).
///
/// Hard-asserts (rather than silently mis-checking) the assumption the whole checker
/// rests on: a file declares AT MOST ONE schema, and when it does, the schema name
/// equals the owning module's directory name. Either violation is reported as a
/// "checker assumption violated" finding instead of a (potentially wrong) FK verdict.
fn cross_schema_fk_violations(text: &str, own_schema_fallback: &str) -> Vec<String> {
    let schemas = create_schemas(text);
    let own = match schemas.as_slice() {
        [] => own_schema_fallback.to_string(),
        [only] if only == own_schema_fallback => only.clone(),
        [only] => {
            return vec![format!(
                "checker assumption violated: declares schema `{only}` but lives under \
                 modules/{own_schema_fallback}/ — archcheck assumes CREATE SCHEMA name == \
                 the owning module's directory name"
            )];
        }
        many => {
            return vec![format!(
                "checker assumption violated: {} CREATE SCHEMA declarations ({many:?}) in one \
                 file — archcheck assumes exactly one per file",
                many.len()
            )];
        }
    };
    let scratch = placeholder_schemas(text);
    references_schemas(text)
        .into_iter()
        .filter(|s| s != &own && !scratch.contains(s))
        .map(|s| {
            format!(
                "REFERENCES {s}.… crosses from schema `{own}` into schema `{s}` — a relation to \
                 another module must be a plain id column, never a cross-schema FK \
                 (CLAUDE.md constraint 10)"
            )
        })
        .collect()
}

/// The `modules/<name>` path segment owning `file`, given the `modules/` root `dir`.
fn module_name_from_path(dir: &Path, file: &Path) -> Option<String> {
    file.strip_prefix(dir)
        .ok()?
        .components()
        .next()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
}

/// Walks `dir` for `.rs` files and returns a cross-schema-FK violation per file, using
/// [`cross_schema_fk_violations`] against the file's owning module directory name.
fn grep_cross_schema_fk(dir: &Path) -> Vec<String> {
    let mut hits = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let Some(module_name) = module_name_from_path(dir, &path) else {
                    continue;
                };
                for msg in cross_schema_fk_violations(&text, &module_name) {
                    hits.push(format!("{}: {msg}", path.display()));
                }
            }
        }
    }
    hits
}

/// If `line` contains a `mod` keyword (token-bounded, never a substring of a longer
/// identifier) immediately followed by the identifier `tests` or `<x>_tests`, returns
/// the byte offset in `line` right after that identifier. Used to discriminate a real
/// `mod tests`/`mod foo_tests` declaration from unrelated text (e.g. a `fn test_x()`,
/// which never matches — there is no `mod` keyword to find).
fn mod_test_ident_end(line: &str) -> Option<usize> {
    let idx = line.find("mod ")?;
    if idx > 0 {
        let prev = line.as_bytes()[idx - 1] as char;
        if prev.is_alphanumeric() || prev == '_' {
            return None; // "mod " is a suffix of a longer identifier, not the keyword
        }
    }
    let rest = &line[idx + 4..];
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let ident = &rest[..end];
    if ident == "tests" || (ident.ends_with("_tests") && ident != "_tests") {
        Some(idx + 4 + end)
    } else {
        None
    }
}

/// Given `lines` starting AT a line containing a `mod tests`/`mod <x>_tests` token
/// (`lines[0]`), decides whether it's an inline test-module body (`{ ... }`, violation)
/// or a declaration (`;`, pass — routed to `src/tests.rs` / `src/<file>_tests.rs`).
/// Implements the plan's str algorithm exactly (fact 9): take the substring after the
/// module identifier, `trim_start()`, and inspect the first byte; if that remainder is
/// empty (rustfmt-legal brace-on-next-line), peek the next non-blank line instead.
fn is_inline_test_mod(lines: &[&str]) -> bool {
    let Some(first) = lines.first() else {
        return false;
    };
    let Some(end) = mod_test_ident_end(first) else {
        return false;
    };
    let remainder = first[end..].trim_start();
    if let Some(c) = remainder.chars().next() {
        return c == '{';
    }
    for line in lines.iter().skip(1) {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        return t.starts_with('{');
    }
    false // brace never found — don't guess, don't flag
}

/// Walks `dir` for `.rs` files (skipping `tests.rs` / `*_tests.rs`, which are the
/// sanctioned homes for test bodies — CLAUDE.md constraint 10) and returns a violation
/// per inline `mod tests { ... }` / `mod <x>_tests { ... }` body found via
/// [`is_inline_test_mod`]. Comment lines are skipped, mirroring `grep_option_edge_server`.
fn grep_inline_test_modules(dir: &Path) -> Vec<String> {
    let mut hits = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if file_name == "tests.rs" || file_name.ends_with("_tests.rs") {
                continue; // the sanctioned homes for test bodies
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let lines: Vec<&str> = text.lines().collect();
            for (i, line) in lines.iter().enumerate() {
                let t = line.trim_start();
                if t.starts_with("//") {
                    continue; // skip comments/doc — code only
                }
                if mod_test_ident_end(line).is_some() && is_inline_test_mod(&lines[i..]) {
                    hits.push(format!(
                        "{}:{}: inline test module body — tests must live in src/tests.rs or \
                         src/<file>_tests.rs, never inline (CLAUDE.md constraint 10)",
                        path.display(),
                        i + 1
                    ));
                }
            }
        }
    }
    hits
}

/// Walks `dir` for `.rs` files and returns a message per NON-comment line that pairs
/// `Option<` with `edge::Server` — the resurrected topology leak. A tripwire: a false
/// alarm (a stray mention) is cheaper than a silent regression.
fn grep_option_edge_server(dir: &Path) -> Vec<String> {
    let mut hits = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                for (i, line) in text.lines().enumerate() {
                    let t = line.trim_start();
                    if t.starts_with("//") {
                        continue; // skip comments/doc — code only
                    }
                    if let (Some(o), Some(e)) = (line.find("Option<"), line.find("edge::Server")) {
                        if o < e {
                            hits.push(format!(
                                "{}:{}: Option<… edge::Server> — the topology leak Step 3 removed must not return to modules/",
                                path.display(),
                                i + 1
                            ));
                        }
                    }
                }
            }
        }
    }
    hits
}

/// True if `text` contains `pat` at a position whose PRECEDING byte is not an
/// identifier character (`[A-Za-z0-9_]`) — i.e. `pat` starts a fresh identifier rather
/// than continuing a longer one (e.g. `EVENTS_` inside `ASYNCEVENTS_READY`). A match at
/// byte offset 0 always counts (nothing precedes it).
fn contains_boundary_checked(text: &str, pat: &str) -> bool {
    find_all(text, pat).into_iter().any(|i| {
        i == 0 || {
            let prev = text.as_bytes()[i - 1] as char;
            !(prev.is_alphanumeric() || prev == '_')
        }
    })
}

/// Walks `dir` for `.rs` files and returns a message per NON-comment line containing a
/// boundary-checked `EVENTS_` match — an `EVENTS_*` env knob read directly inside
/// `modules/`. Modules are topology-blind (CLAUDE.md constraint 5): env-addressed
/// wiring like `EVENTS_ORIGIN`/`EVENTS_SUBSCRIBERS` belongs only in `cmd/*` composition
/// roots. The boundary check is required because a naive substring match also hits
/// `ASYNCEVENTS_READY` (a real, legitimate identifier) — see
/// [`contains_boundary_checked`].
fn grep_events_env(dir: &Path) -> Vec<String> {
    let mut hits = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                for (i, line) in text.lines().enumerate() {
                    let t = line.trim_start();
                    if t.starts_with("//") {
                        continue; // skip comments/doc — code only
                    }
                    if contains_boundary_checked(line, "EVENTS_") {
                        hits.push(format!(
                            "{}:{}: EVENTS_ env knob read inside modules/ — modules are \
                             topology-blind (CLAUDE.md constraint 5); env-addressed wiring \
                             belongs only in cmd/* composition roots",
                            path.display(),
                            i + 1
                        ));
                    }
                }
            }
        }
    }
    hits
}

/// The `root`-relative path of `file`, backslashes normalized to `/` — so a prefix
/// match like [`BAN_SELF_EXCLUDE`] is OS-independent.
fn workspace_rel(root: &Path, file: &Path) -> String {
    file.strip_prefix(root)
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Collects every `.rs` file under the [`WORKSPACE_SRC_DIRS`] of `root`, skipping any
/// whose `root`-relative path starts with one of `skip_prefixes`. The two pull-plane
/// bans below share this walk; each applies its own per-line rule.
fn workspace_rs_files(root: &Path, skip_prefixes: &[&str]) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for dir in WORKSPACE_SRC_DIRS {
        let mut stack = vec![root.join(dir)];
        while let Some(d) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&d) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let rel = workspace_rel(root, &path);
                if skip_prefixes.iter().any(|p| rel.starts_with(p)) {
                    continue;
                }
                out.push(path);
            }
        }
    }
    out
}

fn slot_constructor_violations(rel: &str, text: &str) -> Vec<String> {
    if SLOT_OWNER_FILES.contains(&rel) {
        return Vec::new();
    }
    // Deliberately a cheap exact-token tripwire, not Rust parsing or alias analysis:
    // whitespace-split spellings and renamed imports are out of scope. The qualified
    // constructor is forbidden workspace-wide; the bare imported spelling is checked
    // only where no canonical slot may be declared at all (modules and cmd roots).
    let check_bare = rel.starts_with("modules/") || rel.starts_with("cmd/");
    text.lines()
        .enumerate()
        .filter(|(_, line)| {
            let trimmed = line.trim_start();
            !trimmed.starts_with("//")
                && !trimmed.starts_with('"')
                && (line.contains(SLOT_CONSTRUCTOR)
                    || (check_bare
                        && line.match_indices(BARE_SLOT_CONSTRUCTOR).any(|(start, _)| {
                            line[..start]
                                .chars()
                                .next_back()
                                .is_none_or(|ch| !(ch == '_' || ch.is_alphanumeric()))
                        })))
        })
        .map(|(line, _)| {
            format!(
                "{rel}:{}: constructs a canonical contribution slot \
                 outside its owning contract/core file — use the owner's exported slot constant",
                line + 1
            )
        })
        .collect()
}

/// The `edge::InvalidRequestBody` ban for ONE file (root-relative `rel` + its `text`),
/// factored out so it is unit-testable without a filesystem walk. Owner crates
/// ([`INVALID_REQUEST_BODY_OWNERS`]) are exempt wholesale. Comment lines are exempt so
/// the mechanism can be DOCUMENTED anywhere it matters; everything else — a module, a
/// `cmd` root, another tool — naming the type at all is a violation, which also covers
/// the `use edge::InvalidRequestBody as X;` alias-then-construct dodge that a
/// constructor-only tripwire would miss.
fn invalid_request_body_violations(rel: &str, text: &str) -> Vec<String> {
    if INVALID_REQUEST_BODY_OWNERS.iter().any(|owner| rel.starts_with(owner)) {
        return Vec::new();
    }
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim_start().starts_with("//") && line.contains(INVALID_REQUEST_BODY_MARKER))
        .map(|(line, _)| {
            format!(
                "{rel}:{}: names `edge::InvalidRequestBody` outside `core/edge` and \
                 `tools/rpc-macro` — that marker is what turns a peer's handler failure into \
                 a client-facing 400, and it is valid at exactly ONE construction site (the \
                 generated server adapter's request-payload decode). A hand-written \
                 construction forges a 400 for a possibly server-side fault; return an \
                 ordinary error instead and let it stay a 5xx",
                line + 1
            )
        })
        .collect()
}

/// Flags a `Push::install` call outside [`PUSH_INSTALL_OWNERS`]. Comment lines are
/// exempt so the rule can be documented anywhere; the token is matched in both spellings
/// a caller can reach it by (`Push::install(` and the `.push().install(` accessor chain).
fn push_install_violations(rel: &str, text: &str) -> Vec<String> {
    if PUSH_INSTALL_OWNERS.iter().any(|owner| rel.starts_with(owner)) {
        return Vec::new();
    }
    // Test files are exempt: the rule protects the PRODUCTION wiring path, and a
    // `tests.rs` is not compiled into a shipping binary, so it cannot bypass
    // `app::run`'s at-most-one check. Exercising the seam is what pins it (Step 8/9).
    // The same file-name convention the inline-test-module rule routes to.
    if let Some(name) = rel.rsplit('/').next() {
        if name == "tests.rs" || name.ends_with("_tests.rs") {
            return Vec::new();
        }
    }
    text.lines()
        .enumerate()
        .filter(|(_, line)| {
            let t = line.trim_start();
            !t.starts_with("//") && (t.contains("Push::install(") || t.contains(".install("))
        })
        .filter(|(_, line)| line.contains("push") || line.contains("Push::install("))
        .map(|(line, _)| {
            format!(
                "{rel}:{}: installs a push sink outside `core/app` — a sink reaches the \
                 process through `push::SINK_SLOT`, which `app::run` drains and checks for \
                 at-most-one. Installing directly bypasses that check and makes a second \
                 wiring invisible; contribute to the slot instead",
                line + 1
            )
        })
        .collect()
}

fn grep_foreign_push_install(root: &Path) -> Vec<String> {
    let mut findings = Vec::new();
    for path in workspace_rs_files(root, &[BAN_SELF_EXCLUDE]) {
        let rel = workspace_rel(root, &path);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        findings.extend(push_install_violations(&rel, &text));
    }
    findings
}

fn grep_foreign_invalid_request_body(root: &Path) -> Vec<String> {
    let mut findings = Vec::new();
    for path in workspace_rs_files(root, &[BAN_SELF_EXCLUDE]) {
        let rel = workspace_rel(root, &path);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        findings.extend(invalid_request_body_violations(&rel, &text));
    }
    findings
}

fn grep_non_owner_slot_constructors(root: &Path) -> Vec<String> {
    let mut findings = Vec::new();
    for path in workspace_rs_files(root, &[BAN_SELF_EXCLUDE]) {
        let rel = workspace_rel(root, &path);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        findings.extend(slot_constructor_violations(&rel, &text));
    }
    findings
}

/// True if `file` (root-relative) is a test file exempt from the SQL ban: `tests.rs`,
/// `*_tests.rs`, or any file under a `tests/` directory — the sanctioned homes for test
/// code, which may reach plane tables to set up / assert fixtures.
fn is_test_source(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    name == "tests.rs" || name.ends_with("_tests.rs") || rel.split('/').any(|seg| seg == "tests")
}

/// `text` with every whitespace run collapsed to one space — a `\`-newline string
/// continuation and the `\n`/`\r`/`\t` escapes count as whitespace, so a statement split
/// across a multi-line literal reads as one line — plus the 1-based source line of each
/// output byte.
fn collapse_ws(text: &str) -> (String, Vec<usize>) {
    let (out, lines, _) = collapse_ws_mapped(text);
    (out, lines)
}

/// [`collapse_ws`] plus the byte offset in `text` of each output byte.
fn collapse_ws_mapped(text: &str) -> (String, Vec<usize>, Vec<usize>) {
    let mut out = String::with_capacity(text.len());
    let mut lines = Vec::with_capacity(text.len());
    let mut src = Vec::with_capacity(text.len());
    let mut line = 1;
    let mut pending_ws = None;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let ws = if c == '\\' {
            match chars.peek() {
                Some((_, 'n' | 'r' | 't')) => {
                    chars.next();
                    true
                }
                Some((_, '\n' | '\r')) => true,
                _ => false,
            }
        } else {
            c.is_whitespace()
        };
        if ws {
            if c == '\n' {
                line += 1;
            }
            pending_ws.get_or_insert(at);
            continue;
        }
        if let Some(ws_at) = pending_ws.take() {
            if !out.is_empty() {
                out.push(' ');
                lines.push(line);
                src.push(ws_at);
            }
        }
        out.push(c);
        lines.extend(std::iter::repeat_n(line, c.len_utf8()));
        src.extend(at..at + c.len_utf8());
    }
    (out, lines, src)
}

/// True if `rel` is (or lies under) a [`LOCKING_DDL_EXCLUDE`] entry.
fn locking_ddl_excluded(rel: &str) -> bool {
    LOCKING_DDL_EXCLUDE
        .iter()
        .any(|p| rel == *p || rel.strip_prefix(p).is_some_and(|rest| rest.starts_with('/')))
}

/// Rule 22 for ONE file (root-relative `rel` + its `text`). Under [`LOCKING_DDL_SCOPE`]:
/// a [`LOCKING_DDL_FORMS`] phrase as whole words anywhere in NON-TEST source (comments
/// included, case-insensitive), except `ALTER TABLE` / `ADD COLUMN` inside a forward
/// migration [`migrations::sanctioned_migration_spans`] accepts, and any `.migration(` call
/// whose argument is not such a migration's bare name
/// ([`migrations::migration_call_violations`]). Under [`RAW_DDL_SCOPE`]:
/// in NON-TEST source any `raw_sql` token (call, import or alias), any `*_DDL`
/// identifier outside comments, its own definition and a `.sql(` / `.index(` /
/// `.trigger(` argument, any `*_MIGRATIONS` identifier outside comments, its own
/// definition and a `.migration(` argument, and any
/// [`DDL_CREATE_PHRASES`] text outside comments, a `*_DDL` item and an `.index(` /
/// `.trigger(` argument; in TEST source only a `raw_sql(` whose argument is a `*_DDL`
/// const/static, so a test helper cannot bypass the module's `migrate`. Out-of-scope
/// and [`LOCKING_DDL_EXCLUDE`] paths yield none.
fn locking_ddl_violations(rel: &str, text: &str) -> Vec<String> {
    if !LOCKING_DDL_SCOPE.iter().any(|p| rel.starts_with(p)) || locking_ddl_excluded(rel) {
        return Vec::new();
    }
    let test = is_test_source(rel);
    let (collapsed, lines, src) = collapse_ws_mapped(text);
    let upper = collapsed.to_ascii_uppercase();
    let mut out = Vec::new();
    // Tests keep raw locking forms as positive controls for the runner.
    let forms: &[LockingForm] = if test { &[] } else { &LOCKING_DDL_FORMS };
    let sanctioned = if test {
        Vec::new()
    } else {
        migrations::sanctioned_migration_spans(rel, text)
    };
    for f in forms {
        for at in find_all_words(&upper, f.phrase) {
            if f.qualified_target && !qualified_target_follows(&upper[at + f.phrase.len()..]) {
                continue;
            }
            if migrations::SANCTIONED_PHRASES.contains(&f.phrase) && sanctioned.iter().any(|s| s.contains(&src[at])) {
                continue;
            }
            out.push(format!("{rel}:{}: `{}` {}", lines[at], f.phrase, f.why));
        }
    }
    if !test {
        out.extend(migrations::migration_call_violations(rel, text));
    }
    if !RAW_DDL_SCOPE.iter().any(|p| rel.starts_with(p)) {
        return out;
    }
    let ddl_args = raw_sql_ddl_args(&collapsed);
    for (at, arg) in &ddl_args {
        out.push(format!(
            "{rel}:{}: `raw_sql({arg})` runs module DDL outside the bounded, \
             advisory-locked runner — use lifecycle::Ddl (index/trigger/sql)",
            lines[*at]
        ));
    }
    if test {
        return out;
    }
    for at in find_all_words(&collapsed, "raw_sql") {
        if ddl_args.iter().any(|(ddl_at, _)| *ddl_at == at) {
            continue;
        }
        out.push(format!(
            "{rel}:{}: `raw_sql` in module-DDL owner code runs SQL outside the bounded, \
             advisory-locked runner — run DDL through lifecycle::Ddl (index/trigger/sql)",
            lines[at]
        ));
    }
    for (at, path) in guarded_ident_escapes(text, &DDL_IDENT) {
        out.push(format!(
            "{rel}:{}: `{path}` is used outside a `.sql(` / `.index(` / `.trigger(` \
             argument — module DDL runs only through lifecycle::Ddl; pass the const \
             straight to it (e.g. `.sql(&SCHEMA_DDL)` for a LazyLock)",
            line_of(text, at)
        ));
    }
    for (at, path) in guarded_ident_escapes(text, &MIGRATIONS_IDENT) {
        out.push(format!(
            "{rel}:{}: `{path}` is used outside a `.migration(` argument — a forward \
             migration runs only through lifecycle::Ddl::migration; pass the const straight \
             to it",
            line_of(text, at)
        ));
    }
    for (at, phrase) in stray_ddl_text(text) {
        out.push(format!(
            "{rel}:{}: `{phrase}` text outside a `*_DDL` const/static and outside an \
             `.index(` / `.trigger(` argument can reach Postgres without lifecycle::Ddl — \
             move it into a `*_DDL` const passed to `Ddl::sql`, or inline it in \
             `Ddl::index` / `Ddl::trigger`",
            line_of(text, at)
        ));
    }
    out
}

/// True if `rest` (uppercase, collapsed, right after a qualified-target form) starts with
/// a schema-qualified name `<ident>.<ident>`, after optional `TABLE` and `ONLY` keywords.
fn qualified_target_follows(rest: &str) -> bool {
    let mut rest = rest.trim_start();
    for kw in ["TABLE ", "ONLY "] {
        rest = rest.strip_prefix(kw).unwrap_or(rest);
    }
    let bytes = rest.as_bytes();
    let schema = bytes.iter().take_while(|&&b| is_ident_byte(b)).count();
    schema > 0 && bytes.get(schema) == Some(&b'.') && bytes.get(schema + 1).is_some_and(|&b| is_ident_byte(b))
}

/// Byte ranges of every `//` and `/* */` comment in `text` — plus every string/char
/// literal when `literals` — found by [`skip_literal_or_comment`], so comment markers
/// inside a string literal do not count.
fn lexed_spans(text: &str, literals: bool) -> Vec<std::ops::Range<usize>> {
    let b = text.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if let Some(end) = skip_literal_or_comment(text, i) {
            if literals || b[i] == b'/' {
                spans.push(i..end);
            }
            i = end;
            continue;
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    spans
}

fn comment_spans(text: &str) -> Vec<std::ops::Range<usize>> {
    lexed_spans(text, false)
}

/// Byte ranges of every `use` item in `text` (through its closing `;`).
fn use_item_spans(text: &str) -> Vec<std::ops::Range<usize>> {
    let b = text.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if let Some(end) = skip_literal_or_comment(text, i) {
            i = end;
            continue;
        }
        if (i == 0 || !is_ident_byte(b[i - 1])) && text[i..].starts_with("use ") {
            let end = end_at_depth_zero(text, i, b';');
            spans.push(i..end);
            i = end;
            continue;
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    spans
}

/// The 1-based line of byte offset `at` in `text`.
fn line_of(text: &str, at: usize) -> usize {
    text.as_bytes()[..at].iter().filter(|&&b| b == b'\n').count() + 1
}

/// If a comment or a string/char literal starts at byte `i` of `text`, the offset just
/// past it. A lexer for span-finding only: a lifetime yields `None`, an unterminated
/// literal runs to the end.
fn skip_literal_or_comment(text: &str, i: usize) -> Option<usize> {
    let b = text.as_bytes();
    let rest = &b[i..];
    if rest.starts_with(b"//") {
        return Some(text[i..].find('\n').map_or(b.len(), |n| i + n));
    }
    if rest.starts_with(b"/*") {
        return Some(text[i + 2..].find("*/").map_or(b.len(), |n| i + 2 + n + 2));
    }
    let mut q = i;
    if i == 0 || !is_ident_byte(b[i - 1]) {
        let mut j = i;
        if b[j] == b'b' {
            j += 1;
        }
        if b.get(j) == Some(&b'r') {
            let mut k = j + 1;
            while b.get(k) == Some(&b'#') {
                k += 1;
            }
            if b.get(k) == Some(&b'"') {
                let close = format!("\"{}", "#".repeat(k - j - 1));
                return Some(text[k + 1..].find(&close).map_or(b.len(), |n| k + 1 + n + close.len()));
            }
        }
        if b.get(j) == Some(&b'"') {
            q = j;
        }
    }
    if b[q] == b'"' {
        let mut k = q + 1;
        while k < b.len() {
            match b[k] {
                b'\\' => k += 2,
                b'"' => return Some(k + 1),
                _ => k += 1,
            }
        }
        return Some(b.len());
    }
    if b[i] == b'\'' {
        if b.get(i + 1) == Some(&b'\\') {
            // An escape is at least two bytes, so `'\''` closes on its third quote.
            return text.get(i + 3..)?.find('\'').map(|n| i + 3 + n + 1);
        }
        let c = text[i + 1..].chars().next()?;
        let close = i + 1 + c.len_utf8();
        return (b.get(close) == Some(&b'\'')).then_some(close + 1);
    }
    None
}

/// The offset just past the first `stop` byte at bracket depth 0 at or after `from`,
/// skipping comments and literals (the end of `text` if there is none).
fn end_at_depth_zero(text: &str, from: usize, stop: u8) -> usize {
    let b = text.as_bytes();
    let mut depth = 0i32;
    let mut i = from;
    while i < b.len() {
        if let Some(end) = skip_literal_or_comment(text, i) {
            i = end;
            continue;
        }
        match b[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        if depth <= 0 && b[i] == stop {
            return i + 1;
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    b.len()
}

/// Byte ranges of every `const`/`static` item in `text` whose name ends `suffix`
/// (through its closing `;`), with the item's name.
fn suffixed_item_spans<'t>(text: &'t str, suffix: &str) -> Vec<(&'t str, std::ops::Range<usize>)> {
    let b = text.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if let Some(end) = skip_literal_or_comment(text, i) {
            i = end;
            continue;
        }
        if i == 0 || !is_ident_byte(b[i - 1]) {
            for kw in ["const ", "static "] {
                let Some(rest) = text[i..].strip_prefix(kw) else {
                    continue;
                };
                let rest = rest.trim_start();
                let rest = rest.strip_prefix("mut ").map_or(rest, str::trim_start);
                let name_len = rest.bytes().take_while(|&c| is_ident_byte(c)).count();
                if rest[..name_len].ends_with(suffix) {
                    spans.push((&rest[..name_len], i..end_at_depth_zero(text, i, b';')));
                }
            }
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    spans
}

/// Byte ranges of the argument list of every `.<method>(` call in `text` for `method`
/// in `methods`.
fn call_arg_spans(text: &str, methods: &[&str]) -> Vec<std::ops::Range<usize>> {
    let b = text.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if let Some(end) = skip_literal_or_comment(text, i) {
            i = end;
            continue;
        }
        if b[i] == b'.' {
            for m in methods {
                let after = i + 1 + m.len();
                if !text[i + 1..].starts_with(m) || b.get(after).is_some_and(|&c| is_ident_byte(c)) {
                    continue;
                }
                let open = after + (text[after..].len() - text[after..].trim_start().len());
                if b.get(open) == Some(&b'(') {
                    spans.push(open..end_at_depth_zero(text, open, b')'));
                }
            }
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    spans
}

/// Byte ranges of `text` allowed to carry `guarded`'s identifiers: every item whose
/// name ends with its suffix, and the argument list of every call of its methods.
fn guarded_spans(text: &str, guarded: &GuardedIdent) -> Vec<std::ops::Range<usize>> {
    let mut spans: Vec<_> = suffixed_item_spans(text, guarded.suffix)
        .into_iter()
        .map(|(_, span)| span)
        .collect();
    spans.extend(call_arg_spans(text, guarded.methods));
    spans
}

/// Rule 22: DDL keywords whose text module-DDL owner code may hold only inside a
/// [`guarded_spans`] span of [`DDL_IDENT`] (minus the `.sql(` argument), so an inline `sqlx::query("CREATE …")` cannot bypass
/// `lifecycle::Ddl`.
const DDL_CREATE_PHRASES: [&str; 15] = [
    "CREATE TABLE",
    "CREATE TEMP TABLE",
    "CREATE TEMPORARY TABLE",
    "CREATE UNLOGGED TABLE",
    "CREATE INDEX",
    "CREATE UNIQUE INDEX",
    "CREATE TRIGGER",
    "CREATE SCHEMA",
    "CREATE FUNCTION",
    "CREATE OR REPLACE FUNCTION",
    "CREATE VIEW",
    "CREATE MATERIALIZED VIEW",
    "CREATE TYPE",
    "CREATE SEQUENCE",
    "CREATE EXTENSION",
];

/// Every [`DDL_CREATE_PHRASES`] hit in `text` (whole words, case-insensitive, whitespace
/// collapsed) outside every comment, `*_DDL` item and `.index(` / `.trigger(` argument
/// list: `(source byte offset, phrase)`.
fn stray_ddl_text(text: &str) -> Vec<(usize, &'static str)> {
    let (collapsed, _, src) = collapse_ws_mapped(text);
    let upper = collapsed.to_ascii_uppercase();
    let mut spans: Vec<_> = suffixed_item_spans(text, DDL_IDENT.suffix)
        .into_iter()
        .map(|(_, span)| span)
        .collect();
    spans.extend(call_arg_spans(text, &["index", "trigger"]));
    spans.extend(comment_spans(text));
    let mut out = Vec::new();
    for phrase in DDL_CREATE_PHRASES {
        for at in find_all_words(&upper, phrase) {
            let at = src[at];
            if !spans.iter().any(|s| s.contains(&at)) {
                out.push((at, phrase));
            }
        }
    }
    out
}

/// A family of rule-22 identifiers that may reach Postgres only through named
/// `lifecycle::Ddl` builder methods.
pub(crate) struct GuardedIdent {
    /// The identifier suffix (`_DDL`, `_MIGRATIONS`).
    pub(crate) suffix: &'static str,
    /// The `Ddl` methods whose argument may name one.
    pub(crate) methods: &'static [&'static str],
    /// A direct `raw_sql(` argument is reported by [`raw_sql_ddl_args`] instead.
    raw_sql_reported_apart: bool,
}

/// Create-only module DDL: `Ddl::sql` / `index` / `trigger`.
pub(crate) const DDL_IDENT: GuardedIdent = GuardedIdent {
    suffix: "_DDL",
    methods: &["sql", "index", "trigger"],
    raw_sql_reported_apart: true,
};

/// The sanctioned forward migrations: `Ddl::migration` only.
pub(crate) const MIGRATIONS_IDENT: GuardedIdent = GuardedIdent {
    suffix: "_MIGRATIONS",
    methods: &["migration"],
    raw_sql_reported_apart: false,
};

/// Every `guarded` identifier in `text` that escapes the runner: `(byte offset, path as
/// written)`. Not escapes: comments and string/char literals (a mention, not a use), a
/// `use` item (the imported name is checked where it is used), anything inside a
/// suffixed item or an argument of one of its methods, and for `*_DDL` a direct
/// `raw_sql(` argument (reported by [`raw_sql_ddl_args`]).
fn guarded_ident_escapes(text: &str, guarded: &GuardedIdent) -> Vec<(usize, String)> {
    let bytes = text.as_bytes();
    let mut spans = guarded_spans(text, guarded);
    spans.extend(lexed_spans(text, true));
    spans.extend(use_item_spans(text));
    let mut out = Vec::new();
    for at in find_all(text, guarded.suffix) {
        let end = at + guarded.suffix.len();
        if end < bytes.len() && is_ident_byte(bytes[end]) {
            continue;
        }
        let path_start = text[..at]
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))
            .map_or(0, |i| i + 1);
        if spans.iter().any(|s| s.contains(&path_start)) {
            continue;
        }
        let call = text[..path_start].trim_end_matches(|c: char| c == '&' || c == '*' || c.is_whitespace());
        if let Some(callee) = call.strip_suffix('(').map(str::trim_end) {
            let raw_sql_call = callee
                .strip_suffix("raw_sql")
                .is_some_and(|head| head.bytes().next_back().is_none_or(|b| !is_ident_byte(b)));
            if raw_sql_call && guarded.raw_sql_reported_apart {
                continue;
            }
        }
        out.push((path_start, text[path_start..end].to_string()));
    }
    out
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// [`find_all`] hits of `pat` that are not glued to an identifier byte on either side.
fn find_all_words(text: &str, pat: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    find_all(text, pat)
        .into_iter()
        .filter(|&at| {
            let end = at + pat.len();
            (at == 0 || !is_ident_byte(bytes[at - 1])) && (end == bytes.len() || !is_ident_byte(bytes[end]))
        })
        .collect()
}

/// Every `raw_sql(` in whitespace-collapsed `text` whose argument is a (possibly
/// borrowed or `&*`-dereferenced, possibly path-qualified, possibly `AssertSqlSafe(..)`-
/// wrapped) identifier whose last segment ends in `_DDL`: `(byte offset of the call,
/// argument without spaces)`. sqlx 0.9 takes non-literal SQL only through
/// `AssertSqlSafe`, so a `*_DDL` that is not a `&'static str` reaches `raw_sql` wrapped.
fn raw_sql_ddl_args(text: &str) -> Vec<(usize, String)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    for at in find_all(text, "raw_sql") {
        if at > 0 && is_ident_byte(bytes[at - 1]) {
            continue;
        }
        let rest = text[at + "raw_sql".len()..].trim_start();
        let Some(rest) = rest.strip_prefix('(') else {
            continue;
        };
        let rest = rest.trim_start();
        let wrapper_len = rest.bytes().take_while(|&b| is_ident_byte(b) || b == b':').count();
        let (wrapped, rest) = match rest[wrapper_len..].trim_start().strip_prefix('(') {
            Some(inner) if rest[..wrapper_len].rsplit("::").next() == Some("AssertSqlSafe") => {
                (true, inner.trim_start())
            }
            _ => (false, rest),
        };
        let deref_len = rest
            .bytes()
            .take_while(|&b| b == b'&' || b == b'*' || b == b' ')
            .count();
        let (deref, rest) = rest.split_at(deref_len);
        let path_len = rest.bytes().take_while(|&b| is_ident_byte(b) || b == b':').count();
        let path = &rest[..path_len];
        if path.rsplit("::").next().is_some_and(|last| last.ends_with("_DDL")) {
            let arg = format!("{}{path}", deref.replace(' ', ""));
            out.push((at, if wrapped { format!("AssertSqlSafe({arg})") } else { arg }));
        }
    }
    out
}

/// Rule 22's self-check: one violation per `excluded` entry that no longer exists under
/// `root`, so the exclusion list cannot silently outlive the files it excuses.
fn missing_exclusion_violations(root: &Path, excluded: &[&str]) -> Vec<String> {
    excluded
        .iter()
        .filter(|p| !root.join(p).exists())
        .map(|p| {
            format!(
                "{p}: listed in LOCKING_DDL_EXCLUDE but does not exist — drop or fix the \
                 entry so the locking-DDL rule (rule 22) cannot excuse a path that is gone"
            )
        })
        .collect()
}

/// Rule 22's scope self-check: one violation per [`LOCKING_DDL_SCOPE`] or
/// [`RAW_DDL_SCOPE`] directory missing under `root`, so a rename cannot silently empty
/// the scan.
fn missing_scope_violations(root: &Path) -> Vec<String> {
    LOCKING_DDL_SCOPE
        .iter()
        .chain(RAW_DDL_SCOPE.iter())
        .filter(|p| !root.join(p.trim_end_matches('/')).is_dir())
        .map(|p| {
            format!(
                "{p}: a locking-DDL rule (rule 22) scope directory that does not exist — fix \
                 the scope entry so the rule does not silently scan nothing"
            )
        })
        .collect()
}

fn grep_locking_ddl(root: &Path) -> Vec<String> {
    let mut findings = missing_exclusion_violations(root, &LOCKING_DDL_EXCLUDE);
    findings.extend(migrations::migration_form_dependency_violations(root));
    for path in workspace_rs_files(root, &[]) {
        let rel = workspace_rel(root, &path);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        findings.extend(locking_ddl_violations(&rel, &text));
    }
    findings
}

/// Bans the retired producer-push vocabulary ([`RETIRED_EVENT_TOKENS`]) anywhere in
/// workspace source — INCLUDING comments, because a comment naming `EVENTS_SUBSCRIBERS`
/// or `POST "/events"` documents delivery machinery that no longer exists. The archcheck
/// crate itself is excluded ([`BAN_SELF_EXCLUDE`]): it necessarily names these tokens.
fn grep_retired_event_tokens(root: &Path) -> Vec<String> {
    let mut hits = Vec::new();
    for path in workspace_rs_files(root, &[BAN_SELF_EXCLUDE]) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for (i, line) in text.lines().enumerate() {
            for tok in RETIRED_EVENT_TOKENS {
                if line.contains(tok) {
                    hits.push(format!(
                        "{}:{}: retired push-plane token `{tok}` — the producer-push event \
                         plane (EVENTS_* env graph + POST /events sink) was replaced by the \
                         pull plane; no shipping source may name it (plan Steps 3-4)",
                        path.display(),
                        i + 1
                    ));
                }
            }
        }
    }
    hits
}

/// Every schema-qualified `asyncevents.<ident>` reference in `line` that is NOT an
/// allowlisted plane-function call ([`ASYNCEVENTS_SQL_ALLOW`]). Left-boundary checked so
/// a longer identifier ending in `asyncevents` never false-positives (a Rust path uses
/// `asyncevents::`, never `asyncevents.`, so a dot means SQL). Returns the referenced
/// object name(s). Factored out so it is unit-testable without a filesystem walk.
fn forbidden_asyncevents_refs(line: &str) -> Vec<String> {
    let marker = "asyncevents.";
    find_all(line, marker)
        .into_iter()
        .filter_map(|i| {
            if i > 0 {
                let prev = line.as_bytes()[i - 1] as char;
                if prev.is_alphanumeric() || prev == '_' {
                    return None; // continuation of a longer identifier, not schema-qualified
                }
            }
            let after = &line[i + marker.len()..];
            if ASYNCEVENTS_SQL_ALLOW.iter().any(|f| after.starts_with(f)) {
                return None; // an allowlisted plane-function call
            }
            let end = after
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(after.len());
            Some(after[..end].to_string())
        })
        .collect()
}

/// SQL context keywords that legitimately precede a schema-qualified table name
/// (`FROM inventory.items`, `INSERT INTO rating.ratings`, …). `DELETE FROM` is listed
/// explicitly for clarity even though its trailing `FROM` alone already matches.
const SQL_CONTEXT_KEYWORDS: &[&str] = &["FROM", "JOIN", "INTO", "UPDATE", "DELETE FROM", "TABLE", "EXISTS"];

/// True if `before` (the line text immediately preceding a `<schema>.` token) ends —
/// ignoring trailing whitespace — with one of [`SQL_CONTEXT_KEYWORDS`]
/// (case-insensitive), the keyword itself left-token-bounded so `XFROM` never counts as
/// `FROM`. This is the gate that separates real query text from the false-positive
/// minefield (topic literals, method-id strings) — neither of those is preceded by a
/// SQL keyword.
fn preceded_by_sql_keyword(before: &str) -> bool {
    let trimmed = before.trim_end();
    SQL_CONTEXT_KEYWORDS.iter().any(|kw| {
        let Some(head) = trimmed.len().checked_sub(kw.len()) else {
            return false;
        };
        // `get` (not slicing) so a non-char-boundary head can't panic on UTF-8 text.
        let Some(tail) = trimmed.get(head..) else {
            return false;
        };
        if !tail.eq_ignore_ascii_case(kw) {
            return false;
        }
        head == 0 || {
            let prev = trimmed.as_bytes()[head - 1] as char;
            !(prev.is_alphanumeric() || prev == '_')
        }
    })
}

/// Every FOREIGN-schema SQL reference in `line`: a `<schema>.` token that (a) names a
/// module OTHER than `own`, (b) starts a fresh identifier (left-boundary checked, so
/// `myinventory.` never matches), and (c) is immediately preceded — ignoring whitespace —
/// by a SQL context keyword ([`preceded_by_sql_keyword`]). Returns the offending schema
/// name(s). Factored out so it is unit-testable without a filesystem walk.
///
/// The keyword gate is deliberate: it catches real query text (`FROM inventory.items`,
/// `INSERT INTO rating.ratings`, `EXISTS (SELECT 1 FROM apikeys.keys)`) while ignoring the
/// dotted tokens that would otherwise false-positive — topic literals
/// (`'config.changed'` as an `append_event` arg) and method ids (`"characters.create"`),
/// none of which are preceded by a SQL keyword.
///
/// DECLARED LIMITATION — the scan is LINE-SCOPED: a multi-line SQL string that splits the
/// keyword from the schema token (`… FROM\n  other.items`) escapes the rule, because the
/// `FROM` and `other.` live on different lines. No such split exists in the tree today;
/// this is a drift tripwire, not full coverage (that stays with the deferred DB-role
/// isolation).
fn foreign_schema_sql_refs(line: &str, own: &str, schemas: &[String]) -> Vec<String> {
    let mut hits = Vec::new();
    for s in schemas {
        if s == own {
            continue; // a module may freely query its OWN schema
        }
        let marker = format!("{s}.");
        for i in find_all(line, &marker) {
            if i > 0 {
                let prev = line.as_bytes()[i - 1] as char;
                if prev.is_alphanumeric() || prev == '_' {
                    continue; // continuation of a longer identifier, not schema-qualified
                }
            }
            if preceded_by_sql_keyword(&line[..i]) {
                hits.push(s.clone());
            }
        }
    }
    hits
}

/// Bans a module querying ANOTHER module's Postgres schema in SQL literals (finding 7,
/// scoped tripwire). The schema set is the fortress module dir scan
/// ([`rpc_contract_model::served_domains`]); each module (own = its dir name) may name
/// only its OWN schema in a SQL
/// keyword context. `asyncevents.` stays with [`grep_asyncevents_sql`] and cross-schema
/// FKs (`REFERENCES`) with [`grep_cross_schema_fk`] — this rule owns the read/write query
/// surface (FROM/JOIN/INTO/UPDATE/…). Comment lines and test sources are skipped (same
/// policy as `grep_asyncevents_sql`: tests may build cross-schema fixtures). See
/// [`foreign_schema_sql_refs`] for the declared line-scope limitation.
fn grep_foreign_schema_sql(root: &Path) -> Vec<String> {
    let modules_root = root.join("modules");
    // `served_domains`, not a local dir scan: the schema set IS the rule's target list, so
    // an unreadable or empty modules/ must be a loud finding, never zero targets scanned.
    let schemas: Vec<String> = match rpc_contract_model::served_domains(root) {
        Ok(served) => served.into_iter().collect(),
        Err(e) => {
            return vec![format!(
                "cannot list module crate dirs under {}: {e} — the foreign-schema SQL scan \
                 cannot run",
                modules_root.display()
            )];
        }
    };
    let mut hits = Vec::new();
    for own in &schemas {
        let mut stack = vec![modules_root.join(own).join("src")];
        while let Some(d) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&d) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let rel = workspace_rel(root, &path);
                if is_test_source(&rel) {
                    continue; // tests may build cross-schema fixtures
                }
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                for (i, line) in text.lines().enumerate() {
                    if line.trim_start().starts_with("//") {
                        continue; // skip comments/doc — code only
                    }
                    for schema in foreign_schema_sql_refs(line, own, &schemas) {
                        hits.push(format!(
                            "{}:{}: SQL references foreign schema `{schema}.` — module `{own}` \
                             may query only its OWN schema; a relation to another module is a \
                             plain id column resolved via capability or durable events \
                             (CLAUDE.md constraint 10)",
                            path.display(),
                            i + 1
                        ));
                    }
                }
            }
        }
    }
    hits
}

/// Bans schema-qualified `asyncevents.` table access in workspace source outside the
/// plane crate (`core/asyncevents`, which owns the operator operations), the split-proof
/// harness (`tools/splitproof`), the `eventctl seed-mockup` fixture (one file, so the
/// rest of `eventctl` still goes through `asyncevents::admin`), and test files — with
/// the sole exception of the allowlisted plane-function calls. Comment lines are skipped
/// (like the other tripwires): `asyncevents.` legitimately appears in prose describing
/// the plane function. The plane owns its tables; a module reaches them only through the
/// function surface.
fn grep_asyncevents_sql(root: &Path) -> Vec<String> {
    let mut hits = Vec::new();
    let skip = [
        BAN_SELF_EXCLUDE,
        "core/asyncevents",
        "tools/splitproof",
        "tools/eventctl/src/seed.rs",
    ];
    for path in workspace_rs_files(root, &skip) {
        let rel = workspace_rel(root, &path);
        if is_test_source(&rel) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for (i, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue; // skip comments/doc — code only
            }
            for object in forbidden_asyncevents_refs(line) {
                hits.push(format!(
                    "{}:{}: schema-qualified `asyncevents.{object}` — the durable-events plane \
                     owns its tables; a module reaches them only through the plane function \
                     surface ({}), never direct SQL",
                    path.display(),
                    i + 1,
                    ASYNCEVENTS_SQL_ALLOW.join(", ")
                ));
            }
        }
    }
    hits
}
