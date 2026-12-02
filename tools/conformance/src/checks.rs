//! The harness's pure logic: drift preflight diff, completeness matrix, and the
//! per-case evaluations that can be judged from plain data (probe results, argon
//! params). Everything here is deterministic and side-effect-free so `tests.rs`
//! can prove the failure modes — including the negative proof that a forgotten
//! module produces the expected per-entry drift error.

use std::collections::{BTreeMap, BTreeSet};

use crate::input_inventory::{render_key, InputKey};
use crate::model::{ArgonParams, CapCase, Convention, Entry, Fixture, InputPolicy, Stance};

/// Core-infra modules hosted in every process that are NOT fortresses under
/// `modules/` — they appear in `checkmodules::monolith_modules()` but carry no
/// conformance entry. Mirrors CLAUDE.md rule 4: process infrastructure (metrics,
/// the planes, the DB, HTTP) is never declared as a domain capability, and the
/// fortress rule applies to `modules/` only. A named const, not a magic filter,
/// so adding a second core-infra module is an explicit, reviewable edit here.
pub const CORE_INFRA_MODULES: &[&str] = &["metrics"];

pub const CORE_HOSTED_MODULES: &[&str] = &["admin"];

/// Stable kebab label for one convention — the report's column header and the
/// key used in every finding line.
pub fn conv_label(c: Convention) -> &'static str {
    match c {
        Convention::EnvValidation => "env-validation",
        Convention::InputByteCaps => "input-byte-caps",
        Convention::InfraOutage503 => "infra-outage-503",
        Convention::ArgonParity => "argon-parity",
    }
}

/// Does the fixture variant carry the payload its convention expects? A stance
/// like `(Convention::InputByteCaps, Applies(Fixture::EnvValidation(…)))` is a
/// wiring bug the completeness matrix must catch, not silently execute.
fn fixture_matches(c: Convention, f: &Fixture) -> bool {
    matches!(
        (c, f),
        (Convention::EnvValidation, Fixture::EnvValidation(_))
            | (Convention::InputByteCaps, Fixture::InputByteCaps(_))
            | (Convention::InfraOutage503, Fixture::InfraOutage503(_))
            | (Convention::ArgonParity, Fixture::ArgonParity(_))
    )
}

/// Phase 1 — the didn't-forget preflight. Three-way diff between (1) the
/// `modules/*` directories on disk, (2) the `entry.module` names in the
/// harness's hand-maintained `entries()` list, and (3) the `Module::name()` set
/// of the monolith (minus [`CORE_INFRA_MODULES`]). Every mismatch is its own
/// line with the concrete fix, so a forgotten module reads as an instruction,
/// not a puzzle. Any finding fails the run before a single assertion executes.
pub fn drift_findings(
    disk: &BTreeSet<String>,
    entry_names: &BTreeSet<String>,
    monolith_raw: &BTreeSet<String>,
) -> Vec<String> {
    let monolith: BTreeSet<&String> = monolith_raw
        .iter()
        .filter(|m| !CORE_INFRA_MODULES.contains(&m.as_str()))
        .collect();

    let mut findings = Vec::new();
    for m in disk.iter().filter(|m| !entry_names.contains(*m)) {
        findings.push(format!(
            "modules/{m} on disk has no conformance entry — add {m}::conformance::entry() \
             to tools/conformance policy"
        ));
    }
    for m in entry_names
        .iter()
        .filter(|m| !disk.contains(*m) && !CORE_HOSTED_MODULES.contains(&m.as_str()))
    {
        findings.push(format!(
            "conformance entry \"{m}\" has no modules/{m} directory on disk — remove the \
             stale entry from tools/conformance policy"
        ));
    }
    for m in monolith.iter().filter(|m| !entry_names.contains(**m)) {
        findings.push(format!(
            "monolith module \"{m}\" (checkmodules::monolith_modules) has no conformance \
             entry — add {m} to tools/conformance policy"
        ));
    }
    for m in entry_names.iter().filter(|m| !monolith.contains(m)) {
        findings.push(format!(
            "conformance entry \"{m}\" is not in the monolith module set \
             (checkmodules::monolith_modules) — register the module in cmd/server's lib \
             or remove the entry"
        ));
    }
    for m in disk.iter().filter(|m| !monolith.contains(m)) {
        findings.push(format!(
            "modules/{m} on disk is not in the monolith module set — register it in \
             cmd/server's lib"
        ));
    }
    for m in monolith
        .iter()
        .filter(|m| !disk.contains(**m) && !CORE_HOSTED_MODULES.contains(&m.as_str()))
    {
        findings.push(format!(
            "monolith module \"{m}\" has no modules/{m} directory on disk"
        ));
    }
    findings
}

/// The ops whose `credential` wire field is bounded by the RESOLVED provider's own
/// `CredentialVerifier::max_credential_bytes` (both traverse
/// `accounts::Service::verify_credential`). Each needs one case per registry provider;
/// each is the method of a [`PROVEN_ELSEWHERE`] `credential` carve-out naming
/// [`credential_cap_findings`], and that pairing is itself checked there.
pub const CREDENTIAL_METHODS: &[&str] = &["accounts.link", "accounts.loginFederated"];

/// The reviewed per-provider credential caps of [`CREDENTIAL_METHODS`].
///
/// The wire field `credential` is ONE `InputKey` per op, so its `Validated` row can state
/// only one number — but the cap it names is `CredentialVerifier::max_credential_bytes`,
/// which every provider answers for itself. Before `guest` there was one implementor and
/// the row was accidentally exact; a second verifier with a shorter bound makes the row
/// true only for the widest provider. This list is that missing notice: it is diffed
/// against the registry accounts actually builds before any assertion runs, so a new
/// provider, a changed bound, or a verifier the production construction stopped
/// registering each names itself here. Each row is `(provider, cap)`; the case that
/// executes a cap is bound by its typed [`crate::model::CapCase::credential`] field, one
/// per (op, provider) and never by name or number: several unrelated accounts caps happen
/// to be 128 bytes, and epic and google share a bound, so a number-only or shared case
/// would leave a provider's own cap unprobed.
pub const CREDENTIAL_CAPS: &[(&str, usize)] = &[
    ("epic", 65_536),
    ("google", 65_536),
    ("guest", 128),
];

/// Phase 1b (credentials) — the per-provider cap tripwire. `registry` is the cap map the
/// production `ProviderConfig::from_vars -> providers` path yields, `known` is accounts'
/// own `KNOWN_PROVIDERS`, and `entries` supplies accounts' executable cap fixtures. The
/// hand table is diffed against the registry, then every (op in [`CREDENTIAL_METHODS`],
/// registry provider) pair needs exactly one accounts case whose `CapCase::credential`
/// names it at that provider's own cap. Each drift is its own line with the concrete fix.
pub fn credential_cap_findings(
    registry: &BTreeMap<String, usize>,
    known: &[&str],
    entries: &[Entry],
) -> Vec<String> {
    let listed: BTreeMap<&str, usize> = CREDENTIAL_CAPS.iter().copied().collect();
    let mut findings = Vec::new();

    for name in known {
        if !registry.contains_key(*name) {
            findings.push(format!(
                "accounts::providers::KNOWN_PROVIDERS names {name}, but the production registry \
                 built no verifier for it — either the fixture in \
                 accounts::conformance::credential_caps does not configure {name}, or \
                 ProviderConfig::providers never registers it. Neither leaves a checkable \
                 credential cap for {name}"
            ));
        }
    }
    for (name, cap) in registry {
        match listed.get(name.as_str()) {
            None => findings.push(format!(
                "accounts registers a {name} credential verifier with a {cap}-byte cap that \
                 checks::CREDENTIAL_CAPS does not list — add (\"{name}\", {cap}) and give \
                 accounts one input-byte-caps CapCase per credential op whose \
                 CapCase::credential names {name}"
            )),
            Some(listed_cap) if listed_cap != cap => findings.push(format!(
                "{name}'s credential cap is {cap} bytes in accounts but {listed_cap} in \
                 checks::CREDENTIAL_CAPS — the credential policy rows state the widest of \
                 these, so re-review them before updating the list"
            )),
            Some(_) => {}
        }
    }
    for name in listed.keys() {
        if !registry.contains_key(*name) {
            findings.push(format!(
                "checks::CREDENTIAL_CAPS lists {name}, which the production registry no longer \
                 builds a verifier for — remove the stale entry"
            ));
        }
    }

    for method in CREDENTIAL_METHODS {
        let carved = PROVEN_ELSEWHERE.iter().any(|(m, f, why)| {
            m == method && *f == "credential" && why.starts_with("credential_cap_findings")
        });
        if !carved {
            findings.push(format!(
                "checks::CREDENTIAL_METHODS names {method}, but checks::PROVEN_ELSEWHERE carves \
                 out no {method} credential row citing credential_cap_findings"
            ));
        }
    }
    for (method, field, why) in PROVEN_ELSEWHERE {
        if why.starts_with("credential_cap_findings")
            && !(*field == "credential" && CREDENTIAL_METHODS.contains(method))
        {
            findings.push(format!(
                "checks::PROVEN_ELSEWHERE cites credential_cap_findings for {method} {field}, \
                 which checks::CREDENTIAL_METHODS does not bind — nothing would execute it"
            ));
        }
    }

    let mut bound: BTreeMap<(&str, &str), Vec<(&str, usize)>> = BTreeMap::new();
    let cases = entries
        .iter()
        .find(|entry| entry.module == "accounts")
        .and_then(|entry| match entry.stance(Convention::InputByteCaps) {
            Some(Stance::Applies(Fixture::InputByteCaps(cases))) => Some(cases.as_slice()),
            _ => None,
        })
        .unwrap_or_default();
    for case in cases {
        if let Some((method, provider)) = case.credential {
            bound.entry((method, provider)).or_default().push((case.name, case.cap));
        }
    }
    for method in CREDENTIAL_METHODS {
        for (provider, cap) in registry {
            match bound.get(&(*method, provider.as_str())).map(Vec::as_slice) {
                None | Some([]) => findings.push(format!(
                    "{provider}'s {cap}-byte credential cap is never executed through {method} — \
                     accounts declares no input-byte-caps CapCase whose CapCase::credential is \
                     (\"{method}\", \"{provider}\"), so nothing proves that op enforces \
                     {provider}'s own bound"
                )),
                Some([(name, case_cap)]) if case_cap != cap => findings.push(format!(
                    "{name} proves {provider}'s credential cap through {method} at {case_cap} \
                     bytes, but the production registry states {cap}"
                )),
                Some([_]) => {}
                Some(many) => findings.push(format!(
                    "{} accounts CapCases bind (\"{method}\", \"{provider}\") — exactly one \
                     may: {:?}",
                    many.len(),
                    many.iter().map(|(name, _)| *name).collect::<Vec<_>>()
                )),
            }
        }
    }
    for ((method, provider), named) in &bound {
        if !CREDENTIAL_METHODS.contains(method) {
            findings.push(format!(
                "{named:?} bind {method}, which is not in checks::CREDENTIAL_METHODS — a \
                 credential case must name an op whose credential cap is per-provider"
            ));
        } else if !registry.contains_key(*provider) {
            findings.push(format!(
                "{named:?} bind {method} to {provider}, which the production registry builds \
                 no verifier for — remove the stale case"
            ));
        }
    }
    findings
}

/// Phase 1c — every input policy's prose must actually say something. A blank `basis` or
/// `rationale` is the same silence the completeness matrix already rejects for
/// `NotApplicable`'s `why`: these two verdicts are the ONLY thing standing between a
/// discovered request string and a gate that says nothing about it.
pub fn input_policy_prose_findings(policies: &[(InputKey, InputPolicy)]) -> Vec<String> {
    policies
        .iter()
        .filter_map(|(key, policy)| {
            let blank = match policy {
                InputPolicy::Validated { basis, .. } => basis.trim().is_empty().then_some("basis"),
                InputPolicy::Opaque { rationale } => {
                    rationale.trim().is_empty().then_some("rationale")
                }
                InputPolicy::KnownGap { .. } => None,
            }?;
            Some(format!(
                "{}: {blank} is empty — a reviewer-checkable sentence is required",
                render_key(key)
            ))
        })
        .collect()
}

/// The wire method whose `req.input.<value>` row bounds every control-plane writer.
pub const CONTROL_PLANE_INVOKE_METHOD: &str = "cp.invoke";

/// The conformance entry that proves a control-plane writer's caps.
fn control_plane_writer_entry(module: &str) -> &str {
    match module {
        "core.events" => "admin",
        other => other,
    }
}

/// Every input-byte-caps `CapCase` marked with [`CapCase::writer`], with the entry
/// that carries it.
fn writer_cases(entries: &[Entry]) -> Vec<(&'static str, &CapCase)> {
    entries
        .iter()
        .flat_map(|entry| match entry.stance(Convention::InputByteCaps) {
            Some(Stance::Applies(Fixture::InputByteCaps(cases))) => cases.as_slice(),
            _ => &[],
        }
        .iter()
        .filter(|case| case.writer.is_some())
        .map(move |case| (entry.module, case)))
        .collect()
}

/// Phase 1b — every control-plane writer (a monolith manifest with `writes: true`) must
/// carry, in its entry, an input-byte-caps `CapCase` whose [`CapCase::writer`] is the
/// writer's `Manifest.module`, and every such case's cap must equal the Validated
/// `cp.invoke` `req.input.<value>` row. A case marked for a module that is not a writer,
/// or carried by another module's entry, is a finding too: the link is the typed field,
/// never the case name.
pub fn control_plane_cap_findings(
    writers: &BTreeSet<String>,
    entries: &[Entry],
    policies: &[(InputKey, InputPolicy)],
) -> Vec<String> {
    let mut findings = Vec::new();
    let marked = writer_cases(entries);
    for (entry_name, case) in &marked {
        let module = case.writer.expect("writer_cases keeps marked cases only");
        if !writers.contains(module) {
            findings.push(format!(
                "entry {entry_name}: CapCase \"{}\" is marked as the {CONTROL_PLANE_INVOKE_METHOD} \
                 case of {module}, but no monolith manifest named {module} declares `writes: true`",
                case.name
            ));
        } else if control_plane_writer_entry(module) != *entry_name {
            findings.push(format!(
                "entry {entry_name}: CapCase \"{}\" is marked as the {CONTROL_PLANE_INVOKE_METHOD} \
                 case of {module}, whose caps belong in entry {}",
                case.name,
                control_plane_writer_entry(module)
            ));
        }
    }
    if writers.is_empty() {
        return findings;
    }
    let row = policies.iter().find(|(key, _)| {
        key.wire_method == CONTROL_PLANE_INVOKE_METHOD && key.wire_field_name == "req.input.<value>"
    });
    let row_cap = match row {
        Some((_, InputPolicy::Validated { cap, .. })) => Some(*cap),
        _ => {
            findings.push(format!(
                "control-plane writers exist ({}) but the {CONTROL_PLANE_INVOKE_METHOD} \
                 req.input.<value> input policy is not Validated with a byte cap",
                writers.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
            None
        }
    };
    for writer in writers {
        let entry_name = control_plane_writer_entry(writer);
        if !entries.iter().any(|entry| entry.module == entry_name) {
            findings.push(format!(
                "{writer} declares `writes: true` but its conformance entry {entry_name} does not exist"
            ));
            continue;
        }
        let caps: Vec<usize> = marked
            .iter()
            .filter(|(entry, case)| *entry == entry_name && case.writer == Some(writer.as_str()))
            .map(|(_, case)| case.cap)
            .collect();
        if caps.is_empty() {
            findings.push(format!(
                "{writer} declares `writes: true` but entry {entry_name} has no executable \
                 input-byte-caps CapCase whose writer is {writer}"
            ));
        }
        if let Some(row_cap) = row_cap {
            for cap in caps.into_iter().filter(|cap| *cap != row_cap) {
                findings.push(format!(
                    "{writer}: entry {entry_name} has a {CONTROL_PLANE_INVOKE_METHOD} CapCase for {writer} with cap \
                     {cap}, but the req.input.<value> row is Validated at {row_cap}"
                ));
            }
        }
    }
    findings
}

/// The Validated input-policy rows no [`CapCase::proves`] pair may carry, each matched by
/// its wire method and field (never by cap or module) and named with the phase that proves
/// it instead. Every carve-out must still name one Validated row: a stale one is a finding.
pub const PROVEN_ELSEWHERE: &[(&str, &str, &str)] = &[
    (
        CONTROL_PLANE_INVOKE_METHOD,
        "req.input.<value>",
        "control_plane_cap_findings: every writer's CapCase::writer case runs at this row's cap",
    ),
    (
        "accounts.link",
        "credential",
        "credential_cap_findings: the row states the widest provider cap, and each provider's \
         own cap is executed through this op by the one CapCase whose CapCase::credential \
         names (this method, that provider)",
    ),
    (
        "accounts.loginFederated",
        "credential",
        "credential_cap_findings: the row states the widest provider cap, and each provider's \
         own cap is executed through this op by the one CapCase whose CapCase::credential \
         names (this method, that provider)",
    ),
];

/// Phase 1b (input policy) — every Validated input-policy row must be named by the
/// [`CapCase::proves`] of an input-byte-caps case running at the row's own cap, so deleting
/// or renaming the case that executes a row turns the gate red instead of leaving the row's
/// `basis` quoting a case nobody runs. The link is the typed field, never the case name.
/// Each pair must name exactly one row (a `(method, field)` pair two rows share is a
/// finding), and a pair naming a missing, unvalidated or carved-out row is a finding too.
pub fn input_policy_case_findings(
    entries: &[Entry],
    policies: &[(InputKey, InputPolicy)],
) -> Vec<String> {
    let mut findings = Vec::new();
    let mut rows: BTreeMap<(&str, &str), Vec<(&InputKey, &InputPolicy)>> = BTreeMap::new();
    for (key, policy) in policies {
        rows.entry((key.wire_method.as_str(), key.wire_field_name.as_str()))
            .or_default()
            .push((key, policy));
    }
    for ((method, field), named) in &rows {
        if named.len() > 1 {
            findings.push(format!(
                "{method} {field} names {} input-policy rows — a CapCase::proves pair must \
                 resolve to exactly one row",
                named.len()
            ));
        }
    }
    let carved = |method: &str, field: &str| {
        PROVEN_ELSEWHERE.iter().find(|(m, f, _)| *m == method && *f == field)
    };
    for (method, field, _) in PROVEN_ELSEWHERE {
        let row = rows.get(&(*method, *field)).map(Vec::as_slice);
        if !matches!(row, Some([(_, InputPolicy::Validated { .. })])) {
            findings.push(format!(
                "checks::PROVEN_ELSEWHERE carves out {method} {field}, which is not exactly one \
                 Validated input-policy row — remove the stale carve-out"
            ));
        }
    }

    let mut proven: BTreeSet<(&str, &str)> = BTreeSet::new();
    for entry in entries {
        let cases = match entry.stance(Convention::InputByteCaps) {
            Some(Stance::Applies(Fixture::InputByteCaps(cases))) => cases.as_slice(),
            _ => &[],
        };
        for case in cases {
            for (method, field) in case.proves {
                let named = format!(
                    "entry {}: CapCase \"{}\" proves {method} {field}",
                    entry.module, case.name
                );
                if let Some((_, _, phase)) = carved(method, field) {
                    findings.push(format!(
                        "{named}, a row proven elsewhere ({phase}) — drop it from proves"
                    ));
                    continue;
                }
                match rows.get(&(*method, *field)).map(Vec::as_slice) {
                    None | Some([]) => findings.push(format!(
                        "{named}, but input_policies() has no row for it — a stale key"
                    )),
                    Some([(_, InputPolicy::Validated { cap, .. })]) if *cap != case.cap => {
                        findings.push(format!(
                            "{named} at cap {}, but the row is Validated at {cap}",
                            case.cap
                        ))
                    }
                    Some([(_, InputPolicy::Validated { .. })]) => {
                        proven.insert((*method, *field));
                    }
                    Some([(_, _)]) => findings.push(format!(
                        "{named}, but that row is not Validated — a cap case proves only a \
                         Validated byte cap"
                    )),
                    // Ambiguous: already a finding above.
                    Some(_) => {}
                }
            }
        }
    }

    for ((method, field), named) in &rows {
        let [(key, InputPolicy::Validated { cap, .. })] = named.as_slice() else {
            continue;
        };
        if carved(method, field).is_none() && !proven.contains(&(*method, *field)) {
            findings.push(format!(
                "{}: Validated at {cap}, but no input-byte-caps CapCase lists \
                 (\"{method}\", \"{field}\") in its proves at cap {cap} — nothing executes this row",
                render_key(key)
            ));
        }
    }
    findings
}

/// Declared coverage boundaries: what an EXECUTED convention's fixture provably cannot
/// reach, per (module, convention). A `Stance::KnownGap` is the wrong shape for this — it
/// replaces the fixture, so declaring one would trade fourteen executing cases for a label
/// — and an inline comment is invisible to everyone reading the matrix. The report prints
/// these beside the table, and [`coverage_boundary_findings`] keeps them from rotting.
pub const COVERAGE_BOUNDARIES: &[(&str, Convention, &str)] = &[(
    "mail",
    Convention::EnvValidation,
    "run_env_case sets exactly ONE variable per case, so the smtp arm's per-field parses — \
     the host shape, the port range, the TLS mode name, the missing-TLS bail and the \
     both-or-neither credential rule — cannot be reached here: each needs MAIL_PROVIDER=smtp \
     and a second MAIL_SMTP_* value set at the same time. The arm's entry branch \
     (MAIL_SMTP_HOST required under MAIL_PROVIDER=smtp) IS executed. The rest are reachable \
     only through MailConfig::from_vars, which takes the variables as data",
)];

/// Phase 1d — the boundary list's own self-check. A boundary must name a module the policy
/// carries, qualify a convention that actually EXECUTES there (a boundary on a
/// `NotApplicable` cell says nothing), and carry a reviewer-checkable sentence.
pub fn coverage_boundary_findings(entries: &[Entry]) -> Vec<String> {
    let mut findings = Vec::new();
    for (module, convention, why) in COVERAGE_BOUNDARIES {
        let label = conv_label(*convention);
        if why.trim().is_empty() {
            findings.push(format!(
                "coverage boundary {module} × {label}: empty reason — a reviewer-checkable \
                 sentence is required"
            ));
        }
        let Some(entry) = entries.iter().find(|entry| entry.module == *module) else {
            findings.push(format!(
                "coverage boundary names {module}, which has no conformance entry"
            ));
            continue;
        };
        if !matches!(entry.stance(*convention), Some(Stance::Applies(_))) {
            findings.push(format!(
                "coverage boundary {module} × {label} qualifies a convention {module} does \
                 not execute — a boundary describes what running cases cannot reach, so \
                 remove it or give {label} an Applies fixture"
            ));
        }
    }
    findings
}

/// Phase 2 — the completeness matrix. Every entry must declare exactly one
/// stance for every [`Convention::ALL`]; a `NotApplicable` needs a non-empty
/// `why`; an `Applies` must carry the matching fixture variant with at least
/// one case (a zero-case fixture is vacuously green — that is silence wearing
/// an Applies costume).
pub fn completeness_findings(entries: &[Entry]) -> Vec<String> {
    let mut findings = Vec::new();
    for entry in entries {
        let module = entry.module;
        for conv in Convention::ALL {
            let label = conv_label(conv);
            let declared: Vec<&Stance> = entry
                .stances
                .iter()
                .filter(|(c, _)| *c == conv)
                .map(|(_, s)| s)
                .collect();
            if declared.len() > 1 {
                findings.push(format!(
                    "{module}: {label} declared {} times — exactly one stance per convention",
                    declared.len()
                ));
            }
            let Some(stance) = declared.first() else {
                findings.push(format!(
                    "{module}: no stance declared for {label} — silence is not a stance"
                ));
                continue;
            };
            match stance {
                Stance::NotApplicable { why } => {
                    if why.trim().is_empty() {
                        findings.push(format!(
                            "{module}: NotApplicable for {label} with an empty why — a \
                             reviewer-checkable sentence is required"
                        ));
                    }
                }
                Stance::KnownGap { why, remediation } => {
                    if why.trim().is_empty() || remediation.trim().is_empty() {
                        findings.push(format!(
                            "{module}: KnownGap for {label} requires non-empty why and remediation"
                        ));
                    }
                }
                Stance::Applies(fixture) => {
                    if !fixture_matches(conv, fixture) {
                        findings.push(format!(
                            "{module}: stance for {label} carries a mismatched fixture \
                             variant — the fixture must match its convention"
                        ));
                        continue;
                    }
                    let cases = match fixture {
                        Fixture::EnvValidation(v) => v.len(),
                        Fixture::InputByteCaps(v) => v.len(),
                        Fixture::InfraOutage503(v) => v.len(),
                        Fixture::ArgonParity(_) => 1,
                    };
                    if cases == 0 {
                        findings.push(format!(
                            "{module}: Applies for {label} with zero cases — a vacuous \
                             fixture proves nothing"
                        ));
                    }
                }
            }
        }
    }
    findings
}

/// T8 verdict for one [`crate::model::CapCase`], probed at the cap and two bytes either
/// side of it: `cap` bytes must be accepted and `cap + 1` and `cap + 2` rejected, and
/// for an exact length ([`crate::model::CapCase::exact`]) `cap - 1` and `cap - 2`
/// rejected too. The second byte out catches a bound off by two and a length refused
/// only by a parity rule (an odd hex length). `probe` returns true when the input of
/// that many bytes is rejected. Empty = pass; one line per wrong probe.
pub fn eval_cap_case(
    name: &str,
    cap: usize,
    exact: bool,
    probe: &dyn Fn(usize) -> bool,
) -> Vec<String> {
    let mut findings = Vec::new();
    if probe(cap) {
        findings.push(format!(
            "{name}: input of exactly {cap} bytes (the declared cap) was REJECTED — \
             enforcement is off by one (too tight) or the declared cap is wrong"
        ));
    }
    for k in 1..=2 {
        if !probe(cap + k) {
            findings.push(format!(
                "{name}: input of {} bytes (cap {cap} + {k}) was ACCEPTED — the byte cap \
                 is not enforced",
                cap + k
            ));
        }
    }
    if exact {
        for k in 1..=2 {
            let Some(under) = cap.checked_sub(k) else {
                continue;
            };
            if !probe(under) {
                findings.push(format!(
                    "{name}: input of {under} bytes (exact length {cap} - {k}) was \
                     ACCEPTED — the exact length is not enforced below it"
                ));
            }
        }
    }
    findings
}

/// T2 verdict: every declared [`ArgonParams`] must be pairwise equal. Zero or
/// one participant yields no findings (the caller notes a single participant).
pub fn argon_parity_findings(params: &[(&str, ArgonParams)]) -> Vec<String> {
    let Some((first_module, first)) = params.first() else {
        return Vec::new();
    };
    params
        .iter()
        .skip(1)
        .filter(|(_, p)| p != first)
        .map(|(module, p)| {
            format!(
                "argon parity: {module} uses {p:?} but {first_module} uses {first:?} — \
                 every argon2 hasher in the tree must share one parameter set"
            )
        })
        .collect()
}
