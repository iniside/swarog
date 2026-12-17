use super::*;

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "define-sites-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The panic message of `f`, which must panic.
fn panic_message<R>(f: impl FnOnce() -> R + std::panic::UnwindSafe) -> String {
    let Err(err) = std::panic::catch_unwind(f) else {
        panic!("expected a panic")
    };
    match err.downcast::<String>() {
        Ok(msg) => *msg,
        Err(err) => err
            .downcast_ref::<&str>()
            .expect("panic payload is a string")
            .to_string(),
    }
}

// --- parse_define_sites / union_define_sites -------------------------------------

/// A source file that imports `bus::define` and runs `body` inside a function.
fn defines(body: &str) -> String {
    format!("use bus::{{define, HistoryPolicy}};\nfn declare() {{\n{body}}}\n")
}

#[test]
fn parse_define_sites_treats_additive_v2_beside_v1_as_two_clean_sites() {
    // A v1 define beside a legal additive v2 define for the SAME topic must NOT panic.
    let text =
        defines("define(\"x\", 1, HistoryPolicy::KeepForever);\ndefine(\"x\", 2, HistoryPolicy::KeepForever);\n");
    let sites = parse_define_sites("fixture", &text);
    assert_eq!(sites, BTreeSet::from([("x".to_string(), 1), ("x".to_string(), 2)]));
}

#[test]
#[should_panic(expected = "defined more than once")]
fn parse_define_sites_panics_on_a_genuine_duplicate_topic_version_pair() {
    let text =
        defines("define(\"x\", 1, HistoryPolicy::KeepForever);\ndefine(\"x\", 1, HistoryPolicy::KeepForever);\n");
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
fn an_aliased_define_inside_a_macro_body_is_a_site() {
    // The body names only the alias `d`, never `define`: the macro is read because `d`
    // is bound to `bus::define`.
    let text = "use bus::define as d;\nfn f() { let _ = vec![d(\"m\", 3, H::K)]; }\n";
    let sites = parse_define_sites("f.rs", text);
    assert_eq!(sites, BTreeSet::from([("m".to_string(), 3)]));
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
        BTreeSet::from([("x".to_string(), 1), ("x".to_string(), 2), ("y".to_string(), 1),])
    );
}

#[test]
fn union_define_sites_panics_naming_both_files_on_a_cross_file_duplicate() {
    // The cross-file duplicate path: same (topic, version) defined in two files must
    // panic and name BOTH file labels.
    let text = defines("define(\"x\", 1, H::K);\n");
    let err = std::panic::catch_unwind(|| union_define_sites([("file-a", text.as_str()), ("file-b", text.as_str())]))
        .expect_err("cross-file duplicate (topic, version) must panic");
    let msg = err.downcast_ref::<String>().expect("panic payload is a String");
    assert!(msg.contains("file-a") && msg.contains("file-b"), "{msg}");
    assert!(msg.contains("duplicate define-site across files"), "{msg}");
}

// --- Resolution: every path ending in `define` is proven or panics ---------------

/// The panic one file's scan raises.
fn file_panic(text: &str) -> String {
    let text = text.to_string();
    panic_message(move || parse_define_sites("f.rs", &text))
}

#[test]
fn an_import_below_its_call_inside_a_block_still_binds() {
    // The import is visited after the call in source order; binding every import first
    // keeps the call.
    let text = "fn f() { define(\"a\", 1, H::K); use bus::define; }\n";
    assert_eq!(parse_define_sites("f.rs", text), BTreeSet::from([("a".to_string(), 1)]));
}

#[test]
fn a_crate_relative_reimport_of_define_panics() {
    for import in [
        "use crate::topics::define;",
        "use super::define;",
        "use self::m::define as d;",
    ] {
        let msg = file_panic(&format!("{import}\n"));
        assert!(
            msg.contains("f.rs:1") && msg.contains("cannot prove"),
            "{import}: {msg}"
        );
    }
    // Green: an import of another crate's `define` is provably not `bus::define`.
    let text = "use other::define;\nfn f() { define(\"a\", 1, H::K); }\n";
    assert!(parse_define_sites("f.rs", text).is_empty());
}

#[test]
fn a_crate_relative_call_path_panics() {
    for call in ["crate::define", "super::m::define", "self::define", "bus::m::define"] {
        let msg = file_panic(&format!("fn f() {{\n{call}(\"a\", 1, H::K); }}\n"));
        assert!(msg.contains("f.rs:2") && msg.contains("cannot prove"), "{call}: {msg}");
    }
    // Green: another crate's path, an associated function and a qualified-self path.
    let text = "fn f() { other::define(\"a\", 1); Self::define(\"b\", 1); \
                <T as X>::define(\"c\", 1); }\n";
    assert!(parse_define_sites("f.rs", text).is_empty());
}

#[test]
fn a_bare_define_beside_a_crate_relative_glob_panics() {
    for glob in ["use super::*;", "use crate::topics::*;", "use bus::topics::*;"] {
        let msg = file_panic(&format!("{glob}\nfn f() {{ define(\"a\", 1, H::K); }}\n"));
        assert!(msg.contains("f.rs:2") && msg.contains("glob import"), "{glob}: {msg}");
    }
    // Green: the same glob with no bare `define`, and a bare one with no such glob.
    assert!(parse_define_sites("f.rs", "use super::*;\nfn f() { g(1); }\n").is_empty());
    assert!(parse_define_sites("f.rs", "fn f() { define(\"a\", 1); }\n").is_empty());
}

#[test]
fn an_alias_of_the_bus_crate_panics() {
    for import in [
        "use bus as b;",
        "use ::bus as b;",
        "use bus::{self as b};",
        "extern crate bus as b;",
    ] {
        let msg = file_panic(&format!("{import}\nfn f() {{ b::define(\"a\", 1, H::K); }}\n"));
        assert!(msg.contains("f.rs:1") && msg.contains("as `b`"), "{import}: {msg}");
    }
    // Green: the crate under its own name.
    let text = "extern crate bus;\nuse bus::{self};\nfn f() { bus::define(\"a\", 1, H::K); }\n";
    assert_eq!(parse_define_sites("f.rs", text), BTreeSet::from([("a".to_string(), 1)]));
}

#[test]
fn a_public_reexport_of_bus_panics() {
    for (import, what) in [
        ("pub use bus::*;", "re-exports `bus::*`"),
        ("pub use bus;", "re-exports the `bus` crate"),
        ("pub(crate) use bus::{self};", "re-exports the `bus` crate"),
        ("pub extern crate bus;", "re-exports the `bus` crate"),
        ("pub(crate) use bus::define as d;", "re-exports `bus::define`"),
    ] {
        let msg = file_panic(&format!("{import}\n"));
        assert!(msg.contains("f.rs:1") && msg.contains(what), "{import}: {msg}");
    }
    // Green: the private forms bind without panicking.
    assert!(parse_define_sites("f.rs", "use bus::*;\nuse bus;\nuse bus::define;\n").is_empty());
}

#[test]
fn define_referenced_as_a_value_panics() {
    for (text, line) in [
        ("fn f() {\nlet d = bus::define;\n}\n", "f.rs:2"),
        ("use bus::define;\nfn f() { xs.map(define); }\n", "f.rs:2"),
        ("use bus::define as d;\nfn f() { g(d); }\n", "f.rs:2"),
        ("fn f() {\nlet d = crate::define;\n}\n", "f.rs:2"),
    ] {
        let msg = file_panic(text);
        assert!(msg.contains(line), "{text}: {msg}");
        assert!(
            msg.contains("referenced as a value") || msg.contains("cannot prove"),
            "{text}: {msg}"
        );
    }
    // Green: a value named `define` that is provably not `bus::define`.
    assert!(parse_define_sites("f.rs", "fn f() { xs.map(other::define); }\n").is_empty());
}

#[test]
fn a_macro_body_mentioning_define_that_is_not_expressions_panics() {
    let msg = file_panic("fn f() {\nm!(define; 1);\n}\n");
    assert!(
        msg.contains("f.rs:2") && msg.contains("not a list of expressions"),
        "{msg}"
    );
    // Green: a macro body that does not mention it is never parsed.
    assert!(parse_define_sites("f.rs", "fn f() { m!(x; 1); }\n").is_empty());
}

// --- The workspace: members from cargo metadata ----------------------------------

/// A `cargo metadata --no-deps` document for `root` whose packages are
/// `(name, member dir, dependencies)`.
fn metadata(root: &Path, packages: &[(&str, &str, serde_json::Value)]) -> serde_json::Value {
    let packages: Vec<serde_json::Value> = packages
        .iter()
        .map(|(name, dir, deps)| {
            serde_json::json!({
                "name": name,
                "manifest_path": root.join(dir).join("Cargo.toml").display().to_string(),
                "dependencies": deps,
            })
        })
        .collect();
    serde_json::json!({ "workspace_root": root.display().to_string(), "packages": packages })
}

#[test]
fn a_cargo_rename_of_bus_panics() {
    let root = Path::new("ws");
    let renamed = serde_json::json!([{ "name": "bus", "rename": "b" }]);
    let meta = metadata(root, &[("x", "modules/x", renamed)]);
    let msg = panic_message(|| workspace_from_metadata(&meta));
    assert!(msg.contains("renames the `bus` dependency to `b`"), "{msg}");
    // Green: the dependency under its own name, and a rename of another crate.
    let plain = serde_json::json!([
        { "name": "bus", "rename": null },
        { "name": "serde_json", "rename": "json" }
    ]);
    let ws = workspace_from_metadata(&metadata(root, &[("x", "modules/x", plain)]));
    assert_eq!(ws.members[0].dir, root.join("modules/x"));
}

#[test]
fn the_real_workspace_members_include_every_place() {
    // The members are cargo's, not a hand list: opscatalog and vendor/lore-wire sit
    // outside the folders a hand list named.
    let ws = load_workspace(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    let dirs: Vec<PathBuf> = ws.members.iter().map(|m| m.dir.clone()).collect();
    for dir in ["opscatalog", "vendor/lore-wire", "weles/master", "api/lorehub/events"] {
        let want: PathBuf = ws.root.join(dir.replace('/', std::path::MAIN_SEPARATOR_STR));
        assert!(dirs.contains(&want), "{dir} is not a scanned member: {dirs:?}");
    }
}

/// A workspace root holding `files` plus an empty `core/controlplane/src/lib.rs`, with one
/// member per directory named in `members` (and `core/controlplane`).
fn fixture(label: &str, members: &[&str], files: &[(&str, &str)]) -> Workspace {
    let root = temp_dir(label);
    let mut all = vec![("core/controlplane/src/lib.rs", "")];
    all.extend_from_slice(files);
    for (rel, text) in all {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let mut dirs = vec!["core/controlplane"];
    dirs.extend_from_slice(members);
    let members = dirs
        .iter()
        .map(|dir| Member {
            name: dir.rsplit('/').next().unwrap().to_string(),
            dir: dir.split('/').fold(root.clone(), |path, part| path.join(part)),
        })
        .collect();
    Workspace { root, members }
}

/// The scan of `ws`, whose root is then removed from disk.
fn scan(ws: Workspace) -> BTreeSet<(String, u32)> {
    let root = ws.root.clone();
    let got = std::panic::catch_unwind(move || workspace_define_sites(&ws));
    let _ = std::fs::remove_dir_all(&root);
    got.unwrap_or_else(|e| std::panic::resume_unwind(e))
}

/// The panic the scan of `ws` raises.
fn scan_panic(ws: Workspace) -> String {
    panic_message(move || scan(ws))
}

/// The turbofish form compiles and declares an event; a scan for the literal `define(`
/// never saw it, so the topic was missing from every gate's declared set.
#[test]
fn a_turbofish_define_in_a_new_events_crate_is_a_site() {
    let ws = fixture(
        "turbofish",
        &["api/z/events"],
        &[(
            "api/z/events/src/lib.rs",
            "use bus::{define, EventType, HistoryPolicy};\n\
             pub static MADE: LazyLock<EventType<Made>> =\n\
                 LazyLock::new(|| define::<Made>(\"z.made\", 1, HistoryPolicy::KeepForever));\n",
        )],
    );
    assert_eq!(scan(ws), BTreeSet::from([("z.made".to_string(), 1)]));
}

#[test]
fn an_aliased_define_in_an_events_module_is_a_site() {
    let ws = fixture(
        "alias",
        &["api/z/events"],
        &[(
            "api/z/events/src/topics/more.rs",
            "use bus::define as d;\nfn f() { d(\"z.aliased\", 2, H::K); }\n",
        )],
    );
    assert_eq!(scan(ws), BTreeSet::from([("z.aliased".to_string(), 2)]));
}

/// A define outside the two homes would declare a topic no gate reads.
#[test]
fn a_define_in_a_module_crate_panics_naming_file_and_line() {
    let ws = fixture(
        "stray",
        &["api/z/events", "modules/x"],
        &[
            (
                "api/z/events/src/lib.rs",
                "use bus::define;\nfn f() { define(\"z.a\", 1, H::K); }\n",
            ),
            (
                "modules/x/src/lib.rs",
                "use bus::define;\n\nfn f() { define(\"x.a\", 1, H::K); }\n",
            ),
        ],
    );
    let msg = scan_panic(ws);
    assert!(msg.contains("called outside api/<domain>/events/src"), "{msg}");
    let stray = Path::new("modules").join("x").join("src").join("lib.rs");
    assert!(msg.contains(&format!("{}:3", stray.display())), "{msg}");
}

/// A member outside the folders the scan once listed by hand (opscatalog, vendor/*) is
/// scanned like any other, and a directory that is no member is not.
#[test]
fn every_member_is_scanned_and_only_members() {
    for member in ["opscatalog", "vendor/w"] {
        let file = format!("{member}/src/lib.rs");
        let ws = fixture(
            "member",
            &["api/z/events", member],
            &[
                (
                    "api/z/events/src/lib.rs",
                    "use bus::define;\nfn f() { define(\"z.a\", 1, H::K); }\n",
                ),
                (&file, "use bus::define;\nfn f() { define(\"x.a\", 1, H::K); }\n"),
            ],
        );
        let msg = scan_panic(ws);
        let stray = file.replace('/', std::path::MAIN_SEPARATOR_STR);
        assert!(msg.contains(&format!("{stray}:2")), "{member}: {msg}");
    }
    let ws = fixture(
        "nonmember",
        &["api/z/events"],
        &[
            (
                "api/z/events/src/lib.rs",
                "use bus::define;\nfn f() { define(\"z.a\", 1, H::K); }\n",
            ),
            (
                "scratch/src/lib.rs",
                "use bus::define;\nfn f() { define(\"x.a\", 1, H::K); }\n",
            ),
        ],
    );
    assert_eq!(scan(ws), BTreeSet::from([("z.a".to_string(), 1)]));
}

#[test]
fn cfg_test_and_test_file_defines_are_ignored() {
    let ws = fixture(
        "cfgtest",
        &["api/z/events", "modules/x"],
        &[
            (
                "api/z/events/src/lib.rs",
                "use bus::define;\nfn f() { define(\"z.a\", 1, H::K); }\n",
            ),
            (
                "modules/x/src/lib.rs",
                "#[cfg(test)]\nmod t { use bus::define; fn f() { define(\"x.a\", 1, H::K); } }\n",
            ),
            (
                "modules/x/src/tests.rs",
                "use bus::define;\nfn f() { define(\"x.b\", 1, H::K); }\n",
            ),
            (
                "modules/x/tests/it.rs",
                "use bus::define;\nfn f() { define(\"x.c\", 1, H::K); }\n",
            ),
        ],
    );
    assert_eq!(scan(ws), BTreeSet::from([("z.a".to_string(), 1)]));
}
