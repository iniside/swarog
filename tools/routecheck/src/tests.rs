use super::*;
use opsapi::{AuthReq, RetryMode};

static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Builds a minimal fixture `Operation` — only the fields `overlap_findings` reads
/// (`method`/`verb`/`path`) matter; the rest are filler.
fn fixture_op(method: &str, verb: &str, path: &str) -> Operation {
    Operation {
        method: method.into(),
        verb: verb.into(),
        path: path.into(),
        auth: AuthReq::None,
        success: 200,
        retry_mode: RetryMode::Never,
    }
}

/// Invariant 4 (OVERLAP), the C17 fixture: `GET /x/{id}` and `GET /x/me` are
/// SHAPE-different (a wildcard vs a literal at the same position) but
/// REQUEST-SET-overlapping — a request to `/x/me` matches both. This is the exact
/// case the narrower "identical shape" predicate `RouteTable::build` used to use
/// missed; `overlap_findings` (the same `opsapi::pattern_overlaps` authority the
/// real gateway now uses) must catch it statically, without booting anything.
#[test]
fn overlap_findings_catches_literal_vs_wildcard_collision() {
    let ops = vec![
        fixture_op("x.byId", "GET", "/x/{id}"),
        fixture_op("x.me", "GET", "/x/me"),
    ];
    let findings = overlap_findings("fixture", "test-process", &ops);
    assert_eq!(findings.len(), 1, "exactly one overlapping pair: {findings:?}");
    assert!(
        findings[0].contains("x.byId") && findings[0].contains("x.me"),
        "{}",
        findings[0]
    );
}

/// A disjoint-verb pair and a disjoint-literal-prefix pair are both legitimate,
/// non-overlapping routes — no finding.
#[test]
fn overlap_findings_clean_on_disjoint_routes() {
    let ops = vec![
        fixture_op("x.get", "GET", "/x/{id}"),
        fixture_op("x.post", "POST", "/x/{id}"), // same path, different verb: fine
        fixture_op("char.byId", "GET", "/char/{id}"), // different literal prefix: fine
    ];
    assert!(overlap_findings("fixture", "test-process", &ops).is_empty());
}

/// Builds a method set from string literals — the unit both sides of the forget-guard
/// diff over.
fn methods(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| (*s).to_string()).collect()
}

/// Invariant 5 (DESCRIBE-COMPLETE), the forget-guard: a `#[http]` module that fronts an
/// op (it is in `op_methods`) but forgot `ctx.contribute(opsapi::DESCRIBE_SLOT, …)` (so
/// the op is absent from `describe_methods`) fails with a per-method FORGOT finding — the
/// exact D2-dead-route class this guard exists to catch BEFORE it ships.
#[test]
fn describe_guard_fails_a_http_module_that_forgot_to_contribute() {
    let op = methods(&["characters.create", "characters.delete"]);
    let described = methods(&["characters.create"]); // `delete` was NOT contributed
    let findings = describe_completeness_findings("fixture", "characters-svc", &op, &described);
    assert_eq!(findings.len(), 1, "exactly one forgotten op: {findings:?}");
    assert!(
        findings[0].contains("DESCRIBE-FORGOT")
            && findings[0].contains("characters.delete")
            && findings[0].contains("characters-svc"),
        "{}",
        findings[0]
    );
}

/// Builds a `ProcessRoutes` fixture. `op_methods` doubles as `bind_methods`/
/// `local_methods` so the integrity invariants stay quiet; the DESCRIBE-COMPLETE
/// invariant reads `edge_methods` and `describe_methods` independently; `describe_ops` (the
/// full `Operation`s a domain svc's `__describe` carries) is the SPLIT side of FRONT-PARITY.
fn proc_routes(
    process: &'static str,
    ops: Vec<Operation>,
    op_methods: &[&str],
    edge_methods: &[&str],
    describe_methods: &[&str],
    describe_ops: Vec<Operation>,
) -> ProcessRoutes {
    ProcessRoutes {
        process,
        ops,
        op_methods: methods(op_methods),
        bind_methods: methods(op_methods),
        local_methods: methods(op_methods),
        edge_methods: methods(edge_methods),
        describe_methods: methods(describe_methods),
        describe_ops,
    }
}

/// Drives the REAL `check()` — and thus the production source-of-truth line
/// `served_http = p.edge_methods.intersection(global_http)` (`main.rs`) — to a
/// DESCRIBE-FORGOT, rather than hand-feeding sets to `describe_completeness_findings`
/// like the leaf tests. A domain svc SERVES `x.foo` on its internal edge (it is in
/// `edge_methods`) and the monolith front fronts it locally (so it is in `global_http`),
/// but the svc's `describe_methods` is missing it — the missed-forget the guard exists
/// to catch. If a mutation WEAKENS `served_http` (e.g. intersecting with
/// `describe_methods`, or an accidental empty set), `served_http ⊆ describe_methods`
/// holds vacuously, ZERO findings fire, and this assertion turns RED — so the guard can
/// never silently become decorative.
#[test]
fn describe_guard_fires_through_the_real_served_http_computation() {
    // Monolith front door: fronts `x.foo` locally — this op set IS `global_http`.
    let server = proc_routes(
        "server",
        vec![fixture_op("x.foo", "GET", "/x/foo")],
        &["x.foo"],
        &[],
        &["x.foo"],
        vec![],
    );
    // Split: gateway-svc (required present by `check`) + a domain svc that SERVES `x.foo`
    // on its edge but FORGOT to contribute it to DESCRIBE_SLOT (so `describe_ops` is empty
    // too — the gateway can't front it either).
    let gateway = proc_routes("gateway-svc", vec![], &[], &[], &[], vec![]);
    let forgetful = proc_routes("x-svc", vec![], &[], &["x.foo"], &[], vec![]);

    let findings = check("fixture", &[server], &[gateway, forgetful]);
    let forgot: Vec<&String> = findings.iter().filter(|f| f.contains("DESCRIBE-FORGOT")).collect();
    assert_eq!(
        forgot.len(),
        1,
        "exactly one DESCRIBE-FORGOT via the real served_http path: {findings:?}"
    );
    assert!(
        forgot[0].contains("x.foo") && forgot[0].contains("x-svc"),
        "{}",
        forgot[0]
    );
}

/// A process whose describe manifest EXACTLY covers its `#[http]` ops passes clean — the
/// property every real edge-serving process must hold on a clean tree.
#[test]
fn describe_guard_clean_when_every_http_op_is_described() {
    let op = methods(&["characters.create", "characters.delete", "characters.list"]);
    assert!(describe_completeness_findings("fixture", "characters-svc", &op, &op).is_empty());
}

/// The reverse diff: a describe entry with no matching `#[http]` Operation (a stale or
/// foreign manifest) fails with a DESCRIBE-EXTRA finding.
#[test]
fn describe_guard_fails_a_stale_describe_entry() {
    let op = methods(&["characters.create"]);
    let described = methods(&["characters.create", "characters.ghost"]);
    let findings = describe_completeness_findings("fixture", "characters-svc", &op, &described);
    assert_eq!(findings.len(), 1, "exactly one stale entry: {findings:?}");
    assert!(
        findings[0].contains("DESCRIBE-EXTRA") && findings[0].contains("characters.ghost"),
        "{}",
        findings[0]
    );
}

/// FRONT-PARITY still BITES on a monolith-only op under the D2 describe-union source: the
/// monolith fronts `x.foo` but no split domain svc describes it (a conditional/forgotten
/// contribution), so the describe-union lacks it → a FRONT-PARITY finding in the
/// monolith-only direction. This is the never-monolith-only guard, proven on the D2 mechanism.
#[test]
fn front_parity_bites_a_monolith_op_absent_from_the_describe_union() {
    let server = proc_routes(
        "server",
        vec![fixture_op("x.foo", "GET", "/x/foo")],
        &["x.foo"],
        &[],
        &["x.foo"],
        vec![],
    );
    let gateway = proc_routes("gateway-svc", vec![], &[], &[], &[], vec![]);
    // The domain svc describes NOTHING → the describe-union lacks x.foo.
    let x_svc = proc_routes("x-svc", vec![], &[], &[], &[], vec![]);

    let findings = check("fixture", &[server], &[gateway, x_svc]);
    let fp: Vec<&String> = findings.iter().filter(|f| f.contains("FRONT-PARITY")).collect();
    assert_eq!(fp.len(), 1, "one FRONT-PARITY finding (monolith-only): {findings:?}");
    assert!(
        fp[0].contains("x.foo") && fp[0].contains("ABSENT from the split describe-union"),
        "{}",
        fp[0]
    );
}

/// FRONT-PARITY still BITES the OTHER direction on the D2 source: a split domain svc
/// describes `y.bar` that the monolith front does NOT front → a FRONT-PARITY finding in the
/// split-only direction (a route the split would expose but the monolith wouldn't — a real
/// topology drift). `x.foo` is fronted by both (matching op_key) and must NOT fire.
#[test]
fn front_parity_bites_a_describe_union_op_absent_from_the_monolith() {
    let server = proc_routes(
        "server",
        vec![fixture_op("x.foo", "GET", "/x/foo")],
        &["x.foo"],
        &[],
        &["x.foo"],
        vec![],
    );
    let gateway = proc_routes("gateway-svc", vec![], &[], &[], &[], vec![]);
    // x-svc describes BOTH x.foo (matches the monolith) and a rogue y.bar the monolith lacks.
    let x_svc = proc_routes(
        "x-svc",
        vec![],
        &[],
        &["x.foo", "y.bar"],
        &["x.foo", "y.bar"],
        vec![
            fixture_op("x.foo", "GET", "/x/foo"),
            fixture_op("y.bar", "GET", "/y/bar"),
        ],
    );

    let findings = check("fixture", &[server], &[gateway, x_svc]);
    let fp: Vec<&String> = findings.iter().filter(|f| f.contains("FRONT-PARITY")).collect();
    assert_eq!(fp.len(), 1, "one FRONT-PARITY finding (split-only): {findings:?}");
    assert!(
        fp[0].contains("y.bar") && fp[0].contains("ABSENT from the monolith"),
        "{}",
        fp[0]
    );
    assert!(!fp[0].contains("x.foo"), "the matched op must not fire: {}", fp[0]);
}

/// SERVE-PARITY (inv 3) still BITES on the D2 describe-union source: a domain svc DESCRIBES
/// `y.bar` (so it is in the split front set) but does NOT serve it on its edge
/// (`edge_methods=[]`) → the gateway would build a route that 404/503s. Driven through the
/// REAL `check()`. GOES RED under a revert of the repoint (`&split_front_methods` →
/// `&gateway.op_methods`, empty under D2): the loop would iterate nothing, the
/// described-but-unserved method would never be checked, and this assertion (exactly one
/// SERVE-PARITY finding) would fail — pinning the repoint against silent disarm.
#[test]
fn serve_parity_bites_a_described_but_unserved_method() {
    // Monolith fronts y.bar (so FRONT-PARITY is clean on it); the split describes it too.
    let server = proc_routes(
        "server",
        vec![fixture_op("y.bar", "GET", "/y/bar")],
        &["y.bar"],
        &[],
        &["y.bar"],
        vec![],
    );
    let gateway = proc_routes("gateway-svc", vec![], &[], &[], &[], vec![]);
    // x-svc DESCRIBES y.bar but serves NOTHING on its edge — described-but-unserved.
    let x_svc = proc_routes(
        "x-svc",
        vec![],
        &[],
        &[], // edge_methods empty → y.bar is not served anywhere
        &["y.bar"],
        vec![fixture_op("y.bar", "GET", "/y/bar")],
    );

    let findings = check("fixture", &[server], &[gateway, x_svc]);
    let serve: Vec<&String> = findings.iter().filter(|f| f.contains("SERVE-PARITY")).collect();
    assert_eq!(
        serve.len(),
        1,
        "one SERVE-PARITY finding (described-but-unserved): {findings:?}"
    );
    assert!(serve[0].contains("y.bar"), "{}", serve[0]);
}

/// OVERLAP (inv 4) still BITES on the D2 describe-union source, AND catches a CROSS-SVC
/// collision (strictly stronger than the old single-process scan): two DIFFERENT domain svcs
/// describe `GET /x/{id}` and `GET /x/me` — SHAPE-different but REQUEST-SET-overlapping, so
/// the D2 gateway's `RouteTable::build_from_parts` would `bail!` at start. Driven through the
/// REAL `check()`. GOES RED under a revert of the repoint (`&split_front_ops` → `&gateway.ops`,
/// empty under D2): `overlap_findings` over an empty set returns nothing, the cross-svc
/// collision is never scanned, and this assertion (exactly one OVERLAP) would fail.
#[test]
fn overlap_bites_a_cross_svc_describe_union_collision() {
    // Monolith fronts a benign, non-overlapping op (keeps the harness non-vacuous AND avoids a
    // monolith-side overlap, so the ONE OVERLAP finding is the cross-svc split one).
    let server = proc_routes(
        "server",
        vec![fixture_op("z.ok", "GET", "/z")],
        &["z.ok"],
        &[],
        &[],
        vec![],
    );
    let gateway = proc_routes("gateway-svc", vec![], &[], &[], &[], vec![]);
    // The overlapping pair lives across TWO svcs — neither svc overlaps with itself.
    let svc_a = proc_routes(
        "a-svc",
        vec![],
        &[],
        &["x.byId"],
        &["x.byId"],
        vec![fixture_op("x.byId", "GET", "/x/{id}")],
    );
    let svc_b = proc_routes(
        "b-svc",
        vec![],
        &[],
        &["x.me"],
        &["x.me"],
        vec![fixture_op("x.me", "GET", "/x/me")],
    );

    let findings = check("fixture", &[server], &[gateway, svc_a, svc_b]);
    let overlap: Vec<&String> = findings.iter().filter(|f| f.contains("OVERLAP")).collect();
    assert_eq!(overlap.len(), 1, "one cross-svc OVERLAP finding: {findings:?}");
    assert!(
        overlap[0].contains("x.byId") && overlap[0].contains("x.me"),
        "{}",
        overlap[0]
    );
}

/// The check IS the test (archcheck/checkmodules self-test pattern): run the full
/// two-config route-parity check over the real workspace module lists and assert a
/// clean tree. This is what makes the invariant enforceable from `cargo test
/// --workspace`, not only from the dedicated verify stage.
///
/// Real-tree OVERLAP coverage: `check()` (called via `run_all`) now runs
/// `overlap_findings` over both front doors' real contributed ops as part of this
/// same assertion — a clean tree here also proves invariant 4 holds for real,
/// today's 12 `#[http]` ops, not just the synthetic fixture above.
///
/// Env note: `run_all` flips the gate env vars before creating each config's
/// runtime. The two fixture tests above are pure functions over synthetic
/// `Operation` vecs — no env read or write — so they cannot race this test's env
/// mutation regardless of test-thread interleaving; this remains the only test in
/// this binary that touches env.
#[test]
fn workspace_route_sets_are_structurally_equal() {
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let findings = run_all().expect("routecheck harness must build every process");
    assert!(
        findings.is_empty(),
        "routecheck found {} route-parity violation(s):\n  - {}",
        findings.len(),
        findings.join("\n  - ")
    );
}

fn process<'a>(routes: &'a [ProcessRoutes], name: &str) -> &'a ProcessRoutes {
    routes
        .iter()
        .find(|p| p.process == name)
        .unwrap_or_else(|| panic!("{name} missing from the profile"))
}

#[test]
fn store_contributes_its_ops_edge_faces_and_describe_manifest_in_both_profiles() {
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let storefront: BTreeSet<String> = storeapi::storefront_rpc::describe()
        .ops
        .iter()
        .map(|o| o.method.clone())
        .collect();
    assert_eq!(storefront.len(), 28, "{storefront:?}");
    let wire = methods(&[
        "store.upsertProducts",
        "store.setStock",
        "store.retire",
        "store.putPriceLists",
        "store.finishPriceRun",
        "store.orderOwner",
        "store.findOrder",
        "store.receivedProducts",
        "store.familyProductIds",
        "store.reportFulfilled",
        "store.askPartialRefund",
        "store.findPartialRefund",
        "store.findPartialRefundByKey",
        "store.chooseOnProblem",
        "store.recurringPrice",
        "store.openRecurringOrder",
        "store.chargeRecurringOrder",
        "store.giveUpRecurringOrder",
    ]);
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let (monolith, split) = rt.block_on(async {
        (
            observe_profile(&DeploymentProfile::Monolith).expect("monolith builds"),
            observe_profile(&DeploymentProfile::Split).expect("split builds"),
        )
    });

    let server = process(&monolith, "server");
    assert!(server.op_methods.is_superset(&storefront), "{:?}", server.op_methods);
    assert!(server.op_methods.is_disjoint(&wire), "{:?}", server.op_methods);
    assert!(
        server.describe_methods.is_superset(&storefront),
        "{:?}",
        server.describe_methods
    );

    let svc = process(&split, "store-svc");
    assert!(svc.op_methods.is_superset(&storefront), "{:?}", svc.op_methods);
    assert!(svc.bind_methods.is_superset(&storefront), "{:?}", svc.bind_methods);
    assert!(svc.local_methods.is_superset(&storefront), "{:?}", svc.local_methods);
    assert_eq!(svc.describe_methods, storefront);
    assert!(svc.op_methods.is_disjoint(&wire), "{:?}", svc.op_methods);
    assert!(svc.edge_methods.is_superset(&storefront), "{:?}", svc.edge_methods);
    assert!(svc.edge_methods.is_superset(&wire), "{:?}", svc.edge_methods);
}

#[test]
fn shipping_contributes_its_ops_edge_faces_and_describe_manifest_in_both_profiles() {
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let delivery: BTreeSet<String> = shippingapi::delivery_rpc::describe()
        .ops
        .iter()
        .map(|o| o.method.clone())
        .collect();
    assert_eq!(delivery.len(), 12, "{delivery:?}");
    let wire = methods(&["shipping.recordStatus", "shipping.addressFor"]);
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let (monolith, split) = rt.block_on(async {
        (
            observe_profile(&DeploymentProfile::Monolith).expect("monolith builds"),
            observe_profile(&DeploymentProfile::Split).expect("split builds"),
        )
    });

    let server = process(&monolith, "server");
    assert!(server.op_methods.is_superset(&delivery), "{:?}", server.op_methods);
    assert!(
        server.describe_methods.is_superset(&delivery),
        "{:?}",
        server.describe_methods
    );

    let svc = process(&split, "shipping-svc");
    assert!(svc.op_methods.is_superset(&delivery), "{:?}", svc.op_methods);
    assert!(svc.bind_methods.is_superset(&delivery), "{:?}", svc.bind_methods);
    assert!(svc.local_methods.is_superset(&delivery), "{:?}", svc.local_methods);
    assert!(
        svc.describe_methods.is_superset(&delivery),
        "{:?}",
        svc.describe_methods
    );
    assert!(svc.edge_methods.is_superset(&delivery), "{:?}", svc.edge_methods);
    assert!(svc.edge_methods.is_superset(&wire), "{:?}", svc.edge_methods);
}
