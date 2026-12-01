use super::*;

fn temp_dir(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "rpc-contract-model-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// The branch the four contract scanners used to be blind to: a declaration split
/// out of `lib.rs` into a sibling module, at any depth. It must be returned.
#[test]
fn a_module_split_out_of_lib_is_still_a_contract_source() {
    let root = temp_dir("split");
    std::fs::create_dir_all(root.join("nested")).unwrap();
    for path in ["lib.rs", "topics.rs", "nested/more.rs"] {
        std::fs::write(root.join(path), "").unwrap();
    }
    let found = contract_sources(&root).unwrap();
    assert_eq!(
        found,
        vec![
            root.join("lib.rs"),
            root.join("nested/more.rs"),
            root.join("topics.rs"),
        ]
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn test_modules_and_non_rust_files_are_excluded() {
    let root = temp_dir("excluded");
    for path in ["lib.rs", "tests.rs", "store_tests.rs", "notes.md", "tests"] {
        std::fs::write(root.join(path), "").unwrap();
    }
    assert_eq!(contract_sources(&root).unwrap(), vec![root.join("lib.rs")]);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_missing_source_directory_is_an_error_not_an_empty_set() {
    assert!(contract_sources(&temp_dir("absent").join("nope")).is_err());
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The property every served-surface gate rests on: the predicate names EVERY module
/// crate directory. An under-reporting predicate would make all five gates silently
/// vacuous for the domain it dropped, which is the whole risk of keying them on
/// `modules/` — so the expectation is recomputed here by an independent, dumber walk
/// rather than a hand-list that could drift with it.
#[test]
fn served_domains_names_every_module_crate_directory() {
    let root = workspace_root();
    let mut expected = BTreeSet::new();
    for entry in std::fs::read_dir(root.join("modules")).unwrap() {
        let path = entry.unwrap().path();
        if path.join("Cargo.toml").is_file() {
            expected.insert(path.file_name().unwrap().to_str().unwrap().to_owned());
        }
    }
    assert!(!expected.is_empty(), "modules/ must hold module crates");
    assert_eq!(served_domains(&root).unwrap(), expected);
}

/// The retarget's one new hole, pinned: a domain whose contracts exist without a module
/// is NOT served, so a served-surface gate is not allowed to demand a gateway stub, a
/// catalog row, a client provider or an input policy for it yet.
#[test]
fn a_contract_only_domain_is_not_served() {
    let root = workspace_root();
    let served = served_domains(&root).unwrap();
    for entry in std::fs::read_dir(root.join("api")).unwrap() {
        let path = entry.unwrap().path();
        if !path.is_dir() {
            continue;
        }
        let domain = path.file_name().unwrap().to_str().unwrap().to_owned();
        assert_eq!(
            served.contains(&domain),
            root.join("modules").join(&domain).join("Cargo.toml").is_file(),
            "api/{domain} served-ness must follow modules/{domain}"
        );
    }
}

/// Without the emptiness check, a scan of the wrong root returns `Ok({})` and every
/// caller's gate passes over every domain — the failure this fix must not introduce.
#[test]
fn an_empty_modules_directory_is_an_error_not_an_empty_set() {
    let root = temp_dir("empty-modules");
    std::fs::create_dir_all(root.join("modules")).unwrap();
    let error = served_domains(&root).expect_err("an empty scan must be loud");
    assert!(
        error.to_string().contains("vacuous"),
        "error must say why an empty set is refused: {error}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_missing_modules_directory_is_an_error() {
    let root = temp_dir("no-modules");
    assert!(served_domains(&root).is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_directory_without_a_manifest_is_not_a_module() {
    let root = temp_dir("stray-dir");
    std::fs::create_dir_all(root.join("modules/real")).unwrap();
    std::fs::create_dir_all(root.join("modules/stray/src")).unwrap();
    std::fs::write(root.join("modules/real/Cargo.toml"), "").unwrap();
    assert_eq!(
        served_domains(&root).unwrap(),
        BTreeSet::from(["real".to_owned()])
    );
    let _ = std::fs::remove_dir_all(root);
}

// --- Rule 21: the CONTRACT_ONLY exemption set is explicit and self-checking ---------

/// `api/<domain>/api/src/lib.rs` with one `#[http(` op — the shape `http_op_domains`
/// keys on.
fn write_http_domain(root: &Path, domain: &str) {
    let src = root.join("api").join(domain).join("api/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        src.join("lib.rs"),
        "#[rpc(prefix = \"x\")]\npub trait X {\n    \
         #[http(verb = \"POST\", path = \"/x\", auth = \"none\", success = 200)]\n    \
         async fn go(&self) -> Result<(), Error>;\n}\n",
    )
    .unwrap();
}

/// `modules/<name>/Cargo.toml` — the filesystem answer `served_domains` reads.
fn write_module(root: &Path, name: &str) {
    let dir = root.join("modules").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Cargo.toml"), "").unwrap();
}

/// A synthetic workspace with NO rule-21 finding: one served domain, plus every
/// [`CONTRACT_ONLY`] entry in the exact shape its exemption claims (`api/<entry>` with an
/// `#[http(` op and no `modules/<entry>`). Each test then introduces exactly one defect,
/// so the asserted violation can only come from that defect.
fn clean_root(label: &str) -> PathBuf {
    let root = temp_dir(label);
    write_module(&root, "served");
    write_http_domain(&root, "served");
    for entry in CONTRACT_ONLY {
        write_http_domain(&root, entry);
    }
    let violations = contract_only_violations(&root);
    assert!(violations.is_empty(), "baseline must be clean: {violations:?}");
    root
}

/// The positive control for every test below: a tree where each `#[http(` domain either
/// has its module or is a live CONTRACT_ONLY entry produces no violation at all.
#[test]
fn a_consistent_tree_produces_no_contract_only_violation() {
    let root = clean_root("rule21-clean");
    let _ = std::fs::remove_dir_all(root);
}

/// Leg (a): an `api/<domain>` with `#[http(` ops, no `modules/<domain>` and no
/// CONTRACT_ONLY entry. Every served-surface gate skips it, so rule 21 is the only thing
/// standing between that skip and a domain that 404s through the gateway in the split.
#[test]
fn an_unlisted_unserved_http_domain_is_a_violation() {
    let root = clean_root("rule21-unlisted");
    write_http_domain(&root, "quests");

    let violations = contract_only_violations(&root);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(violations[0].contains("`quests`"), "{violations:?}");
    assert!(
        violations[0].contains("no modules/quests/Cargo.toml"),
        "the message must name the missing module dir: {violations:?}"
    );
    assert!(
        violations[0].contains("CONTRACT_ONLY"),
        "the message must name the two remedies: {violations:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// Leg (b): a CONTRACT_ONLY entry whose module has landed. The exemption is now a lie —
/// the served-surface gates already cover the domain, and leaving the entry in place would
/// let a future skip inherit a reason that expired.
#[test]
fn a_contract_only_entry_whose_module_landed_is_stale() {
    let Some(entry) = CONTRACT_ONLY.first().copied() else {
        return; // no exemption exists to go stale
    };
    let root = clean_root("rule21-module-landed");
    write_module(&root, entry);

    let violations = contract_only_violations(&root);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(
        violations[0].contains("stale") && violations[0].contains(entry),
        "{violations:?}"
    );
    assert!(
        violations[0].contains(&format!("modules/{entry} now exists")),
        "the message must say WHY it is stale: {violations:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// Leg (c) — the one never exercised before this test: a CONTRACT_ONLY entry naming a
/// domain that has no `#[http(` contract at all (never had one, or lost it). The exemption
/// silently covers nothing, and the next reader reads it as a reviewed decision about a
/// live domain.
#[test]
fn a_contract_only_entry_with_no_http_contract_is_stale() {
    let Some(entry) = CONTRACT_ONLY.first().copied() else {
        return; // no exemption exists to go stale
    };
    let root = clean_root("rule21-no-contract");
    std::fs::remove_dir_all(root.join("api").join(entry)).unwrap();

    let violations = contract_only_violations(&root);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(
        violations[0].contains("stale") && violations[0].contains(entry),
        "{violations:?}"
    );
    assert!(
        violations[0].contains(HTTP_OP_MARKER) && violations[0].contains("does not exist"),
        "the message must distinguish this from the module-landed leg: {violations:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// The hole rule 21 exists to close: `api/social` implemented as `modules/socialgraph`.
/// The dir names diverge, so `served_domains` never contains "social", every
/// served-surface gate skips it (no gateway stub demanded, no catalog row, no C# provider,
/// no input policy) and it 404s through the gateway in the split while working in the
/// monolith. Between a5c8398 and 6c09bea this was a silent PASS in all five gates.
#[test]
fn a_divergently_named_module_is_a_violation_naming_the_remedy() {
    let root = clean_root("rule21-divergent");
    write_http_domain(&root, "social");
    write_module(&root, "socialgraph");

    // The divergent module IS a module — the tree is not merely module-less.
    assert!(served_domains(&root).unwrap().contains("socialgraph"));

    let violations = contract_only_violations(&root);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(violations[0].contains("`social`"), "{violations:?}");
    assert!(
        violations[0].contains("Name the module directory `modules/social`"),
        "the message must name the rename remedy: {violations:?}"
    );
    assert!(
        violations[0].contains("404"),
        "the message must name the split-only consequence: {violations:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// The empty-scan guard reaches rule 21 too: a root with no `modules/` must produce a
/// violation line, never an empty (clean) verdict that would pass the blocking gate green.
#[test]
fn contract_only_violations_on_an_unscannable_root_is_loud() {
    let root = temp_dir("rule21-no-modules");
    write_http_domain(&root, "served");

    let violations = contract_only_violations(&root);
    assert!(
        violations.iter().any(|v| v.contains("cannot list served domains")),
        "{violations:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

// --- parse_define_sites / union_define_sites -------------------------------------

/// A source file that imports `bus::define` and runs `body` inside a function.
fn defines(body: &str) -> String {
    format!("use bus::{{define, HistoryPolicy}};\nfn declare() {{\n{body}}}\n")
}

#[test]
fn parse_define_sites_treats_additive_v2_beside_v1_as_two_clean_sites() {
    // A v1 define beside a legal additive v2 define for the SAME topic must NOT panic.
    let text = defines("define(\"x\", 1, HistoryPolicy::KeepForever);\ndefine(\"x\", 2, HistoryPolicy::KeepForever);\n");
    let sites = parse_define_sites("fixture", &text);
    assert_eq!(
        sites,
        BTreeSet::from([("x".to_string(), 1), ("x".to_string(), 2)])
    );
}

#[test]
#[should_panic(expected = "defined more than once")]
fn parse_define_sites_panics_on_a_genuine_duplicate_topic_version_pair() {
    let text = defines("define(\"x\", 1, HistoryPolicy::KeepForever);\ndefine(\"x\", 1, HistoryPolicy::KeepForever);\n");
    parse_define_sites("fixture", &text);
}

#[test]
#[should_panic(expected = "is not an integer literal")]
fn parse_define_sites_panics_on_a_non_literal_version() {
    // A const token (or any non-integer version argument) must fail loudly, never be
    // silently skipped -- this scan is a gate, not a best-effort hint.
    let text = defines("define(\"x\", VERSION, HistoryPolicy::KeepForever);\n");
    parse_define_sites("fixture", &text);
}

#[test]
#[should_panic(expected = "topic is not a string literal")]
fn parse_define_sites_panics_on_a_non_literal_topic() {
    let text = defines("define(TOPIC, 1, HistoryPolicy::KeepForever);\n");
    parse_define_sites("fixture", &text);
}

#[test]
fn parse_define_sites_non_literal_panic_names_the_file_and_line() {
    // The label pin, separate from the branch pin above: the panic must say WHERE.
    let text = defines("define(\"x\", VERSION, HistoryPolicy::KeepForever);\n");
    let err = std::panic::catch_unwind(|| parse_define_sites("api/x/events/src/lib.rs", &text))
        .expect_err("non-literal version must panic");
    let msg = err.downcast_ref::<String>().expect("panic payload is a String");
    assert!(msg.contains("api/x/events/src/lib.rs:3"), "{msg}");
    assert!(msg.contains("is not an integer literal"), "{msg}");
}

#[test]
#[should_panic(expected = "not a plain decimal integer literal")]
fn parse_define_sites_rejects_underscore_separated_version_instead_of_truncating() {
    // syn reads `1_0` as 10: the literal as written must be rejected, not normalized.
    let text = defines("define(\"x\", 1_0, HistoryPolicy::KeepForever);\n");
    parse_define_sites("fixture", &text);
}

#[test]
#[should_panic(expected = "not a plain decimal integer literal")]
fn parse_define_sites_rejects_hex_version_instead_of_truncating() {
    let text = defines("define(\"x\", 0x10, HistoryPolicy::KeepForever);\n");
    parse_define_sites("fixture", &text);
}

#[test]
fn parse_define_sites_reads_every_call_form() {
    // One line holding two calls, a qualified path, a turbofish, a call nested in a
    // closure and one inside a macro body.
    let text = defines(
        "define(\"a\", 1, H::K); define(\"b\", 1, H::K);\n\
         bus::define::<u8>(\"c\", 1, H::K);\n\
         let _ = LazyLock::new(|| define::<u8>(\"d\", 1, H::K));\n\
         let _ = vec![define::<u8>(\"e\", 1, H::K)];\n",
    );
    let sites = parse_define_sites("fixture", &text);
    let topics: Vec<&str> = sites.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(topics, ["a", "b", "c", "d", "e"]);
}

#[test]
fn parse_define_sites_ignores_comments_strings_and_unrelated_defines() {
    // Not `bus::define`: a comment, a string, a method and a free fn with no `use`.
    let text = "// define(\"a\", 1, H::K);\n\
                fn f() { let _ = \"define(\\\"b\\\", 1, H::K)\"; x.define(\"c\", 1); define(\"d\", 1); }\n";
    assert!(parse_define_sites("fixture", text).is_empty());
}

#[test]
fn parse_define_sites_follows_a_use_alias_and_a_glob() {
    let aliased = "use bus::define as declare;\nfn f() { declare::<u8>(\"a\", 1, H::K); }\n";
    let globbed = "use bus::*;\nfn f() { define(\"b\", 1, H::K); }\n";
    assert_eq!(parse_define_sites("a", aliased), BTreeSet::from([("a".to_string(), 1)]));
    assert_eq!(parse_define_sites("b", globbed), BTreeSet::from([("b".to_string(), 1)]));
}

#[test]
fn parse_define_sites_skips_cfg_test_items() {
    let text = "use bus::define;\n\
                #[cfg(test)]\nmod tests { fn f() { define(\"a\", 1, H::K); } }\n\
                #[cfg(test)]\nfn g() { define(\"b\", 1, H::K); }\n\
                struct S;\nimpl S {\n#[cfg(test)]\nfn h() { define(\"c\", 1, H::K); }\n}\n";
    assert!(parse_define_sites("fixture", text).is_empty());
}

#[test]
#[should_panic(expected = "re-exports `bus::define`")]
fn parse_define_sites_rejects_a_reexport() {
    // A `pub use` would let other crates call `define` under a path this scan cannot see.
    parse_define_sites("fixture", "pub use bus::define;\n");
}

#[test]
fn union_define_sites_merges_distinct_sites_across_files() {
    let a = defines("define(\"x\", 1, H::K);\n");
    let b = defines("define(\"y\", 1, H::K);\ndefine(\"x\", 2, H::K);\n");
    let got = union_define_sites([("file-a", a.as_str()), ("file-b", b.as_str())]);
    assert_eq!(
        got,
        BTreeSet::from([
            ("x".to_string(), 1),
            ("x".to_string(), 2),
            ("y".to_string(), 1),
        ])
    );
}

#[test]
fn union_define_sites_panics_naming_both_files_on_a_cross_file_duplicate() {
    // The cross-file duplicate path: same (topic, version) defined in two files must
    // panic and name BOTH file labels.
    let text = defines("define(\"x\", 1, H::K);\n");
    let err = std::panic::catch_unwind(|| {
        union_define_sites([("file-a", text.as_str()), ("file-b", text.as_str())])
    })
    .expect_err("cross-file duplicate (topic, version) must panic");
    let msg = err.downcast_ref::<String>().expect("panic payload is a String");
    assert!(msg.contains("file-a") && msg.contains("file-b"), "{msg}");
    assert!(msg.contains("duplicate define-site across files"), "{msg}");
}

// --- event_define_sites on a fixture workspace -------------------------------------

/// A workspace root holding an empty `core/controlplane/src/lib.rs` plus `files`.
fn define_root(label: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = temp_dir(label);
    let mut all = vec![("core/controlplane/src/lib.rs", "")];
    all.extend_from_slice(files);
    for (rel, text) in all {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    root
}

/// The turbofish form compiles and declares an event; a scan for the literal `define(`
/// never saw it, so the topic was missing from every gate's declared set.
#[test]
fn a_turbofish_define_in_a_new_events_crate_is_a_site() {
    let root = define_root(
        "turbofish",
        &[(
            "api/z/events/src/lib.rs",
            "use bus::{define, EventType, HistoryPolicy};\n\
             pub static MADE: LazyLock<EventType<Made>> =\n\
                 LazyLock::new(|| define::<Made>(\"z.made\", 1, HistoryPolicy::KeepForever));\n",
        )],
    );
    let got = event_define_sites(&root);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(got, BTreeSet::from([("z.made".to_string(), 1)]));
}

#[test]
fn an_aliased_define_in_an_events_module_is_a_site() {
    let root = define_root(
        "alias",
        &[(
            "api/z/events/src/topics/more.rs",
            "use bus::define as d;\nfn f() { d(\"z.aliased\", 2, H::K); }\n",
        )],
    );
    let got = event_define_sites(&root);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(got, BTreeSet::from([("z.aliased".to_string(), 2)]));
}

/// A define outside the two homes would declare a topic no gate reads.
#[test]
fn a_define_in_a_module_crate_panics_naming_file_and_line() {
    let root = define_root(
        "stray",
        &[
            ("api/z/events/src/lib.rs", "use bus::define;\nfn f() { define(\"z.a\", 1, H::K); }\n"),
            ("modules/x/src/lib.rs", "use bus::define;\n\nfn f() { define(\"x.a\", 1, H::K); }\n"),
        ],
    );
    let err = std::panic::catch_unwind(|| event_define_sites(&root))
        .expect_err("a define outside the homes must panic");
    let _ = std::fs::remove_dir_all(&root);
    let msg = err.downcast_ref::<String>().expect("panic payload is a String");
    assert!(msg.contains("called outside api/<domain>/events/src"), "{msg}");
    let stray = Path::new("modules").join("x").join("src").join("lib.rs");
    assert!(msg.contains(&format!("{}:3", stray.display())), "{msg}");
}

#[test]
fn cfg_test_and_test_file_defines_are_ignored() {
    let root = define_root(
        "cfgtest",
        &[
            ("api/z/events/src/lib.rs", "use bus::define;\nfn f() { define(\"z.a\", 1, H::K); }\n"),
            (
                "modules/x/src/lib.rs",
                "#[cfg(test)]\nmod t { use bus::define; fn f() { define(\"x.a\", 1, H::K); } }\n",
            ),
            ("modules/x/src/tests.rs", "use bus::define;\nfn f() { define(\"x.b\", 1, H::K); }\n"),
            ("modules/x/tests/it.rs", "use bus::define;\nfn f() { define(\"x.c\", 1, H::K); }\n"),
        ],
    );
    let got = event_define_sites(&root);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(got, BTreeSet::from([("z.a".to_string(), 1)]));
}
