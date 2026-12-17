//! Unit tests for the harness's pure logic (`checks.rs`) plus real-data guards
//! over the actual `entries()` list. Deliberately NO T6 executor test here:
//! `cargo test` runs threads in one binary, and env mutation across threads is
//! the race the standalone single-threaded binary exists to avoid.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::model::{ArgonParams, CapCase, Convention, Entry, EnvCase, Fixture, InputPolicy, Stance};

use crate::checks::{
    argon_parity_findings, completeness_findings, control_plane_cap_findings, credential_cap_findings, drift_findings,
    eval_cap_case, input_policy_case_findings, input_policy_prose_findings, CORE_INFRA_MODULES, CREDENTIAL_METHODS,
    PROVEN_ELSEWHERE,
};
use crate::input_inventory::{Exposure, InputKey};

#[test]
fn default_allows_gaps_but_deny_gaps_fails() {
    assert!(!crate::deny_gaps_fails(false, 6));
    assert!(crate::deny_gaps_fails(true, 6));
    assert!(!crate::deny_gaps_fails(true, 0));
    assert_eq!(
        crate::parse_args(Vec::<String>::new()).unwrap(),
        crate::Mode::Check { deny_gaps: false }
    );
    assert_eq!(
        crate::parse_args(["--deny-gaps".to_owned()]).unwrap(),
        crate::Mode::Check { deny_gaps: true }
    );
    assert!(crate::parse_args(["--unknown".to_owned()]).is_err());
}

/// The golden has exactly one writer, and `--help` names it — the discoverable
/// route to regenerating the snapshot must not be "read `render_golden`".
#[test]
fn write_input_golden_is_a_documented_mode_taking_a_path() {
    assert_eq!(
        crate::parse_args(["--write-input-golden".to_owned(), "out.tsv".to_owned()]).unwrap(),
        crate::Mode::WriteInputGolden("out.tsv".into())
    );
    assert!(crate::parse_args(["--write-input-golden".to_owned()]).is_err());
    assert!(crate::parse_args([
        "--write-input-golden".to_owned(),
        "out.tsv".to_owned(),
        "--deny-gaps".to_owned()
    ])
    .is_err());
    assert_eq!(crate::parse_args(["-h".to_owned()]).unwrap(), crate::Mode::Help);
    assert!(crate::USAGE.contains("--write-input-golden"));
    assert!(crate::USAGE.contains("--bless-input-golden"));
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| s.to_string()).collect()
}

// ---- Phase 1: drift preflight ------------------------------------------------

#[test]
fn drift_clean_when_all_three_agree() {
    let s = set(&["accounts", "match"]);
    assert!(drift_findings(&s, &s, &s).is_empty());
}

/// The negative proof the plan demands: a synthetic entry set missing one
/// on-disk module produces the exact per-entry "add it" instruction — a
/// forgotten module fails red, it does not silently look like "not applicable".
#[test]
fn drift_on_disk_module_without_entry_fails_with_the_add_hint() {
    let disk = set(&["accounts", "foo"]);
    let entries = set(&["accounts"]);
    let monolith = set(&["accounts", "foo"]);
    let findings = drift_findings(&disk, &entries, &monolith);
    assert!(
        findings.iter().any(|f| f
            == "modules/foo on disk has no conformance entry — add foo::conformance::entry() \
                to tools/conformance policy"),
        "expected the per-entry add hint, got: {findings:?}"
    );
    // The monolith leg reports it too — per-entry, one line per mismatch.
    assert!(
        findings.iter().any(|f| f.starts_with("monolith module \"foo\"")),
        "expected the monolith-leg line too, got: {findings:?}"
    );
}

#[test]
fn drift_ignores_sanctioned_core_infra_modules() {
    assert!(CORE_INFRA_MODULES.contains(&"metrics"));
    let disk = set(&["accounts"]);
    let entries = set(&["accounts"]);
    // metrics is in the monolith set but is process infrastructure, not a
    // fortress — the named exception must not drift.
    let monolith = set(&["accounts", "metrics"]);
    assert!(drift_findings(&disk, &entries, &monolith).is_empty());
}

#[test]
fn drift_stale_entry_and_unregistered_module_each_get_lines() {
    // "ghost" has an entry but no dir and no monolith registration; "bar" is on
    // disk but not registered in the monolith.
    let disk = set(&["accounts", "bar"]);
    let entries = set(&["accounts", "bar", "ghost"]);
    let monolith = set(&["accounts"]);
    let findings = drift_findings(&disk, &entries, &monolith);
    assert!(findings
        .iter()
        .any(|f| f.starts_with("conformance entry \"ghost\" has no modules/ghost directory")));
    assert!(findings
        .iter()
        .any(|f| f.contains("entry \"ghost\" is not in the monolith module set")));
    assert!(findings
        .iter()
        .any(|f| f.starts_with("modules/bar on disk is not in the monolith module set")));
}

fn na(why: &'static str) -> Stance {
    Stance::NotApplicable { why }
}

// ---- Phase 1b (credentials): the per-provider cap tripwire --------------------
//
// `credential_cap_findings` reads the production `checks::CREDENTIAL_CAPS`,
// `checks::CREDENTIAL_METHODS` and `checks::PROVEN_ELSEWHERE` directly (they are not
// parameters), so every fixture here is built to align with — or deliberately diverge
// from — those fixed tables rather than synthetic ones.

fn cap_case(name: &'static str, cap: usize) -> CapCase {
    CapCase {
        name,
        cap,
        probe: Arc::new(move |len| len > cap),
        exact: false,
        writer: None,
        credential: None,
        proves: &[],
    }
}

/// A `cp.invoke` input-value case marked as the proof of `writer`'s cap.
fn writer_case(name: &'static str, writer: &'static str, cap: usize) -> CapCase {
    CapCase {
        writer: Some(writer),
        ..cap_case(name, cap)
    }
}

/// A case bound by `CapCase::credential` to `provider`'s credential cap through `method`.
fn credential_case(method: &'static str, provider: &'static str, cap: usize) -> CapCase {
    CapCase {
        credential: Some((method, provider)),
        ..cap_case("credential case", cap)
    }
}

/// The registry `checks::CREDENTIAL_CAPS` states today: `epic`/`google` at 65536,
/// `guest` at 128.
fn clean_registry() -> BTreeMap<String, usize> {
    [("epic", 65_536), ("google", 65_536), ("guest", 128)]
        .into_iter()
        .map(|(name, cap)| (name.to_string(), cap))
        .collect()
}

const CLEAN_KNOWN: &[&str] = &["epic", "google", "guest"];

/// One typed case per (credential op, clean-registry provider), each at that provider's
/// own cap, minus every `(method, provider)` in `without`.
fn credential_cases_without(without: &[(&str, &str)]) -> Vec<CapCase> {
    let mut cases = Vec::new();
    for method in CREDENTIAL_METHODS {
        for (provider, cap) in [("epic", 65_536), ("google", 65_536), ("guest", 128)] {
            if !without.contains(&(*method, provider)) {
                cases.push(credential_case(method, provider, cap));
            }
        }
    }
    cases
}

fn accounts_caps_entry(cases: Vec<CapCase>) -> Entry {
    Entry {
        module: "accounts",
        stances: vec![(
            Convention::InputByteCaps,
            Stance::Applies(Fixture::InputByteCaps(cases)),
        )],
    }
}

/// The accounts entry executing every provider's cap through every credential op.
fn clean_accounts_entry() -> Entry {
    accounts_caps_entry(credential_cases_without(&[]))
}

/// The "never executed" findings, by the `(method, provider)` pair each names.
fn never_executed(findings: &[String]) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for finding in findings
        .iter()
        .filter(|f| f.contains("credential cap is never executed"))
    {
        for method in CREDENTIAL_METHODS {
            for provider in CLEAN_KNOWN {
                if finding.contains(&format!("(\"{method}\", \"{provider}\")")) {
                    pairs.push((method.to_string(), provider.to_string()));
                }
            }
        }
    }
    pairs
}

/// registry == table == probed → clean.
#[test]
fn credential_cap_findings_all_three_sources_agree_is_clean() {
    let findings = credential_cap_findings(&clean_registry(), CLEAN_KNOWN, &[clean_accounts_entry()]);
    assert!(findings.is_empty(), "{findings:?}");
}

/// Two credential ops, three providers: the clean fixture is six cases. Guards the
/// fixture against silently shrinking when `CREDENTIAL_METHODS` changes.
#[test]
fn credential_methods_are_link_and_login_federated() {
    assert_eq!(CREDENTIAL_METHODS, &["accounts.link", "accounts.loginFederated"]);
    assert_eq!(credential_cases_without(&[]).len(), 6);
}

/// The registry's own cap disagrees with the reviewed number in
/// `checks::CREDENTIAL_CAPS` — a re-review finding naming both numbers.
#[test]
fn credential_cap_findings_registry_cap_mismatch_names_both_numbers() {
    let mut registry = clean_registry();
    registry.insert("guest".to_string(), 999);
    let findings = credential_cap_findings(&registry, CLEAN_KNOWN, &[clean_accounts_entry()]);
    assert!(
        findings.iter().any(|f| f.contains("999")
            && f.contains("128")
            && f.contains("guest")
            && f.contains("checks::CREDENTIAL_CAPS")),
        "{findings:?}"
    );
}

/// The production registry built a verifier `checks::CREDENTIAL_CAPS` does not
/// list at all — the "add (...)" hint.
#[test]
fn credential_cap_findings_unlisted_registry_provider_gets_the_add_hint() {
    let mut registry = clean_registry();
    registry.insert("facebook".to_string(), 4096);
    let known: Vec<&str> = CLEAN_KNOWN.iter().copied().chain(["facebook"]).collect();
    let findings = credential_cap_findings(&registry, &known, &[clean_accounts_entry()]);
    assert!(
        findings
            .iter()
            .any(|f| f.contains("facebook") && f.contains("4096") && f.contains("add (\"facebook\", 4096)")),
        "{findings:?}"
    );
}

/// `checks::CREDENTIAL_CAPS` names a provider the registry no longer builds —
/// the "remove the stale entry" finding, isolated by dropping `guest` from the
/// registry, from `known` and from the cases (so no other finding fires).
#[test]
fn credential_cap_findings_stale_table_entry_gets_the_remove_hint() {
    let mut registry = clean_registry();
    registry.remove("guest");
    let known: Vec<&str> = CLEAN_KNOWN.iter().copied().filter(|n| *n != "guest").collect();
    let entries = [accounts_caps_entry(credential_cases_without(&[
        ("accounts.link", "guest"),
        ("accounts.loginFederated", "guest"),
    ]))];
    let findings = credential_cap_findings(&registry, &known, &entries);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(
        findings[0].contains("guest") && findings[0].contains("remove the stale entry"),
        "{findings:?}"
    );
}

/// A `KNOWN_PROVIDERS` name the production registry never built a verifier for —
/// the two-cause finding (fixture didn't configure it, or `providers()` never
/// registers it).
#[test]
fn credential_cap_findings_known_but_unbuilt_provider_gets_the_two_cause_finding() {
    let known: Vec<&str> = CLEAN_KNOWN.iter().copied().chain(["apple"]).collect();
    let findings = credential_cap_findings(&clean_registry(), &known, &[clean_accounts_entry()]);
    assert!(
        findings
            .iter()
            .any(|f| f.contains("apple") && f.contains("does not configure apple") && f.contains("never registers it")),
        "{findings:?}"
    );
}

/// One missing (op, provider) case is exactly one finding, naming that pair.
#[test]
fn credential_cap_findings_missing_op_provider_case_is_named() {
    let entries = [accounts_caps_entry(credential_cases_without(&[(
        "accounts.loginFederated",
        "epic",
    )]))];
    let findings = credential_cap_findings(&clean_registry(), CLEAN_KNOWN, &entries);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(
        never_executed(&findings),
        vec![("accounts.loginFederated".to_string(), "epic".to_string())],
        "{findings:?}"
    );
}

/// A provider proven through ONE op only: the other op's pair is a finding, the proven
/// one is not. A case per provider (the old shape) cannot satisfy both ops.
#[test]
fn credential_cap_findings_case_for_only_one_op_flags_the_other() {
    let entries = [accounts_caps_entry(credential_cases_without(&[(
        "accounts.loginFederated",
        "guest",
    )]))];
    let findings = credential_cap_findings(&clean_registry(), CLEAN_KNOWN, &entries);
    assert_eq!(
        never_executed(&findings),
        vec![("accounts.loginFederated".to_string(), "guest".to_string())],
        "{findings:?}"
    );
    assert!(
        findings.iter().all(|f| !f.contains("\"accounts.link\", \"guest\"")),
        "{findings:?}"
    );
}

/// THE regression the typed binding exists to catch: matching by case NAME (or by
/// cap number) let an untagged case stand in for a provider's proof. Here every case
/// carries the old names and right caps, but no `CapCase::credential` — all six pairs
/// are findings. A google case tagged as epic at the shared cap satisfies epic only.
#[test]
fn credential_cap_findings_ignores_names_and_numbers() {
    let untagged = [accounts_caps_entry(vec![
        cap_case("accounts federated epic credential", 65_536),
        cap_case("accounts federated google credential", 65_536),
        cap_case("accounts federated guest ticket", 128),
        cap_case("accounts link guest credential", 128),
        cap_case("accounts session token", 128),
    ])];
    let findings = credential_cap_findings(&clean_registry(), CLEAN_KNOWN, &untagged);
    assert_eq!(never_executed(&findings).len(), 6, "{findings:?}");

    let mut cases = credential_cases_without(&[("accounts.link", "google")]);
    cases.push(CapCase {
        credential: Some(("accounts.link", "epic")),
        ..cap_case("accounts link google credential", 65_536)
    });
    let findings = credential_cap_findings(&clean_registry(), CLEAN_KNOWN, &[accounts_caps_entry(cases)]);
    assert_eq!(
        never_executed(&findings),
        vec![("accounts.link".to_string(), "google".to_string())],
        "{findings:?}"
    );
    assert!(
        findings
            .iter()
            .any(|f| f.contains("2 accounts CapCases bind (\"accounts.link\", \"epic\")")),
        "{findings:?}"
    );
}

/// A bound case at a cap other than the provider's own is a finding naming both numbers.
#[test]
fn credential_cap_findings_case_at_the_wrong_cap_is_named() {
    let mut cases = credential_cases_without(&[("accounts.link", "guest")]);
    cases.push(credential_case("accounts.link", "guest", 65_536));
    let findings = credential_cap_findings(&clean_registry(), CLEAN_KNOWN, &[accounts_caps_entry(cases)]);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(
        findings[0].contains("guest")
            && findings[0].contains("accounts.link")
            && findings[0].contains("65536")
            && findings[0].contains("128"),
        "{findings:?}"
    );
}

/// A bound case naming an op outside `CREDENTIAL_METHODS`, or a provider the registry
/// does not build, is stale — not silently ignored.
#[test]
fn credential_cap_findings_foreign_op_or_unbuilt_provider_case_is_stale() {
    let mut cases = credential_cases_without(&[]);
    cases.push(credential_case("accounts.login", "guest", 128));
    cases.push(credential_case("accounts.link", "apple", 128));
    let findings = credential_cap_findings(&clean_registry(), CLEAN_KNOWN, &[accounts_caps_entry(cases)]);
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert!(
        findings
            .iter()
            .any(|f| f.contains("accounts.login,") && f.contains("not in checks::CREDENTIAL_METHODS")),
        "{findings:?}"
    );
    assert!(
        findings
            .iter()
            .any(|f| f.contains("apple") && f.contains("remove the stale case")),
        "{findings:?}"
    );
}

/// No accounts entry at all (also covers an `InputByteCaps` `NotApplicable`
/// stance): the bound cases fall back to none, not a panic or a silent skip — every
/// (op, provider) pair gets its "never executed" finding.
#[test]
fn credential_cap_findings_missing_accounts_entry_falls_back_to_empty_probed() {
    let findings = credential_cap_findings(&clean_registry(), CLEAN_KNOWN, &[]);
    assert_eq!(never_executed(&findings).len(), 6, "{findings:?}");

    let na_entry = Entry {
        module: "accounts",
        stances: vec![(Convention::InputByteCaps, na("no user input"))],
    };
    let findings_na = credential_cap_findings(&clean_registry(), CLEAN_KNOWN, &[na_entry]);
    assert_eq!(findings, findings_na, "NotApplicable must behave the same as no entry");
}

/// Every credential method is carved out of the input-policy case check by a
/// `PROVEN_ELSEWHERE` row citing this phase, and every such row is a credential method.
#[test]
fn credential_methods_and_their_carve_outs_agree() {
    let carved: BTreeSet<&str> = PROVEN_ELSEWHERE
        .iter()
        .filter(|(_, _, why)| why.starts_with("credential_cap_findings"))
        .map(|(method, field, _)| {
            assert_eq!(*field, "credential");
            *method
        })
        .collect();
    assert_eq!(carved, CREDENTIAL_METHODS.iter().copied().collect::<BTreeSet<_>>());
}

/// The real table against the real production registry and the real accounts entry —
/// the same preflight the binary runs, provable under `cargo test`.
#[test]
fn real_credential_cap_list_matches_registry_and_execution() {
    let findings = credential_cap_findings(
        &accounts::conformance::credential_caps(),
        accounts::conformance::KNOWN_PROVIDERS,
        &crate::policy::entries(),
    );
    assert!(findings.is_empty(), "credential cap findings: {findings:?}");
}

// ---- Phase 1c: input-policy prose ----------------------------------------------

#[test]
fn blank_basis_or_rationale_is_a_finding() {
    let key = |field: &str| InputKey {
        wire_method: "demo.send".into(),
        wire_field_name: field.into(),
        exposure: Exposure::External,
    };
    let policies = vec![
        (key("a"), InputPolicy::Validated { cap: 8, basis: "   " }),
        (key("b"), InputPolicy::Opaque { rationale: "" }),
        (
            key("c"),
            InputPolicy::Validated {
                cap: 8,
                basis: "a real sentence",
            },
        ),
    ];
    let findings = input_policy_prose_findings(&policies);
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert!(findings[0].contains("basis is empty"), "{findings:?}");
    assert!(findings[1].contains("rationale is empty"), "{findings:?}");
}

#[test]
fn real_input_policies_all_carry_prose() {
    let findings = input_policy_prose_findings(&crate::policy::input_policies());
    assert!(findings.is_empty(), "input policy prose: {findings:?}");
}

// ---- Phase 2: completeness matrix ---------------------------------------------

fn full_entry(module: &'static str) -> Entry {
    Entry {
        module,
        stances: vec![
            (
                Convention::EnvValidation,
                Stance::Applies(Fixture::EnvValidation(vec![EnvCase {
                    var: "X",
                    bad_value: "0",
                    expect: "X",
                }])),
            ),
            (Convention::InputByteCaps, na("no user input")),
            (Convention::InfraOutage503, na("no verifier")),
            (Convention::ArgonParity, na("no password hashing")),
        ],
    }
}

#[test]
fn completeness_full_entry_is_clean() {
    assert!(completeness_findings(&[full_entry("m")]).is_empty());
}

#[test]
fn completeness_missing_stance_fails() {
    let mut e = full_entry("m");
    e.stances.retain(|(c, _)| *c != Convention::ArgonParity);
    let findings = completeness_findings(&[e]);
    assert_eq!(findings.len(), 1);
    assert!(findings[0].contains("no stance declared for argon-parity"));
    assert!(findings[0].contains("silence is not a stance"));
}

#[test]
fn completeness_empty_why_fails() {
    let mut e = full_entry("m");
    e.stances[1] = (Convention::InputByteCaps, na("   "));
    let findings = completeness_findings(&[e]);
    assert_eq!(findings.len(), 1);
    assert!(findings[0].contains("NotApplicable for input-byte-caps with an empty why"));
}

#[test]
fn completeness_known_gap_requires_why_and_remediation() {
    let mut entry = full_entry("m");
    entry.stances[1] = (
        Convention::InputByteCaps,
        Stance::KnownGap {
            why: "wire field is uncapped",
            remediation: "add the shared validator",
        },
    );
    assert!(completeness_findings(&[entry.clone()]).is_empty());

    entry.stances[1] = (
        Convention::InputByteCaps,
        Stance::KnownGap {
            why: "wire field is uncapped",
            remediation: "",
        },
    );
    let findings = completeness_findings(&[entry]);
    assert_eq!(findings.len(), 1);
    assert!(findings[0].contains("requires non-empty why and remediation"));
}

#[test]
fn completeness_mismatched_fixture_variant_fails() {
    let mut e = full_entry("m");
    e.stances[1] = (
        Convention::InputByteCaps,
        Stance::Applies(Fixture::EnvValidation(vec![EnvCase {
            var: "X",
            bad_value: "0",
            expect: "X",
        }])),
    );
    let findings = completeness_findings(&[e]);
    assert_eq!(findings.len(), 1);
    assert!(findings[0].contains("mismatched fixture variant"));
}

#[test]
fn completeness_zero_case_fixture_fails() {
    let mut e = full_entry("m");
    e.stances[0] = (
        Convention::EnvValidation,
        Stance::Applies(Fixture::EnvValidation(Vec::new())),
    );
    let findings = completeness_findings(&[e]);
    assert_eq!(findings.len(), 1);
    assert!(findings[0].contains("zero cases"));
}

#[test]
fn completeness_duplicate_stance_fails() {
    let mut e = full_entry("m");
    e.stances.push((Convention::ArgonParity, na("again")));
    let findings = completeness_findings(&[e]);
    assert_eq!(findings.len(), 1);
    assert!(findings[0].contains("argon-parity declared 2 times"));
}

// ---- Phase 3: pure case evaluations --------------------------------------------

/// A probe enforcing the admitted lengths `lo..=hi`: true (rejected) outside them.
fn bounds(lo: usize, hi: usize) -> impl Fn(usize) -> bool {
    move |len| len < lo || len > hi
}

#[test]
fn cap_case_ceiling_enforced_at_the_cap_passes() {
    assert!(eval_cap_case("email", 320, false, &bounds(0, 320)).is_empty());
}

#[test]
fn cap_case_ceiling_rejecting_at_the_cap_fails_as_off_by_one() {
    let f = eval_cap_case("email", 320, false, &bounds(0, 319));
    assert_eq!(f.len(), 1, "{f:?}");
    assert!(f[0].contains("exactly 320 bytes"));
    assert!(f[0].contains("REJECTED"));
}

#[test]
fn cap_case_ceiling_unenforced_fails_at_both_bytes_over() {
    let f = eval_cap_case("email", 320, false, &bounds(0, usize::MAX));
    assert_eq!(f.len(), 2, "{f:?}");
    assert!(f[0].contains("321 bytes (cap 320 + 1)"));
    assert!(f[1].contains("322 bytes (cap 320 + 2)"));
    assert!(f.iter().all(|l| l.contains("not enforced")));
}

/// A ceiling off by two, with odd lengths refused by a parity rule: cap + 1 is rejected for
/// parity alone and passes a cap+1-only probe, so the second byte over must catch it.
#[test]
fn cap_case_ceiling_off_by_two_fails_at_two_bytes_over() {
    let f = eval_cap_case("hex", 320, false, &|len: usize| len % 2 == 1 || len > 322);
    assert_eq!(f.len(), 1, "{f:?}");
    assert!(f[0].contains("322 bytes (cap 320 + 2)"));
    assert!(f[0].contains("ACCEPTED"));
}

/// A ceiling does not probe below the cap: shorter input is admitted.
#[test]
fn cap_case_ceiling_does_not_reject_under_the_cap() {
    assert!(eval_cap_case("email", 320, false, &|len| len > 320 || len == 318).is_empty());
}

#[test]
fn cap_case_exact_length_enforced_passes() {
    assert!(eval_cap_case("uuid", 36, true, &bounds(36, 36)).is_empty());
}

#[test]
fn cap_case_exact_length_accepting_under_it_fails_at_both_bytes_under() {
    let f = eval_cap_case("uuid", 36, true, &bounds(0, 36));
    assert_eq!(f.len(), 2, "{f:?}");
    assert!(f[0].contains("35 bytes (exact length 36 - 1)"));
    assert!(f[1].contains("34 bytes (exact length 36 - 2)"));
    assert!(f.iter().all(|l| l.contains("ACCEPTED")));
}

/// An exact length whose bounds are off by one, with odd lengths refused by a parity rule
/// (a hex decoder): cap-1 and cap+1 are rejected for parity alone, so only the probes two
/// bytes either side show the length check.
#[test]
fn cap_case_exact_length_masked_by_parity_fails_two_bytes_either_side() {
    let f = eval_cap_case("id", 36, true, &|len: usize| len % 2 == 1 || bounds(34, 38)(len));
    assert_eq!(f.len(), 2, "{f:?}");
    assert!(f[0].contains("38 bytes (cap 36 + 2)"));
    assert!(f[1].contains("34 bytes (exact length 36 - 2)"));
}

/// An exact length under two bytes probes no negative length.
#[test]
fn cap_case_exact_length_one_skips_the_underflowing_probe() {
    assert!(eval_cap_case("flag", 1, true, &bounds(1, 1)).is_empty());
}

#[test]
fn argon_parity_equal_and_single_are_clean_mismatch_fails() {
    let a = ArgonParams {
        m_cost: 65536,
        t_cost: 3,
        p_cost: 2,
        output_len: 32,
    };
    let b = ArgonParams { t_cost: 4, ..a };
    assert!(argon_parity_findings(&[]).is_empty());
    assert!(argon_parity_findings(&[("accounts", a)]).is_empty());
    assert!(argon_parity_findings(&[("accounts", a), ("admin", a)]).is_empty());
    let findings = argon_parity_findings(&[("accounts", a), ("admin", b)]);
    assert_eq!(findings.len(), 1);
    assert!(findings[0].contains("admin"));
    assert!(findings[0].contains("accounts"));
}

// ---- Real-data guards (no env mutation, no runtime) -----------------------------

/// The real entries pass the completeness matrix — every fortress declares a
/// stance (with a matching, non-vacuous fixture or a non-empty why) for every
/// convention.
#[test]
fn real_entries_pass_the_completeness_matrix() {
    let findings = completeness_findings(&crate::policy::entries());
    assert!(findings.is_empty(), "completeness findings: {findings:?}");
}

#[test]
fn real_policy_has_no_known_input_cap_gaps() {
    let entries = crate::policy::entries();
    let gaps: Vec<(&str, Convention)> = entries
        .iter()
        .flat_map(|entry| {
            entry.stances.iter().filter_map(|(convention, stance)| {
                matches!(stance, Stance::KnownGap { .. }).then_some((entry.module, *convention))
            })
        })
        .collect();
    assert!(gaps.is_empty(), "known module-level input-cap gaps: {gaps:?}");
}

/// The real hand list matches `modules/*` on disk and the monolith module set —
/// the same preflight the binary runs, provable under `cargo test` because
/// plain constructors need neither env flips nor a runtime.
#[test]
fn real_entries_match_disk_and_monolith() {
    let disk: BTreeSet<String> =
        rpc_contract_model::module_dirs(&crate::modules_dir()).expect("list module crate dirs under modules/");
    assert!(!disk.is_empty(), "modules/ scan found nothing — harness path bug");
    let entry_names: BTreeSet<String> = crate::policy::entries().iter().map(|e| e.module.to_string()).collect();
    let monolith = crate::monolith_module_names();
    let findings = drift_findings(&disk, &entry_names, &monolith);
    assert!(findings.is_empty(), "drift findings: {findings:?}");
}

#[test]
fn real_rpc_input_inventory_is_exactly_covered_and_matches_golden() {
    let discovered = crate::input_inventory::discover(&crate::input_inventory::workspace_root()).unwrap();
    let policies = crate::policy::input_policies();
    let policy_keys = policies.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>();
    let findings = crate::input_inventory::policy_key_findings(&discovered, &policy_keys);
    assert!(findings.is_empty(), "input policy findings: {findings:?}");

    let actual = crate::input_inventory::render_golden(&discovered);
    let committed = std::fs::read_to_string(crate::input_inventory::golden_path()).unwrap();
    assert!(
        crate::input_inventory::golden_findings(&actual, &committed).is_empty(),
        "committed input golden is stale\nactual:\n{actual}"
    );
}

/// The field-level input-cap gaps are pinned to the exact reported set — empty, since
/// every discovered RPC request string now carries a Validated or Opaque stance. A NEW
/// gap still fails here, and `--deny-gaps` (the blocking conformance stage) rejects every
/// entry in this list: it is a stop-the-line record, not a sanctioned exemption.
#[test]
fn real_input_policy_gaps_are_exactly_the_reported_set() {
    let gaps = crate::policy::input_policies()
        .into_iter()
        .filter_map(|(key, policy)| {
            matches!(policy, InputPolicy::KnownGap { .. }).then_some(crate::input_inventory::render_key(&key))
        })
        .collect::<Vec<_>>();
    let expected: [String; 0] = [];
    assert_eq!(gaps, expected);
}

/// CapCase probes stay callable as plain data — a smoke check that the fixture
/// plumbing (`Arc<dyn Fn>`) composes the way the executor uses it.
#[test]
fn cap_case_probe_plumbing_smoke() {
    let case = CapCase {
        name: "smoke",
        cap: 8,
        probe: Arc::new(|len| len > 8),
        exact: false,
        writer: None,
        credential: None,
        proves: &[],
    };
    assert!(!(case.probe)(case.cap));
    assert!((case.probe)(case.cap + 1));
}

// ---- Phase 1b (control plane): the manifest-derived writer check ----------------
//
// `control_plane_cap_findings` takes the writer set main.rs derives from the monolith
// manifests (`writes: true`), so each fixture names its writers directly.

fn writers(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// The `cp.invoke` `req.input.<value>` row, Validated at `cap`.
fn invoke_row(cap: usize) -> (InputKey, InputPolicy) {
    (
        InputKey {
            wire_method: "cp.invoke".into(),
            wire_field_name: "req.input.<value>".into(),
            exposure: Exposure::Wire,
        },
        InputPolicy::Validated { cap, basis: "fixture" },
    )
}

fn caps_entry(module: &'static str, cases: Vec<CapCase>) -> Entry {
    Entry {
        module,
        stances: vec![(
            Convention::InputByteCaps,
            Stance::Applies(Fixture::InputByteCaps(cases)),
        )],
    }
}

#[test]
fn a_writer_with_its_cp_invoke_case_at_the_row_cap_is_clean() {
    let entries = [caps_entry(
        "mail",
        vec![writer_case("cp.invoke mail input value", "mail", 4096)],
    )];
    let findings = control_plane_cap_findings(&writers(&["mail"]), &entries, &[invoke_row(4096)]);
    assert!(findings.is_empty(), "{findings:?}");
}

/// A `writes: true` module whose entry has no CapCase marked with its writer is a
/// finding: a case NAMED like its `cp.invoke` case but not marked does not count.
#[test]
fn a_writer_without_a_marked_cp_invoke_case_is_a_finding() {
    let entries = [caps_entry("mail", vec![cap_case("cp.invoke mail input value", 4096)])];
    let findings = control_plane_cap_findings(&writers(&["mail"]), &entries, &[invoke_row(4096)]);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("mail declares `writes: true`"), "{findings:?}");
    assert!(
        findings[0].contains("no executable input-byte-caps CapCase"),
        "{findings:?}"
    );
}

/// The link is the typed field, not the name: a case renamed to mention neither
/// `cp.invoke` nor its writer still proves that writer.
#[test]
fn a_renamed_marked_case_still_matches_its_writer() {
    let entries = [caps_entry(
        "mail",
        vec![writer_case("operator form value bound", "mail", 4096)],
    )];
    let findings = control_plane_cap_findings(&writers(&["mail"]), &entries, &[invoke_row(4096)]);
    assert!(findings.is_empty(), "{findings:?}");
}

/// A case marked for a module that declares no `writes: true` manifest is a finding,
/// even though every real writer is proven.
#[test]
fn a_case_marked_for_a_non_writer_is_a_finding() {
    let entries = [
        caps_entry("mail", vec![writer_case("cp.invoke mail input value", "mail", 4096)]),
        caps_entry(
            "wallet",
            vec![writer_case("cp.invoke wallet input value", "wallet", 4096)],
        ),
    ];
    let findings = control_plane_cap_findings(&writers(&["mail"]), &entries, &[invoke_row(4096)]);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("case of wallet"), "{findings:?}");
    assert!(
        findings[0].contains("no monolith manifest named wallet"),
        "{findings:?}"
    );
}

/// A marked case carried by another module's entry neither proves its writer nor
/// passes silently.
#[test]
fn a_marked_case_in_another_writers_entry_is_a_finding() {
    let entries = [
        caps_entry(
            "mail",
            vec![writer_case("cp.invoke wallet input value", "wallet", 4096)],
        ),
        caps_entry("wallet", Vec::new()),
    ];
    let findings = control_plane_cap_findings(&writers(&["wallet"]), &entries, &[invoke_row(4096)]);
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert!(findings[0].contains("belong in entry wallet"), "{findings:?}");
    assert!(findings[1].contains("wallet declares `writes: true`"), "{findings:?}");
}

#[test]
fn a_cp_invoke_case_whose_cap_differs_from_the_validated_row_is_a_finding() {
    let entries = [caps_entry(
        "mail",
        vec![writer_case("cp.invoke mail input value", "mail", 2048)],
    )];
    let findings = control_plane_cap_findings(&writers(&["mail"]), &entries, &[invoke_row(4096)]);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("cap 2048"), "{findings:?}");
    assert!(findings[0].contains("Validated at 4096"), "{findings:?}");
}

#[test]
fn writers_with_no_validated_cp_invoke_row_is_a_finding() {
    let entries = [caps_entry(
        "mail",
        vec![writer_case("cp.invoke mail input value", "mail", 4096)],
    )];
    let findings = control_plane_cap_findings(&writers(&["mail"]), &entries, &[]);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("is not Validated"), "{findings:?}");
}

/// A `cp.invoke` `req.input.<value>` row that exists but is a KnownGap is not a byte
/// cap: the writers are a finding, even though the case's cap equals its planned cap.
#[test]
fn a_known_gap_cp_invoke_row_is_not_validated() {
    let entries = [caps_entry(
        "mail",
        vec![writer_case("cp.invoke mail input value", "mail", 4096)],
    )];
    let (key, _) = invoke_row(4096);
    let gap = (
        key,
        InputPolicy::KnownGap {
            planned_cap: 4096,
            remediation: "fixture",
        },
    );
    let findings = control_plane_cap_findings(&writers(&["mail"]), &entries, &[gap]);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("is not Validated"), "{findings:?}");
}

/// A Validated `cp.invoke` row on another wire field is not the `req.input.<value>` row.
#[test]
fn a_validated_cp_invoke_row_on_another_field_is_not_the_invoke_row() {
    let entries = [caps_entry(
        "mail",
        vec![writer_case("cp.invoke mail input value", "mail", 4096)],
    )];
    let (mut key, policy) = invoke_row(4096);
    key.wire_field_name = "req.module".into();
    let findings = control_plane_cap_findings(&writers(&["mail"]), &entries, &[(key, policy)]);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("is not Validated"), "{findings:?}");
}

/// `core.events` has no conformance entry of its own: it is proven in the `admin`
/// entry, under its own module name.
#[test]
fn core_events_maps_to_the_admin_entry() {
    let entries = [caps_entry(
        "admin",
        vec![writer_case("cp.invoke core.events input value", "core.events", 4096)],
    )];
    let events = writers(&["core.events"]);
    let findings = control_plane_cap_findings(&events, &entries, &[invoke_row(4096)]);
    assert!(findings.is_empty(), "{findings:?}");
    let findings = control_plane_cap_findings(&events, &[], &[invoke_row(4096)]);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(
        findings[0].contains("conformance entry admin does not exist"),
        "{findings:?}"
    );
}

/// With no writers at all, a marked case is still checked: it names a module that
/// declares no `writes: true` manifest.
#[test]
fn a_marked_case_with_no_writers_is_a_finding() {
    let entries = [caps_entry(
        "mail",
        vec![writer_case("cp.invoke mail input value", "mail", 4096)],
    )];
    let findings = control_plane_cap_findings(&writers(&[]), &entries, &[]);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("no monolith manifest named mail"), "{findings:?}");
}

/// The real writers (every monolith manifest with `writes: true`), the real entries and
/// the real input policies — the same preflight the binary runs, provable under
/// `cargo test`.
#[test]
fn real_control_plane_writer_caps_match_the_invoke_row() {
    let writers: BTreeSet<String> = checkmodules::monolith_manifests()
        .expect("monolith manifests")
        .into_iter()
        .filter(|manifest| manifest.writes)
        .map(|manifest| manifest.module)
        .collect();
    assert!(!writers.is_empty(), "the monolith declares no control-plane writer");
    let findings = control_plane_cap_findings(&writers, &crate::policy::entries(), &crate::policy::input_policies());
    assert!(findings.is_empty(), "control-plane writer cap findings: {findings:?}");
}

// ---- Phase 1b (input policy): every Validated row bound to the case that proves it ------
//
// `input_policy_case_findings` reads the production `checks::PROVEN_ELSEWHERE` carve-outs
// directly, so every fixture policy carries those rows (`carved_rows`) and only the rows
// under test vary.

/// A case proving `proves` at `cap`.
fn proving_case(name: &'static str, cap: usize, proves: &'static [(&'static str, &'static str)]) -> CapCase {
    CapCase {
        proves,
        ..cap_case(name, cap)
    }
}

fn policy_row(method: &str, field: &str, policy: InputPolicy) -> (InputKey, InputPolicy) {
    (
        InputKey {
            wire_method: method.into(),
            wire_field_name: field.into(),
            exposure: Exposure::Wire,
        },
        policy,
    )
}

fn validated(method: &str, field: &str, cap: usize) -> (InputKey, InputPolicy) {
    policy_row(method, field, InputPolicy::Validated { cap, basis: "fixture" })
}

/// The carved-out rows, Validated, plus `rows`.
fn carved_rows(rows: Vec<(InputKey, InputPolicy)>) -> Vec<(InputKey, InputPolicy)> {
    let mut policies: Vec<_> = PROVEN_ELSEWHERE
        .iter()
        .map(|(method, field, _)| validated(method, field, 4096))
        .collect();
    policies.extend(rows);
    policies
}

#[test]
fn a_validated_row_proven_by_a_case_at_its_cap_is_clean() {
    let entries = [caps_entry(
        "storage",
        vec![proving_case("renamed", 64, &[("storage.put", "key")])],
    )];
    let policies = carved_rows(vec![validated("storage.put", "key", 64)]);
    let findings = input_policy_case_findings(&entries, &policies);
    assert!(findings.is_empty(), "{findings:?}");
}

/// The row is bound by `proves`, not by the case's name: a case NAMED for the row that
/// does not list it leaves the row unproven.
#[test]
fn a_validated_row_with_no_proving_case_is_a_finding() {
    let entries = [caps_entry("storage", vec![cap_case("storage put key", 64)])];
    let policies = carved_rows(vec![validated("storage.put", "key", 64)]);
    let findings = input_policy_case_findings(&entries, &policies);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(
        findings[0].starts_with("storage.put\tkey\twire: Validated at 64"),
        "{findings:?}"
    );
    assert!(findings[0].contains("nothing executes this row"), "{findings:?}");
}

/// A case listing the row at a cap other than the row's: a finding for the case, and the
/// row stays unproven.
#[test]
fn a_case_at_the_wrong_cap_is_a_finding_and_proves_nothing() {
    let entries = [caps_entry(
        "storage",
        vec![proving_case("k", 128, &[("storage.put", "key")])],
    )];
    let policies = carved_rows(vec![validated("storage.put", "key", 64)]);
    let findings = input_policy_case_findings(&entries, &policies);
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert!(
        findings[0].contains("at cap 128, but the row is Validated at 64"),
        "{findings:?}"
    );
    assert!(findings[1].contains("nothing executes this row"), "{findings:?}");
}

/// A pair naming no row (a renamed wire field) is a stale key.
#[test]
fn a_stale_key_is_a_finding() {
    let entries = [caps_entry(
        "storage",
        vec![proving_case("k", 64, &[("storage.put", "gone")])],
    )];
    let findings = input_policy_case_findings(&entries, &carved_rows(vec![]));
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("proves storage.put gone"), "{findings:?}");
    assert!(findings[0].contains("a stale key"), "{findings:?}");
}

/// An Opaque (or KnownGap) row has no byte cap for a case to prove.
#[test]
fn a_key_naming_an_opaque_row_is_a_finding() {
    let entries = [caps_entry(
        "storage",
        vec![proving_case("k", 64, &[("storage.get", "owner_id")])],
    )];
    let opaque = InputPolicy::Opaque { rationale: "fixture" };
    let policies = carved_rows(vec![policy_row("storage.get", "owner_id", opaque)]);
    let findings = input_policy_case_findings(&entries, &policies);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("that row is not Validated"), "{findings:?}");
}

/// Two rows sharing one `(method, field)` pair (two exposures) make the pair ambiguous.
#[test]
fn a_pair_two_rows_share_is_a_finding() {
    let entries = [caps_entry(
        "storage",
        vec![proving_case("k", 64, &[("storage.put", "key")])],
    )];
    let (mut external, policy) = validated("storage.put", "key", 64);
    external.exposure = Exposure::External;
    let policies = carved_rows(vec![validated("storage.put", "key", 64), (external, policy)]);
    let findings = input_policy_case_findings(&entries, &policies);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("names 2 input-policy rows"), "{findings:?}");
}

/// The credential rows are carved out by method and field: unproven they are clean,
/// listed by a case they are a finding, and the carve-out reaches no other row — a
/// Validated row at the same cap on another field of the same method still needs a case.
#[test]
fn the_credential_carve_out_is_by_key_and_not_blanket() {
    let policies = carved_rows(vec![validated("accounts.link", "provider", 4096)]);
    let findings = input_policy_case_findings(&[], &policies);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].starts_with("accounts.link\tprovider\twire"), "{findings:?}");

    let entries = [caps_entry(
        "accounts",
        vec![proving_case("guest", 4096, &[("accounts.link", "credential")])],
    )];
    let findings = input_policy_case_findings(&entries, &carved_rows(vec![]));
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(
        findings[0].contains("a row proven elsewhere (credential_cap_findings"),
        "{findings:?}"
    );
}

/// A carve-out whose row is gone or not Validated is stale, not silently satisfied.
#[test]
fn a_stale_carve_out_is_a_finding() {
    let findings = input_policy_case_findings(&[], &[]);
    assert_eq!(findings.len(), PROVEN_ELSEWHERE.len(), "{findings:?}");
    assert!(
        findings.iter().all(|f| f.contains("remove the stale carve-out")),
        "{findings:?}"
    );
}

/// The real entries and the real input policies — the same phase the binary runs.
#[test]
fn real_input_policy_rows_are_each_proven_by_a_case() {
    let findings = input_policy_case_findings(&crate::policy::entries(), &crate::policy::input_policies());
    assert!(findings.is_empty(), "input policy case findings: {findings:?}");
}
